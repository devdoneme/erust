//! Content shared by pages and blocks: `{{customVar code=...}}` directives.
use larust_support::orm::{pool, sqlx};

use super::{store, ApiResult};

const OPEN: &str = "{{customVar code=";

/// Replaces every directive once, so a value cannot pull in further ones. An
/// unknown code becomes nothing.
pub async fn render(text: &str) -> ApiResult<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        let after = &rest[start + OPEN.len()..];
        let Some(end) = after.find("}}") else { break };
        out.push_str(&rest[..start]);
        out.push_str(&variable(after[..end].trim()).await?.unwrap_or_default());
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// A variable's value; the current store view's own one wins.
pub async fn variable(code: &str) -> ApiResult<Option<String>> {
    Ok(sqlx::query_as::<_, (String,)>(
        "SELECT value FROM variables WHERE code = $1 AND store_id IN (0, $2) ORDER BY store_id DESC LIMIT 1",
    )
    .bind(code)
    .bind(store::current().await?.id)
    .fetch_optional(pool()?)
    .await?
    .map(|(value,)| value))
}
