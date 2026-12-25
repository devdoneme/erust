//! Magento_Cms blocks, Magento_Variable, Magento_UrlRewrite, Magento_Contact
//! and Magento_CheckoutAgreements. Block content is plain text, like pages.
use larust_http::axum::extract::Path;
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use crate::middleware::admin::authorize;
use crate::services::{content, rewrites, store, ApiError, ApiResult};

pub(crate) const BLOCKS: &str = "Magento_Cms::block";
const VARIABLES: &str = "Magento_Variable::variable";
pub(crate) const REWRITES: &str = "Magento_UrlRewrite::urlrewrite";
pub(crate) const AGREEMENTS: &str = "Magento_CheckoutAgreements::checkoutagreement";

pub(crate) fn is_identifier(value: &str) -> bool {
    !value.is_empty() && value.len() <= 100 && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

/// Where a save goes: the store view named in the URL, else all of them.
async fn scope() -> ApiResult<i64> {
    Ok(store::current().await?.write_scope().unwrap_or(0))
}

/// Runs a `DELETE ... WHERE id = ?`.
async fn delete(query: &'static str, id: i64, missing: &str) -> ApiResult<Json<bool>> {
    let done = sqlx::query(query).bind(id).execute(pool()?).await?;
    if done.rows_affected() == 0 { Err(ApiError::not_found(missing)) } else { Ok(Json(true)) }
}

#[derive(Deserialize)]
pub struct SaveBlock {
    block: Block,
}

#[derive(Deserialize)]
struct Block {
    identifier: String,
    title: String,
    content: String,
    active: Option<bool>,
}

/// POST /V1/cmsBlock - creates or replaces the block with this identifier.
pub async fn save_block(headers: HeaderMap, Json(body): Json<SaveBlock>) -> ApiResult<Json<Value>> {
    authorize(&headers, BLOCKS).await?;
    let b = body.block;
    if !is_identifier(&b.identifier) || b.title.trim().is_empty() {
        return Err(ApiError::bad_request("A title and an identifier of letters, digits, - or _ are required."));
    }
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO cms_blocks (identifier, title, content, is_active, store_id) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (identifier, store_id) DO UPDATE SET title = excluded.title, content = excluded.content, \
         is_active = excluded.is_active RETURNING id",
    )
    .bind(&b.identifier)
    .bind(b.title.trim())
    .bind(&b.content)
    .bind(i64::from(b.active.unwrap_or(true)))
    .bind(scope().await?)
    .fetch_one(pool()?)
    .await?;
    Ok(Json(json!({ "id": id, "identifier": b.identifier, "title": b.title.trim(), "content": b.content })))
}

/// GET /V1/cmsBlock/{identifier} - active blocks, with variables filled in.
pub async fn block(Path(identifier): Path<String>) -> ApiResult<Json<Value>> {
    let (id, title, text): (i64, String, String) = sqlx::query_as(
        "SELECT id, title, content FROM cms_blocks WHERE identifier = $1 AND is_active = 1 \
         AND store_id IN (0, $2) ORDER BY store_id DESC LIMIT 1",
    )
    .bind(&identifier)
    .bind(store::current().await?.id)
    .fetch_optional(pool()?)
    .await?
    .ok_or_else(|| ApiError::not_found("The CMS block doesn't exist."))?;
    Ok(Json(json!({ "id": id, "identifier": identifier, "title": title, "content": content::render(&text).await? })))
}

pub async fn delete_block(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, BLOCKS).await?;
    delete("DELETE FROM cms_blocks WHERE id = $1", id, "The CMS block doesn't exist.").await
}

#[derive(Deserialize)]
pub struct SaveVariable {
    variable: Variable,
}

#[derive(Deserialize)]
struct Variable {
    code: String,
    name: String,
    value: String,
}

/// POST /V1/variables
pub async fn save_variable(headers: HeaderMap, Json(body): Json<SaveVariable>) -> ApiResult<Json<bool>> {
    authorize(&headers, VARIABLES).await?;
    let v = body.variable;
    if !is_identifier(&v.code) || v.name.trim().is_empty() {
        return Err(ApiError::bad_request("A name and a code of letters, digits, - or _ are required."));
    }
    sqlx::query(
        "INSERT INTO variables (code, store_id, name, value) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (code, store_id) DO UPDATE SET name = excluded.name, value = excluded.value",
    )
    .bind(&v.code)
    .bind(scope().await?)
    .bind(v.name.trim())
    .bind(&v.value)
    .execute(pool()?)
    .await?;
    Ok(Json(true))
}

/// DELETE /V1/variables/{code}/{store_id}
pub async fn delete_variable(headers: HeaderMap, Path((code, store)): Path<(String, i64)>) -> ApiResult<Json<bool>> {
    authorize(&headers, VARIABLES).await?;
    let done = sqlx::query("DELETE FROM variables WHERE code = $1 AND store_id = $2").bind(code).bind(store).execute(pool()?).await?;
    if done.rows_affected() == 0 { Err(ApiError::not_found("There is no such variable.")) } else { Ok(Json(true)) }
}

/// GET /V1/variables - admin only: a value may not be meant for shoppers.
pub async fn variables(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, VARIABLES).await?;
    let rows: Vec<(String, i64, String, String)> =
        sqlx::query_as("SELECT code, store_id, name, value FROM variables ORDER BY code, store_id")
            .fetch_all(pool()?)
            .await?;
    Ok(Json(rows.into_iter().map(|(code, store, name, value)| {
        json!({ "code": code, "store_id": store, "name": name, "value": value })
    }).collect()))
}

#[derive(Deserialize)]
pub struct SaveRewrite {
    #[serde(rename = "urlRewrite")]
    rewrite: Rewrite,
}

#[derive(Deserialize)]
pub struct Rewrite {
    pub request_path: String,
    pub target_path: String,
    #[serde(default)]
    pub redirect_type: i64,
    /// For the admin app; `/V1` has the store view in its address.
    #[serde(default)]
    pub store_id: i64,
}

/// `id` is the rewrite this one replaces, or 0.
pub(crate) async fn check_rewrite(r: &Rewrite, scope: i64, id: i64) -> ApiResult<()> {
    if !rewrites::valid_path(&r.request_path) || r.request_path.contains('?') || !rewrites::valid_path(&r.target_path) {
        return Err(ApiError::bad_request("Paths must be local, without a leading slash."));
    }
    if ![0, 301, 302].contains(&r.redirect_type) {
        return Err(ApiError::bad_request("redirect_type must be 0, 301 or 302."));
    }
    // Following rewrites from the target must not come back to the request path.
    let mut next = r.target_path.clone();
    for _ in 0..10 {
        if next == r.request_path {
            return Err(ApiError::bad_request("The rewrite would redirect to itself."));
        }
        let found: Option<(String,)> = sqlx::query_as(
            "SELECT target_path FROM url_rewrites WHERE request_path = $1 AND store_id IN (0, $2) AND id <> $3 \
             ORDER BY store_id DESC LIMIT 1",
        )
        .bind(&next)
        .bind(scope)
        .bind(id)
        .fetch_optional(pool()?)
        .await?;
        match found {
            Some((target,)) => next = target,
            None => break,
        }
    }
    Ok(())
}

/// POST /V1/urlRewrites - returns the id.
pub async fn save_rewrite(headers: HeaderMap, Json(body): Json<SaveRewrite>) -> ApiResult<Json<i64>> {
    authorize(&headers, REWRITES).await?;
    let r = body.rewrite;
    let scope = scope().await?;
    check_rewrite(&r, scope, 0).await?;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO url_rewrites (store_id, request_path, target_path, redirect_type) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (request_path, store_id) DO UPDATE SET target_path = excluded.target_path, \
         redirect_type = excluded.redirect_type RETURNING id",
    )
    .bind(scope)
    .bind(&r.request_path)
    .bind(&r.target_path)
    .bind(r.redirect_type)
    .fetch_one(pool()?)
    .await?;
    Ok(Json(id))
}

pub async fn list_rewrites(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, REWRITES).await?;
    let rows: Vec<(i64, i64, String, String, i64)> = sqlx::query_as(
        "SELECT id, store_id, request_path, target_path, redirect_type FROM url_rewrites ORDER BY id LIMIT 1000",
    )
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(id, store, from, to, kind)| {
        json!({ "id": id, "store_id": store, "request_path": from, "target_path": to, "redirect_type": kind })
    }).collect()))
}

pub async fn delete_rewrite(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, REWRITES).await?;
    delete("DELETE FROM url_rewrites WHERE id = $1", id, "The URL rewrite doesn't exist.").await
}

#[derive(Deserialize)]
pub struct Contact {
    name: String,
    email: String,
    #[serde(default)]
    telephone: String,
    comment: String,
}

/// POST /V1/contact - kept for the shop's staff to read.
pub async fn contact(Json(c): Json<Contact>) -> ApiResult<Json<bool>> {
    let long = c.name.len() > 200 || c.email.len() > 254 || c.telephone.len() > 50 || c.comment.len() > 5000;
    if long || c.name.trim().is_empty() || !c.email.contains('@') || c.comment.trim().is_empty() {
        return Err(ApiError::bad_request("A name, a valid email address and a comment are required."));
    }
    sqlx::query("INSERT INTO contact_messages (store_id, name, email, telephone, comment) VALUES ($1, $2, $3, $4, $5)")
        .bind(store::current().await?.id)
        .bind(c.name.trim())
        .bind(c.email.trim())
        .bind(c.telephone.trim())
        .bind(c.comment.trim())
        .execute(pool()?)
        .await?;
    Ok(Json(true))
}

pub async fn contact_messages(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Contact::contact").await?;
    let rows: Vec<(i64, i64, String, String, String, String, i64)> = sqlx::query_as(
        "SELECT id, store_id, name, email, telephone, comment, created_at FROM contact_messages \
         ORDER BY id DESC LIMIT 200",
    )
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(id, store, name, email, telephone, comment, at)| json!({
        "id": id, "store_id": store, "name": name, "email": email, "telephone": telephone,
        "comment": comment, "created_at": at,
    })).collect()))
}

#[derive(Deserialize)]
pub struct SaveAgreement {
    agreement: Agreement,
}

#[derive(Deserialize)]
struct Agreement {
    name: String,
    content: String,
    checkbox_text: String,
    mode: Option<String>,
}

/// POST /V1/agreements - returns the id.
pub async fn save_agreement(headers: HeaderMap, Json(body): Json<SaveAgreement>) -> ApiResult<Json<i64>> {
    authorize(&headers, AGREEMENTS).await?;
    let a = body.agreement;
    let mode = a.mode.as_deref().unwrap_or("manual");
    if [&a.name, &a.content, &a.checkbox_text].iter().any(|v| v.trim().is_empty()) || !["auto", "manual"].contains(&mode) {
        return Err(ApiError::bad_request("Name, content and checkbox_text are required; mode is auto or manual."));
    }
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO checkout_agreements (store_id, name, content, checkbox_text, mode) \
         VALUES ($1, $2, $3, $4, $5) RETURNING agreement_id",
    )
    .bind(scope().await?)
    .bind(a.name.trim())
    .bind(&a.content)
    .bind(a.checkbox_text.trim())
    .bind(mode)
    .fetch_one(pool()?)
    .await?;
    Ok(Json(id))
}

pub async fn delete_agreement(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, AGREEMENTS).await?;
    delete("DELETE FROM checkout_agreements WHERE agreement_id = $1", id, "The agreement doesn't exist.").await
}

/// GET /V1/carts/licence - what a shopper has to accept in this store view.
pub async fn agreements() -> ApiResult<Json<Value>> {
    let store = store::current().await?;
    if store.config("checkout/options/enable_agreements") != Some("1") {
        return Ok(Json(json!([])));
    }
    let rows: Vec<(i64, String, String, String, String)> = sqlx::query_as(
        "SELECT agreement_id, name, content, checkbox_text, mode FROM checkout_agreements \
         WHERE is_active = 1 AND store_id IN (0, $1) ORDER BY agreement_id",
    )
    .bind(store.id)
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(id, name, text, checkbox, mode)| json!({
        "agreement_id": id, "name": name, "content": text, "checkbox_text": checkbox, "mode": mode,
    })).collect()))
}

/// Refuses an order that leaves out a manual agreement.
pub(crate) async fn check_agreements(accepted: &[i64]) -> ApiResult<()> {
    let Json(wanted) = agreements().await?;
    let missing = wanted.as_array().into_iter().flatten().any(|a| {
        a["mode"] == "manual" && !a["agreement_id"].as_i64().is_some_and(|id| accepted.contains(&id))
    });
    if missing {
        return Err(ApiError::bad_request(
            "Accept every agreement listed at /V1/carts/licence before ordering.",
        ));
    }
    Ok(())
}
