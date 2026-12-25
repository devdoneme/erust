//! Point of sale: the REST endpoints and the cashier's screen, which calls
//! the same endpoints through `/pos/api` with its admin session.
use std::sync::OnceLock;

use larust_http::axum::extract::{Path, Query, Request};
use larust_http::axum::http::{header, HeaderMap};
use larust_http::axum::response::{IntoResponse, Response};
use larust_http::axum::{Json, Router};
use larust_http::session::Session;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use larust_support::view;
use serde::Deserialize;

use crate::controllers::backend_controller::{forward, signed_in, to_login};
use crate::middleware::admin::{authorize, username};
use crate::models::product::money;
use crate::controllers::catalog_controller::check_date;
use crate::services::{currency, pos, pos_desk, stock, store, tax, ApiError, ApiResult};

/// Selling, returning and the drawer; `MANAGE` sets up
/// registers and reads reports, `STOCK` moves goods and `DISCOUNT` gives discounts.
pub(crate) const SELL: &str = "Erust_Pos::sell";
const MANAGE: &str = "Erust_Pos::manage";
const DISCOUNT: &str = "Erust_Pos::discount";
const STOCK: &str = "Erust_Pos::stock";

/// The signed-in cashier's name, for the records.
async fn cashier(headers: &HeaderMap) -> ApiResult<String> {
    authorize(headers, SELL).await?;
    username(headers).await
}

/// GET /V1/pos/registers - with each one's open session.
pub async fn registers(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, SELL).await?;
    type Row = (i64, String, String, String, String, i64, Option<i64>, String, i64, String, String, String, String, String);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT r.id, r.code, r.name, s.code, r.country_id, r.is_active, \
         (SELECT x.id FROM pos_sessions x WHERE x.register_id = r.id AND x.closed_at IS NULL), \
         l.code, r.utc_offset_minutes, r.address, r.telephone, r.receipt_footer, r.region, r.postcode \
         FROM pos_registers r JOIN stores s ON s.id = r.store_id \
         JOIN locations l ON l.id = r.stock_location_id ORDER BY r.id",
    )
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(id, code, name, store, country, active, session, location, offset, address, phone, footer, region, postcode)| json!({
        "id": id, "code": code, "name": name, "store_code": store, "country_id": country,
        "is_active": active == 1, "open_session_id": session, "stock_location": location, "utc_offset_minutes": offset,
        "address": address, "telephone": phone, "receipt_footer": footer, "region": region, "postcode": postcode,
    })).collect()))
}

#[derive(Deserialize)]
pub struct SaveRegister {
    register: Register,
}

#[derive(Deserialize)]
struct Register {
    code: String,
    name: String,
    store_code: String,
    country_id: String,
    /// For taxes, in countries where these depend on them.
    region: Option<String>,
    postcode: Option<String>,
    is_active: Option<bool>,
    // Left out, these keep what the register has.
    /// The code of the location its goods come from; `web` is the web shop's stock.
    stock_location: Option<String>,
    utc_offset_minutes: Option<i64>,
    address: Option<String>,
    telephone: Option<String>,
    receipt_footer: Option<String>,
}

/// POST /V1/pos/registers - creates or updates the register with this code.
pub async fn save_register(headers: HeaderMap, Json(body): Json<SaveRegister>) -> ApiResult<Json<i64>> {
    authorize(&headers, MANAGE).await?;
    let r = body.register;
    let plain = |v: &str| !v.is_empty() && v.len() <= 50 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    let country = r.country_id.trim().to_uppercase();
    if !plain(&r.code) || r.name.trim().is_empty() || country.len() != 2 || !country.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(ApiError::bad_request("A code, a name and a two-letter country_id are required."));
    }
    let region = match r.region.as_deref().map(str::trim) {
        Some("") => Some(""),
        Some(text) => Some(tax::region(&country, text).ok_or_else(|| ApiError::bad_request("The state is not valid for this country."))?.0),
        None => None,
    };
    let postcode = r.postcode.as_deref().map(|p| p.trim().to_uppercase());
    let store = store::named(&r.store_code).await?;
    if store.id == 0 {
        return Err(ApiError::bad_request("A register needs a store view."));
    }
    let location = match &r.stock_location {
        Some(code) => Some(stock::location(code).await?),
        None => None,
    };
    let texts = [&r.address, &r.telephone, &r.receipt_footer, &r.postcode];
    if texts.iter().any(|t| t.as_ref().is_some_and(|t| t.len() > 1000)) || r.utc_offset_minutes.is_some_and(|m| m.abs() > 840) {
        return Err(ApiError::bad_request("The receipt texts or the time offset are not valid."));
    }
    // The prices and currency of an open drawer must not change under it.
    let saved: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO pos_registers (code, name, store_id, country_id, is_active, stock_location_id, \
         utc_offset_minutes, address, telephone, receipt_footer, region, postcode) VALUES ($1, $2, $3, $4, $5, COALESCE($6, 0), \
         COALESCE($7, 0), COALESCE($8, ''), COALESCE($9, ''), COALESCE($10, ''), COALESCE($11, ''), COALESCE($12, '')) \
         ON CONFLICT (code) DO UPDATE SET name = excluded.name, store_id = excluded.store_id, \
         country_id = excluded.country_id, is_active = excluded.is_active, \
         stock_location_id = COALESCE($6, pos_registers.stock_location_id), \
         utc_offset_minutes = COALESCE($7, pos_registers.utc_offset_minutes), \
         address = COALESCE($8, pos_registers.address), telephone = COALESCE($9, pos_registers.telephone), \
         receipt_footer = COALESCE($10, pos_registers.receipt_footer), \
         region = COALESCE($11, pos_registers.region), postcode = COALESCE($12, pos_registers.postcode) \
         WHERE NOT EXISTS (SELECT 1 FROM pos_sessions x WHERE x.register_id = pos_registers.id AND x.closed_at IS NULL) \
         RETURNING id",
    )
    .bind(&r.code)
    .bind(r.name.trim())
    .bind(store.id)
    .bind(country)
    .bind(i64::from(r.is_active.unwrap_or(true)))
    .bind(location)
    .bind(r.utc_offset_minutes)
    .bind(&r.address)
    .bind(&r.telephone)
    .bind(&r.receipt_footer)
    .bind(region)
    .bind(postcode)
    .fetch_optional(pool()?)
    .await?;
    saved.map(|(id,)| Json(id)).ok_or_else(|| ApiError::bad_request("Close the register's session first."))
}

#[derive(Deserialize)]
pub struct Open {
    opening_amount: f64,
}

/// POST /V1/pos/registers/{id}/open - returns the session id.
pub async fn open(headers: HeaderMap, Path(id): Path<i64>, Json(b): Json<Open>) -> ApiResult<Json<i64>> {
    let user = cashier(&headers).await?;
    Ok(Json(pos::open(id, b.opening_amount, &user).await?))
}

pub async fn session(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    authorize(&headers, SELL).await?;
    Ok(Json(pos::report(id).await?))
}

#[derive(Deserialize)]
pub struct Close {
    counted_amount: f64,
    #[serde(default)]
    note: String,
}

/// POST /V1/pos/sessions/{id}/close - returns the final report.
pub async fn close(headers: HeaderMap, Path(id): Path<i64>, Json(b): Json<Close>) -> ApiResult<Json<Value>> {
    let user = cashier(&headers).await?;
    Ok(Json(pos::close(id, b.counted_amount, &b.note, &user).await?))
}

#[derive(Deserialize)]
pub struct CashMove {
    /// Negative takes cash out.
    amount: f64,
    reason: String,
}

pub async fn cash(headers: HeaderMap, Path(id): Path<i64>, Json(b): Json<CashMove>) -> ApiResult<Json<bool>> {
    let user = cashier(&headers).await?;
    pos::move_cash(id, b.amount, &b.reason, &user).await?;
    Ok(Json(true))
}

async fn may_discount(headers: &HeaderMap, sale: &pos::Sale) -> ApiResult<()> {
    if sale.discount.is_some() { authorize(headers, DISCOUNT).await } else { Ok(()) }
}

pub async fn preview(headers: HeaderMap, Path(id): Path<i64>, Json(b): Json<pos::Sale>) -> ApiResult<Json<Value>> {
    authorize(&headers, SELL).await?;
    may_discount(&headers, &b).await?;
    Ok(Json(pos::preview(id, &b).await?))
}

pub async fn sell(headers: HeaderMap, Path(id): Path<i64>, Json(b): Json<pos::Sale>) -> ApiResult<Json<Value>> {
    let user = cashier(&headers).await?;
    may_discount(&headers, &b).await?;
    Ok(Json(pos::sell(id, &b, &user).await?))
}

pub async fn refund(headers: HeaderMap, Path(id): Path<i64>, Json(b): Json<pos::Return>) -> ApiResult<Json<Value>> {
    let user = cashier(&headers).await?;
    Ok(Json(pos::take_back(id, &b, &user).await?))
}

pub async fn sale(headers: HeaderMap, Path(order): Path<i64>) -> ApiResult<Json<Value>> {
    authorize(&headers, SELL).await?;
    Ok(Json(pos::receipt(order).await?))
}

#[derive(Deserialize)]
pub struct Find {
    register_id: i64,
    q: String,
}

/// GET /V1/pos/products?register_id=1&q=... - an exact SKU or `barcode`
/// attribute, else names and SKUs containing the text.
pub async fn products(headers: HeaderMap, Query(find): Query<Find>) -> ApiResult<Json<Value>> {
    authorize(&headers, SELL).await?;
    let (code, location): (String, i64) =
        sqlx::query_as("SELECT s.code, r.stock_location_id FROM pos_registers r JOIN stores s ON s.id = r.store_id WHERE r.id = $1")
            .bind(find.register_id)
            .fetch_optional(pool()?)
            .await?
            .ok_or_else(|| ApiError::not_found("The register doesn't exist."))?;
    let store = store::named(&code).await?;
    let q = find.q.trim();
    if q.is_empty() {
        return Ok(Json(json!({ "exact": false, "items": [] })));
    }
    const SOLD: &str = "SELECT p.sku, p.name, p.type_id, COALESCE((SELECT l.on_hand - l.committed - l.reserved FROM inventory_levels l \
        WHERE l.variant_id = p.id AND l.location_id = CASE WHEN $1 = 0 OR p.type_id IN ('virtual', 'downloadable') \
        THEN 0 ELSE $2 END), 0), p.final_cents FROM store_products p \
        WHERE p.store_id = $3 AND p.status = 1 AND p.type_id NOT IN ('configurable', 'grouped')";
    let mut rows: Vec<(String, String, String, i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{SOLD} AND (p.sku = $4 OR p.id = (SELECT b.id FROM products b WHERE b.barcode = $5)) ORDER BY p.id LIMIT 20"
    )))
    .bind(location)
    .bind(location)
    .bind(store.id)
    .bind(q)
    .bind(q)
    .fetch_all(pool()?)
    .await?;
    // Two products with one barcode: the cashier has to choose.
    let exact = rows.len() == 1;
    if rows.is_empty() {
        rows = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{SOLD} AND (strpos(lower(p.name), lower($4)) > 0 OR strpos(lower(p.sku), lower($5)) > 0) \
             ORDER BY p.name, p.id LIMIT 20"
        )))
        .bind(location)
        .bind(location)
        .bind(store.id)
        .bind(q)
        .bind(q)
        .fetch_all(pool()?)
        .await?;
    }
    Ok(Json(json!({
        "exact": exact,
        "items": rows.into_iter().map(|(sku, name, kind, qty, cents)| json!({
            // A bundle has no price or stock of its own; the preview shows both.
            "sku": sku, "name": name, "type_id": kind,
            "qty": (kind != "bundle").then_some(qty),
            "price": (kind != "bundle").then(|| money(store.convert(cents))),
        })).collect::<Vec<_>>(),
    })))
}

/// GET /V1/pos/me - which parts of the screen to show.
pub async fn me(headers: HeaderMap) -> ApiResult<Json<Value>> {
    let user = cashier(&headers).await?;
    let mut can = Vec::new();
    for (name, resource) in [("discount", DISCOUNT), ("stock", STOCK), ("manage", MANAGE)] {
        if authorize(&headers, resource).await.is_ok() {
            can.push(name);
        }
    }
    Ok(Json(json!({ "username": user, "can": can })))
}

#[derive(Default, Deserialize)]
pub struct Search {
    register_id: Option<i64>,
    #[serde(default)]
    q: String,
}

pub async fn customers(headers: HeaderMap, Query(s): Query<Search>) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, SELL).await?;
    Ok(Json(pos_desk::customers(&s.q).await?))
}

/// POST /V1/pos/customers - returns the id.
pub async fn add_customer(headers: HeaderMap, Json(b): Json<pos_desk::NewCustomer>) -> ApiResult<Json<i64>> {
    authorize(&headers, SELL).await?;
    Ok(Json(pos_desk::add_customer(b).await?))
}

pub async fn park(headers: HeaderMap, Path(id): Path<i64>, Json(b): Json<pos_desk::Park>) -> ApiResult<Json<i64>> {
    let user = cashier(&headers).await?;
    Ok(Json(pos_desk::park(id, &b, &user).await?))
}

pub async fn parked(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, SELL).await?;
    Ok(Json(pos_desk::parked(id).await?))
}

/// POST /V1/pos/parked/{id}/take - returns and removes it.
pub async fn unpark(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    authorize(&headers, SELL).await?;
    Ok(Json(pos_desk::unpark(id).await?))
}

/// POST /V1/pos/parked/{id}/discard - drops a parked sale without selling it.
pub async fn discard(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, SELL).await?;
    pos_desk::discard(id).await?;
    Ok(Json(true))
}

pub async fn sales(headers: HeaderMap, Query(s): Query<Search>) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, SELL).await?;
    Ok(Json(pos_desk::sales(s.register_id, &s.q).await?))
}

pub async fn sessions(headers: HeaderMap, Query(s): Query<Search>) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, MANAGE).await?;
    Ok(Json(pos_desk::sessions(s.register_id).await?))
}

#[derive(Deserialize)]
pub struct Period {
    from: String,
    to: String,
}

pub async fn report(headers: HeaderMap, Query(p): Query<Period>) -> ApiResult<Json<Value>> {
    authorize(&headers, MANAGE).await?;
    check_date(Some(&p.from)).await?;
    check_date(Some(&p.to)).await?;
    Ok(Json(pos_desk::report(&p.from, &p.to).await?))
}

pub async fn locations(headers: HeaderMap) -> ApiResult<Json<Vec<Value>>> {
    // For setting up a register or for moving goods.
    if authorize(&headers, MANAGE).await.is_err() {
        authorize(&headers, STOCK).await?;
    }
    Ok(Json(stock::locations().await?))
}

#[derive(Deserialize)]
pub struct SaveLocation {
    code: String,
    name: String,
}

/// POST /V1/pos/locations - adds a shop's stock, or renames it.
pub async fn save_location(headers: HeaderMap, Json(l): Json<SaveLocation>) -> ApiResult<Json<bool>> {
    authorize(&headers, MANAGE).await?;
    let plain = l.code.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    if l.code.is_empty() || l.code.len() > 50 || !plain || l.name.trim().is_empty() || l.name.len() > 200 {
        return Err(ApiError::bad_request("A name and a code of letters, digits, - or _ are required."));
    }
    sqlx::query("INSERT INTO locations (code, name) VALUES ($1, $2) ON CONFLICT (code) DO UPDATE SET name = excluded.name")
        .bind(&l.code)
        .bind(l.name.trim())
        .execute(pool()?)
        .await?;
    Ok(Json(true))
}

pub async fn stock_list(headers: HeaderMap, Query(s): Query<Search>) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, STOCK).await?;
    Ok(Json(stock::list(&s.q).await?))
}

pub async fn stock_moves(headers: HeaderMap) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, STOCK).await?;
    Ok(Json(stock::moves().await?))
}

pub async fn move_stock(headers: HeaderMap, Json(b): Json<stock::Move>) -> ApiResult<Json<bool>> {
    authorize(&headers, STOCK).await?;
    stock::transfer(&b, &username(&headers).await?).await?;
    Ok(Json(true))
}

pub async fn count_stock(headers: HeaderMap, Json(b): Json<stock::Count>) -> ApiResult<Json<bool>> {
    authorize(&headers, STOCK).await?;
    stock::count(&b, &username(&headers).await?).await?;
    Ok(Json(true))
}

/// GET /pos - the cashier's screen.
pub async fn screen(session: Session) -> ApiResult<Response> {
    let Some(headers) = signed_in(&session).await else { return Ok(to_login()) };
    authorize(&headers, SELL).await?;
    let csrf_token = larust_http::csrf::token(&session).await;
    Ok(view!("pos.screen", { csrf_token }).into_response())
}

/// GET /pos/manage - registers, stock and reports, each for who may use it.
pub async fn manage(session: Session) -> ApiResult<Response> {
    let Some(headers) = signed_in(&session).await else { return Ok(to_login()) };
    authorize(&headers, SELL).await?;
    let csrf_token = larust_http::csrf::token(&session).await;
    Ok(view!("pos.manage", { csrf_token }).into_response())
}

/// GET /pos/assets/{name}
pub async fn asset(Path(name): Path<String>) -> ApiResult<Response> {
    const JS: &str = "text/javascript; charset=utf-8";
    let (kind, body) = match name.as_str() {
        "common.js" => (JS, include_str!("../../../resources/js/pos-common.js")),
        "screen.js" => (JS, include_str!("../../../resources/js/pos.js")),
        "manage.js" => (JS, include_str!("../../../resources/js/pos-manage.js")),
        "pos.css" => ("text/css", include_str!("../../../resources/css/pos.css")),
        _ => return Err(ApiError::not_found("Page not found.")),
    };
    // Checked again after an update, or a till could run old code for days.
    Ok(([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "no-cache")], body).into_response())
}

/// /pos/api/{path} is /V1/pos/{path} for the session's admin. Only the
/// point-of-sale routes can be reached; the web middleware checked CSRF.
pub async fn proxy(session: Session, Path(path): Path<String>, request: Request) -> ApiResult<Response> {
    static ROUTES: OnceLock<Router> = OnceLock::new();
    let routes = ROUTES.get_or_init(|| crate::routes::api::pos().into_axum_router()).clone();
    forward(&session, routes, &format!("/V1/pos/{path}"), request).await
}

struct Line {
    name: String,
    qty: i64,
    total: String,
}

struct Paid {
    label: String,
    amount: String,
}

/// The receipt's fixed words.
struct Words {
    lang: &'static str,
    receipt: &'static str,
    customer: &'static str,
    subtotal: &'static str,
    discount: &'static str,
    tax: &'static str,
    total: &'static str,
    change: &'static str,
    print: &'static str,
    /// In the order of `METHODS`: paid by, then refunded by.
    paid: [&'static str; 3],
    refunded: [&'static str; 3],
}

const METHODS: [&str; 3] = ["cash", "card", "transfer"];
const ENGLISH: Words = Words {
    lang: "en", receipt: "Receipt", customer: "Customer", subtotal: "Subtotal", discount: "Discount", tax: "Tax",
    total: "Total", change: "Change", print: "Print",
    paid: ["Paid in cash", "Paid by card", "Paid by transfer"],
    refunded: ["Refunded in cash", "Refunded by card", "Refunded by transfer"],
};
const VIETNAMESE: Words = Words {
    lang: "vi", receipt: "Hóa đơn", customer: "Khách hàng", subtotal: "Tạm tính", discount: "Giảm giá", tax: "Thuế",
    total: "Tổng cộng", change: "Tiền thối", print: "In",
    paid: ["Tiền mặt", "Thẻ", "Chuyển khoản"],
    refunded: ["Hoàn tiền mặt", "Hoàn qua thẻ", "Hoàn chuyển khoản"],
};

#[derive(Default, Deserialize)]
pub struct Language {
    #[serde(default)]
    lang: String,
}

/// GET /pos/receipt/{order}?lang=vi - for printing.
pub async fn receipt_page(session: Session, Path(order): Path<i64>, Query(l): Query<Language>) -> ApiResult<Response> {
    let Some(headers) = signed_in(&session).await else { return Ok(to_login()) };
    authorize(&headers, SELL).await?;
    let words = if l.lang == "vi" { VIETNAMESE } else { ENGLISH };
    let r = pos::receipt(order).await?;
    let text = |key: &str| r[key].as_str().unwrap_or_default().to_string();
    let code = text("currency_code");
    let cents = |v: &Value| (v.as_f64().unwrap_or_default() * 100.0).round() as i64;
    // Empty when zero, which hides the line.
    let some = |v: &Value| if cents(v) == 0 { String::new() } else { currency::format(cents(v), &code) };
    let items: Vec<Line> = r["items"].as_array().into_iter().flatten().map(|i| {
        let qty = i["qty"].as_i64().unwrap_or_default();
        Line { name: i["name"].as_str().unwrap_or_default().into(), qty, total: currency::format(cents(&i["price"]) * qty, &code) }
    }).collect();
    let paid = |key: &str, labels: [&str; 3], change: i64| -> Vec<Paid> {
        r[key].as_array().into_iter().flatten().map(|p| Paid {
            label: METHODS.iter().position(|m| p["method"] == *m).map_or("", |n| labels[n]).into(),
            amount: currency::format(cents(&p["amount"]) + if p["method"] == "cash" { change } else { 0 }, &code),
        }).collect()
    };
    // Cash is kept without the change; the receipt shows what was handed over.
    let payments = paid("payments", words.paid, cents(&r["change"]));
    let refunds = paid("refunds", words.refunded, 0);
    let (date,): (String,) = sqlx::query_as(
        "SELECT to_char(to_timestamp(o.created_at + r.utc_offset_minutes * 60) AT TIME ZONE 'UTC', 'DD/MM/YYYY HH24:MI') FROM pos_sales s \
         JOIN sales_orders o ON o.entity_id = s.order_id JOIN pos_sessions x ON x.id = s.session_id \
         JOIN pos_registers r ON r.id = x.register_id WHERE s.order_id = $1",
    )
    .bind(order)
    .fetch_one(pool()?)
    .await?;
    let (store, register, cashier) = (text("store"), text("register"), text("cashier"));
    let (address, telephone, footer) = (text("address"), text("telephone"), text("receipt_footer"));
    let (customer, note) = (text("customer_name"), text("note"));
    let subtotal = currency::format(cents(&r["subtotal"]), &code);
    let total = currency::format(cents(&r["grand_total"]), &code);
    let (discount, tax, change) = (some(&r["discount_amount"]), some(&r["tax_amount"]), some(&r["change"]));
    Ok(view!("pos.receipt", {
        words, order, store, address, telephone, register, cashier, date, customer, items, subtotal, discount, tax,
        total, payments, change, refunds, note, footer
    })
    .into_response())
}
