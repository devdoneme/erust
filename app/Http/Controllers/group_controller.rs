//! Customer groups, tier prices and shipping table rates. Tier prices use
//! Magento's paths; the group assignment and table rate paths are erust's.
use larust_http::axum::extract::Path;
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use crate::middleware::admin::authorize;
use crate::models::product::money;
use crate::services::{methods, price_rules, store, ApiError, ApiResult};

const GROUPS: &str = "Magento_Customer::group";
const PRODUCTS: &str = "Magento_Catalog::products";
const SHIPPING: &str = "Magento_Shipping::config_shipping";
const ALL_GROUPS: &str = "ALL GROUPS";

fn cents(value: f64) -> i64 {
    (value * 100.0).round() as i64
}

fn is_money(value: f64) -> bool {
    (0.0..=1_000_000_000.0).contains(&value)
}

/// GET /V1/customerGroups/search - all groups; there are only a few.
pub async fn list(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, GROUPS).await?;
    let rows: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT g.id, g.code::TEXT, (SELECT COUNT(*) FROM customers c WHERE c.group_id = g.id) FROM customer_groups g ORDER BY g.id",
    )
    .fetch_all(pool()?)
    .await?;
    let items: Vec<Value> = rows.iter().map(|(id, code, customers)| json!({ "id": id, "code": code, "customers": customers })).collect();
    Ok(Json(json!({ "total_count": items.len(), "items": items })))
}

#[derive(Deserialize)]
pub struct SaveGroup {
    group: Group,
}

#[derive(Deserialize)]
struct Group {
    code: String,
}

fn check_code(code: &str) -> ApiResult<&str> {
    let code = code.trim();
    if code.is_empty() || code.chars().count() > 32 || code.eq_ignore_ascii_case(ALL_GROUPS) {
        return Err(ApiError::bad_request("A group code of 1 to 32 characters is required."));
    }
    Ok(code)
}

/// PUT /V1/customerGroups/{id} - a new name. Group 0 is for visitors who are
/// not signed in and stays as it is.
pub async fn rename(headers: HeaderMap, Path(id): Path<i64>, Json(body): Json<SaveGroup>) -> ApiResult<Json<Value>> {
    authorize(&headers, GROUPS).await?;
    let code = check_code(&body.group.code)?;
    let done = sqlx::query("UPDATE customer_groups SET code = $1 WHERE id = $2 AND id > 0").bind(code).bind(id).execute(pool()?).await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::not_found("No such customer group."));
    }
    Ok(Json(json!({ "id": id, "code": code })))
}

/// DELETE /V1/customerGroups/{id} - its customers go to General, group 1.
pub async fn delete(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, GROUPS).await?;
    if id == 0 || id == 1 {
        return Err(ApiError::bad_request("This group is needed and cannot be deleted."));
    }
    let mut tx = pool()?.begin().await?;
    // A rule whose last group went away would be for everybody.
    let rules: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM (SELECT name, group_ids FROM catalog_rules UNION ALL SELECT name, group_ids FROM sales_rules) r \
         WHERE $1 IN (SELECT value::BIGINT FROM jsonb_array_elements_text(r.group_ids::JSONB)) ORDER BY name LIMIT 5",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    if !rules.is_empty() {
        let names: Vec<String> = rules.into_iter().map(|r| r.0).collect();
        return Err(ApiError::bad_request(format!("Price rules use this group: {}.", names.join(", "))));
    }
    for query in [
        "UPDATE customers SET group_id = 1 WHERE group_id = $1",
        "DELETE FROM tier_prices WHERE group_id = $1",
        "DELETE FROM catalogrule_product_price WHERE group_id = $1",
    ] {
        sqlx::query(query).bind(id).execute(&mut *tx).await?;
    }
    let done = sqlx::query("DELETE FROM customer_groups WHERE id = $1").bind(id).execute(&mut *tx).await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::not_found("No such customer group."));
    }
    tx.commit().await?;
    Ok(Json(true))
}

pub async fn create(headers: HeaderMap, Json(body): Json<SaveGroup>) -> ApiResult<Json<Value>> {
    authorize(&headers, GROUPS).await?;
    let code = check_code(&body.group.code)?;
    let (id,): (i64,) =
        sqlx::query_as("INSERT INTO customer_groups (code) VALUES ($1) ON CONFLICT (code) DO NOTHING RETURNING id")
            .bind(code)
            .fetch_optional(pool()?)
            .await?
            .ok_or_else(|| ApiError::bad_request("Customer Group already exists."))?;
    // Rules without a group restriction cover the new group too.
    price_rules::reindex(None).await?;
    Ok(Json(json!({ "id": id, "code": code })))
}

#[derive(Deserialize)]
pub struct Assign {
    group_id: i64,
}

/// PUT /V1/customers/{id}/group
pub async fn assign(headers: HeaderMap, Path(id): Path<i64>, Json(body): Json<Assign>) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Customer::manage").await?;
    let known: Option<(i64,)> = sqlx::query_as("SELECT id FROM customer_groups WHERE id = $1 AND id > 0")
        .bind(body.group_id)
        .fetch_optional(pool()?)
        .await?;
    if known.is_none() {
        return Err(ApiError::bad_request("No such customer group."));
    }
    let done = sqlx::query("UPDATE customers SET group_id = $1 WHERE id = $2")
        .bind(body.group_id)
        .bind(id)
        .execute(pool()?)
        .await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::not_found("No such customer."));
    }
    Ok(Json(true))
}

#[derive(Deserialize)]
pub struct TierPrices {
    prices: Vec<TierPrice>,
}

#[derive(Deserialize)]
struct TierPrice {
    sku: String,
    /// A group code, or "ALL GROUPS".
    customer_group: String,
    quantity: i64,
    #[serde(default)]
    price: f64,
    #[serde(default)]
    price_type: String,
}

impl TierPrice {
    /// (product id, group id); the group is -1 for all of them.
    async fn ids(&self, tx: &mut sqlx::Transaction<'_, sqlx::Any>) -> ApiResult<(i64, i64)> {
        let (product,): (i64,) = sqlx::query_as("SELECT id FROM products WHERE sku = $1 AND type_id <> 'bundle'")
            .bind(&self.sku)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| ApiError::bad_request(format!("No product with SKU {} takes tier prices.", self.sku)))?;
        if self.customer_group.eq_ignore_ascii_case(ALL_GROUPS) {
            return Ok((product, -1));
        }
        let (group,): (i64,) = sqlx::query_as("SELECT id FROM customer_groups WHERE code = $1")
            .bind(&self.customer_group)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| ApiError::bad_request(format!("No customer group {}.", self.customer_group)))?;
        Ok((product, group))
    }
}

/// POST /V1/products/tier-prices - adds or replaces; all of them or none.
/// Magento answers with a list of failures, so success is an empty list.
pub async fn save_tier_prices(headers: HeaderMap, Json(body): Json<TierPrices>) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, PRODUCTS).await?;
    let mut tx = pool()?.begin().await?;
    for p in &body.prices {
        let valid = match p.price_type.as_str() {
            "fixed" => is_money(p.price),
            "discount" => (0.0..=100.0).contains(&p.price),
            _ => return Err(ApiError::bad_request("price_type must be fixed or discount.")),
        };
        if !valid || !(1..=10_000).contains(&p.quantity) {
            return Err(ApiError::bad_request(format!("The tier price of {} is out of range.", p.sku)));
        }
        let (product, group) = p.ids(&mut tx).await?;
        sqlx::query(
            "INSERT INTO tier_prices (product_id, group_id, qty, price_type, amount) VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (product_id, group_id, qty) DO UPDATE SET \
             price_type = excluded.price_type, amount = excluded.amount",
        )
        .bind(product)
        .bind(group)
        .bind(p.quantity)
        .bind(&p.price_type)
        .bind(cents(p.price))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(Vec::new()))
}

pub async fn delete_tier_prices(headers: HeaderMap, Json(body): Json<TierPrices>) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, PRODUCTS).await?;
    let mut tx = pool()?.begin().await?;
    for p in &body.prices {
        let (product, group) = p.ids(&mut tx).await?;
        let gone = sqlx::query("DELETE FROM tier_prices WHERE product_id = $1 AND group_id = $2 AND qty = $3")
            .bind(product)
            .bind(group)
            .bind(p.quantity)
            .execute(&mut *tx)
            .await?;
        if gone.rows_affected() == 0 {
            return Err(ApiError::not_found(format!("{} has no such tier price.", p.sku)));
        }
    }
    tx.commit().await?;
    Ok(Json(Vec::new()))
}

#[derive(Deserialize)]
pub struct Skus {
    skus: Vec<String>,
}

pub async fn tier_prices(headers: HeaderMap, Json(body): Json<Skus>) -> ApiResult<Json<Value>> {
    authorize(&headers, PRODUCTS).await?;
    let rows: Vec<(String, Option<String>, i64, String, i64)> = sqlx::query_as(
        "SELECT p.sku, g.code, t.qty, t.price_type, t.amount FROM tier_prices t \
         JOIN products p ON p.id = t.product_id LEFT JOIN customer_groups g ON g.id = t.group_id \
         WHERE p.sku IN (SELECT value FROM jsonb_array_elements_text($1::JSONB)) ORDER BY p.id, t.group_id, t.qty",
    )
    .bind(json!(body.skus).to_string())
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(sku, group, qty, kind, amount)| json!({
        "sku": sku, "customer_group": group.unwrap_or_else(|| ALL_GROUPS.into()),
        "quantity": qty, "price_type": kind, "price": money(amount),
    })).collect()))
}

#[derive(Deserialize)]
pub struct TableRates {
    rates: Vec<TableRate>,
}

#[derive(Deserialize)]
struct TableRate {
    country_id: String,
    postcode: String,
    min_subtotal: f64,
    price: f64,
}

/// PUT /V1/shipping/tablerates - replaces the whole table, like Magento's import.
pub async fn save_table_rates(headers: HeaderMap, Json(body): Json<TableRates>) -> ApiResult<Json<bool>> {
    authorize(&headers, SHIPPING).await?;
    let mut tx = pool()?.begin().await?;
    sqlx::query("DELETE FROM shipping_tablerates").execute(&mut *tx).await?;
    for rate in &body.rates {
        let (country, postcode) = (rate.country_id.trim(), rate.postcode.trim());
        if country.is_empty() || postcode.is_empty() || !is_money(rate.min_subtotal) || !is_money(rate.price) {
            return Err(ApiError::bad_request("Every rate needs a country and postcode ('*' for any) and valid amounts."));
        }
        let added = sqlx::query(
            "INSERT INTO shipping_tablerates (country_id, postcode, min_subtotal_cents, price_cents) \
             VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
        )
        .bind(country)
        .bind(postcode)
        .bind(cents(rate.min_subtotal))
        .bind(cents(rate.price))
        .execute(&mut *tx)
        .await?;
        if added.rows_affected() == 0 {
            return Err(ApiError::bad_request(format!("Duplicate rate for {country} {postcode}.")));
        }
    }
    tx.commit().await?;
    Ok(Json(true))
}

#[derive(Deserialize)]
pub struct OneRate {
    /// The one to change; a new one without.
    id: Option<i64>,
    #[serde(flatten)]
    rate: TableRate,
}

/// PUT /admin/table-rates - adds or changes one.
pub async fn save_table_rate(headers: HeaderMap, Json(body): Json<OneRate>) -> ApiResult<Json<bool>> {
    authorize(&headers, SHIPPING).await?;
    let rate = &body.rate;
    let place = methods::TablePlace::read(&rate.country_id, &rate.postcode).map_err(|why| ApiError::bad_request(format!("Table rate: {why}")))?;
    if !is_money(rate.min_subtotal) || !is_money(rate.price) {
        return Err(ApiError::bad_request("Every rate needs a country and postcode ('*' for any) and valid amounts."));
    }
    let mut tx = pool()?.begin().await?;
    if let Some(id) = body.id {
        let done = sqlx::query("UPDATE shipping_tablerates SET country_id = $1, postcode = $2, min_subtotal_cents = $3, price_cents = $4 WHERE id = $5")
            .bind(&place.country)
            .bind(&place.postcode)
            .bind(cents(rate.min_subtotal))
            .bind(cents(rate.price))
            .bind(id)
            .execute(&mut *tx)
            .await?;
        if done.rows_affected() == 0 {
            return Err(ApiError::not_found("The rate doesn't exist any more."));
        }
    } else if !methods::save_table_rate(&mut tx, &place, cents(rate.min_subtotal), cents(rate.price)).await? {
        return Err(ApiError::bad_request("There is already a rate for this place."));
    }
    tx.commit().await?;
    Ok(Json(true))
}

pub async fn delete_table_rate(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, SHIPPING).await?;
    let done = sqlx::query("DELETE FROM shipping_tablerates WHERE id = $1").bind(id).execute(pool()?).await?;
    if done.rows_affected() == 0 { Err(ApiError::not_found("The rate doesn't exist any more.")) } else { Ok(Json(true)) }
}

/// GET /admin/table-rates - and whether shoppers are offered them.
pub async fn admin_table_rates(headers: HeaderMap) -> ApiResult<Json<Value>> {
    let Json(rates) = table_rates(headers).await?;
    let offered = methods::carriers(&*store::current().await?).iter().any(|c| c.0 == "tablerate");
    Ok(Json(json!({ "rates": rates, "offered": offered })))
}

pub async fn table_rates(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, SHIPPING).await?;
    let rows: Vec<(i64, String, String, i64, i64)> = sqlx::query_as(
        "SELECT id, country_id::TEXT, postcode::TEXT, min_subtotal_cents, price_cents FROM shipping_tablerates \
         ORDER BY country_id, postcode, min_subtotal_cents",
    )
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(id, country, postcode, min, price)| json!({
        "id": id, "country_id": country, "postcode": postcode, "min_subtotal": money(min), "price": money(price),
    })).collect()))
}
