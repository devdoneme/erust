//! Magento_Downloadable: files that customers buy.
use std::path::PathBuf;

use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};

use super::{store::Store, ApiError, ApiResult};

/// Outside `public/`, so a file is only reachable through a purchase.
pub fn directory() -> PathBuf {
    match larust_support::config_env::env("DOWNLOADABLE_DIR").as_str() {
        "" => crate::paths().join("storage/downloadable"),
        path => PathBuf::from(path),
    }
}

/// A plain file name: no folders and nothing hidden.
pub fn valid_name(name: &str) -> bool {
    (1..=150).contains(&name.len())
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// Can be downloaded while at least one unit is paid for and not refunded.
const READY: &str = "i.qty_invoiced > i.qty_refunded AND (d.downloads_bought = 0 OR d.downloads_used < d.downloads_bought)";

pub struct Download {
    pub hash: String,
    pub title: String,
    pub file: Option<String>,
    pub url: Option<String>,
}

pub async fn find(hash: &str) -> ApiResult<Download> {
    let row: Option<(String, String, Option<String>, Option<String>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT d.hash, d.title, d.file, d.url FROM downloadable_purchases d \
             JOIN sales_order_items i ON i.item_id = d.order_item_id WHERE d.hash = $1 AND {READY}"
        )))
        .bind(hash)
        .fetch_optional(pool()?)
        .await?;
    row.map(|(hash, title, file, url)| Download { hash, title, file, url })
        .ok_or_else(|| ApiError::not_found("The download is not available."))
}

/// Counts one download. The limit is part of the UPDATE, so two requests
/// cannot both use the last one.
pub async fn count(hash: &str) -> ApiResult<()> {
    let done = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE downloadable_purchases AS d SET downloads_used = downloads_used + 1 WHERE d.hash = $1 \
         AND EXISTS (SELECT 1 FROM sales_order_items i WHERE i.item_id = d.order_item_id AND {READY})"
    )))
    .bind(hash)
    .execute(pool()?)
    .await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::not_found("The download is not available."));
    }
    Ok(())
}

/// (title, address) of an order's downloads that are ready.
pub async fn ready(order_id: i64, store: &Store) -> ApiResult<Vec<(String, String)>> {
    let rows: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT d.title, d.hash FROM downloadable_purchases d JOIN sales_order_items i ON i.item_id = d.order_item_id \
         WHERE i.order_id = $1 AND {READY} ORDER BY d.id"
    )))
    .bind(order_id)
    .fetch_all(pool()?)
    .await?;
    let base = store.base_url();
    Ok(rows.into_iter().map(|(title, hash)| (title, format!("{base}/download/{hash}"))).collect())
}

/// Everything a customer bought. `path` is null until it can be downloaded.
pub async fn of_customer(customer: i64) -> ApiResult<Vec<Value>> {
    let rows: Vec<(i64, String, String, String, i64, i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT i.order_id, i.name, d.title, d.hash, d.downloads_bought, d.downloads_used, ({READY})::INT \
         FROM downloadable_purchases d JOIN sales_order_items i ON i.item_id = d.order_item_id \
         JOIN sales_orders o ON o.entity_id = i.order_id WHERE o.customer_id = $1 ORDER BY d.id DESC LIMIT 200"
    )))
    .bind(customer)
    .fetch_all(pool()?)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(order, product, title, hash, bought, used, ready)| json!({
            "order_id": order, "product_name": product, "title": title,
            "path": (ready == 1).then(|| format!("/download/{hash}")),
            "remaining_downloads": (bought > 0).then(|| (bought - used).max(0)),
        }))
        .collect())
}
