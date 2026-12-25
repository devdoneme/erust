//! Quick search in PostgreSQL (see migration 0002).
use larust_support::orm::{pool, sqlx};

use super::{opensearch, ApiResult};
use crate::models::product::COLUMNS;
use crate::models::Product;

/// Each word becomes a quoted prefix term, so user input is never read as
/// query syntax. All words must match.
pub fn match_query(term: &str) -> Option<String> {
    let words: Vec<String> = term
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(10)
        .map(|w| format!("'{w}':*"))
        .collect();
    (!words.is_empty()).then(|| words.join(" & "))
}

/// Matches in the general index, except for products this store view renames,
/// which are matched by their own document.
const MATCHES: &str = "FROM product_search m CROSS JOIN to_tsquery('shop', $1) q \
    JOIN store_products p ON p.id = m.product_id AND p.store_id = $2 \
    WHERE m.document @@ q AND p.status = 1 AND m.store_id = CASE WHEN EXISTS (SELECT 1 FROM product_store_values v \
        WHERE v.product_id = m.product_id AND v.store_id = $2 AND v.name IS NOT NULL) THEN $2 ELSE 0 END";

/// Enabled products matching `term`, best first, plus the total count.
pub async fn products(term: &str, limit: i64, offset: i64) -> ApiResult<(Vec<Product>, i64)> {
    if opensearch::configured() && !term.trim().is_empty() {
        // The error is already logged; PostgreSQL still answers the shopper.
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
        "SELECT {COLUMNS} {MATCHES} ORDER BY ts_rank(m.document, q) DESC, p.id LIMIT $3 OFFSET $4"
    )))
    .bind(&query)
    .bind(store.id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool()?)
    .await?;
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) {MATCHES}")))
        .bind(&query)
        .bind(store.id)
        .fetch_one(pool()?)
        .await?;
    Ok((items, total))
}

/// The enabled products with these ids, in the given order.
async fn load(ids: &[i64]) -> ApiResult<Vec<Product>> {
    let mut items = Vec::with_capacity(ids.len());
    for id in ids {
        let found: Option<Product> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM store_products p WHERE p.id = $1 AND p.store_id = $2 AND p.status = 1"
        )))
        .bind(id)
        .bind(super::store::current().await?.id)
        .fetch_optional(pool()?)
        .await?;
        items.extend(found);
    }
    Ok(items)
}
