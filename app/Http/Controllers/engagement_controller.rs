//! Magento_Review, Magento_Wishlist and Magento_Newsletter. Magento offers
//! these mostly through GraphQL and the storefront, so the REST paths are erust's.
use larust_http::axum::extract::Path;
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use crate::controllers::customer_controller::customer_id;
use crate::middleware::admin::authorize;
use crate::models::Product;
use crate::services::{store, ApiError, ApiResult};

async fn product_id(sku: &str) -> ApiResult<i64> {
    sqlx::query_as::<_, (i64,)>("SELECT id FROM store_products WHERE sku = $1 AND status = 1 AND store_id = $2")
        .bind(sku)
        .bind(store::current().await?.id)
        .fetch_optional(pool()?)
        .await?
        .map(|(id,)| id)
        .ok_or_else(|| ApiError::not_found("The product that was requested doesn't exist."))
}

#[derive(Deserialize)]
pub struct NewReview {
    sku: String,
    nickname: String,
    title: String,
    detail: String,
    rating: i64,
}

/// POST /V1/reviews - one per customer and product, hidden until approved.
pub async fn create_review(headers: HeaderMap, Json(r): Json<NewReview>) -> ApiResult<Json<i64>> {
    let customer = customer_id(&headers).await?;
    let filled = [&r.nickname, &r.title, &r.detail].iter().all(|v| !v.trim().is_empty());
    if !filled || r.detail.len() > 5000 || !(1..=5).contains(&r.rating) {
        return Err(ApiError::bad_request("Nickname, title, detail and a rating of 1 to 5 are required."));
    }
    let product = product_id(&r.sku).await?;
    let created: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO reviews (product_id, customer_id, nickname, title, detail, rating) \
         VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (product_id, customer_id) DO NOTHING RETURNING id",
    )
    .bind(product)
    .bind(customer)
    .bind(r.nickname.trim())
    .bind(r.title.trim())
    .bind(r.detail.trim())
    .bind(r.rating)
    .fetch_optional(pool()?)
    .await?;
    let (id,) = created.ok_or_else(|| ApiError::bad_request("You already reviewed this product."))?;
    Ok(Json(id))
}

/// POST /V1/reviews/{id}/approve
pub async fn approve_review(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Review::reviews_all").await?;
    let done = sqlx::query("UPDATE reviews SET status = 'approved' WHERE id = $1")
        .bind(id)
        .execute(pool()?)
        .await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::not_found("The review doesn't exist."));
    }
    Ok(Json(true))
}

/// GET /V1/products/{sku}/reviews - approved only.
pub async fn reviews(Path(sku): Path<String>) -> ApiResult<Json<Value>> {
    let product = product_id(&sku).await?;
    let rows: Vec<(String, String, String, i64)> = sqlx::query_as(
        "SELECT nickname, title, detail, rating FROM reviews \
         WHERE product_id = $1 AND status = 'approved' ORDER BY id DESC LIMIT 100",
    )
    .bind(product)
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(nickname, title, detail, rating)| {
        json!({ "nickname": nickname, "title": title, "detail": detail, "rating": rating })
    }).collect()))
}

pub async fn wishlist(headers: HeaderMap) -> ApiResult<Json<Value>> {
    let customer = customer_id(&headers).await?;
    let store = store::current().await?;
    let items: Vec<Product> = sqlx::query_as(
        "SELECT p.id, p.sku, p.name, p.price_cents, p.status, p.type_id, p.qty, p.final_cents \
         FROM wishlist_items w JOIN store_products p ON p.id = w.product_id AND p.store_id = $1 \
         WHERE w.customer_id = $2 AND p.status = 1 ORDER BY p.id",
    )
    .bind(store.id)
    .bind(customer)
    .fetch_all(pool()?)
    .await?;
    Ok(Json(items.iter().map(|p| p.to_magento(&store)).collect()))
}

pub async fn wishlist_add(headers: HeaderMap, Path(sku): Path<String>) -> ApiResult<Json<bool>> {
    let customer = customer_id(&headers).await?;
    sqlx::query("INSERT INTO wishlist_items (customer_id, product_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(customer)
        .bind(product_id(&sku).await?)
        .execute(pool()?)
        .await?;
    Ok(Json(true))
}

pub async fn wishlist_remove(headers: HeaderMap, Path(sku): Path<String>) -> ApiResult<Json<bool>> {
    let customer = customer_id(&headers).await?;
    sqlx::query(
        "DELETE FROM wishlist_items WHERE customer_id = $1 \
         AND product_id = (SELECT id FROM products WHERE sku = $2)",
    )
    .bind(customer)
    .bind(sku)
    .execute(pool()?)
    .await?;
    Ok(Json(true))
}

#[derive(Deserialize)]
pub struct Subscribe {
    email: String,
}

/// Always succeeds for a plausible address, so it does not reveal who subscribed.
pub async fn subscribe(Json(body): Json<Subscribe>) -> ApiResult<Json<bool>> {
    let email = body.email.trim();
    if !email.contains('@') || email.len() > 254 {
        return Err(ApiError::bad_request("Please enter a valid email address."));
    }
    sqlx::query("INSERT INTO newsletter_subscribers (email) VALUES ($1) ON CONFLICT (email) DO UPDATE SET status = 'subscribed'")
        .bind(email)
        .execute(pool()?)
        .await?;
    Ok(Json(true))
}
