//! Quick search over the FTS5 index (see migration 0010).
use larust_support::orm::{pool, sqlx};

use super::{opensearch, ApiResult};
use crate::models::product::COLUMNS;
use crate::models::Product;

/// Each word becomes a quoted prefix term, so user input is never read as
/// FTS query syntax. All words must match.
fn match_query(term: &str) -> Option<String> {
    let words: Vec<String> = term
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(10)
        .map(|w| format!("\"{w}\"*"))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// Matches in the general index, except for products this store view renames,
/// which are matched by their own document.
const MATCHES: &str = "FROM ( \
    SELECT rowid AS product_id, bm25(product_search, 5.0, 3.0, 1.0) AS score FROM product_search \
    WHERE product_search MATCH ? AND rowid NOT IN ( \
        SELECT product_id FROM product_store_values WHERE store_id = ? AND name IS NOT NULL) \
    UNION ALL \
    SELECT product_id, bm25(product_store_search, 5.0, 3.0, 1.0) FROM product_store_search \
    WHERE product_store_search MATCH ? AND store_id = ?) m \
    JOIN store_products p ON p.id = m.product_id AND p.store_id = ? WHERE p.status = 1";

/// Enabled products matching `term`, best first, plus the total count.
pub async fn products(term: &str, limit: i64, offset: i64) -> ApiResult<(Vec<Product>, i64)> {
    if opensearch::configured() && !term.trim().is_empty() {
        // The error is already logged; SQLite still answers the shopper.
        if let Ok((ids, total)) = opensearch::search(term, limit, offset).await {
            return Ok((load(&ids).await?, total));
        }
    }
    let Some(query) = match_query(term) else {
        return Ok((Vec::new(), 0));
    };
    let store = super::store::current().await?;
    // Every value is bound; only constants are interpolated.
    let items: Vec<Product> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} {MATCHES} ORDER BY m.score, p.id LIMIT ? OFFSET ?"
    )))
    .bind(&query).bind(store.id)
    .bind(&query).bind(store.id)
    .bind(store.id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool()?)
    .await?;
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) {MATCHES}")))
        .bind(&query).bind(store.id)
        .bind(&query).bind(store.id)
        .bind(store.id)
        .fetch_one(pool()?)
        .await?;
    Ok((items, total))
}

/// Rewrites a product's documents for the store views that rename it.
pub async fn index_store_names(product_id: i64) -> ApiResult<()> {
    let mut tx = pool()?.begin().await?;
    sqlx::query("DELETE FROM product_store_search WHERE product_id = ?").bind(product_id).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO product_store_search (sku, name, attributes, store_id, product_id) \
         SELECT p.sku, v.name, COALESCE((SELECT group_concat(a.value, ' ') FROM product_attributes a \
             WHERE a.product_id = p.id), ''), v.store_id, p.id \
         FROM product_store_values v JOIN products p ON p.id = v.product_id \
         WHERE p.id = ? AND v.name IS NOT NULL",
    )
    .bind(product_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The enabled products with these ids, in the given order.
async fn load(ids: &[i64]) -> ApiResult<Vec<Product>> {
    let mut items = Vec::with_capacity(ids.len());
    for id in ids {
        let found: Option<Product> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM store_products p WHERE p.id = ? AND p.store_id = ? AND p.status = 1"
        )))
        .bind(id)
        .bind(super::store::current().await?.id)
        .fetch_optional(pool()?)
        .await?;
        items.extend(found);
    }
    Ok(items)
}
