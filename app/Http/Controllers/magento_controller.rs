//! `/V1/magento/...` - the catalog of an existing Magento database.
//! Admin only, like Magento's own product API: it includes disabled products.
use std::collections::HashMap;

use larust_http::axum::extract::{Path, Query};
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::serde_json::Value;
use serde::Deserialize;

use crate::middleware::admin::authorize;
use crate::services::{cache, magento, ApiError, ApiResult};

fn number(query: &HashMap<String, String>, key: &str, default: i64) -> i64 {
    query.get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
}

pub async fn products(
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Catalog::products").await?;
    let size = number(&query, "searchCriteria[pageSize]", 20).clamp(1, 100);
    let page = number(&query, "searchCriteria[currentPage]", 1).clamp(1, 1_000_000);
    let store = number(&query, "store_id", 0);
    let key = format!("products:{store}:{size}:{page}");
    if let Some(hit) = cache::get(&key) {
        return Ok(Json(hit));
    }
    let value = magento::products(store, size, page).await?;
    cache::put(key, &value);
    Ok(Json(value))
}

pub async fn product(
    headers: HeaderMap,
    Path(sku): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Catalog::products").await?;
    let store = number(&query, "store_id", 0);
    let key = format!("product:{store}:{sku}");
    if let Some(hit) = cache::get(&key) {
        return Ok(Json(hit));
    }
    let value = magento::product(&sku, store).await?;
    cache::put(key, &value);
    Ok(Json(value))
}

#[derive(Deserialize)]
pub struct SaveProduct {
    product: ProductChanges,
}

/// Unknown fields are refused, so nobody believes they were saved.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProductChanges {
    name: Option<String>,
    price: Option<f64>,
    status: Option<i64>,
    visibility: Option<i64>,
}

/// PUT /V1/magento/products/{sku}?store_id=0 - existing products only.
pub async fn save_product(
    headers: HeaderMap,
    Path(sku): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    Json(body): Json<SaveProduct>,
) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Catalog::products").await?;
    let p = body.product;
    if p.name.as_ref().is_some_and(|n| n.trim().is_empty() || n.chars().count() > 255) {
        return Err(ApiError::bad_request("The name must have 1 to 255 characters."));
    }
    if p.price.is_some_and(|v| !(0.0..=1_000_000_000.0).contains(&v)) {
        return Err(ApiError::bad_request("The price is out of range."));
    }
    if p.status.is_some_and(|v| !(1..=2).contains(&v)) || p.visibility.is_some_and(|v| !(1..=4).contains(&v)) {
        return Err(ApiError::bad_request("Status must be 1 or 2 and visibility 1 to 4."));
    }
    // A mistyped store must not fall back to the default one here.
    let store = match query.get("store_id") {
        None => 0,
        Some(v) => v.parse().map_err(|_| ApiError::bad_request("No such store."))?,
    };
    let changes =
        magento::Changes { name: p.name, price: p.price, status: p.status, visibility: p.visibility };
    magento::save_product(&sku, store, &changes).await?;
    cache::flush();
    Ok(Json(magento::product(&sku, store).await?))
}

pub async fn categories(
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Catalog::categories").await?;
    let store = number(&query, "store_id", 0);
    let key = format!("categories:{store}");
    if let Some(hit) = cache::get(&key) {
        return Ok(Json(hit));
    }
    let value = magento::categories(store).await?;
    cache::put(key, &value);
    Ok(Json(value))
}

/// POST /V1/cache/flush
pub async fn flush_cache(headers: HeaderMap) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Backend::cache").await?;
    cache::flush();
    Ok(Json(true))
}
