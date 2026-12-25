//! Magento_Bundle, reduced to dynamic-price bundles with a fixed selection.
use larust_http::axum::extract::Path;
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use serde::Deserialize;

use crate::controllers::configurable_controller::id_of;
use crate::middleware::admin::authorize;
use crate::services::{ApiError, ApiResult};

#[derive(Deserialize)]
pub struct Component {
    #[serde(rename = "childSku")]
    child_sku: String,
    qty: i64,
}

/// POST /V1/bundle-products/{sku}/components - adds or re-quantifies one.
pub async fn add_component(
    headers: HeaderMap,
    Path(sku): Path<String>,
    Json(body): Json<Component>,
) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Catalog::products").await?;
    if !(1..=1000).contains(&body.qty) {
        return Err(ApiError::bad_request("The quantity must be between 1 and 1000."));
    }
    let bundle = id_of(&sku, "bundle").await?;
    let child = id_of(&body.child_sku, "simple").await?;
    sqlx::query(
        "INSERT INTO bundle_components (bundle_id, child_id, qty) VALUES ($1, $2, $3) \
         ON CONFLICT (bundle_id, child_id) DO UPDATE SET qty = excluded.qty",
    )
    .bind(bundle)
    .bind(child)
    .bind(body.qty)
    .execute(pool()?)
    .await?;
    Ok(Json(true))
}
