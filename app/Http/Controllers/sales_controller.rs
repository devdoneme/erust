//! Order tools around the lifecycle in `order_controller`: search, holds,
//! comments, Magento_GiftMessage and Magento_Reports.
use std::collections::HashMap;

use larust_http::axum::extract::{Path, Query};
use larust_http::axum::http::HeaderMap;
use larust_http::axum::response::Response;
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use crate::controllers::cart_controller::ensure_active;
use crate::controllers::catalog_controller::check_date;
use crate::controllers::customer_controller::my_cart;
use crate::middleware::admin::authorize;
use crate::models::product::money;
use crate::services::{csv, fulfilment, reports, ApiError, ApiResult};

type OrderRow = (i64, String, String, i64, i64, String, i64);

/// GET /V1/orders?status=&customer_email=&from=&to=&pageSize=&currentPage=
/// Dates are UTC days, both included. An unknown parameter is an error.
pub async fn orders(headers: HeaderMap, Query(query): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Sales::actions_view").await?;
    const KNOWN: [&str; 6] = ["status", "customer_email", "from", "to", "pageSize", "currentPage"];
    if let Some(key) = query.keys().find(|k| !KNOWN.contains(&k.as_str())) {
        return Err(ApiError::bad_request(format!("Unsupported filter: {key}.")));
    }
    let text = |key: &str| query.get(key).map(String::as_str);
    let number = |key: &str, default: i64| text(key).map_or(Ok(default), str::parse::<i64>)
        .map_err(|_| ApiError::bad_request(format!("{key} must be a number.")));
    let size = number("pageSize", 20)?.clamp(1, 100);
    let page = number("currentPage", 1)?.clamp(1, 1_000_000);
    check_date(text("from")).await?;
    check_date(text("to")).await?;
    const WHERE: &str = "FROM sales_orders WHERE ($1 IS NULL OR status = $2) \
        AND ($3 IS NULL OR customer_email = $4 COLLATE nocase) \
        AND ($5 IS NULL OR created_at >= unixepoch($6)) AND ($7 IS NULL OR created_at < unixepoch($8) + 86400)";
    let filters = ["status", "customer_email", "from", "to"].map(text);

    // Only the constant WHERE is interpolated; every value is bound.
    let mut list = sqlx::query_as::<_, OrderRow>(sqlx::AssertSqlSafe(format!(
        "SELECT entity_id, status, customer_email, order_grand_total_cents, grand_total_cents, \
         order_currency_code, created_at {WHERE} ORDER BY entity_id DESC LIMIT $9 OFFSET $10"
    )));
    let mut count = sqlx::query_as::<_, (i64,)>(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) {WHERE}")));
    for value in filters {
        list = list.bind(value).bind(value);
        count = count.bind(value).bind(value);
    }
    let rows = list.bind(size).bind((page - 1) * size).fetch_all(pool()?).await?;
    let (total,) = count.fetch_one(pool()?).await?;
    Ok(Json(json!({
        "items": rows.into_iter().map(|(id, status, email, shown, base, code, at)| json!({
            "entity_id": id, "status": status, "customer_email": email, "grand_total": money(shown),
            "base_grand_total": money(base), "order_currency_code": code, "created_at": at,
        })).collect::<Vec<_>>(),
        "search_criteria": { "page_size": size, "current_page": page },
        "total_count": total,
    })))
}

/// POST /V1/orders/{id}/hold - nothing can be done with the order until unhold.
pub async fn hold(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Sales::hold").await?;
    let done = sqlx::query(
        "UPDATE sales_orders SET hold_before_status = status, status = 'holded' \
         WHERE entity_id = $1 AND status IN ('pending', 'processing')",
    )
    .bind(id)
    .execute(pool()?)
    .await?;
    if done.rows_affected() == 0 { Err(fulfilment::refused(id, "hold").await?) } else { Ok(Json(true)) }
}

pub async fn unhold(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Sales::unhold").await?;
    let done = sqlx::query(
        "UPDATE sales_orders SET status = hold_before_status, hold_before_status = NULL \
         WHERE entity_id = $1 AND status = 'holded' AND hold_before_status IS NOT NULL",
    )
    .bind(id)
    .execute(pool()?)
    .await?;
    if done.rows_affected() == 0 { Err(fulfilment::refused(id, "unhold").await?) } else { Ok(Json(true)) }
}

pub async fn status(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<String>> {
    authorize(&headers, "Magento_Sales::actions_view").await?;
    sqlx::query_as::<_, (String,)>("SELECT status FROM sales_orders WHERE entity_id = $1")
        .bind(id)
        .fetch_optional(pool()?)
        .await?
        .map(|(status,)| Json(status))
        .ok_or_else(|| ApiError::not_found("The entity that was requested doesn't exist."))
}

#[derive(Deserialize)]
pub struct AddComment {
    #[serde(rename = "statusHistory")]
    history: Comment,
}

#[derive(Deserialize)]
struct Comment {
    comment: String,
    #[serde(default)]
    is_visible_on_front: i64,
}

/// POST /V1/orders/{id}/comments - records the order's status, never changes it.
pub async fn add_comment(
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(body): Json<AddComment>,
) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Sales::comment").await?;
    let text = body.history.comment.trim();
    if text.is_empty() || text.len() > 5000 {
        return Err(ApiError::bad_request("A comment of at most 5000 bytes is required."));
    }
    let done = sqlx::query(
        "INSERT INTO sales_order_comments (order_id, status, comment, is_visible_on_front) \
         SELECT entity_id, status, $1, $2 FROM sales_orders WHERE entity_id = $3",
    )
    .bind(text)
    .bind(i64::from(body.history.is_visible_on_front != 0))
    .bind(id)
    .execute(pool()?)
    .await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::not_found("The entity that was requested doesn't exist."));
    }
    Ok(Json(true))
}

pub async fn comments(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Sales::actions_view").await?;
    let rows: Vec<(i64, String, String, i64, i64)> = sqlx::query_as(
        "SELECT entity_id, status, comment, is_visible_on_front, created_at FROM sales_order_comments \
         WHERE order_id = $1 ORDER BY entity_id DESC",
    )
    .bind(id)
    .fetch_all(pool()?)
    .await?;
    let items: Vec<Value> = rows.into_iter().map(|(entity, status, comment, visible, at)| json!({
        "entity_id": entity, "parent_id": id, "status": status, "comment": comment,
        "is_visible_on_front": visible, "created_at": at,
    })).collect();
    Ok(Json(json!({ "total_count": items.len(), "items": items })))
}

#[derive(Deserialize)]
pub struct SaveGift {
    #[serde(rename = "giftMessage")]
    gift: Gift,
}

#[derive(Deserialize)]
struct Gift {
    sender: String,
    recipient: String,
    message: String,
}

/// `item` 0 is the whole cart.
async fn write_gift(cart: &str, item: i64, gift: Gift) -> ApiResult<Json<bool>> {
    let fields = [&gift.sender, &gift.recipient, &gift.message];
    if fields.iter().any(|v| v.trim().is_empty() || v.len() > 1000) {
        return Err(ApiError::bad_request("Sender, recipient and message are required."));
    }
    // Checked in the same statement, so an ordered cart cannot change.
    let done = sqlx::query(
        "INSERT INTO gift_messages (quote_id, item_id, sender, recipient, message) \
         SELECT q.id, $1, $2, $3, $4 FROM quotes q WHERE q.id = $5 AND q.is_active = 1 AND ($6 = 0 OR EXISTS \
             (SELECT 1 FROM quote_items i WHERE i.quote_id = q.id AND i.item_id = $7)) \
         ON CONFLICT (quote_id, item_id) DO UPDATE SET sender = excluded.sender, \
         recipient = excluded.recipient, message = excluded.message",
    )
    .bind(item)
    .bind(gift.sender.trim())
    .bind(gift.recipient.trim())
    .bind(gift.message.trim())
    .bind(cart)
    .bind(item)
    .bind(item)
    .execute(pool()?)
    .await?;
    if done.rows_affected() == 0 { Err(ApiError::not_found("No such cart item.")) } else { Ok(Json(true)) }
}

pub(crate) async fn read_gifts(quote: &str) -> ApiResult<Vec<Value>> {
    let rows: Vec<(i64, String, String, String)> = sqlx::query_as(
        "SELECT item_id, sender, recipient, message FROM gift_messages WHERE quote_id = $1 \
         AND (item_id = 0 OR item_id IN (SELECT i.item_id FROM quote_items i WHERE i.quote_id = gift_messages.quote_id)) \
         ORDER BY item_id",
    )
    .bind(quote)
    .fetch_all(pool()?)
    .await?;
    Ok(rows.into_iter().map(|(item, sender, recipient, message)| {
        json!({ "item_id": item, "sender": sender, "recipient": recipient, "message": message })
    }).collect())
}

pub async fn gift(Path(cart): Path<String>, Json(b): Json<SaveGift>) -> ApiResult<Json<bool>> {
    ensure_active(&cart).await?;
    write_gift(&cart, 0, b.gift).await
}

pub async fn gift_item(Path((cart, item)): Path<(String, i64)>, Json(b): Json<SaveGift>) -> ApiResult<Json<bool>> {
    ensure_active(&cart).await?;
    write_gift(&cart, item, b.gift).await
}

pub async fn gifts(Path(cart): Path<String>) -> ApiResult<Json<Vec<Value>>> {
    ensure_active(&cart).await?;
    Ok(Json(read_gifts(&cart).await?))
}

pub async fn gift_mine(headers: HeaderMap, Json(b): Json<SaveGift>) -> ApiResult<Json<bool>> {
    write_gift(&my_cart(&headers).await?, 0, b.gift).await
}

pub async fn gift_item_mine(headers: HeaderMap, Path(item): Path<i64>, Json(b): Json<SaveGift>) -> ApiResult<Json<bool>> {
    write_gift(&my_cart(&headers).await?, item, b.gift).await
}

pub async fn gifts_mine(headers: HeaderMap) -> ApiResult<Json<Vec<Value>>> {
    Ok(Json(read_gifts(&my_cart(&headers).await?).await?))
}

/// GET /V1/orders/{id}/gift-messages
pub async fn order_gifts(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, "Magento_Sales::actions_view").await?;
    let (quote,): (String,) = sqlx::query_as("SELECT quote_id FROM sales_orders WHERE entity_id = $1")
        .bind(id)
        .fetch_optional(pool()?)
        .await?
        .ok_or_else(|| ApiError::not_found("The entity that was requested doesn't exist."))?;
    Ok(Json(read_gifts(&quote).await?))
}

#[derive(Deserialize)]
pub struct Period {
    from: String,
    to: String,
}

/// GET /V1/reports/{sales|bestsellers}?from=&to= - base currency, UTC
/// days. Canceled orders do not count; refunds are shown, not subtracted.
pub async fn report(
    headers: HeaderMap,
    Path(name): Path<String>,
    Query(period): Query<Period>,
) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Reports::report").await?;
    check_date(Some(&period.from)).await?;
    check_date(Some(&period.to)).await?;
    let rows: Vec<Value> = match name.as_str() {
        "sales" => sqlx::query_as::<_, (String, String, i64, i64, i64, i64, i64)>(
            "SELECT day_of(o.created_at) AS day, o.base_currency_code, COUNT(*), SUM(o.grand_total_cents)::BIGINT, \
             SUM(o.tax_cents)::BIGINT, SUM(o.discount_cents)::BIGINT, SUM(COALESCE((SELECT SUM(c.grand_total_cents)::BIGINT \
                FROM sales_creditmemos c WHERE c.order_id = o.entity_id), 0))::BIGINT FROM sales_orders o \
             WHERE o.status <> 'canceled' AND o.created_at >= unixepoch($1) AND o.created_at < unixepoch($2) + 86400 \
             GROUP BY day, o.base_currency_code ORDER BY day",
        )
        .bind(&period.from)
        .bind(&period.to)
        .fetch_all(pool()?)
        .await?
        .into_iter()
        .map(|(day, code, orders, total, tax, discount, refunded)| json!({
            "period": day, "base_currency_code": code, "orders_count": orders, "total_income_amount": money(total),
            "total_tax_amount": money(tax), "total_discount_amount": money(discount),
            "total_refunded_amount": money(refunded),
        }))
        .collect(),
        "bestsellers" => sqlx::query_as::<_, (String, String, i64)>(
            "SELECT i.sku, MAX(i.name), SUM(i.qty_ordered - i.qty_canceled)::BIGINT AS sold FROM sales_order_items i \
             JOIN sales_orders o ON o.entity_id = i.order_id WHERE o.status <> 'canceled' \
             AND o.created_at >= unixepoch($1) AND o.created_at < unixepoch($2) + 86400 \
             GROUP BY i.sku ORDER BY sold DESC, i.sku LIMIT 100",
        )
        .bind(&period.from)
        .bind(&period.to)
        .fetch_all(pool()?)
        .await?
        .into_iter()
        .map(|(sku, name, sold)| json!({ "sku": sku, "name": name, "qty_ordered": sold }))
        .collect(),
        _ => return Err(ApiError::not_found("Unknown report.")),
    };
    Ok(Json(json!({ "from": period.from, "to": period.to, "items": rows })))
}

fn day() -> String {
    "day".into()
}

#[derive(Deserialize)]
pub struct AdminPeriod {
    from: String,
    to: String,
    #[serde(default = "day")]
    by: String,
    #[serde(default)]
    qty: i64,
}

/// Checks the rights and dates for one of the admin's reports.
async fn wanted<'a>(headers: &HeaderMap, name: &str, p: &'a AdminPeriod) -> ApiResult<reports::Wanted<'a>> {
    let resource = if name == "low-stock" { "Magento_CatalogInventory::cataloginventory" } else { "Magento_Reports::report" };
    authorize(headers, resource).await?;
    check_date(Some(&p.from)).await?;
    check_date(Some(&p.to)).await?;
    Ok(reports::Wanted { from: &p.from, to: &p.to, unit: &p.by, most: p.qty })
}

/// GET /admin/reports/{name}?from=&to=&by=day|month|year
pub async fn admin_report(headers: HeaderMap, Path(name): Path<String>, Query(p): Query<AdminPeriod>) -> ApiResult<Json<Value>> {
    let wanted = wanted(&headers, &name, &p).await?;
    Ok(Json(json!({ "items": reports::rows(&name, &wanted).await? })))
}

/// GET /admin/reports/{name}/export - the same as a CSV file.
pub async fn export_report(headers: HeaderMap, Path(name): Path<String>, Query(p): Query<AdminPeriod>) -> ApiResult<Response> {
    let wanted = wanted(&headers, &name, &p).await?;
    Ok(csv::download(&format!("{name}-{}-{}.csv", p.from, p.to), reports::file(&name, &wanted).await?))
}

#[derive(Deserialize)]
pub struct Threshold {
    #[serde(default)]
    qty: i64,
}

/// GET /V1/stockItems/lowStock?qty=5 - products with at most this many left.
pub async fn low_stock(headers: HeaderMap, Query(t): Query<Threshold>) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_CatalogInventory::cataloginventory").await?;
    let rows: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT sku, name, online_qty(id) FROM products WHERE type_id IN ('simple', 'virtual', 'downloadable') AND online_qty(id) <= $1 ORDER BY 3, sku LIMIT 1000",
    )
    .bind(t.qty)
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(sku, name, qty)| json!({ "sku": sku, "name": name, "qty": qty })).collect()))
}
