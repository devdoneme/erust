use larust_http::axum::http::{header, HeaderMap, StatusCode};

use crate::services::admin::{self, Account};
use crate::services::oauth::{self, Integration};
use crate::services::{acl, audit, ApiError, ApiResult};

const DENIED: &str = "The consumer isn't authorized to access this resource.";

/// Who may use the admin's side of the API.
pub enum Caller {
    /// The static `ADMIN_TOKEN`, which may do everything.
    Server,
    Account(Account),
    Integration(Integration),
}

impl Caller {
    pub fn name(&self) -> String {
        match self {
            Caller::Server => "api".into(),
            Caller::Account(a) => a.username.clone(),
            Caller::Integration(i) => format!("integration: {}", i.name),
        }
    }

    pub fn resources(&self) -> &str {
        match self {
            Caller::Server => admin::ALL,
            Caller::Account(a) => &a.resources,
            Caller::Integration(i) => &i.resources,
        }
    }
}

pub fn bearer(headers: &HeaderMap) -> &str {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default()
}

pub async fn caller(headers: &HeaderMap) -> ApiResult<Option<Caller>> {
    let given = bearer(headers);
    if given.is_empty() {
        return Ok(None);
    }
    // Compare every byte so timing does not reveal a matching prefix.
    let expected = larust_support::config_env::env("ADMIN_TOKEN");
    if given.len() == expected.len()
        && given.bytes().zip(expected.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
    {
        return Ok(Some(Caller::Server));
    }
    if let Some(account) = admin::account(given).await? {
        return Ok(Some(Caller::Account(account)));
    }
    Ok(oauth::integration(given).await?.map(Caller::Integration))
}

/// A name for the records: an admin's, an integration's, or `api` for `ADMIN_TOKEN`.
pub async fn username(headers: &HeaderMap) -> ApiResult<String> {
    Ok(caller(headers).await?.map_or_else(|| "api".into(), |c| c.name()))
}

pub async fn is_admin(headers: &HeaderMap) -> ApiResult<bool> {
    Ok(caller(headers).await?.is_some())
}

/// Requires someone allowed to use `resource`.
pub async fn authorize(headers: &HeaderMap, resource: &str) -> ApiResult<()> {
    allowed(headers, &[resource]).await.map(drop)
}

/// Requires someone allowed to use any of `resources`, and says who it is.
pub async fn allowed(headers: &HeaderMap, resources: &[&str]) -> ApiResult<Caller> {
    let caller = caller(headers).await?.ok_or_else(|| ApiError::unauthorized(DENIED))?;
    let granted = resources.iter().find(|r| acl::covers(caller.resources(), r));
    audit::note(&caller.name(), granted.or(resources.first()).copied().unwrap_or_default());
    if granted.is_some() {
        Ok(caller)
    } else {
        Err(ApiError(StatusCode::FORBIDDEN, DENIED.into()))
    }
}
