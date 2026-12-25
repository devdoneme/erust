use larust_http::axum::http::{header, HeaderMap, StatusCode};

use crate::services::{admin, ApiError, ApiResult};

const DENIED: &str = "The consumer isn't authorized to access this resource.";

fn bearer(headers: &HeaderMap) -> &str {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default()
}

/// Who an authorized request is from: an admin, or `api` for `ADMIN_TOKEN`.
pub async fn username(headers: &HeaderMap) -> ApiResult<String> {
    Ok(admin::username(bearer(headers)).await?.unwrap_or_else(|| "api".into()))
}

/// The resources of the bearer token's admin; `None` for anyone else. The
/// static `ADMIN_TOKEN` (for integrations) has full access.
async fn granted(headers: &HeaderMap) -> ApiResult<Option<String>> {
    let given = bearer(headers);
    if given.is_empty() {
        return Ok(None);
    }
    // Compare every byte so timing does not reveal a matching prefix.
    let expected = larust_support::config_env::env("ADMIN_TOKEN");
    if given.len() == expected.len()
        && given.bytes().zip(expected.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
    {
        return Ok(Some(admin::ALL.into()));
    }
    admin::resources(given).await
}

pub async fn is_admin(headers: &HeaderMap) -> ApiResult<bool> {
    Ok(granted(headers).await?.is_some())
}

/// Requires an admin allowed to use `resource`.
pub async fn authorize(headers: &HeaderMap, resource: &str) -> ApiResult<()> {
    let granted = granted(headers).await?.ok_or_else(|| ApiError::unauthorized(DENIED))?;
    if granted.split(',').map(str::trim).any(|r| r == resource || r == admin::ALL) {
        Ok(())
    } else {
        Err(ApiError(StatusCode::FORBIDDEN, DENIED.into()))
    }
}
