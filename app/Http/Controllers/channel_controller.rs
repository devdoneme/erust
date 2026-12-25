//! `/api/v1`: stock levels, marketplace listings and what marketplaces send.
use larust_http::axum::body::Bytes;
use larust_http::axum::extract::Path;
use larust_http::axum::http::{header, HeaderMap};
use larust_http::axum::Json;
use larust_support::serde_json::Value;
use serde::Deserialize;

use crate::middleware::admin::authorize;
use crate::services::{channels, stock, ApiResult};

const STOCK: &str = "Erust_Pos::stock";
/// Prices and links on marketplaces are not for every shop's stock clerk.
const CHANNELS: &str = "Erust_Channels::channels";

/// POST /channels/{channel}/webhook - authorized by its signature.
pub async fn webhook(Path(channel): Path<String>, headers: HeaderMap, body: Bytes) -> ApiResult<Json<Value>> {
    let signature = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or_default();
    channels::receive(&channel, signature, &body).await?;
    Ok(Json(larust_support::serde_json::json!({ "code": 0 })))
}

pub async fn listings(headers: HeaderMap) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, CHANNELS).await?;
    Ok(Json(channels::listings().await?))
}

pub async fn save_listing(headers: HeaderMap, Json(b): Json<channels::SaveListing>) -> ApiResult<Json<Value>> {
    authorize(&headers, CHANNELS).await?;
    Ok(Json(channels::save_listing(&b).await?))
}

pub async fn orders(headers: HeaderMap) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, CHANNELS).await?;
    Ok(Json(channels::orders().await?))
}

pub async fn alerts(headers: HeaderMap) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, STOCK).await?;
    Ok(Json(channels::alerts().await?))
}

pub async fn levels(headers: HeaderMap, Path(sku): Path<String>) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, STOCK).await?;
    Ok(Json(stock::levels(&sku).await?))
}

#[derive(Deserialize)]
pub struct Safety {
    location: Option<String>,
    qty: i64,
}

/// PUT /inventory/levels/{sku}/safety-stock - kept back from online channels.
pub async fn safety(headers: HeaderMap, Path(sku): Path<String>, Json(b): Json<Safety>) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, STOCK).await?;
    stock::set_safety(&sku, b.location.as_deref().unwrap_or("web"), b.qty).await?;
    Ok(Json(stock::levels(&sku).await?))
}
