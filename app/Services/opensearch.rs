//! Optional OpenSearch backend (Magento's search engine). Used when
//! `OPENSEARCH_URL` is set; search falls back to PostgreSQL if it fails.
use std::time::Duration;

use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};

use super::{ApiError, ApiResult};

/// store, product, sku, name, status, attributes
type Document = (i64, i64, String, String, i64, String);

const DOCUMENTS: &str = "SELECT p.store_id, p.id, p.sku, p.name, p.status, \
    COALESCE((SELECT string_agg(a.value, ' ') FROM product_attributes a WHERE a.product_id = p.id), '') \
    FROM store_products p JOIN stores s ON s.id = p.store_id AND s.id > 0";

fn base() -> Option<String> {
    let url = larust_support::config_env::env("OPENSEARCH_URL");
    (!url.is_empty()).then(|| url.trim_end_matches('/').to_string())
}

fn index() -> String {
    let name = larust_support::config_env::env("OPENSEARCH_INDEX");
    if name.is_empty() { "erust_products".into() } else { name }
}

pub fn configured() -> bool {
    base().is_some()
}

fn failed(error: impl std::fmt::Display) -> ApiError {
    eprintln!("opensearch: {error}");
    ApiError::bad_request("The search engine request failed.")
}

fn client() -> ApiResult<reqwest::Client> {
    reqwest::Client::builder().timeout(Duration::from_secs(5)).build().map_err(failed)
}

async fn send(request: reqwest::RequestBuilder) -> ApiResult<Value> {
    let response = request.send().await.map_err(failed)?.error_for_status().map_err(failed)?;
    response.json().await.map_err(failed)
}

async fn bulk(base: &str, documents: &[Document], removed: &[String]) -> ApiResult<()> {
    let mut body = String::new();
    for id in removed {
        body.push_str(&format!("{}\n", json!({ "delete": { "_id": id } })));
    }
    for (store, id, sku, name, status, attributes) in documents {
        body.push_str(&format!("{}\n", json!({ "index": { "_id": format!("{store}-{id}") } })));
        let document = json!({ "store_id": store, "sku": sku, "name": name, "status": status, "attributes": attributes });
        body.push_str(&format!("{document}\n"));
    }
    if body.is_empty() {
        return Ok(());
    }
    let url = format!("{base}/{}/_bulk?refresh=true", index());
    let request = client()?.post(url).header("content-type", "application/x-ndjson").body(body);
    let result = send(request).await?;
    if result["errors"] == Value::Bool(true) {
        return Err(failed("some documents were rejected"));
    }
    Ok(())
}

/// Rebuilds the whole index, one document per product and store view (`cargo run -- indexer:reindex`).
pub async fn reindex() -> ApiResult<usize> {
    let base = base().ok_or_else(|| ApiError::bad_request("OPENSEARCH_URL is not set."))?;
    let client = client()?;
    let url = format!("{base}/{}", index());
    // Deleting an index that does not exist yet answers 404, which is fine.
    client.delete(&url).send().await.map_err(failed)?;
    send(client.put(&url).json(&json!({ "mappings": { "properties": {
        "sku": { "type": "text" }, "name": { "type": "text" },
        "attributes": { "type": "text" }, "status": { "type": "integer" },
        "store_id": { "type": "integer" },
    }}})))
    .await?;

    let stores: Vec<(i64,)> = sqlx::query_as("SELECT id FROM stores WHERE id > 0").fetch_all(pool()?).await?;
    let mut total = 0;
    for (store,) in stores {
        total += send_store(&base, store).await?;
    }
    Ok(total)
}

async fn send_store(base: &str, store: i64) -> ApiResult<usize> {
    let mut total = 0;
    let mut after = 0;
    loop {
        let batch: Vec<Document> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{DOCUMENTS} WHERE p.store_id = $1 AND p.id > $2 ORDER BY p.id LIMIT 500"
        )))
        .bind(store)
        .bind(after)
        .fetch_all(pool()?)
        .await?;
        let Some(last) = batch.last() else { return Ok(total) };
        after = last.1;
        total += batch.len();
        bulk(base, &batch, &[]).await?;
    }
}

/// Fills in a new store view. A failure is logged; a reindex repairs it.
pub async fn index_store(store: i64) {
    let Some(base) = base() else { return };
    if let Err(error) = send_store(&base, store).await {
        eprintln!("opensearch: store {store} not indexed: {}", error.1);
    }
}

/// Re-sends one product after it is saved. A failure is logged, not returned:
/// the product is already stored and a reindex repairs the search engine.
pub async fn index_product(sku: &str) {
    let Some(base) = base() else { return };
    let result = async {
        let documents: Vec<Document> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!("{DOCUMENTS} WHERE p.sku = $1")))
                .bind(sku)
                .fetch_all(pool()?)
                .await?;
        // Store views the product was taken out of.
        let gone: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT s.id, p.id FROM products p CROSS JOIN stores s WHERE p.sku = $1 AND s.id > 0 \
             AND NOT EXISTS (SELECT 1 FROM product_websites w WHERE w.product_id = p.id AND w.website_id = s.website_id)",
        )
        .bind(sku)
        .fetch_all(pool()?)
        .await?;
        let gone: Vec<String> = gone.iter().map(|(store, id)| format!("{store}-{id}")).collect();
        bulk(&base, &documents, &gone).await
    };
    if let Err(error) = result.await {
        eprintln!("opensearch: {sku} not indexed: {}", error.1);
    }
}

/// Ids of this store view's enabled products matching all words, best first, and the total.
pub async fn search(term: &str, limit: i64, offset: i64) -> ApiResult<(Vec<i64>, i64)> {
    let base = base().ok_or_else(|| ApiError::bad_request("OPENSEARCH_URL is not set."))?;
    // Deeper pages than this need a scroll API; OpenSearch refuses them.
    if offset.saturating_add(limit) > 10_000 {
        return Ok((Vec::new(), 0));
    }
    let store = super::store::current().await?;
    // `multi_match` treats the term as words, never as query syntax.
    let ways: Vec<Value> = super::search::phrases(term)
        .await?
        .into_iter()
        .map(|way| json!({ "multi_match": {
            "query": way, "type": "bool_prefix", "operator": "and", "fields": ["sku^5", "name^3", "attributes"],
        }}))
        .collect();
    let query = json!({
        "from": offset, "size": limit, "_source": false,
        "query": { "bool": {
            "must": { "bool": { "should": ways, "minimum_should_match": 1 } },
            "filter": [{ "term": { "status": 1 } }, { "term": { "store_id": store.id } }],
        }},
    });
    let url = format!("{base}/{}/_search", index());
    let result = send(client()?.post(url).json(&query)).await?;
    let ids = result["hits"]["hits"]
        .as_array()
        .map(|hits| {
            hits.iter()
                .filter_map(|h| h["_id"].as_str()?.split_once('-')?.1.parse().ok())
                .collect()
        })
        .unwrap_or_default();
    Ok((ids, result["hits"]["total"]["value"].as_i64().unwrap_or(0)))
}
