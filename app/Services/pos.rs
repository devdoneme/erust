//! Point of sale: registers, till sessions, sales and returns.
//!
//! A sale is an ordinary order, invoice and shipment, saved in one transaction
//! with its payments. Every change starts by writing to the session row, which
//! takes the write lock: a closed session cannot change and the drawer's
//! expected cash is always exact.
use std::collections::BTreeMap;

use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use super::checkout::{self, Payment};
use super::fulfilment::{self, ItemQty};
use super::store::{self, Store};
use super::token::digest;
use super::{currency, emails, sales_mail, ApiError, ApiResult};
use crate::models::product::money;

type Tx = sqlx::Transaction<'static, sqlx::Any>;

const METHODS: [&str; 3] = ["cash", "card", "transfer"];

/// An amount of the session's currency: not negative and in whole units.
pub fn cents(value: f64, code: &str) -> ApiResult<i64> {
    let cents = (value * 100.0).round() as i64;
    if !(0.0..=1_000_000_000_000.0).contains(&value) || cents % currency::unit(code) != 0 {
        return Err(ApiError::bad_request("The amount is not valid."));
    }
    Ok(cents)
}

fn check_request_id(id: &str) -> ApiResult<()> {
    if (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Ok(());
    }
    Err(ApiError::bad_request("A request_id of 8 to 64 letters, digits or - is required."))
}

struct Session {
    id: i64,
    location: i64,
    currency: String,
    /// Of the till, which is where the goods change hands.
    address: Value,
    store: Store,
}

/// Locks an open session. The store is looked up first, outside the
/// transaction, as that needs a connection of its own.
async fn lock(id: i64) -> ApiResult<(Tx, Session)> {
    let closed = || ApiError::bad_request("The session is closed or doesn't exist.");
    let (code, country, region, postcode, currency, location): (String, String, String, String, String, i64) = sqlx::query_as(
        "SELECT s.code, r.country_id, r.region, r.postcode, x.currency_code, r.stock_location_id FROM pos_sessions x \
         JOIN pos_registers r ON r.id = x.register_id JOIN stores s ON s.id = r.store_id WHERE x.id = $1",
    )
    .bind(id)
    .fetch_optional(pool()?)
    .await?
    .ok_or_else(closed)?;
    let store = store::named(&code).await?;
    let mut tx = pool()?.begin().await?;
    let open = sqlx::query("UPDATE pos_sessions SET note = note WHERE id = $1 AND closed_at IS NULL")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if open.rows_affected() == 0 {
        return Err(closed());
    }
    Ok((tx, Session { id, location, currency, address: json!({ "country_id": country, "region_code": region, "postcode": postcode }), store }))
}

/// Opens the register's drawer with `opening` in it. Returns the session id.
pub async fn open(register: i64, opening: f64, username: &str) -> ApiResult<i64> {
    let (code,): (String,) = sqlx::query_as(
        "SELECT s.code FROM pos_registers r JOIN stores s ON s.id = r.store_id WHERE r.id = $1 AND r.is_active = 1",
    )
    .bind(register)
    .fetch_optional(pool()?)
    .await?
    .ok_or_else(|| ApiError::not_found("The register doesn't exist or is not active."))?;
    let store = store::named(&code).await?;
    let opened: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO pos_sessions (register_id, currency_code, opened_by, opening_cents) VALUES ($1, $2, $3, $4) \
         ON CONFLICT DO NOTHING RETURNING id",
    )
    .bind(register)
    .bind(&store.currency)
    .bind(username)
    .bind(cents(opening, &store.currency)?)
    .fetch_optional(pool()?)
    .await?;
    opened.map(|(id,)| id).ok_or_else(|| ApiError::bad_request("The register already has an open session."))
}

const EXPECTED: &str = "SELECT x.opening_cents \
    + COALESCE((SELECT SUM(m.amount_cents)::BIGINT FROM pos_cash_moves m WHERE m.session_id = x.id), 0) \
    + COALESCE((SELECT SUM(p.amount_cents)::BIGINT FROM pos_payments p JOIN pos_sales s ON s.order_id = p.order_id \
        WHERE s.session_id = x.id AND p.method = 'cash'), 0) \
    - COALESCE((SELECT SUM(r.amount_cents)::BIGINT FROM pos_refunds r WHERE r.session_id = x.id AND r.method = 'cash'), 0) \
    FROM pos_sessions x WHERE x.id = $1";

/// The cash that should be in the drawer.
async fn expected(tx: &mut Tx, session: i64) -> ApiResult<i64> {
    Ok(sqlx::query_as::<_, (i64,)>(EXPECTED).bind(session).fetch_one(&mut **tx).await?.0)
}

/// Cash in, or out when `amount` is negative.
pub async fn move_cash(session: i64, amount: f64, reason: &str, username: &str) -> ApiResult<()> {
    let (mut tx, session) = lock(session).await?;
    let size = cents(amount.abs(), &session.currency)?;
    if size == 0 || reason.trim().is_empty() || reason.len() > 500 {
        return Err(ApiError::bad_request("An amount and a reason are required."));
    }
    if amount < 0.0 && size > expected(&mut tx, session.id).await? {
        return Err(ApiError::bad_request("There is not that much cash in the drawer."));
    }
    sqlx::query("INSERT INTO pos_cash_moves (session_id, amount_cents, reason, username) VALUES ($1, $2, $3, $4)")
        .bind(session.id)
        .bind(if amount < 0.0 { -size } else { size })
        .bind(reason.trim())
        .bind(username)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn close(session: i64, counted: f64, note: &str, username: &str) -> ApiResult<Value> {
    let (mut tx, session) = lock(session).await?;
    let counted = cents(counted, &session.currency)?;
    let expected = expected(&mut tx, session.id).await?;
    sqlx::query(
        "UPDATE pos_sessions SET closed_at = unixepoch(), closed_by = $1, expected_cents = $2, counted_cents = $3, \
         note = $4 WHERE id = $5",
    )
    .bind(username)
    .bind(expected)
    .bind(counted)
    .bind(note.trim())
    .bind(session.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    report(session.id).await
}

type SessionRow =
    (i64, String, String, i64, i64, Option<String>, Option<i64>, Option<i64>, Option<i64>, String);

/// The session's totals: an interim report while open, the final one after.
pub async fn report(id: i64) -> ApiResult<Value> {
    let s: SessionRow = sqlx::query_as(
        "SELECT register_id, currency_code, opened_by, opened_at, opening_cents, closed_by, closed_at, \
         expected_cents, counted_cents, note FROM pos_sessions WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool()?)
    .await?
    .ok_or_else(|| ApiError::not_found("The session doesn't exist."))?;
    let expected = match s.7 {
        Some(expected) => expected,
        None => sqlx::query_as::<_, (i64,)>(EXPECTED).bind(id).fetch_one(pool()?).await?.0,
    };
    let (count, total): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(o.order_grand_total_cents)::BIGINT, 0) FROM pos_sales s \
         JOIN sales_orders o ON o.entity_id = s.order_id WHERE s.session_id = $1",
    )
    .bind(id)
    .fetch_one(pool()?)
    .await?;
    let paid: Vec<(String, i64)> = sqlx::query_as(
        "SELECT p.method, SUM(p.amount_cents)::BIGINT FROM pos_payments p JOIN pos_sales s ON s.order_id = p.order_id \
         WHERE s.session_id = $1 GROUP BY p.method",
    )
    .bind(id)
    .fetch_all(pool()?)
    .await?;
    let refunded: Vec<(String, i64)> =
        sqlx::query_as("SELECT method, SUM(amount_cents)::BIGINT FROM pos_refunds WHERE session_id = $1 GROUP BY method")
            .bind(id)
            .fetch_all(pool()?)
            .await?;
    let moves: Vec<(i64, String, String, i64)> = sqlx::query_as(
        "SELECT amount_cents, reason, username, created_at FROM pos_cash_moves WHERE session_id = $1 ORDER BY id",
    )
    .bind(id)
    .fetch_all(pool()?)
    .await?;
    let by_method = |rows: &[(String, i64)]| {
        METHODS
            .iter()
            .map(|m| (m.to_string(), money(rows.iter().find(|r| r.0 == *m).map_or(0, |r| r.1))))
            .collect::<BTreeMap<_, _>>()
    };
    Ok(json!({
        "id": id, "register_id": s.0, "currency_code": s.1, "opened_by": s.2, "opened_at": s.3,
        "opening_amount": money(s.4), "closed_by": s.5, "closed_at": s.6,
        "sales_count": count, "sales_total": money(total),
        "payments": by_method(&paid), "refunds": by_method(&refunded),
        "cash_moves": moves.into_iter().map(|(amount, reason, username, at)| json!({
            "amount": money(amount), "reason": reason, "username": username, "created_at": at,
        })).collect::<Vec<_>>(),
        "expected_cash": money(expected), "counted_cash": s.8.map(money),
        "difference": s.8.map(|counted| money(counted - expected)), "note": s.9,
    }))
}

#[derive(Debug, Deserialize)]
pub struct Sale {
    pub request_id: String,
    pub items: Vec<SaleItem>,
    /// The account the sale is for, which gets its group's prices.
    pub customer_id: Option<i64>,
    /// Instead of `customer_id`; an account with this address is found.
    #[serde(default)]
    pub customer_email: String,
    #[serde(default)]
    pub coupon_code: String,
    /// The cashier's own discount, after all price rules.
    pub discount: Option<ManualDiscount>,
    /// Printed on the receipt.
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub payments: Vec<SalePayment>,
    /// What the cashier told the shopper; refused when the price has changed.
    pub grand_total: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub struct ManualDiscount {
    /// `percent` or `fixed` (an amount in the session's currency).
    kind: String,
    value: f64,
}

#[derive(Debug, Deserialize)]
pub struct SaleItem {
    sku: String,
    qty: i64,
}

#[derive(Debug, Deserialize)]
pub struct SalePayment {
    method: String,
    /// For cash: what was handed over.
    amount: f64,
    #[serde(default)]
    reference: String,
}

struct Placed {
    order_id: i64,
    totals: checkout::Totals,
    email: String,
}

/// Creates the order without committing.
async fn place(tx: &mut Tx, session: &Session, sale: &Sale) -> ApiResult<Placed> {
    if session.store.currency != session.currency {
        return Err(ApiError::bad_request("The store's currency has changed. Close this session and open a new one."));
    }
    let mut wanted: BTreeMap<&str, i64> = BTreeMap::new();
    for item in &sale.items {
        if !(1..=10_000).contains(&item.qty) {
            return Err(ApiError::bad_request("The quantity must be between 1 and 10000."));
        }
        *wanted.entry(item.sku.trim()).or_default() += item.qty;
    }
    let manual = match &sale.discount {
        None => None,
        Some(d) if d.kind == "percent" && (0.0..=100.0).contains(&d.value) => {
            Some(("percent", (d.value * 100.0).round() as i64))
        }
        Some(d) if d.kind == "fixed" => Some(("fixed", cents(d.value, &session.currency)?)),
        Some(_) => return Err(ApiError::bad_request("The discount is not valid.")),
    };
    if sale.note.len() > 500 {
        return Err(ApiError::bad_request("The note is too long."));
    }
    let mut email = sale.customer_email.trim().to_string();
    let customer: Option<(i64, String)> = match sale.customer_id {
        Some(id) => {
            let found: Option<(i64, String)> = sqlx::query_as("SELECT id, email FROM customers WHERE id = $1")
                .bind(id)
                .fetch_optional(&mut **tx)
                .await?;
            Some(found.ok_or_else(|| ApiError::not_found("The customer doesn't exist."))?)
        }
        None => sqlx::query_as("SELECT id, email FROM customers WHERE email = $1")
            .bind(&email)
            .fetch_optional(&mut **tx)
            .await?,
    };
    if let Some((_, known)) = &customer {
        email = if emails::is_placeholder(known) { String::new() } else { known.clone() };
    }
    if !email.is_empty() && (!email.contains('@') || email.len() > 254 || email.contains(['\r', '\n'])) {
        return Err(ApiError::bad_request("Please enter a valid email address."));
    }
    let coupon = Some(sale.coupon_code.trim()).filter(|c| !c.is_empty());
    // Never active, so it is nobody's web cart.
    let (quote,): (String,) = sqlx::query_as(
        "INSERT INTO quotes (id, is_active, store_id, website_id, email, customer_id, coupon_code, \
         shipping_address, shipping_method, stock_location_id, manual_discount_kind, manual_discount_amount) \
         VALUES (random_hex(16), 0, $1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING id",
    )
    .bind(session.store.id)
    .bind(session.store.website_id)
    .bind(&email)
    .bind(customer.map(|(id, _)| id))
    .bind(coupon)
    .bind(session.address.to_string())
    .bind(checkout::IN_STORE)
    .bind(session.location)
    .bind(manual.map(|m| m.0))
    .bind(manual.map_or(0, |m| m.1))
    .fetch_one(&mut **tx)
    .await?;
    for (sku, qty) in wanted {
        let product: Option<(i64, String)> = sqlx::query_as("SELECT id, type_id FROM products WHERE sku = $1")
            .bind(sku)
            .fetch_optional(&mut **tx)
            .await?;
        let (product, kind) = product.ok_or_else(|| ApiError::not_found(format!("No product with SKU {sku}.")))?;
        if kind == "configurable" || kind == "grouped" {
            return Err(ApiError::bad_request(format!("Choose one of the options of {sku}.")));
        }
        if kind == "downloadable" && email.is_empty() {
            return Err(ApiError::bad_request("Downloads are sent by mail: enter the customer's address."));
        }
        sqlx::query("INSERT INTO quote_items (quote_id, product_id, qty) VALUES ($1, $2, $3)")
            .bind(&quote)
            .bind(product)
            .bind(qty)
            .execute(&mut **tx)
            .await?;
    }
    let payment = Payment { method: checkout::POS_PAYMENT.into(), po_number: None };
    let (order_id, totals) = checkout::place_in(tx, &session.store, &quote, &payment).await?;
    Ok(Placed { order_id, totals, email })
}

fn totals_json(t: &checkout::Totals) -> Value {
    json!({
        "items_qty": t.items_qty, "subtotal": money(t.subtotal), "discount_amount": money(-t.discount),
        "manual_discount_amount": money(-t.manual), "tax_amount": money(t.tax), "grand_total": money(t.grand_total),
    })
}

/// What a sale would cost. It is really placed, then undone, so stock, prices
/// and coupons are checked exactly as for the sale itself.
pub async fn preview(session: i64, sale: &Sale) -> ApiResult<Value> {
    let (mut tx, session) = lock(session).await?;
    let placed = place(&mut tx, &session, sale).await?;
    let items = order_items(&mut tx, placed.order_id).await?;
    tx.rollback().await?;
    let mut found = totals_json(&placed.totals);
    found["items"] = json!(items);
    found["currency_code"] = json!(session.currency);
    Ok(found)
}

async fn order_items(tx: &mut Tx, order: i64) -> ApiResult<Vec<Value>> {
    let rows: Vec<(i64, String, String, i64, i64, i64)> = sqlx::query_as(
        "SELECT item_id, sku, name, order_price_cents, qty_ordered, qty_refunded FROM sales_order_items \
         WHERE order_id = $1 ORDER BY item_id",
    )
    .bind(order)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, sku, name, price, qty, refunded)| json!({
            "item_id": id, "sku": sku, "name": name, "price": money(price), "qty": qty, "qty_refunded": refunded,
        }))
        .collect())
}

/// (method, amount kept, reference) per method, and the change to give.
type Settled = (Vec<(String, i64, String)>, i64);

/// Only cash can be more than what is due.
fn settle(payments: &[SalePayment], due: i64, code: &str) -> ApiResult<Settled> {
    let mut kept: Vec<(String, i64, String)> = Vec::new();
    for p in payments {
        let amount = cents(p.amount, code)?;
        if !METHODS.contains(&p.method.as_str()) || amount == 0 || p.reference.len() > 200 {
            return Err(ApiError::bad_request("A payment needs an amount and the method cash, card or transfer."));
        }
        if kept.iter().any(|k| k.0 == p.method) {
            return Err(ApiError::bad_request(format!("The method {} is listed twice.", p.method)));
        }
        kept.push((p.method.clone(), amount, p.reference.trim().to_string()));
    }
    let change = kept.iter().map(|k| k.1).sum::<i64>() - due;
    if change < 0 {
        return Err(ApiError::bad_request(format!("{} is still due.", currency::format(-change, code))));
    }
    if change > 0 {
        let cash = kept.iter_mut().find(|k| k.0 == "cash" && k.1 > change);
        cash.ok_or_else(|| ApiError::bad_request("The payments are more than what is due."))?.1 -= change;
    }
    Ok((kept, change))
}

/// The same request_id must mean the same request.
fn check_repeat(earlier: &str, now: &str, order: i64) -> ApiResult<()> {
    if earlier.is_empty() || earlier == now {
        return Ok(());
    }
    Err(ApiError::bad_request(format!("The earlier attempt already went through: see receipt {order}.")))
}

/// Sells, takes the payment and hands the goods over. Returns the receipt.
pub async fn sell(session: i64, sale: &Sale, username: &str) -> ApiResult<Value> {
    check_request_id(&sale.request_id)?;
    let (mut tx, session) = lock(session).await?;
    let hash = digest(&format!("{sale:?}"));
    let earlier: Option<(i64, i64, String)> = sqlx::query_as("SELECT order_id, session_id, request_hash FROM pos_sales WHERE request_id = $1")
        .bind(&sale.request_id)
        .fetch_optional(&mut *tx)
        .await?;
    if let Some((order, in_session, before)) = earlier {
        drop(tx);
        check_repeat(&before, &hash, order)?;
        if in_session != session.id {
            return Err(ApiError::bad_request("The request_id was used in another session."));
        }
        return receipt(order).await;
    }
    let placed = place(&mut tx, &session, sale).await?;
    let due = placed.totals.grand_total;
    if let Some(told) = sale.grand_total {
        if (told * 100.0).round() as i64 != due {
            return Err(ApiError::bad_request(format!(
                "The total is now {}. Check it with the customer.",
                currency::format(due, &session.currency)
            )));
        }
    }
    let (payments, change) = settle(&sale.payments, due, &session.currency)?;
    let order = placed.order_id;
    sqlx::query(
        "INSERT INTO pos_sales (order_id, session_id, request_id, cashier, change_cents, request_hash, \
         manual_discount_cents, note) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
        .bind(order)
        .bind(session.id)
        .bind(&sale.request_id)
        .bind(username)
        .bind(change)
        .bind(&hash)
        .bind(placed.totals.manual)
        .bind(sale.note.trim())
        .execute(&mut *tx)
        .await?;
    for (method, amount, reference) in payments {
        sqlx::query("INSERT INTO pos_payments (order_id, method, amount_cents, reference) VALUES ($1, $2, $3, $4)")
            .bind(order)
            .bind(method)
            .bind(amount)
            .bind(reference)
            .execute(&mut *tx)
            .await?;
    }
    let invoice = fulfilment::invoice_in(&mut tx, order, &[]).await?;
    fulfilment::hand_over(&mut tx, order).await?;
    tx.commit().await?;

    checkout::placed(order).await;
    if !placed.email.is_empty() {
        sales_mail::notify(sales_mail::Kind::Invoice, invoice).await;
    }
    receipt(order).await
}

type ReceiptRow = (i64, i64, String, i64, String, String, i64, i64, i64, i64, String, String, String, Option<String>);

pub async fn receipt(order: i64) -> ApiResult<Value> {
    let r: ReceiptRow = sqlx::query_as(
        "SELECT s.session_id, o.created_at, s.cashier, s.change_cents, o.order_currency_code, o.status, \
         o.order_subtotal_cents, o.order_discount_cents, o.order_tax_cents, o.order_grand_total_cents, \
         r.name, t.name, o.customer_email, o.coupon_code \
         FROM pos_sales s JOIN sales_orders o ON o.entity_id = s.order_id JOIN pos_sessions x ON x.id = s.session_id \
         JOIN pos_registers r ON r.id = x.register_id JOIN stores t ON t.id = o.store_id WHERE s.order_id = $1",
    )
    .bind(order)
    .fetch_optional(pool()?)
    .await?
    .ok_or_else(|| ApiError::not_found("The sale doesn't exist."))?;
    let extra: (i64, String, String, String, String, String) = sqlx::query_as(
        "SELECT s.manual_discount_cents, s.note, r.address, r.telephone, r.receipt_footer, \
         TRIM(COALESCE((SELECT c.firstname || ' ' || c.lastname FROM customers c WHERE c.id = o.customer_id), '')) \
         FROM pos_sales s JOIN sales_orders o ON o.entity_id = s.order_id JOIN pos_sessions x ON x.id = s.session_id \
         JOIN pos_registers r ON r.id = x.register_id WHERE s.order_id = $1",
    )
    .bind(order)
    .fetch_one(pool()?)
    .await?;
    let mut tx = pool()?.begin().await?;
    let items = order_items(&mut tx, order).await?;
    drop(tx);
    let payments: Vec<(String, i64, String)> =
        sqlx::query_as("SELECT method, amount_cents, reference FROM pos_payments WHERE order_id = $1 ORDER BY method")
            .bind(order)
            .fetch_all(pool()?)
            .await?;
    let refunds: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT creditmemo_id, method, amount_cents FROM pos_refunds WHERE order_id = $1 ORDER BY creditmemo_id",
    )
    .bind(order)
    .fetch_all(pool()?)
    .await?;
    Ok(json!({
        "order_id": order, "session_id": r.0, "created_at": r.1, "cashier": r.2, "change": money(r.3),
        "currency_code": r.4, "status": r.5, "subtotal": money(r.6), "discount_amount": money(-r.7),
        "tax_amount": money(r.8), "grand_total": money(r.9), "register": r.10, "store": r.11,
        "manual_discount_amount": money(-extra.0), "note": extra.1, "address": extra.2, "telephone": extra.3,
        "receipt_footer": extra.4, "customer_name": extra.5, "customer_email": r.12, "coupon_code": r.13, "items": items,
        "payments": payments.into_iter().map(|(method, amount, reference)| {
            json!({ "method": method, "amount": money(amount), "reference": reference })
        }).collect::<Vec<_>>(),
        "refunds": refunds.into_iter().map(|(id, method, amount)| {
            json!({ "creditmemo_id": id, "method": method, "amount": money(amount) })
        }).collect::<Vec<_>>(),
    }))
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct Return {
    pub request_id: String,
    pub order_id: i64,
    pub items: Vec<ItemQty>,
    pub method: String,
    /// `false` when the goods cannot be sold again.
    #[serde(default = "yes")]
    pub restock: bool,
}

/// Takes goods back and pays them out, from any open session. Returns the receipt.
pub async fn take_back(session: i64, back: &Return, username: &str) -> ApiResult<Value> {
    check_request_id(&back.request_id)?;
    if !METHODS.contains(&back.method.as_str()) || back.items.is_empty() {
        return Err(ApiError::bad_request("The items and the method cash, card or transfer are required."));
    }
    let (mut tx, session) = lock(session).await?;
    let hash = digest(&format!("{back:?}"));
    let earlier: Option<(i64, String)> = sqlx::query_as("SELECT order_id, request_hash FROM pos_refunds WHERE request_id = $1")
        .bind(&back.request_id)
        .fetch_optional(&mut *tx)
        .await?;
    if let Some((order, before)) = earlier {
        drop(tx);
        check_repeat(&before, &hash, order)?;
        return receipt(order).await;
    }
    let sold: Option<(String,)> = sqlx::query_as(
        "SELECT o.order_currency_code FROM pos_sales s JOIN sales_orders o ON o.entity_id = s.order_id \
         WHERE s.order_id = $1 AND o.status NOT IN ('canceled', 'closed', 'holded')",
    )
    .bind(back.order_id)
    .fetch_optional(&mut *tx)
    .await?;
    let (code,) = sold.ok_or_else(|| ApiError::bad_request("The order was not sold here or cannot be returned."))?;
    if code != session.currency {
        return Err(ApiError::bad_request("The order was paid in another currency than this drawer's."));
    }
    let refund = fulfilment::Refund {
        items: back.items.clone(),
        shipping_cents: Some(0),
        return_to_stock: if back.restock { back.items.iter().map(|i| i.order_item_id).collect() } else { Vec::new() },
        stock_location: Some(session.location),
        ..Default::default()
    };
    let memo = fulfilment::refund_in(&mut tx, back.order_id, &refund).await?;
    let (amount,): (i64,) = sqlx::query_as("SELECT order_grand_total_cents FROM sales_creditmemos WHERE entity_id = $1")
        .bind(memo)
        .fetch_one(&mut *tx)
        .await?;
    if back.method == "cash" && amount > expected(&mut tx, session.id).await? {
        return Err(ApiError::bad_request("There is not that much cash in the drawer."));
    }
    sqlx::query(
        "INSERT INTO pos_refunds (creditmemo_id, order_id, session_id, request_id, cashier, method, amount_cents, \
         request_hash) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(memo)
    .bind(back.order_id)
    .bind(session.id)
    .bind(&back.request_id)
    .bind(username)
    .bind(&back.method)
    .bind(amount)
    .bind(&hash)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    receipt(back.order_id).await
}
