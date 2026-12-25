//! Magento_Reports: every report is one query, its rows shown as JSON or CSV.
//! Days are UTC. Amounts are in the base currency, and canceled orders do not
//! count.
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};

use super::{csv, ApiError, ApiResult};
use crate::models::product::money;

/// (name, columns, query). A column ending in `_cents` is an amount. Queries
/// read the period from `w`: start, stop, unit and most.
type Report = (&'static str, &'static [&'static str], &'static str);

macro_rules! period {
    ($at:literal) => {
        concat!(
            "to_char(to_timestamp(", $at, ") AT TIME ZONE 'UTC', CASE w.unit WHEN 'year' THEN 'YYYY' WHEN 'month' THEN 'YYYY-MM' ELSE 'YYYY-MM-DD' END) AS period"
        )
    };
}

/// Orders placed in the period.
macro_rules! orders {
    () => {
        "FROM w JOIN sales_orders o ON o.created_at >= w.start AND o.created_at < w.stop AND o.status <> 'canceled'"
    };
}

const REPORTS: [Report; 16] = [
    (
        "orders",
        &["period", "currency", "orders", "qty", "subtotal_cents", "discount_cents", "tax_cents", "shipping_cents", "total_cents", "refunded_cents"],
        concat!(
            "SELECT ", period!("o.created_at"), ", o.base_currency_code AS currency, COUNT(*) AS orders, \
             SUM((SELECT SUM(i.qty_ordered - i.qty_canceled) FROM sales_order_items i WHERE i.order_id = o.entity_id)) AS qty, \
             SUM(o.subtotal_cents) AS subtotal_cents, SUM(-o.discount_cents) AS discount_cents, SUM(o.tax_cents) AS tax_cents, \
             SUM(o.shipping_cents) AS shipping_cents, SUM(o.grand_total_cents) AS total_cents, \
             SUM(COALESCE((SELECT SUM(c.grand_total_cents) FROM sales_creditmemos c WHERE c.order_id = o.entity_id), 0)) AS refunded_cents ",
            orders!(), " GROUP BY 1, 2 ORDER BY 1, 2"
        ),
    ),
    (
        "tax",
        &["period", "currency", "orders", "goods_cents", "tax_cents"],
        concat!(
            "SELECT ", period!("o.created_at"), ", o.base_currency_code AS currency, COUNT(*) AS orders, \
             SUM(o.subtotal_cents - o.discount_cents) AS goods_cents, SUM(o.tax_cents) AS tax_cents ",
            orders!(), " AND o.tax_cents > 0 GROUP BY 1, 2 ORDER BY 1, 2"
        ),
    ),
    (
        "invoiced",
        &["period", "currency", "invoices", "subtotal_cents", "discount_cents", "tax_cents", "shipping_cents", "total_cents"],
        concat!(
            "SELECT ", period!("d.created_at"), ", o.base_currency_code AS currency, COUNT(*) AS invoices, SUM(d.subtotal_cents) AS subtotal_cents, \
             SUM(-d.discount_cents) AS discount_cents, SUM(d.tax_cents) AS tax_cents, SUM(d.shipping_cents) AS shipping_cents, \
             SUM(d.grand_total_cents) AS total_cents FROM w JOIN sales_invoices d ON d.created_at >= w.start AND d.created_at < w.stop \
             JOIN sales_orders o ON o.entity_id = d.order_id GROUP BY 1, 2 ORDER BY 1, 2"
        ),
    ),
    (
        "refunds",
        &["period", "currency", "refunds", "subtotal_cents", "shipping_cents", "adjustment_cents", "total_cents"],
        concat!(
            "SELECT ", period!("d.created_at"), ", o.base_currency_code AS currency, COUNT(*) AS refunds, SUM(d.subtotal_cents) AS subtotal_cents, \
             SUM(d.shipping_cents) AS shipping_cents, SUM(d.adjustment_positive_cents - d.adjustment_negative_cents) AS adjustment_cents, \
             SUM(d.grand_total_cents) AS total_cents FROM w JOIN sales_creditmemos d ON d.created_at >= w.start AND d.created_at < w.stop \
             JOIN sales_orders o ON o.entity_id = d.order_id GROUP BY 1, 2 ORDER BY 1, 2"
        ),
    ),
    (
        "shipping",
        &["period", "method", "currency", "orders", "shipping_cents"],
        concat!(
            "SELECT ", period!("o.created_at"), ", o.shipping_method AS method, o.base_currency_code AS currency, COUNT(*) AS orders, \
             SUM(o.shipping_cents) AS shipping_cents ",
            orders!(), " AND o.shipping_method <> '' GROUP BY 1, 2, 3 ORDER BY 1, 2, 3"
        ),
    ),
    (
        "coupons",
        &["coupon", "currency", "orders", "subtotal_cents", "discount_cents", "total_cents"],
        concat!(
            "SELECT upper(o.coupon_code) AS coupon, o.base_currency_code AS currency, COUNT(*) AS orders, SUM(o.subtotal_cents) AS subtotal_cents, \
             SUM(-o.discount_cents) AS discount_cents, SUM(o.grand_total_cents) AS total_cents ",
            orders!(), " AND o.coupon_code <> '' GROUP BY 1, 2 ORDER BY orders DESC, 1 LIMIT 1000"
        ),
    ),
    (
        "bestsellers",
        &["sku", "name", "currency", "qty", "refunded", "total_cents"],
        concat!(
            "SELECT i.sku, MAX(i.name) AS name, o.base_currency_code AS currency, SUM(i.qty_ordered - i.qty_canceled) AS qty, \
             SUM(i.qty_refunded) AS refunded, SUM((i.qty_ordered - i.qty_canceled) * i.price_cents) AS total_cents ",
            orders!(), " JOIN sales_order_items i ON i.order_id = o.entity_id GROUP BY i.sku, 3 ORDER BY qty DESC, i.sku LIMIT 1000"
        ),
    ),
    (
        "low-stock",
        &["sku", "name", "qty"],
        "SELECT p.sku, p.name, online_qty(p.id) AS qty FROM w JOIN products p ON p.type_id IN ('simple', 'virtual', 'downloadable') \
         WHERE online_qty(p.id) <= w.most ORDER BY 3, 1 LIMIT 1000",
    ),
    (
        "downloads",
        &["sku", "name", "link", "purchases", "downloads"],
        concat!(
            "SELECT i.sku, MAX(i.name) AS name, d.title AS link, COUNT(*) AS purchases, SUM(d.downloads_used) AS downloads ",
            orders!(), " JOIN sales_order_items i ON i.order_id = o.entity_id JOIN downloadable_purchases d ON d.order_item_id = i.item_id \
             GROUP BY i.sku, d.title ORDER BY purchases DESC, 1, 3 LIMIT 1000"
        ),
    ),
    (
        "customers",
        &["email", "name", "registered", "currency", "orders", "average_cents", "total_cents"],
        concat!(
            "SELECT lower(o.customer_email) AS email, COALESCE(MAX(c.firstname || ' ' || c.lastname), MAX(CASE WHEN left(o.shipping_address, 1) = '{' \
                THEN concat_ws(' ', o.shipping_address::JSONB->>'firstname', o.shipping_address::JSONB->>'lastname') END), '') AS name, \
             CASE WHEN COUNT(o.customer_id) > 0 THEN 1 ELSE 0 END AS registered, o.base_currency_code AS currency, COUNT(*) AS orders, \
             ROUND(AVG(o.grand_total_cents))::BIGINT AS average_cents, SUM(o.grand_total_cents) AS total_cents ",
            orders!(), " LEFT JOIN customers c ON c.id = o.customer_id WHERE o.customer_email <> '' GROUP BY 1, 4 ORDER BY total_cents DESC, 1 LIMIT 1000"
        ),
    ),
    (
        "new-customers",
        &["period", "customers"],
        concat!(
            "SELECT ", period!("c.created_at"), ", COUNT(*) AS customers FROM w JOIN customers c ON c.created_at >= w.start AND c.created_at < w.stop \
             GROUP BY 1 ORDER BY 1"
        ),
    ),
    // Tills have carts too, with a stock location of their own.
    (
        "abandoned-carts",
        &["updated_at", "email", "name", "products", "qty", "coupon", "subtotal_cents"],
        "SELECT to_char(to_timestamp(q.updated_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS updated_at, COALESCE(c.email::TEXT, q.email) AS email, COALESCE(c.firstname || ' ' || c.lastname, '') AS name, COUNT(*) AS products, \
         SUM(i.qty) AS qty, COALESCE(q.coupon_code, '') AS coupon, SUM(i.qty * p.final_cents) AS subtotal_cents \
         FROM w JOIN quotes q ON q.updated_at >= w.start AND q.updated_at < w.stop AND q.is_active = 1 AND q.stock_location_id = 0 \
         LEFT JOIN customers c ON c.id = q.customer_id JOIN quote_items i ON i.quote_id = q.id \
         JOIN product_prices p ON p.product_id = i.product_id AND p.website_id = q.website_id AND p.group_id = COALESCE(c.group_id, 0) \
         WHERE COALESCE(c.email::TEXT, q.email, '') <> '' GROUP BY q.id, c.id ORDER BY q.updated_at DESC LIMIT 1000",
    ),
    (
        "cart-products",
        &["sku", "name", "price_cents", "carts", "qty"],
        "SELECT p.sku, p.name, p.price_cents, COUNT(DISTINCT q.id) AS carts, SUM(i.qty) AS qty \
         FROM w JOIN quotes q ON q.updated_at >= w.start AND q.updated_at < w.stop AND q.is_active = 1 AND q.stock_location_id = 0 \
         JOIN quote_items i ON i.quote_id = q.id JOIN products p ON p.id = i.product_id GROUP BY p.id ORDER BY carts DESC, p.sku LIMIT 1000",
    ),
    (
        "reviews-products",
        &["sku", "name", "reviews", "approved", "pending", "rating"],
        "SELECT p.sku, p.name, COUNT(*) AS reviews, COUNT(*) FILTER (WHERE r.status = 'approved') AS approved, \
         COUNT(*) FILTER (WHERE r.status = 'pending') AS pending, ROUND(AVG(r.rating) FILTER (WHERE r.status = 'approved'), 2) AS rating \
         FROM reviews r JOIN products p ON p.id = r.product_id GROUP BY p.id ORDER BY reviews DESC, p.sku LIMIT 1000",
    ),
    (
        "reviews-customers",
        &["email", "name", "reviews", "approved", "rating"],
        "SELECT c.email::TEXT AS email, c.firstname || ' ' || c.lastname AS name, COUNT(*) AS reviews, \
         COUNT(*) FILTER (WHERE r.status = 'approved') AS approved, ROUND(AVG(r.rating), 2) AS rating \
         FROM reviews r JOIN customers c ON c.id = r.customer_id GROUP BY c.id ORDER BY reviews DESC, 1 LIMIT 1000",
    ),
    (
        "subscribers",
        &["period", "subscribers"],
        concat!(
            "SELECT ", period!("s.created_at"), ", COUNT(*) AS subscribers FROM w JOIN newsletter_subscribers s ON s.created_at >= w.start \
             AND s.created_at < w.stop AND s.status = 'subscribed' GROUP BY 1 ORDER BY 1"
        ),
    ),
];

pub struct Wanted<'a> {
    /// Days that were checked, both included.
    pub from: &'a str,
    pub to: &'a str,
    /// day, month or year
    pub unit: &'a str,
    /// For `low-stock`: products with at most this many left.
    pub most: i64,
}

fn report(name: &str) -> ApiResult<&'static Report> {
    REPORTS.iter().find(|r| r.0 == name).ok_or_else(|| ApiError::not_found("Unknown report."))
}

/// The rows as objects, with amounts instead of hundredths.
pub async fn rows(name: &str, wanted: &Wanted<'_>) -> ApiResult<Vec<Value>> {
    let (_, columns, query) = report(name)?;
    if !["day", "month", "year"].contains(&wanted.unit) {
        return Err(ApiError::bad_request("by must be day, month or year."));
    }
    // Only the constants above are interpolated; every value is bound.
    let found: Vec<(String,)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "WITH w AS (SELECT unixepoch($1) AS start, unixepoch($2) + 86400 AS stop, $3::TEXT AS unit, $4::BIGINT AS most), found AS ({query}) \
         SELECT row_to_json(found)::TEXT FROM found"
    )))
    .bind(wanted.from)
    .bind(wanted.to)
    .bind(wanted.unit)
    .bind(wanted.most)
    .fetch_all(pool()?)
    .await?;
    Ok(found
        .into_iter()
        .map(|(row,)| {
            let row: Value = serde_json::from_str(&row).unwrap_or_default();
            columns.iter().map(|c| match c.strip_suffix("_cents") {
                Some(amount) => (amount.to_string(), json!(money(row[c].as_i64().unwrap_or(0)))),
                None => (c.to_string(), row[c].clone()),
            }).collect()
        })
        .collect())
}

pub async fn file(name: &str, wanted: &Wanted<'_>) -> ApiResult<String> {
    let columns: Vec<&str> = report(name)?.1.iter().map(|c| c.strip_suffix("_cents").unwrap_or(c)).collect();
    let mut text = csv::line(&columns);
    for row in rows(name, wanted).await? {
        let fields: Vec<String> = columns
            .iter()
            .map(|c| match &row[c] {
                Value::String(words) => csv::plain(words),
                Value::Null => String::new(),
                number => number.to_string(),
            })
            .collect();
        text.push_str(&csv::line(&fields));
    }
    Ok(text)
}
