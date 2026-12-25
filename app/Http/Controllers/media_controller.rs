//! Pictures of products: Magento's `/V1/products/{sku}/media`, simpler routes
//! for the admin app, and the files themselves.
use base64::Engine;
use larust_http::axum::body::{to_bytes, Body};
use larust_http::axum::extract::{Path, Query, Request};
use larust_http::axum::http::{header, HeaderMap, HeaderValue};
use larust_http::axum::response::Response;
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use serde::Deserialize;
use tower::ServiceExt;

use crate::middleware::admin::authorize;
use crate::services::{media, ApiError, ApiResult};

const PRODUCTS: &str = "Magento_Catalog::products";
const IMPORT: &str = "Magento_ImportExport::import";

fn bad(why: &str) -> ApiError {
    ApiError::bad_request(match why {
        "a picture can have at most 10 MB" => "A picture can have at most 10 MB.",
        _ => "Pictures must be JPEG, PNG, WebP or GIF.",
    })
}

/// GET /media/catalog/product/{file}
pub async fn file(Path(name): Path<String>, request: Request) -> ApiResult<Response> {
    if !media::is_kept_name(&name) {
        return Err(ApiError::not_found("Page not found."));
    }
    let Ok(file) = tower_http::services::ServeFile::new(media::directory().join(&name)).oneshot(request).await;
    let mut response = file.map(Body::new);
    if response.status().is_success() {
        // Another picture has another name.
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
        response.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    }
    Ok(response)
}

async fn save(product: i64, given: &str, bytes: &[u8], label: &str, first: bool) -> ApiResult<i64> {
    let name = media::name(&media::plain(given).await?, bytes).map_err(bad)?;
    if label.len() > 255 {
        return Err(ApiError::bad_request("The label is too long."));
    }
    media::write(media::directory(), &name, bytes).await?;
    let mut tx = pool()?.begin().await?;
    let id = media::add(&mut tx, product, &name, label, first).await?;
    tx.commit().await?;
    Ok(id)
}

async fn delete(id: i64) -> ApiResult<Json<bool>> {
    let gone: Option<(String,)> =
        sqlx::query_as("DELETE FROM product_images WHERE id = $1 RETURNING file").bind(id).fetch_optional(pool()?).await?;
    let (file,) = gone.ok_or_else(|| ApiError::not_found("The picture doesn't exist."))?;
    media::forget(&file).await?;
    Ok(Json(true))
}

// --- as in Magento ---

async fn by_sku(sku: &str) -> ApiResult<i64> {
    sqlx::query_as::<_, (i64,)>("SELECT id FROM products WHERE sku = $1")
        .bind(sku)
        .fetch_optional(pool()?)
        .await?
        .map(|(id,)| id)
        .ok_or_else(|| ApiError::not_found("The product that was requested doesn't exist."))
}

/// Every picture of a product as Magento lists them. Its three roles belong
/// to the first one.
pub(crate) async fn entries(product: i64) -> ApiResult<Vec<Value>> {
    let rows: Vec<(i64, String, String, i64)> =
        sqlx::query_as("SELECT id, file, label, position FROM product_images WHERE product_id = $1 ORDER BY position, id")
            .bind(product)
            .fetch_all(pool()?)
            .await?;
    Ok(rows.into_iter().enumerate().map(|(n, (id, file, label, position))| json!({
        "id": id, "media_type": "image", "label": label, "position": position, "disabled": false,
        "types": if n == 0 { json!(["image", "small_image", "thumbnail"]) } else { json!([]) },
        "file": file, "url": media::url(&file),
    })).collect())
}

pub async fn list(headers: HeaderMap, Path(sku): Path<String>) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, PRODUCTS).await?;
    Ok(Json(entries(by_sku(&sku).await?).await?))
}

#[derive(Deserialize)]
struct SaveEntry {
    entry: Entry,
}

#[derive(Deserialize)]
struct Entry {
    label: Option<String>,
    position: Option<i64>,
    #[serde(default)]
    types: Vec<String>,
    content: Option<Content>,
}

#[derive(Deserialize)]
struct Content {
    base64_encoded_data: String,
    #[serde(default)]
    name: String,
}

/// The body, which is too long for the usual limit.
async fn entry(request: Request) -> ApiResult<Entry> {
    let bytes = to_bytes(request.into_body(), media::LARGEST / 3 * 4 + 10_000).await.map_err(|_| bad("a picture can have at most 10 MB"))?;
    let body: SaveEntry = serde_json::from_slice(&bytes).map_err(|_| ApiError::bad_request("An entry is required."))?;
    Ok(body.entry)
}

pub async fn create(headers: HeaderMap, Path(sku): Path<String>, request: Request) -> ApiResult<Json<i64>> {
    authorize(&headers, PRODUCTS).await?;
    let product = by_sku(&sku).await?;
    let e = entry(request).await?;
    let content = e.content.ok_or_else(|| ApiError::bad_request("The content of the picture is required."))?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(content.base64_encoded_data.trim())
        .map_err(|_| ApiError::bad_request("The content of the picture is not valid base64."))?;
    let first = e.types.iter().any(|t| t == "image");
    let id = save(product, &content.name, &bytes, e.label.as_deref().unwrap_or_default(), first).await?;
    if let Some(position) = e.position.filter(|_| !first) {
        sqlx::query("UPDATE product_images SET position = $1 WHERE id = $2").bind(position).bind(id).execute(pool()?).await?;
    }
    Ok(Json(id))
}

pub async fn update(headers: HeaderMap, Path((sku, id)): Path<(String, i64)>, request: Request) -> ApiResult<Json<bool>> {
    authorize(&headers, PRODUCTS).await?;
    let product = by_sku(&sku).await?;
    let e = entry(request).await?;
    if e.label.as_ref().is_some_and(|l| l.len() > 255) {
        return Err(ApiError::bad_request("The label is too long."));
    }
    let done = sqlx::query(
        "UPDATE product_images SET label = COALESCE($1, label), position = CASE WHEN $2 = 1 THEN \
         (SELECT MIN(o.position) - 1 FROM product_images o WHERE o.product_id = $4) ELSE COALESCE($3, position) END WHERE id = $5 AND product_id = $4",
    )
    .bind(e.label.as_deref().map(str::trim))
    .bind(i64::from(e.types.iter().any(|t| t == "image")))
    .bind(e.position)
    .bind(product)
    .bind(id)
    .execute(pool()?)
    .await?;
    if done.rows_affected() == 0 { Err(ApiError::not_found("The picture doesn't exist.")) } else { Ok(Json(true)) }
}

pub async fn remove(headers: HeaderMap, Path((sku, id)): Path<(String, i64)>) -> ApiResult<Json<bool>> {
    authorize(&headers, PRODUCTS).await?;
    let product = by_sku(&sku).await?;
    let own: Option<(i64,)> = sqlx::query_as("SELECT id FROM product_images WHERE id = $1 AND product_id = $2")
        .bind(id)
        .bind(product)
        .fetch_optional(pool()?)
        .await?;
    own.ok_or_else(|| ApiError::not_found("The picture doesn't exist."))?;
    delete(id).await
}

// --- for the admin app ---

/// A product and its variants.
const FAMILY: &str = "SELECT $1::BIGINT UNION ALL SELECT child_id FROM product_relations WHERE parent_id = $1";

/// GET /products/{id}/images - its own and those of its variants.
pub async fn family(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, PRODUCTS).await?;
    let rows: Vec<(i64, i64, String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, product_id, file, label FROM product_images WHERE product_id IN ({FAMILY}) ORDER BY position, id"
    )))
    .bind(id)
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(id, product, file, label)| {
        json!({ "id": id, "product_id": product, "url": media::url(&file), "label": label })
    }).collect()))
}

#[derive(Deserialize)]
pub struct Upload {
    name: String,
}

/// POST /products/{id}/images?name= - the file as it is. Returns the id.
pub async fn upload(headers: HeaderMap, Path(id): Path<i64>, Query(u): Query<Upload>, request: Request) -> ApiResult<Json<i64>> {
    authorize(&headers, PRODUCTS).await?;
    let found: Option<(i64,)> = sqlx::query_as("SELECT id FROM products WHERE id = $1").bind(id).fetch_optional(pool()?).await?;
    found.ok_or_else(|| ApiError::not_found("The product doesn't exist."))?;
    let bytes = to_bytes(request.into_body(), media::LARGEST).await.map_err(|_| bad("a picture can have at most 10 MB"))?;
    Ok(Json(save(id, &u.name, &bytes, "", false).await?))
}

#[derive(Deserialize)]
pub struct Arrange {
    images: Vec<Arranged>,
}

#[derive(Deserialize)]
struct Arranged {
    id: i64,
    /// The product, or the variant it shows.
    product_id: i64,
    label: String,
}

/// PUT /products/{id}/images - the order, labels and variants of all of them.
pub async fn arrange(headers: HeaderMap, Path(id): Path<i64>, Json(body): Json<Arrange>) -> ApiResult<Json<bool>> {
    authorize(&headers, PRODUCTS).await?;
    let mut tx = pool()?.begin().await?;
    for (position, i) in body.images.iter().enumerate() {
        if i.label.len() > 255 {
            return Err(ApiError::bad_request("The label is too long."));
        }
        let done = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE product_images SET position = $2, label = $3, product_id = $4 WHERE id = $5 AND product_id IN ({FAMILY}) AND $4 IN ({FAMILY}) \
             AND NOT EXISTS (SELECT 1 FROM product_images o WHERE o.product_id = $4 AND o.file = product_images.file AND o.id <> $5)"
        )))
        .bind(id)
        .bind(position as i64)
        .bind(i.label.trim())
        .bind(i.product_id)
        .bind(i.id)
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            return Err(ApiError::bad_request("A picture is not there any more, or the variant has the same one already."));
        }
    }
    tx.commit().await?;
    Ok(Json(true))
}

pub async fn drop_image(headers: HeaderMap, Path((id, image)): Path<(i64, i64)>) -> ApiResult<Json<bool>> {
    authorize(&headers, PRODUCTS).await?;
    let own: Option<(i64,)> = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT id FROM product_images WHERE id = $2 AND product_id IN ({FAMILY})")))
        .bind(id)
        .bind(image)
        .fetch_optional(pool()?)
        .await?;
    own.ok_or_else(|| ApiError::not_found("The picture doesn't exist."))?;
    delete(image).await
}

// --- for CSV files ---

/// GET /admin/system/import-images - the names a CSV file can use.
pub async fn waiting(headers: HeaderMap) -> ApiResult<Json<Vec<String>>> {
    authorize(&headers, IMPORT).await?;
    let mut names = Vec::new();
    if let Ok(mut folder) = tokio::fs::read_dir(media::waiting()).await {
        while let Some(entry) = folder.next_entry().await.map_err(media::failed)? {
            names.extend(entry.file_name().into_string().ok().filter(|n| media::is_plain_name(n)));
        }
    }
    names.sort();
    Ok(Json(names))
}

pub async fn add_waiting(headers: HeaderMap, Path(name): Path<String>, request: Request) -> ApiResult<Json<bool>> {
    authorize(&headers, IMPORT).await?;
    if !media::is_plain_name(&name) {
        return Err(ApiError::bad_request("The name of a picture has at most 150 characters and no / or comma."));
    }
    let bytes = to_bytes(request.into_body(), media::LARGEST).await.map_err(|_| bad("a picture can have at most 10 MB"))?;
    media::name(&name, &bytes).map_err(bad)?;
    media::write(media::waiting(), &name, &bytes).await?;
    Ok(Json(true))
}

/// DELETE /admin/system/import-images - all of them. Products keep theirs.
pub async fn clear_waiting(headers: HeaderMap) -> ApiResult<Json<bool>> {
    let Json(names) = waiting(headers).await?;
    for name in names {
        tokio::fs::remove_file(media::waiting().join(name)).await.map_err(media::failed)?;
    }
    Ok(Json(true))
}
