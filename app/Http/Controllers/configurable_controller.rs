//! Magento_ConfigurableProduct: which simple products are variants of a parent.
use larust_http::axum::extract::Path;
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::Value;
use serde::Deserialize;

use crate::middleware::admin::authorize;
use crate::models::Product;
use crate::services::{store, ApiError, ApiResult};

pub(crate) async fn id_of(sku: &str, type_id: &str) -> ApiResult<i64> {
    sqlx::query_as::<_, (i64,)>("SELECT id FROM products WHERE sku = $1 AND type_id = $2")
        .bind(sku)
        .bind(type_id)
        .fetch_optional(pool()?)
        .await?
        .map(|(id,)| id)
        .ok_or_else(|| ApiError::not_found(format!("No {type_id} product with SKU {sku}.")))
}

/// GET /V1/configurable-products/{sku}/children - enabled variants only.
pub async fn children(Path(sku): Path<String>) -> ApiResult<Json<Vec<Value>>> {
    let parent = id_of(&sku, "configurable").await?;
    let store = store::current().await?;
    let children: Vec<Product> = sqlx::query_as(
        "SELECT p.id, p.sku, p.name, p.price_cents, p.status, p.type_id, p.qty, p.final_cents \
         FROM product_relations r JOIN store_products p ON p.id = r.child_id AND p.store_id = $1 \
         WHERE r.parent_id = $2 AND p.status = 1 ORDER BY p.id",
    )
    .bind(store.id)
    .bind(parent)
    .fetch_all(pool()?)
    .await?;
    Ok(Json(children.iter().map(|p| p.to_magento(&store)).collect()))
}

#[derive(Deserialize)]
pub struct Child {
    #[serde(rename = "childSku")]
    child_sku: String,
}

pub async fn add_child(
    headers: HeaderMap,
    Path(sku): Path<String>,
    Json(body): Json<Child>,
) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Catalog::products").await?;
    let parent = id_of(&sku, "configurable").await?;
    let child = id_of(&body.child_sku, "simple").await?;
    let added = sqlx::query("INSERT INTO product_relations (parent_id, child_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(parent)
        .bind(child)
        .execute(pool()?)
        .await?;
    if added.rows_affected() == 0 {
        return Err(ApiError::bad_request("The product is already attached."));
    }
    Ok(Json(true))
}

pub async fn remove_child(
    headers: HeaderMap,
    Path((sku, child_sku)): Path<(String, String)>,
) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Catalog::products").await?;
    let parent = id_of(&sku, "configurable").await?;
    let child = id_of(&child_sku, "simple").await?;
    let removed = sqlx::query("DELETE FROM product_relations WHERE parent_id = $1 AND child_id = $2")
        .bind(parent)
        .bind(child)
        .execute(pool()?)
        .await?;
    if removed.rows_affected() == 0 {
        return Err(ApiError::not_found("The product is not attached."));
    }
    Ok(Json(true))
}
