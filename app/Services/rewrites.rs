//! Magento_UrlRewrite: extra addresses for storefront pages.
use larust_support::orm::{pool, sqlx};

use super::{store::Store, ApiResult};

/// (target path, redirect type) for a storefront path without its leading
/// slash. The store view's own rewrite wins over the one for all of them.
pub async fn find(store: &Store, path: &str) -> ApiResult<Option<(String, i64)>> {
    if path.is_empty() {
        return Ok(None);
    }
    Ok(sqlx::query_as(
        "SELECT target_path, redirect_type FROM url_rewrites WHERE request_path = $1 AND store_id IN (0, $2) \
         ORDER BY store_id DESC LIMIT 1",
    )
    .bind(path)
    .bind(store.id)
    .fetch_optional(pool()?)
    .await?)
}

/// A local path of plain characters: no scheme or host, so a rewrite cannot
/// send shoppers to another site.
pub fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 255
        && !path.starts_with('/')
        && !path.contains("//")
        && path.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~/?=&%".contains(&b))
}
