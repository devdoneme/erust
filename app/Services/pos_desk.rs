//! What a cashier or shop manager needs around a sale: customers, parked
//! sales, past sales and sessions, and reports.
use larust_support::auth::hash_password;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use serde::Deserialize;

use super::{emails, ApiError, ApiResult};
use crate::models::product::money;

/// Digits only, with an optional leading +, so one number has one spelling.
pub fn phone(text: &str) -> Option<String> {
    let kept: String = text.chars().filter(|c| c.is_ascii_digit() || *c == '+').collect();
    let digits = kept.strip_prefix('+').unwrap_or(&kept);
    ((6..=15).contains(&digits.len()) && !digits.contains('+')).then_some(kept)
}

/// Customers whose phone number, email or name contains the text.
pub async fn customers(q: &str) -> ApiResult<Vec<Value>> {
    let q = q.trim();
    if q.len() < 2 {
        return Ok(Vec::new());
    }
    let number = phone(q).unwrap_or_else(|| q.to_string());
    let rows: Vec<(i64, String, String, String, Option<String>, String, i64)> = sqlx::query_as(
        "SELECT c.id, c.firstname, c.lastname, c.email, c.telephone, g.code, \
         (SELECT COUNT(*) FROM sales_orders o WHERE o.customer_id = c.id AND o.status <> 'canceled') \
         FROM customers c JOIN customer_groups g ON g.id = c.group_id \
         WHERE strpos(c.telephone, $1) > 0 OR strpos(lower(c.email COLLATE \"C\"), lower($2)) > 0 \
         OR strpos(lower(c.firstname || ' ' || c.lastname), lower($3)) > 0 ORDER BY c.id DESC LIMIT 20",
    )
    .bind(number)
    .bind(q)
    .bind(q)
    .fetch_all(pool()?)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, first, last, email, telephone, group, orders)| json!({
            "id": id, "name": format!("{first} {last}").trim(), "firstname": first, "lastname": last,
            "telephone": telephone, "group": group,
            "email": if emails::is_placeholder(&email) { "" } else { email.as_str() }, "orders_count": orders,
        }))
        .collect())
}

#[derive(Deserialize)]
pub struct NewCustomer {
    firstname: String,
    #[serde(default)]
    lastname: String,
    #[serde(default)]
    telephone: String,
    #[serde(default)]
    email: String,
}

/// Checks what the cashier typed; returns the email to store and the phone number.
fn contact(new: &NewCustomer) -> ApiResult<(String, Option<String>)> {
    let telephone = match new.telephone.trim() {
        "" => None,
        text => Some(phone(text).ok_or_else(|| ApiError::bad_request("The phone number is not valid."))?),
    };
    let email = new.email.trim();
    if new.firstname.trim().is_empty() || new.firstname.len() + new.lastname.len() > 200 {
        return Err(ApiError::bad_request("A name is required."));
    }
    if !email.is_empty() && (!email.contains('@') || email.len() > 254 || emails::is_placeholder(email)) {
        return Err(ApiError::bad_request("Please enter a valid email address."));
    }
    let email = match (email, &telephone) {
        ("", None) => return Err(ApiError::bad_request("A phone number or an email address is required.")),
        ("", Some(number)) => emails::placeholder(number),
        (email, _) => email.to_string(),
    };
    Ok((email, telephone))
}

/// Changes a customer's name, phone and email, as the cashier sees them.
/// Another customer may not take the same phone number or email.
pub async fn update_customer(id: i64, change: &NewCustomer) -> ApiResult<()> {
    let (email, telephone) = contact(change)?;
    let taken: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM customers WHERE id <> $1 AND (email = $2 OR ($3::TEXT IS NOT NULL AND telephone = $3)) LIMIT 1",
    )
    .bind(id)
    .bind(&email)
    .bind(&telephone)
    .fetch_optional(pool()?)
    .await?;
    if taken.is_some() {
        return Err(ApiError::bad_request("There already is a customer with this phone number or email."));
    }
    let done = sqlx::query("UPDATE customers SET email = $1, firstname = $2, lastname = $3, telephone = $4 WHERE id = $5")
        .bind(&email)
        .bind(change.firstname.trim())
        .bind(change.lastname.trim())
        .bind(&telephone)
        .bind(id)
        .execute(pool()?)
        .await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::not_found("The customer doesn't exist."));
    }
    Ok(())
}

/// An account without a known password. With an email address its owner can
/// claim it through the password reset.
pub async fn add_customer(new: NewCustomer) -> ApiResult<i64> {
    let (email, telephone) = contact(&new)?;
    let (random,): (String,) = sqlx::query_as("SELECT random_hex(32)").fetch_one(pool()?).await?;
    let hash = tokio::task::spawn_blocking(move || hash_password(&random))
        .await
        .map_err(|_| ApiError::bad_request("Could not create the customer."))??;
    let created: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO customers (email, firstname, lastname, password_hash, telephone) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT DO NOTHING RETURNING id",
    )
    .bind(email)
    .bind(new.firstname.trim())
    .bind(new.lastname.trim())
    .bind(hash)
    .bind(telephone)
    .fetch_optional(pool()?)
    .await?;
    created.map(|(id,)| id).ok_or_else(|| ApiError::bad_request("There already is a customer with this phone number or email."))
}

#[derive(Deserialize)]
pub struct Park {
    label: String,
    /// Kept as the screen sent it; prices are asked for again later.
    content: Value,
}

pub async fn park(register: i64, wanted: &Park, username: &str) -> ApiResult<i64> {
    let content = wanted.content.to_string();
    if wanted.label.len() > 200 || content.len() > 100_000 || !wanted.content.is_object() {
        return Err(ApiError::bad_request("The sale cannot be parked."));
    }
    let saved: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO pos_parked (register_id, label, content, username) \
         SELECT id, $1, $2, $3 FROM pos_registers WHERE id = $4 RETURNING id",
    )
    .bind(wanted.label.trim())
    .bind(content)
    .bind(username)
    .bind(register)
    .fetch_optional(pool()?)
    .await?;
    saved.map(|(id,)| id).ok_or_else(|| ApiError::not_found("The register doesn't exist."))
}

pub async fn parked(register: i64) -> ApiResult<Vec<Value>> {
    let rows: Vec<(i64, String, String, i64)> = sqlx::query_as(
        "SELECT id, label, username, created_at FROM pos_parked WHERE register_id = $1 ORDER BY id LIMIT 200",
    )
    .bind(register)
    .fetch_all(pool()?)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, label, username, at)| json!({ "id": id, "label": label, "username": username, "created_at": at }))
        .collect())
}

/// Removes a parked sale and returns it, so only one till can continue it.
pub async fn unpark(id: i64) -> ApiResult<Value> {
    let (content,): (String,) = sqlx::query_as("DELETE FROM pos_parked WHERE id = $1 RETURNING content")
        .bind(id)
        .fetch_optional(pool()?)
        .await?
        .ok_or_else(|| ApiError::not_found("The parked sale has already been taken."))?;
    Ok(serde_json::from_str(&content).unwrap_or_default())
}

/// Throws away a parked sale nobody will take.
pub async fn discard(id: i64) -> ApiResult<()> {
    let gone = sqlx::query("DELETE FROM pos_parked WHERE id = $1").bind(id).execute(pool()?).await?;
    if gone.rows_affected() == 0 {
        return Err(ApiError::not_found("The parked sale has already been taken."));
    }
    Ok(())
}

/// Sales, newest first, 50 at a time. `q` is a receipt number, or part of a
/// phone number or email; `before` asks for the page older than that receipt.
pub async fn sales(register: Option<i64>, q: &str, before: Option<i64>) -> ApiResult<Vec<Value>> {
    let q = q.trim();
    let rows: Vec<(i64, i64, String, String, i64, String, String, String, i64)> = sqlx::query_as(
        "SELECT o.entity_id, o.created_at, s.cashier, r.name, o.order_grand_total_cents, o.order_currency_code, o.status, \
         TRIM(COALESCE(c.firstname || ' ' || c.lastname, '')), \
         COALESCE((SELECT SUM(f.amount_cents)::BIGINT FROM pos_refunds f WHERE f.order_id = o.entity_id), 0) \
         FROM pos_sales s JOIN sales_orders o ON o.entity_id = s.order_id JOIN pos_sessions x ON x.id = s.session_id \
         JOIN pos_registers r ON r.id = x.register_id LEFT JOIN customers c ON c.id = o.customer_id \
         WHERE ($1 IS NULL OR r.id = $2) AND ($3 = '' OR CAST(o.entity_id AS TEXT) = $4 \
            OR strpos(COALESCE(c.telephone, ''), $5) > 0 OR strpos(lower(o.customer_email), lower($6)) > 0) \
            AND ($7 IS NULL OR o.entity_id < $8) \
         ORDER BY o.entity_id DESC LIMIT 50",
    )
    .bind(register)
    .bind(register)
    .bind(q)
    .bind(q)
    .bind(q)
    .bind(q)
    .bind(before)
    .bind(before)
    .fetch_all(pool()?)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, at, cashier, register, total, code, status, customer, refunded)| json!({
            "order_id": id, "created_at": at, "cashier": cashier, "register": register, "grand_total": money(total),
            "currency_code": code, "status": status, "customer": customer, "refunded": money(refunded),
        }))
        .collect())
}

pub async fn sessions(register: Option<i64>) -> ApiResult<Vec<Value>> {
    let rows: Vec<(i64, String, String, String, i64, Option<i64>, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT x.id, r.name, x.currency_code, x.opened_by, x.opened_at, x.closed_at, x.expected_cents, x.counted_cents \
         FROM pos_sessions x JOIN pos_registers r ON r.id = x.register_id WHERE ($1 IS NULL OR r.id = $2) \
         ORDER BY x.id DESC LIMIT 50",
    )
    .bind(register)
    .bind(register)
    .fetch_all(pool()?)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, register, code, by, opened, closed, expected, counted)| json!({
            "id": id, "register": register, "currency_code": code, "opened_by": by, "opened_at": opened,
            "closed_at": closed, "counted_cash": counted.map(money),
            "difference": counted.zip(expected).map(|(c, e)| money(c - e)),
        }))
        .collect())
}

/// Sales between two days, both included, as counted at each register's own
/// time. A refund belongs to the day it was paid out.
const SALES: &str = "FROM pos_sales s JOIN sales_orders o ON o.entity_id = s.order_id \
    JOIN pos_sessions x ON x.id = s.session_id JOIN pos_registers r ON r.id = x.register_id \
    WHERE o.created_at >= unixepoch($1) - r.utc_offset_minutes * 60 \
    AND o.created_at < unixepoch($2) + 86400 - r.utc_offset_minutes * 60";
const REFUNDS: &str = "FROM pos_refunds f JOIN sales_creditmemos m ON m.entity_id = f.creditmemo_id \
    JOIN pos_sessions x ON x.id = f.session_id JOIN pos_registers r ON r.id = x.register_id \
    WHERE m.created_at >= unixepoch($1) - r.utc_offset_minutes * 60 \
    AND m.created_at < unixepoch($2) + 86400 - r.utc_offset_minutes * 60";

/// Amounts per currency: they cannot be added up.
pub async fn report(from: &str, to: &str) -> ApiResult<Value> {
    let mut found = json!({ "from": from, "to": to });
    // (name, key of a sale, key of a refund); constants only, nothing from the request.
    let groups = [
        ("by_day", "day_of(o.created_at + r.utc_offset_minutes * 60)",
            "day_of(m.created_at + r.utc_offset_minutes * 60)"),
        ("by_register", "r.name", "r.name"),
        ("by_cashier", "s.cashier", "f.cashier"),
    ];
    for (name, sold, refunded) in groups {
        let rows: Vec<(String, String, i64, i64, i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT k, code, SUM(n)::BIGINT, SUM(total)::BIGINT, SUM(discount)::BIGINT, SUM(back)::BIGINT FROM ( \
             SELECT {sold} AS k, x.currency_code AS code, 1 AS n, o.order_grand_total_cents AS total, \
                o.order_discount_cents AS discount, 0 AS back {SALES} \
             UNION ALL SELECT {refunded}, x.currency_code, 0, 0, 0, f.amount_cents {REFUNDS}) \
             GROUP BY k, code ORDER BY k, code"
        )))
        .bind(from)
        .bind(to)
        .fetch_all(pool()?)
        .await?;
        found[name] = rows
            .into_iter()
            .map(|(key, code, count, total, discount, back)| json!({
                "name": key, "currency_code": code, "sales_count": count, "sales_total": money(total),
                "discount_total": money(discount), "refund_total": money(back), "net_total": money(total - back),
            }))
            .collect();
    }
    let methods: Vec<(String, String, i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT k, code, SUM(paid)::BIGINT, SUM(back)::BIGINT FROM ( \
         SELECT p.method AS k, x.currency_code AS code, p.amount_cents AS paid, 0 AS back \
         FROM pos_payments p JOIN (SELECT s.order_id, s.session_id {SALES}) y ON y.order_id = p.order_id \
         JOIN pos_sessions x ON x.id = y.session_id \
         UNION ALL SELECT f.method, x.currency_code, 0, f.amount_cents {REFUNDS}) GROUP BY k, code ORDER BY k, code"
    )))
    .bind(from)
    .bind(to)
    .fetch_all(pool()?)
    .await?;
    found["by_method"] = methods
        .into_iter()
        .map(|(method, code, paid, back)| json!({
            "name": method, "currency_code": code, "paid": money(paid), "refunded": money(back), "net_total": money(paid - back),
        }))
        .collect();
    let products: Vec<(String, String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT i.sku, MAX(i.name), SUM(i.qty_ordered)::BIGINT AS sold FROM sales_order_items i \
         JOIN (SELECT o.entity_id {SALES}) y ON y.entity_id = i.order_id GROUP BY i.sku ORDER BY sold DESC, i.sku LIMIT 20"
    )))
    .bind(from)
    .bind(to)
    .fetch_all(pool()?)
    .await?;
    found["top_products"] =
        products.into_iter().map(|(sku, name, qty)| json!({ "sku": sku, "name": name, "qty": qty })).collect();
    Ok(found)
}
