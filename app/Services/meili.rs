//! The `variants` index in Meilisearch: keyword search, attribute filters and
//! facet counts. Triggers note every change in catalog_index_queue, so nothing
//! is lost while Meilisearch is away.
use std::time::Duration;

use larust_support::config_env::env;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};

use super::catalog::Query;
use super::{ApiError, ApiResult};
use crate::models::product::money;

fn base() -> Option<String> {
    let url = env("MEILISEARCH_URL");
    (!url.is_empty()).then(|| url.trim_end_matches('/').to_string())
}

pub fn configured() -> bool {
    base().is_some()
}

async fn send(method: reqwest::Method, path: &str, body: &Value, wait: u64) -> ApiResult<Value> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let failed = |e: reqwest::Error| ApiError::bad_request(format!("search engine: {}", e.without_url()));
    let base = base().ok_or_else(|| ApiError::bad_request("MEILISEARCH_URL is not set."))?;
    let prefix = Some(env("MEILISEARCH_PREFIX")).filter(|p| !p.is_empty()).unwrap_or_else(|| "erust".into());
    let mut request = CLIENT
        .get_or_init(reqwest::Client::new)
        .request(method, format!("{base}/indexes/{prefix}_variants{path}"))
        .timeout(Duration::from_secs(wait))
        .json(body);
    let key = env("MEILISEARCH_KEY");
    if !key.is_empty() {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(failed)?;
    let status = response.status();
    let found: Value = response.json().await.map_err(failed)?;
    if !status.is_success() {
        return Err(ApiError::bad_request(format!("search engine: {}", found["message"].as_str().unwrap_or("error"))));
    }
    Ok(found)
}

type Document = (i64, i64, String, Option<String>, String, Option<i64>, Option<i64>, i64, String, String, i64, i64);

/// Sends what has changed. Failures are logged; the queue keeps the products.
pub async fn flush() {
    if configured() {
        if let Err(error) = send_waiting().await {
            eprintln!("catalog not indexed: {}", error.1);
        }
    }
}

/// Synonyms, which Meilisearch applies by itself. There is one
/// index for all store views, so it gets the words of all of them.
pub async fn send_words() -> ApiResult<()> {
    let groups: Vec<(String,)> = sqlx::query_as("SELECT words FROM search_synonyms ORDER BY id").fetch_all(pool()?).await?;
    let mut synonyms = serde_json::Map::new();
    for (group,) in &groups {
        let words: Vec<String> = group.split(',').map(|w| w.trim().to_lowercase()).filter(|w| !w.is_empty()).collect();
        for word in &words {
            let known = synonyms.entry(word.clone()).or_insert_with(|| json!([]));
            if let Some(known) = known.as_array_mut() {
                known.extend(words.iter().filter(|w| *w != word).map(|w| json!(w)));
            }
        }
    }
    send(reqwest::Method::PATCH, "/settings", &json!({ "synonyms": synonyms }), 10).await?;
    Ok(())
}

/// Queues every product and sends them (`cargo run -- catalog:reindex`).
pub async fn reindex() -> ApiResult<i64> {
    send(reqwest::Method::PATCH, "/settings", &json!({
        "searchableAttributes": ["sku", "barcode", "name", "options", "specs"],
        "filterableAttributes": ["category_id", "brand_id", "price", "specs", "options"],
        "sortableAttributes": ["price", "id"],
        "pagination": { "maxTotalHits": 10_000 },
        "faceting": { "maxValuesPerFacet": 200, "sortFacetValuesBy": { "*": "count" } },
    }), 10).await?;
    send_words().await?;
    sqlx::query("INSERT INTO catalog_index_queue (product_id) SELECT id FROM products ON CONFLICT DO NOTHING")
        .execute(pool()?)
        .await?;
    send_waiting().await
}

/// Sends the queue.
pub async fn send_waiting() -> ApiResult<i64> {
    let mut sent = 0;
    loop {
        let mut tx = pool()?.begin().await?;
        // One sender at a time, or an older document could arrive last. Who
        // does not get the lock leaves the rest to the other or to the schedule.
        let (mine,): (i64,) = sqlx::query_as("SELECT pg_try_advisory_xact_lock(2)::INT").fetch_one(&mut *tx).await?;
        if mine == 0 {
            return Ok(sent);
        }
        let rows: Vec<Document> = sqlx::query_as(
            "SELECT p.id, COALESCE(s.id, p.id), p.sku, p.barcode, p.name, p.category_id, p.brand_id, p.price_cents, \
             p.specs::TEXT, p.variant_options::TEXT, \
             (p.status = 1 AND p.type_id <> 'configurable' AND COALESCE(s.status, 1) = 1)::INT, q.version \
             FROM (SELECT * FROM catalog_index_queue ORDER BY product_id LIMIT 5000) q JOIN products p ON p.id = q.product_id \
             LEFT JOIN LATERAL (SELECT x.id, x.status FROM product_relations r JOIN products x ON x.id = r.parent_id \
                WHERE r.child_id = p.id ORDER BY x.id LIMIT 1) s ON TRUE",
        )
        .fetch_all(&mut *tx)
        .await?;
        if rows.is_empty() {
            return Ok(sent);
        }
        let read = |text: &str| serde_json::from_str::<Value>(text).unwrap_or_default();
        let (shown, hidden): (Vec<_>, Vec<_>) = rows.iter().partition(|r| r.10 == 1);
        let documents: Vec<Value> = shown
            .iter()
            .map(|r| json!({
                "id": r.0, "product_id": r.1, "sku": r.2, "barcode": r.3, "name": r.4, "category_id": r.5,
                "brand_id": r.6, "price": money(r.7), "specs": read(&r.8), "options": read(&r.9),
            }))
            .collect();
        if !documents.is_empty() {
            send(reqwest::Method::POST, "/documents?primaryKey=id", &json!(documents), 30).await?;
        }
        if !hidden.is_empty() {
            let ids: Vec<i64> = hidden.iter().map(|r| r.0).collect();
            send(reqwest::Method::POST, "/documents/delete-batch", &json!(ids), 30).await?;
        }
        let done: Vec<[i64; 2]> = rows.iter().map(|r| [r.0, r.11]).collect();
        sqlx::query(
            "DELETE FROM catalog_index_queue q USING jsonb_array_elements($1::JSONB) d \
             WHERE q.product_id = (d ->> 0)::BIGINT AND q.version = (d ->> 1)::BIGINT",
        )
        .bind(json!(done).to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        sent += rows.len() as i64;
    }
}

/// Texts are quoted, so a value cannot add to the filter.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

pub async fn search(q: &Query) -> ApiResult<Value> {
    let mut filter: Vec<Value> = q
        .filters
        .iter()
        .map(|f| {
            let name = if f.group.is_empty() { f.name.clone() } else { format!("{}.{}", f.group, f.name) };
            json!(format!("{name} IN [{}]", f.values.iter().map(|v| quoted(v)).collect::<Vec<_>>().join(", ")))
        })
        .collect();
    filter.extend(q.price.0.map(|v| json!(format!("price >= {v}"))));
    filter.extend(q.price.1.map(|v| json!(format!("price <= {v}"))));
    let sort: &[&str] = match q.descending {
        None => &[],
        Some(false) => &["price:asc", "id:asc"],
        Some(true) => &["price:desc", "id:asc"],
    };
    let found = send(reqwest::Method::POST, "/search", &json!({
        "q": q.q, "filter": filter, "facets": q.facets, "sort": sort, "hitsPerPage": q.size, "page": q.page,
    }), 3).await?;
    Ok(json!({
        "items": found["hits"], "total": found["totalHits"], "page": q.page, "page_size": q.size,
        "facets": found["facetDistribution"], "engine": "meilisearch",
    }))
}
