use super::*;
use crate::domain::company_metadata_resolver::CompanyMetadataResolver;
use serde_json::json;

/// A representative scrape `metadata` payload maps onto the metadata
/// fields, and Firecrawl's request-bookkeeping keys are stripped from
/// `raw`.
#[test]
fn maps_full_scrape_metadata() {
    let metadata = json!({
        "title": "Macro — Email, Chat, Docs, Tasks, and Calls in One App",
        "description": "Macro unifies email, chat, docs, tasks, calendar, code, CRM and AI into one open source system with shared memory.",
        "ogTitle": "Macro — Email, Chat, Docs, Tasks, and Calls in One App",
        "ogDescription": "Macro unifies email, chat, docs, tasks, calendar, code, CRM and AI into one open source system with shared memory.",
        "ogSiteName": "Macro",
        "ogImage": "https://macro.com/og-image.jpg",
        "favicon": "https://macro.com/favicon.ico",
        "language": "en",
        "sourceURL": "https://macro.com",
        "url": "https://macro.com/",
        "statusCode": 200,
        "contentType": "text/html; charset=utf-8",
        "scrapeId": "01a00a44-577d-759e-9873-6965484b6d88",
        "creditsUsed": 1,
        "cacheState": "hit",
        "cachedAt": "2026-08-16T00:00:00.000Z",
        "proxyUsed": "basic",
        "concurrencyLimited": false,
    });

    let md = map_metadata(&metadata);

    assert_eq!(md.name.as_deref(), Some("Macro"));
    assert_eq!(
        md.description.as_deref(),
        Some(
            "Macro unifies email, chat, docs, tasks, calendar, code, CRM and AI \
             into one open source system with shared memory."
        )
    );
    assert_eq!(
        md.icon_url.as_deref(),
        Some("https://macro.com/favicon.ico")
    );

    let raw = md.raw.expect("raw present");
    for key in [
        "scrapeId",
        "creditsUsed",
        "cacheState",
        "cachedAt",
        "proxyUsed",
        "concurrencyLimited",
    ] {
        assert!(raw.get(key).is_none(), "{key} stripped from raw");
    }
    assert_eq!(
        raw.get("title").and_then(Value::as_str),
        Some("Macro — Email, Chat, Docs, Tasks, and Calls in One App")
    );
}

/// A sparse / empty metadata object collapses to an all-empty metadata
/// (negative-cache row), with `raw` still present.
#[test]
fn missing_fields_collapse_to_empty() {
    let md = map_metadata(&json!({}));

    assert_eq!(md.name, None);
    assert_eq!(md.description, None);
    assert_eq!(md.icon_url, None);
    assert!(md.raw.is_some());
}

/// `title` fills in when `ogSiteName` is blank or absent; blank strings
/// and `data:` favicons are dropped rather than persisted.
#[test]
fn falls_back_and_drops_unusable_fields() {
    let metadata = json!({
        "title": "  Example Inc  ",
        "ogSiteName": "   ",
        "description": "",
        "ogDescription": "An example company.",
        "favicon": "data:image/svg+xml,%3Csvg%3E%3C/svg%3E",
    });

    let md = map_metadata(&metadata);

    assert_eq!(
        md.name.as_deref(),
        Some("Example Inc"),
        "title fallback, trimmed"
    );
    assert_eq!(
        md.description.as_deref(),
        Some("An example company."),
        "ogDescription fallback when description is blank"
    );
    assert_eq!(md.icon_url, None, "data: favicon dropped");
}

/// Live smoke test against the real Firecrawl API. Ignored by default — it
/// makes a network call and consumes a Firecrawl credit. Run with:
///   FIRECRAWL_API_KEY=<key> cargo test -p crm firecrawl_live -- --ignored --nocapture
/// Optionally set FIRECRAWL_TEST_DOMAIN (defaults to "macro.com").
#[tokio::test]
#[ignore = "hits the live Firecrawl API; requires FIRECRAWL_API_KEY"]
async fn firecrawl_live_scrape() {
    let api_key =
        std::env::var("FIRECRAWL_API_KEY").expect("set FIRECRAWL_API_KEY to run this test");
    let domain = std::env::var("FIRECRAWL_TEST_DOMAIN").unwrap_or_else(|_| "macro.com".to_string());

    let resolver = FirecrawlCompanyMetadataResolver::new(api_key);
    let md = resolver.resolve(&domain).await;

    println!("DomainMetadata for {domain}:\n{md:#?}");
    assert!(
        md.name.is_some() || md.raw.is_some(),
        "expected Firecrawl data for {domain}; got empty — check API key, credits, or domain",
    );
}
