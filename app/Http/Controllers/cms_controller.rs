//! Magento_Cms: content pages. Content is plain text and is escaped on output
//! (Magento stores HTML).
use larust_http::axum::extract::Path;
use larust_http::axum::http::HeaderMap;
use larust_http::axum::response::{IntoResponse, Response};
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use larust_support::view;
use serde::Deserialize;

use crate::middleware::admin::authorize;
use crate::services::{store, ApiError, ApiResult};

#[derive(Deserialize)]
pub struct Save {
    page: Page,
}

#[derive(Deserialize)]
struct Page {
    identifier: String,
    title: String,
    content: String,
    active: Option<bool>,
}

/// POST /V1/cmsPage - creates or replaces the page with this identifier, for
/// one store view when the URL names it, else for all of them.
pub async fn save(headers: HeaderMap, Json(body): Json<Save>) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Cms::page").await?;
    let page = body.page;
    let valid = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if page.identifier.is_empty() || !page.identifier.chars().all(valid) || page.title.trim().is_empty() {
        return Err(ApiError::bad_request("A title and an identifier of letters, digits, - or _ are required."));
    }
    sqlx::query(
        "INSERT INTO cms_pages (identifier, title, content, is_active, store_id) VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT (identifier, store_id) DO UPDATE SET title = excluded.title, \
         content = excluded.content, is_active = excluded.is_active",
    )
    .bind(&page.identifier)
    .bind(page.title.trim())
    .bind(&page.content)
    .bind(i64::from(page.active.unwrap_or(true)))
    .bind(store::current().await?.write_scope().unwrap_or(0))
    .execute(pool()?)
    .await?;
    Ok(Json(true))
}

async fn find(identifier: &str) -> ApiResult<(String, String)> {
    sqlx::query_as("SELECT title, content FROM cms_pages WHERE identifier = ? AND is_active = 1 \
         AND store_id IN (0, ?) ORDER BY store_id DESC LIMIT 1")
        .bind(identifier)
        .bind(store::current().await?.id)
        .fetch_optional(pool()?)
        .await?
        .ok_or_else(|| ApiError::not_found("The CMS page doesn't exist."))
}

pub async fn show(Path(identifier): Path<String>) -> ApiResult<Json<Value>> {
    let (title, content) = find(&identifier).await?;
    Ok(Json(json!({ "identifier": identifier, "title": title, "content": content })))
}

pub async fn page(Path(identifier): Path<String>) -> ApiResult<Response> {
    let (title, content) = find(&identifier).await?;
    Ok(view!("shop.page", { title, content }).into_response())
}
