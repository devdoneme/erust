use larust_http::axum::body::Bytes;
use larust_http::axum::extract::Path;
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::middleware::admin::authorize;
use crate::models::product::money;
use crate::services::fulfilment::{self, ItemQty};
use crate::services::sales_mail::{self, Kind};
use crate::services::{currency, ApiError, ApiResult};

#[derive(sqlx::FromRow)]
struct Order {
    entity_id: i64,
    status: String,
    customer_email: String,
    shipping_address: String,
    payment_method: String,
    po_number: Option<String>,
    payment_info: String,
    shipping_method: String,
    subtotal_cents: i64,
    shipping_cents: i64,
    grand_total_cents: i64,
    discount_cents: i64,
    tax_cents: i64,
    store_id: i64,
    base_currency_code: String,
    order_currency_code: String,
    base_to_order_rate_e12: i64,
    order_subtotal_cents: i64,
    order_discount_cents: i64,
    order_tax_cents: i64,
    order_shipping_cents: i64,
    order_grand_total_cents: i64,
}

/// GET /V1/orders/{id} - admin only.
pub async fn show(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Sales::actions_view").await?;
    let order: Order = sqlx::query_as(
        "SELECT * FROM sales_orders WHERE entity_id = $1",
    )
    .bind(id)
    .fetch_optional(pool()?)
    .await?
    .ok_or_else(|| ApiError::not_found("The entity that was requested doesn't exist."))?;

    let items: Vec<(i64, String, String, i64, i64, i64, i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT item_id, sku, name, order_price_cents, price_cents, qty_ordered, qty_invoiced, qty_shipped, \
         qty_refunded, qty_canceled FROM sales_order_items \
         WHERE order_id = $1 ORDER BY item_id",
    )
    .bind(id)
    .fetch_all(pool()?)
    .await?;

    let info = crate::services::checkout::read_info(&order.payment_info);
    Ok(Json(json!({
        "entity_id": order.entity_id,
        "extension_attributes": {
            "payment_additional_info": info.as_object().into_iter().flatten().map(|(k, v)| json!({ "key": k, "value": v })).collect::<Vec<_>>(),
        },
        "status": order.status,
        "customer_email": order.customer_email,
        "shipping_address": serde_json::from_str::<Value>(&order.shipping_address).unwrap_or_default(),
        "payment": {
            "method": order.payment_method, "po_number": order.po_number,
            "additional_information": info.as_object().into_iter().flatten().map(|(_, v)| v).collect::<Vec<_>>(),
        },
        "shipping_method": order.shipping_method,
        "subtotal": money(order.order_subtotal_cents),
        "discount_amount": money(-order.order_discount_cents),
        "tax_amount": money(order.order_tax_cents),
        "shipping_amount": money(order.order_shipping_cents),
        "grand_total": money(order.order_grand_total_cents),
        "store_id": order.store_id,
        "order_currency_code": order.order_currency_code,
        "base_currency_code": order.base_currency_code,
        "base_to_order_rate": order.base_to_order_rate_e12 as f64 / currency::ONE as f64,
        "base_subtotal": money(order.subtotal_cents),
        "base_discount_amount": money(-order.discount_cents),
        "base_tax_amount": money(order.tax_cents),
        "base_shipping_amount": money(order.shipping_cents),
        "base_grand_total": money(order.grand_total_cents),
        "items": items.into_iter().map(|(id, sku, name, price, base_price, qty, invoiced, shipped, refunded, canceled)| json!({
            "item_id": id, "sku": sku, "name": name, "price": money(price),
            "base_price": money(base_price), "qty_ordered": qty,
            "qty_invoiced": invoiced, "qty_shipped": shipped, "qty_refunded": refunded, "qty_canceled": canceled,
        })).collect::<Vec<_>>(),
    })))
}

/// A missing body means "everything"; a malformed one must not.
fn parse<T: DeserializeOwned + Default>(body: &Bytes) -> ApiResult<T> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice(body).map_err(|e| ApiError::bad_request(format!("Invalid request body: {e}")))
}

#[derive(Default, Deserialize)]
struct InvoiceBody {
    #[serde(default)]
    items: Vec<ItemQty>,
    /// Mail the customer.
    #[serde(default)]
    notify: bool,
}

/// POST /V1/order/{id}/invoice - all or the listed items; returns the invoice id.
pub async fn invoice(headers: HeaderMap, Path(id): Path<i64>, body: Bytes) -> ApiResult<Json<i64>> {
    authorize(&headers, "Magento_Sales::invoice").await?;
    let body: InvoiceBody = parse(&body)?;
    let document = fulfilment::invoice(id, &body.items).await?;
    if body.notify {
        sales_mail::notify(Kind::Invoice, document).await;
    }
    Ok(Json(document))
}

#[derive(Default, Deserialize)]
struct ShipBody {
    #[serde(default)]
    items: Vec<ItemQty>,
    #[serde(default)]
    tracks: Vec<Track>,
    #[serde(default)]
    notify: bool,
}

#[derive(Deserialize, Serialize)]
struct Track {
    track_number: String,
    title: String,
    carrier_code: String,
}

/// POST /V1/order/{id}/ship - all or the listed items; returns the shipment id.
pub async fn ship(headers: HeaderMap, Path(id): Path<i64>, body: Bytes) -> ApiResult<Json<i64>> {
    authorize(&headers, "Magento_Sales::ship").await?;
    let body: ShipBody = parse(&body)?;
    let document = fulfilment::ship(id, &body.items, &json!(body.tracks)).await?;
    if body.notify {
        sales_mail::notify(Kind::Shipment, document).await;
    }
    Ok(Json(document))
}

/// POST /V1/orders/{id}/cancel - only untouched orders; returns the stock.
pub async fn cancel(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Sales::cancel").await?;
    fulfilment::cancel(id).await?;
    Ok(Json(true))
}

#[derive(Default, Deserialize)]
struct RefundBody {
    #[serde(default)]
    items: Vec<ItemQty>,
    #[serde(default)]
    arguments: RefundArguments,
    #[serde(default)]
    notify: bool,
}

#[derive(Default, Deserialize)]
struct RefundArguments {
    shipping_amount: Option<f64>,
    adjustment_positive: Option<f64>,
    adjustment_negative: Option<f64>,
    #[serde(default)]
    extension_attributes: RefundExtension,
}

#[derive(Default, Deserialize)]
struct RefundExtension {
    #[serde(default)]
    return_to_stock_items: Vec<i64>,
}

/// POST /V1/order/{id}/refund - all or the listed invoiced items; returns the
/// credit memo id.
pub async fn refund(headers: HeaderMap, Path(id): Path<i64>, body: Bytes) -> ApiResult<Json<i64>> {
    authorize(&headers, "Magento_Sales::creditmemo").await?;
    let RefundBody { items, arguments, notify } = parse(&body)?;
    let cents = |v: f64| (v * 100.0).round() as i64;
    let request = fulfilment::Refund {
        items,
        shipping_cents: arguments.shipping_amount.map(cents),
        return_to_stock: arguments.extension_attributes.return_to_stock_items,
        adjustment_positive: arguments.adjustment_positive.map_or(0, cents),
        adjustment_negative: arguments.adjustment_negative.map_or(0, cents),
        stock_location: None,
    };
    let document = fulfilment::refund(id, &request).await?;
    if notify {
        sales_mail::notify(Kind::Creditmemo, document).await;
    }
    Ok(Json(document))
}

pub async fn show_invoice(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Sales::sales_invoice").await?;
    Ok(Json(fulfilment::money_document("invoice", id).await?))
}

pub async fn show_creditmemo(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Sales::sales_creditmemo").await?;
    Ok(Json(fulfilment::money_document("creditmemo", id).await?))
}

pub async fn show_shipment(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Sales::shipment").await?;
    Ok(Json(fulfilment::shipment(id).await?))
}

/// POST /V1/invoices/{id}/emails - `false` when the store has these mails off.
pub async fn mail_invoice(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Sales::emails").await?;
    Ok(Json(sales_mail::send(Kind::Invoice, id).await?))
}

pub async fn mail_shipment(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Sales::emails").await?;
    Ok(Json(sales_mail::send(Kind::Shipment, id).await?))
}

pub async fn mail_creditmemo(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Sales::emails").await?;
    Ok(Json(sales_mail::send(Kind::Creditmemo, id).await?))
}
