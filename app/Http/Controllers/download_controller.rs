//! Magento_Downloadable: a product's files, and downloading a bought one.
use larust_http::axum::body::{to_bytes, Body};
use larust_http::axum::extract::{Path, Request};
use larust_http::axum::http::{header, HeaderMap, HeaderValue, Method, Uri};
use larust_http::axum::response::{IntoResponse, Redirect, Response};
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;
use tower::ServiceExt;

use crate::controllers::configurable_controller::id_of;
use crate::controllers::customer_controller::customer_id;
use crate::middleware::admin::authorize;
use crate::services::{downloads, store, ApiError, ApiResult};

const RESOURCE: &str = "Magento_Catalog::products";
const MAX_FILE: usize = 100 * 1024 * 1024;

/// PUT /V1/downloadable-files/{name} - the raw file. A name cannot be used
/// twice: earlier buyers would get the new file.
pub async fn upload(headers: HeaderMap, Path(name): Path<String>, body: Body) -> ApiResult<Json<bool>> {
    authorize(&headers, RESOURCE).await?;
    if !downloads::valid_name(&name) {
        return Err(ApiError::bad_request("A file name may only have letters, digits, - _ and a dot."));
    }
    let content = to_bytes(body, MAX_FILE).await.map_err(|_| ApiError::bad_request("The file is larger than 100 MB."))?;
    if content.is_empty() {
        return Err(ApiError::bad_request("The file is empty."));
    }
    let failed = |e: std::io::Error| ApiError::from(larust_support::AppError::Internal(Box::new(e)));
    let folder = downloads::directory();
    tokio::fs::create_dir_all(&folder).await.map_err(failed)?;
    // Written under a hidden name first: a broken upload is never sold.
    let (unique,): (String,) = sqlx::query_as("SELECT random_hex(8)").fetch_one(pool()?).await?;
    let partial = folder.join(format!(".{unique}"));
    let mut saved = tokio::fs::write(&partial, &content).await;
    if saved.is_ok() {
        // Unlike a rename, a hard link fails when the name is taken.
        saved = tokio::fs::hard_link(&partial, folder.join(&name)).await;
    }
    let _ = tokio::fs::remove_file(&partial).await;
    match saved {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(ApiError::bad_request("A file with this name already exists."))
        }
        result => result.map(|_| Json(true)).map_err(failed),
    }
}

#[derive(Deserialize)]
pub struct SaveLink {
    link: Link,
}

#[derive(Deserialize)]
struct Link {
    title: String,
    link_file: Option<String>,
    link_url: Option<String>,
    sample_url: Option<String>,
    #[serde(default)]
    number_of_downloads: i64,
    #[serde(default)]
    sort_order: i64,
}

fn is_web_url(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && url.parse::<Uri>().is_ok_and(|u| u.host().is_some_and(|h| !h.is_empty()))
}

/// POST /V1/products/{sku}/downloadable-links - returns the id.
pub async fn save_link(headers: HeaderMap, Path(sku): Path<String>, Json(body): Json<SaveLink>) -> ApiResult<Json<i64>> {
    authorize(&headers, RESOURCE).await?;
    let product = id_of(&sku, "downloadable").await?;
    let l = body.link;
    if l.title.trim().is_empty() || !(0..=1_000_000).contains(&l.number_of_downloads) {
        return Err(ApiError::bad_request("A title is required, and number_of_downloads must be 0 to 1000000."));
    }
    match (&l.link_file, &l.link_url) {
        (Some(file), None) => {
            if !downloads::valid_name(file) || !downloads::directory().join(file).is_file() {
                return Err(ApiError::bad_request("Upload the file to /V1/downloadable-files first."));
            }
        }
        (None, Some(url)) if is_web_url(url) => {}
        _ => return Err(ApiError::bad_request("Either link_file or a valid link_url is required.")),
    }
    if l.sample_url.as_deref().is_some_and(|u| !is_web_url(u)) {
        return Err(ApiError::bad_request("sample_url is not valid."));
    }
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO downloadable_links (product_id, title, file, url, sample_url, max_downloads, sort_order) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    )
    .bind(product)
    .bind(l.title.trim())
    .bind(&l.link_file)
    .bind(&l.link_url)
    .bind(&l.sample_url)
    .bind(l.number_of_downloads)
    .bind(l.sort_order)
    .fetch_one(pool()?)
    .await?;
    Ok(Json(id))
}

/// GET /V1/products/{sku}/downloadable-links - never says where the file is.
pub async fn links(Path(sku): Path<String>) -> ApiResult<Json<Value>> {
    let rows: Vec<(i64, String, Option<String>, i64, i64)> = sqlx::query_as(
        "SELECT l.id, l.title, l.sample_url, l.max_downloads, l.sort_order FROM downloadable_links l \
         JOIN store_products p ON p.id = l.product_id AND p.store_id = $1 AND p.status = 1 \
         WHERE p.sku = $2 ORDER BY l.sort_order, l.id",
    )
    .bind(store::current().await?.id)
    .bind(sku)
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(id, title, sample, max, order)| json!({
        "id": id, "title": title, "sample_url": sample, "number_of_downloads": max, "sort_order": order,
    })).collect()))
}

/// DELETE /V1/products/downloadable-links/{id} - earlier buyers keep theirs.
pub async fn delete_link(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, RESOURCE).await?;
    let done = sqlx::query("DELETE FROM downloadable_links WHERE id = $1").bind(id).execute(pool()?).await?;
    if done.rows_affected() == 0 { Err(ApiError::not_found("The link doesn't exist.")) } else { Ok(Json(true)) }
}

/// GET /V1/customers/me/downloads
pub async fn mine(headers: HeaderMap) -> ApiResult<Json<Vec<Value>>> {
    Ok(Json(downloads::of_customer(customer_id(&headers).await?).await?))
}

/// GET /download/{hash} - whoever has the address may download, as guests have
/// no account to check.
pub async fn download(Path(hash): Path<String>, mut request: Request) -> ApiResult<Response> {
    let found = downloads::find(&hash).await?;
    let path = found.file.as_ref().map(|file| downloads::directory().join(file));
    // Checked first, so a missing file does not use up a download.
    if path.as_ref().is_some_and(|p| !p.is_file()) {
        eprintln!("downloadable file missing: {path:?}");
        return Err(ApiError::not_found("The download is not available."));
    }
    if request.method() == Method::GET {
        downloads::count(&found.hash).await?;
    }
    let (Some(path), Some(file)) = (path, found.file) else {
        return Ok(Redirect::to(&found.url.unwrap_or_default()).into_response());
    };
    // Every request counts, so always answer with the whole file.
    for name in [header::RANGE, header::IF_MODIFIED_SINCE, header::IF_NONE_MATCH] {
        request.headers_mut().remove(name);
    }
    let served = tower_http::services::ServeFile::new(path).oneshot(request).await;
    let mut response = served.unwrap_or_else(|never| match never {}).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if let Ok(value) = format!("attachment; filename=\"{file}\"").parse() {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(response)
}
