//! `/api/v1`: categories with attribute schemas, products with variants, search.
use larust_http::axum::extract::{Path, Query};
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::serde_json::Value;

use crate::middleware::admin::authorize;
use crate::services::{catalog, ApiResult};

const CATEGORIES: &str = "Magento_Catalog::categories";
const PRODUCTS: &str = "Magento_Catalog::products";

pub async fn create_category(headers: HeaderMap, Json(b): Json<catalog::SaveCategory>) -> ApiResult<Json<Value>> {
    authorize(&headers, CATEGORIES).await?;
    Ok(Json(catalog::save_category(None, &b).await?))
}

pub async fn update_category(
    headers: HeaderMap, Path(id): Path<i64>, Json(b): Json<catalog::SaveCategory>,
) -> ApiResult<Json<Value>> {
    authorize(&headers, CATEGORIES).await?;
    Ok(Json(catalog::save_category(Some(id), &b).await?))
}

/// The schema is public: forms and filters are made from it.
pub async fn category(Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    Ok(Json(catalog::category(id).await?))
}

pub async fn create_product(headers: HeaderMap, Json(b): Json<catalog::SaveProduct>) -> ApiResult<Json<Value>> {
    authorize(&headers, PRODUCTS).await?;
    Ok(Json(catalog::save_product(None, &b).await?))
}

pub async fn update_product(
    headers: HeaderMap, Path(id): Path<i64>, Json(b): Json<catalog::SaveProduct>,
) -> ApiResult<Json<Value>> {
    authorize(&headers, PRODUCTS).await?;
    Ok(Json(catalog::save_product(Some(id), &b).await?))
}

/// With cost prices and drafts, so for admins; shoppers use the search.
pub async fn product(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    authorize(&headers, PRODUCTS).await?;
    Ok(Json(catalog::product(id).await?))
}

pub async fn search(Query(pairs): Query<Vec<(String, String)>>) -> ApiResult<Json<Value>> {
    Ok(Json(catalog::search(&catalog::query(&pairs)?).await?))
}
