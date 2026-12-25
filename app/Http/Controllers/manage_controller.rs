//! `/api/v1/admin`: reviews, pages, blocks and rewrites as the admin app
//! edits them: by id, for any store view, with drafts and the text as typed.
use larust_http::axum::extract::{Path, Query};
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use crate::controllers::content_controller::{self as content, is_identifier, Rewrite, BLOCKS, REWRITES};
use crate::middleware::admin::authorize;
use crate::services::{ApiError, ApiResult};

const REVIEWS: &str = "Magento_Review::reviews_all";

fn one() -> i64 {
    1
}

fn twenty() -> i64 {
    20
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct List {
    #[serde(default)]
    q: String,
    #[serde(default)]
    status: String,
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "twenty")]
    size: i64,
}

impl List {
    fn size(&self) -> i64 {
        self.size.clamp(1, 100)
    }

    fn offset(&self) -> i64 {
        (self.page.clamp(1, 1_000_000) - 1) * self.size()
    }
}

/// The store views something can be for; 0 is all of them. Not everybody who
/// writes pages may see the websites screen.
async fn stores() -> ApiResult<Vec<Value>> {
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT s.id, s.name, w.name FROM stores s JOIN websites w ON w.id = s.website_id WHERE s.id > 0 \
         ORDER BY w.sort_order, w.id, s.sort_order, s.id",
    )
    .fetch_all(pool()?)
    .await?;
    Ok(rows.into_iter().map(|(id, name, website)| json!({ "id": id, "name": name, "website": website })).collect())
}

async fn check_store(id: i64) -> ApiResult<()> {
    let found: Option<(i64,)> = sqlx::query_as("SELECT id FROM stores WHERE id = $1").bind(id).fetch_optional(pool()?).await?;
    found.map(|_| ()).ok_or_else(|| ApiError::bad_request("No such store view."))
}

fn changed(rows: u64, missing: &str) -> ApiResult<Json<bool>> {
    if rows == 0 { Err(ApiError::not_found(missing)) } else { Ok(Json(true)) }
}

// --- reviews ---

/// GET /admin/reviews?q=&status= - the newest first.
pub async fn reviews(headers: HeaderMap, Query(l): Query<List>) -> ApiResult<Json<Value>> {
    authorize(&headers, REVIEWS).await?;
    const FROM: &str = "FROM reviews r JOIN products p ON p.id = r.product_id WHERE ($1 = '' OR r.status = $1) \
        AND ($2 = '' OR strpos(lower(r.title || ' ' || r.detail || ' ' || r.nickname || ' ' || p.name || ' ' || p.sku), lower($2)) > 0)";
    type Row = (i64, i64, String, String, String, String, String, i64, String);
    // Only the constant FROM is interpolated; every value is bound.
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT r.id, p.id, p.sku, p.name, r.nickname, r.title, r.detail, r.rating, r.status {FROM} ORDER BY r.id DESC LIMIT $3 OFFSET $4"
    )))
    .bind(&l.status)
    .bind(l.q.trim())
    .bind(l.size())
    .bind(l.offset())
    .fetch_all(pool()?)
    .await?;
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) {FROM}")))
        .bind(&l.status)
        .bind(l.q.trim())
        .fetch_one(pool()?)
        .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| json!({
            "id": r.0, "product_id": r.1, "sku": r.2, "product": r.3, "nickname": r.4, "title": r.5, "detail": r.6,
            "rating": r.7, "status": r.8,
        }))
        .collect();
    Ok(Json(json!({ "items": items, "total": total })))
}

#[derive(Deserialize)]
pub struct Judge {
    status: String,
}

/// PUT /admin/reviews/{id} - shoppers see approved ones only.
pub async fn judge_review(headers: HeaderMap, Path(id): Path<i64>, Json(j): Json<Judge>) -> ApiResult<Json<bool>> {
    authorize(&headers, REVIEWS).await?;
    if !["pending", "approved", "rejected"].contains(&j.status.as_str()) {
        return Err(ApiError::bad_request("status must be pending, approved or rejected."));
    }
    let done = sqlx::query("UPDATE reviews SET status = $1 WHERE id = $2").bind(&j.status).bind(id).execute(pool()?).await?;
    changed(done.rows_affected(), "The review doesn't exist.")
}

/// Its customer can then write another one.
pub async fn delete_review(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, REVIEWS).await?;
    let done = sqlx::query("DELETE FROM reviews WHERE id = $1").bind(id).execute(pool()?).await?;
    changed(done.rows_affected(), "The review doesn't exist.")
}

// --- pages and blocks ---

/// The table of `pages` or `blocks`, for those who may change it.
async fn table(headers: &HeaderMap, kind: &str) -> ApiResult<&'static str> {
    let (table, resource) = match kind {
        "pages" => ("cms_pages", "Magento_Cms::page"),
        "blocks" => ("cms_blocks", BLOCKS),
        _ => return Err(ApiError::not_found("Page not found.")),
    };
    authorize(headers, resource).await?;
    Ok(table)
}

/// GET /admin/cms/{pages|blocks}
pub async fn texts(headers: HeaderMap, Path(kind): Path<String>, Query(l): Query<List>) -> ApiResult<Json<Value>> {
    let table = table(&headers, &kind).await?;
    const WHERE: &str = "WHERE $1 = '' OR strpos(lower(identifier || ' ' || title || ' ' || content), lower($1)) > 0";
    let rows: Vec<(i64, String, i64, String, String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, identifier, store_id, title, content, is_active FROM {table} {WHERE} ORDER BY identifier, store_id LIMIT $2 OFFSET $3"
    )))
    .bind(l.q.trim())
    .bind(l.size())
    .bind(l.offset())
    .fetch_all(pool()?)
    .await?;
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table} {WHERE}")))
        .bind(l.q.trim())
        .fetch_one(pool()?)
        .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, identifier, store, title, content, active)| json!({
            "id": id, "identifier": identifier, "store_id": store, "title": title, "content": content, "is_active": active == 1,
        }))
        .collect();
    Ok(Json(json!({ "items": items, "total": total, "stores": stores().await? })))
}

#[derive(Deserialize)]
pub struct Text {
    identifier: String,
    title: String,
    content: String,
    is_active: bool,
    #[serde(default)]
    store_id: i64,
}

impl Text {
    async fn check(&self) -> ApiResult<()> {
        if !is_identifier(&self.identifier) || self.title.trim().is_empty() || self.title.len() > 255 {
            return Err(ApiError::bad_request("A title and an identifier of letters, digits, - or _ are required."));
        }
        check_store(self.store_id).await
    }
}

/// POST /admin/cms/{pages|blocks} - returns the id.
pub async fn create_text(headers: HeaderMap, Path(kind): Path<String>, Json(t): Json<Text>) -> ApiResult<Json<i64>> {
    let table = table(&headers, &kind).await?;
    t.check().await?;
    let (id,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {table} (identifier, title, content, is_active, store_id) VALUES ($1, $2, $3, $4, $5) RETURNING id"
    )))
    .bind(&t.identifier)
    .bind(t.title.trim())
    .bind(&t.content)
    .bind(i64::from(t.is_active))
    .bind(t.store_id)
    .fetch_one(pool()?)
    .await?;
    Ok(Json(id))
}

pub async fn update_text(headers: HeaderMap, Path((kind, id)): Path<(String, i64)>, Json(t): Json<Text>) -> ApiResult<Json<bool>> {
    let table = table(&headers, &kind).await?;
    t.check().await?;
    let done = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {table} SET identifier = $1, title = $2, content = $3, is_active = $4, store_id = $5 WHERE id = $6"
    )))
    .bind(&t.identifier)
    .bind(t.title.trim())
    .bind(&t.content)
    .bind(i64::from(t.is_active))
    .bind(t.store_id)
    .bind(id)
    .execute(pool()?)
    .await?;
    changed(done.rows_affected(), "It doesn't exist any more.")
}

pub async fn delete_text(headers: HeaderMap, Path((kind, id)): Path<(String, i64)>) -> ApiResult<Json<bool>> {
    let table = table(&headers, &kind).await?;
    let done = sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {table} WHERE id = $1"))).bind(id).execute(pool()?).await?;
    changed(done.rows_affected(), "It doesn't exist any more.")
}

// --- URL rewrites ---

/// GET /admin/rewrites?q=
pub async fn list_rewrites(headers: HeaderMap, Query(l): Query<List>) -> ApiResult<Json<Value>> {
    authorize(&headers, REWRITES).await?;
    const WHERE: &str = "WHERE $1 = '' OR strpos(lower(request_path || ' ' || target_path), lower($1)) > 0";
    let rows: Vec<(i64, i64, String, String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, store_id, request_path, target_path, redirect_type FROM url_rewrites {WHERE} ORDER BY id DESC LIMIT $2 OFFSET $3"
    )))
    .bind(l.q.trim())
    .bind(l.size())
    .bind(l.offset())
    .fetch_all(pool()?)
    .await?;
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM url_rewrites {WHERE}")))
        .bind(l.q.trim())
        .fetch_one(pool()?)
        .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, store, from, to, kind)| json!({ "id": id, "store_id": store, "request_path": from, "target_path": to, "redirect_type": kind }))
        .collect();
    Ok(Json(json!({ "items": items, "total": total, "stores": stores().await? })))
}

/// POST /admin/rewrites - returns the id.
pub async fn create_rewrite(headers: HeaderMap, Json(r): Json<Rewrite>) -> ApiResult<Json<i64>> {
    authorize(&headers, REWRITES).await?;
    check_store(r.store_id).await?;
    content::check_rewrite(&r, r.store_id, 0).await?;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO url_rewrites (store_id, request_path, target_path, redirect_type) VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(r.store_id)
    .bind(&r.request_path)
    .bind(&r.target_path)
    .bind(r.redirect_type)
    .fetch_one(pool()?)
    .await?;
    Ok(Json(id))
}

pub async fn update_rewrite(headers: HeaderMap, Path(id): Path<i64>, Json(r): Json<Rewrite>) -> ApiResult<Json<bool>> {
    authorize(&headers, REWRITES).await?;
    check_store(r.store_id).await?;
    content::check_rewrite(&r, r.store_id, id).await?;
    let done = sqlx::query("UPDATE url_rewrites SET store_id = $1, request_path = $2, target_path = $3, redirect_type = $4 WHERE id = $5")
        .bind(r.store_id)
        .bind(&r.request_path)
        .bind(&r.target_path)
        .bind(r.redirect_type)
        .bind(id)
        .execute(pool()?)
        .await?;
    changed(done.rows_affected(), "The URL rewrite doesn't exist.")
}
