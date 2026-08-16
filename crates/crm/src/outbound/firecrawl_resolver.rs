//! [`CompanyMetadataResolver`] adapter backed by the Firecrawl scrape API.
//!
//! Calls `POST https://api.firecrawl.dev/v2/scrape` for `https://{domain}`
//! with a bearer key and maps the returned page `metadata` object onto
//! [`DomainMetadata`]:
//!
//! | Firecrawl metadata field            | DomainMetadata field |
//! |-------------------------------------|----------------------|
//! | `ogSiteName`, else `title`          | `name`               |
//! | `description`, else `ogDescription` | `description`        |
//! | `favicon` (http(s) URLs only)       | `icon_url`           |
//!
//! Unlike the unfurl resolver, Firecrawl renders JavaScript before reading
//! the meta tags, so client-rendered homepages still yield usable metadata.
//! See <https://docs.firecrawl.dev/api-reference/endpoint/scrape> for the
//! full response shape. The page metadata — minus Firecrawl's per-request
//! bookkeeping keys — is preserved in [`DomainMetadata::raw`].
//!
//! Best-effort: any failure (network error, non-2xx status, malformed
//! body, an error page behind the domain) is logged and surfaced as
//! [`DomainMetadata::default`] so the caller can persist a negative-cache
//! row and avoid re-resolving the domain.

#[cfg(test)]
mod test;

use std::time::Duration;

use serde_json::{Value, json};

use crate::domain::{company_metadata_resolver::CompanyMetadataResolver, model::DomainMetadata};

/// Default Firecrawl API base URL.
const DEFAULT_BASE_URL: &str = "https://api.firecrawl.dev";

/// Request timeout for Firecrawl calls. Scrapes render JavaScript, so they
/// run longer than a plain metadata lookup, but a stalled connection still
/// must not block the populate worker indefinitely.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Build the reqwest client with the request timeout applied.
fn build_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .expect("firecrawl reqwest client should build")
}

/// Adapter that resolves [`DomainMetadata`] by scraping the company
/// homepage via Firecrawl. Cheap to [`Clone`] — the inner
/// [`reqwest::Client`] is reference-counted.
#[derive(Clone)]
pub struct FirecrawlCompanyMetadataResolver {
    client: reqwest::Client,
    api_key: String,
    base_url: String,
}

impl FirecrawlCompanyMetadataResolver {
    /// Build a resolver with the given Firecrawl API key and a fresh HTTP client.
    pub fn new(api_key: String) -> Self {
        Self {
            client: build_client(),
            api_key,
            base_url: DEFAULT_BASE_URL.to_string(),
        }
    }

    /// Build a resolver pointed at a custom base URL (used in tests).
    pub fn with_base_url(api_key: String, base_url: String) -> Self {
        Self {
            client: build_client(),
            api_key,
            base_url,
        }
    }
}

impl CompanyMetadataResolver for FirecrawlCompanyMetadataResolver {
    #[tracing::instrument(skip(self))]
    async fn resolve(&self, domain: &str) -> DomainMetadata {
        // No key configured: skip the call entirely rather than burning a
        // 401 and caching an empty row.
        if self.api_key.is_empty() {
            tracing::debug!(domain, "firecrawl scrape: no api key configured; skipping");
            return DomainMetadata::default();
        }

        let url = format!("{}/v2/scrape", self.base_url);
        let response = self
            .client
            .post(&url)
            .bearer_auth(self.api_key.as_str())
            .json(&json!({
                "url": format!("https://{domain}"),
                "formats": ["markdown"],
                "onlyMainContent": true,
            }))
            .send()
            .await;

        let body = match response {
            Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                Ok(body) => body,
                Err(e) => {
                    tracing::warn!(error=?e, domain, "firecrawl scrape: failed to parse body");
                    return DomainMetadata::default();
                }
            },
            Ok(resp) => {
                tracing::warn!(status = %resp.status(), domain, "firecrawl scrape: non-success status");
                return DomainMetadata::default();
            }
            Err(e) => {
                tracing::warn!(error=?e, domain, "firecrawl scrape: request failed");
                return DomainMetadata::default();
            }
        };

        if body.get("success").and_then(Value::as_bool) != Some(true) {
            tracing::warn!(domain, "firecrawl scrape: response was not successful");
            return DomainMetadata::default();
        }

        let Some(metadata) = body.get("data").and_then(|data| data.get("metadata")) else {
            tracing::warn!(domain, "firecrawl scrape: response had no metadata");
            return DomainMetadata::default();
        };

        // A scrape can succeed while the page itself errored (a parked
        // domain's 404, say); its title would poison the directory row.
        if let Some(status) = metadata.get("statusCode").and_then(Value::as_i64)
            && !(200..400).contains(&status)
        {
            tracing::warn!(
                domain,
                status,
                "firecrawl scrape: page returned an error status"
            );
            return DomainMetadata::default();
        }

        map_metadata(metadata)
    }
}

/// Map a Firecrawl scrape `metadata` JSON object onto [`DomainMetadata`].
/// Tolerant of missing / mistyped fields — anything unreadable stays
/// `None`. Firecrawl's per-request bookkeeping keys (scrape id, credits,
/// cache and proxy state) are stripped from `raw` — they describe the
/// request, not the company.
fn map_metadata(metadata: &Value) -> DomainMetadata {
    let mut raw = metadata.clone();
    if let Some(obj) = raw.as_object_mut() {
        for key in [
            "scrapeId",
            "creditsUsed",
            "cacheState",
            "cachedAt",
            "proxyUsed",
            "concurrencyLimited",
        ] {
            obj.remove(key);
        }
    }

    DomainMetadata {
        // `og:site_name` is typically the bare company name, while
        // `<title>` often carries a tagline — prefer the former.
        name: str_field(metadata, "ogSiteName").or_else(|| str_field(metadata, "title")),
        description: str_field(metadata, "description")
            .or_else(|| str_field(metadata, "ogDescription")),
        // Favicons are sometimes inlined as `data:` URIs, which are too
        // bulky to persist as an icon URL — keep real URLs only.
        icon_url: str_field(metadata, "favicon").filter(|url| url.starts_with("http")),
        raw: Some(raw),
        ..Default::default()
    }
}

/// Read a string field; `None` when absent, null, non-string, or
/// blank after trimming.
fn str_field(metadata: &Value, key: &str) -> Option<String> {
    let s = metadata.get(key)?.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_string())
}
