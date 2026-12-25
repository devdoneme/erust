//! Catalog and cart price rules. Magento has no REST API for catalog rules, so
//! `/V1/catalogRules` is erust's own; `/V1/salesRules` follows Magento's path,
//! with the coupon code and conditions as plain fields of the rule.
use larust_http::axum::extract::Path;
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use serde::Deserialize;

use crate::controllers::catalog_controller::check_date;
use crate::middleware::admin::authorize;
use crate::models::product::money;
use crate::services::{price_rules, ApiError, ApiResult};

const CATALOG_ACL: &str = "Magento_CatalogRule::promo_catalog";
const SALES_ACL: &str = "Magento_SalesRule::quote";

fn yes() -> bool {
    true
}

/// Unknown fields are refused: a misspelt condition would widen the discount.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    name: String,
    #[serde(default = "yes")]
    is_active: bool,
    from_date: Option<String>,
    to_date: Option<String>,
    simple_action: String,
    /// A percentage, an amount of money, or Y for `buy_x_get_y`.
    discount_amount: f64,
    #[serde(default)]
    skus: Vec<String>,
    #[serde(default)]
    category_ids: Vec<i64>,
    #[serde(default)]
    customer_group_ids: Vec<i64>,
    #[serde(default)]
    website_ids: Vec<i64>,
    #[serde(default)]
    sort_order: i64,
    #[serde(default)]
    stop_rules_processing: bool,
    // Cart price rules only.
    coupon_code: Option<String>,
    #[serde(default)]
    discount_qty: i64,
    #[serde(default)]
    discount_step: i64,
    #[serde(default)]
    min_subtotal: f64,
    #[serde(default)]
    uses_per_coupon: i64,
    #[serde(default)]
    uses_per_customer: i64,
}

#[derive(Deserialize)]
pub struct SaveRule {
    rule: Rule,
}

fn cents(value: f64) -> i64 {
    (value * 100.0).round() as i64
}

impl Rule {
    /// Checks what both kinds share and returns the stored amount.
    async fn check(&self, actions: &[&str]) -> ApiResult<i64> {
        if self.name.trim().is_empty() {
            return Err(ApiError::bad_request("A rule name is required."));
        }
        if !actions.contains(&self.simple_action.as_str()) {
            return Err(ApiError::bad_request(format!("simple_action must be one of: {}.", actions.join(", "))));
        }
        let max = if self.simple_action.ends_with("_percent") { 100.0 } else { 1_000_000_000.0 };
        if !(0.0..=max).contains(&self.discount_amount) {
            return Err(ApiError::bad_request("The discount amount is out of range."));
        }
        check_date(self.from_date.as_deref()).await?;
        check_date(self.to_date.as_deref()).await?;
        if let (Some(from), Some(to)) = (&self.from_date, &self.to_date) {
            if from > to {
                return Err(ApiError::bad_request("The end date is before the start date."));
            }
        }
        if self.simple_action != "buy_x_get_y" {
            return Ok(cents(self.discount_amount));
        }
        let whole = self.discount_amount.fract() == 0.0;
        if !whole || !(1.0..=10_000.0).contains(&self.discount_amount) || !(1..=10_000).contains(&self.discount_step) {
            return Err(ApiError::bad_request("buy_x_get_y needs whole discount_step (X) and discount_amount (Y)."));
        }
        Ok(self.discount_amount as i64)
    }
}

fn no_rule() -> ApiError {
    ApiError::not_found("No such rule.")
}

async fn save_catalog(id: Option<i64>, rule: Rule) -> ApiResult<Json<Value>> {
    let amount = rule.check(&["by_percent", "by_fixed", "to_percent", "to_fixed"]).await?;
    if rule.coupon_code.is_some()
        || rule.min_subtotal != 0.0
        || [rule.discount_qty, rule.discount_step, rule.uses_per_coupon, rule.uses_per_customer] != [0; 4]
    {
        return Err(ApiError::bad_request("Coupons, limits and subtotals belong to cart price rules."));
    }
    let query = match id {
        None => "INSERT INTO catalog_rules (name, is_active, from_date, to_date, simple_action, amount, \
            skus, category_ids, sort_order, stop_rules_processing, group_ids, website_ids) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
            RETURNING rule_id",
        Some(_) => "UPDATE catalog_rules SET name = $1, is_active = $2, from_date = $3, to_date = $4, \
            simple_action = $5, amount = $6, skus = $7, category_ids = $8, sort_order = $9, \
            stop_rules_processing = $10, group_ids = $11, website_ids = $12 WHERE rule_id = $13 RETURNING rule_id",
    };
    let mut query = sqlx::query_as::<_, (i64,)>(query)
        .bind(rule.name.trim().to_string())
        .bind(i64::from(rule.is_active))
        .bind(rule.from_date)
        .bind(rule.to_date)
        .bind(rule.simple_action)
        .bind(amount)
        .bind(json!(rule.skus).to_string())
        .bind(json!(rule.category_ids).to_string())
        .bind(rule.sort_order)
        .bind(i64::from(rule.stop_rules_processing))
        .bind(json!(rule.customer_group_ids).to_string())
        .bind(json!(rule.website_ids).to_string());
    if let Some(id) = id {
        query = query.bind(id);
    }
    let (id,) = query.fetch_optional(pool()?).await?.ok_or_else(no_rule)?;
    price_rules::reindex(None).await?;
    load_catalog(id).await
}

async fn save_sales(id: Option<i64>, rule: Rule) -> ApiResult<Json<Value>> {
    let amount = rule.check(&["by_percent", "by_fixed", "cart_fixed", "buy_x_get_y"]).await?;
    let limits = [rule.discount_qty, rule.discount_step, rule.uses_per_coupon, rule.uses_per_customer];
    if limits.iter().any(|v| *v < 0) || !(0.0..=1_000_000_000.0).contains(&rule.min_subtotal) {
        return Err(ApiError::bad_request("Limits and the minimum subtotal cannot be negative."));
    }
    let coupon = rule.coupon_code.map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
    let taken: Option<(i64,)> =
        sqlx::query_as("SELECT rule_id FROM sales_rules WHERE coupon_code = $1 AND rule_id <> $2")
            .bind(&coupon)
            .bind(id.unwrap_or(0))
            .fetch_optional(pool()?)
            .await?;
    if taken.is_some() {
        return Err(ApiError::bad_request("Another rule already uses this coupon code."));
    }
    let query = match id {
        None => "INSERT INTO sales_rules (name, is_active, from_date, to_date, simple_action, amount, \
            skus, category_ids, sort_order, stop_rules_processing, group_ids, website_ids, coupon_code, discount_qty, \
            discount_step, min_subtotal_cents, uses_per_coupon, uses_per_customer) \
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18) RETURNING rule_id",
        Some(_) => "UPDATE sales_rules SET name = $1, is_active = $2, from_date = $3, to_date = $4, \
            simple_action = $5, amount = $6, skus = $7, category_ids = $8, sort_order = $9, \
            stop_rules_processing = $10, group_ids = $11, website_ids = $12, coupon_code = $13, discount_qty = $14, discount_step = $15, \
            min_subtotal_cents = $16, uses_per_coupon = $17, uses_per_customer = $18 \
            WHERE rule_id = $19 RETURNING rule_id",
    };
    let mut query = sqlx::query_as::<_, (i64,)>(query)
        .bind(rule.name.trim().to_string())
        .bind(i64::from(rule.is_active))
        .bind(rule.from_date)
        .bind(rule.to_date)
        .bind(rule.simple_action)
        .bind(amount)
        .bind(json!(rule.skus).to_string())
        .bind(json!(rule.category_ids).to_string())
        .bind(rule.sort_order)
        .bind(i64::from(rule.stop_rules_processing))
        .bind(json!(rule.customer_group_ids).to_string())
        .bind(json!(rule.website_ids).to_string())
        .bind(coupon)
        .bind(rule.discount_qty)
        .bind(rule.discount_step)
        .bind(cents(rule.min_subtotal))
        .bind(rule.uses_per_coupon)
        .bind(rule.uses_per_customer);
    if let Some(id) = id {
        query = query.bind(id);
    }
    let (id,) = query.fetch_optional(pool()?).await?.ok_or_else(no_rule)?;
    load_sales(id).await
}

#[derive(sqlx::FromRow)]
struct Common {
    name: String,
    is_active: i64,
    from_date: Option<String>,
    to_date: Option<String>,
    simple_action: String,
    amount: i64,
    skus: String,
    category_ids: String,
    sort_order: i64,
    stop_rules_processing: i64,
    group_ids: String,
    website_ids: String,
}

async fn load(query: &'static str, id: i64) -> ApiResult<Value> {
    let r: Common = sqlx::query_as(query).bind(id).fetch_optional(pool()?).await?.ok_or_else(no_rule)?;
    let list = |text: &str| serde_json::from_str::<Value>(text).unwrap_or_default();
    Ok(json!({
        "rule_id": id,
        "name": r.name,
        "is_active": r.is_active == 1,
        "from_date": r.from_date,
        "to_date": r.to_date,
        "discount_amount": if r.simple_action == "buy_x_get_y" { r.amount as f64 } else { money(r.amount) },
        "simple_action": r.simple_action,
        "skus": list(&r.skus),
        "category_ids": list(&r.category_ids),
        "customer_group_ids": list(&r.group_ids),
        "website_ids": list(&r.website_ids),
        "sort_order": r.sort_order,
        "stop_rules_processing": r.stop_rules_processing == 1,
    }))
}

async fn load_catalog(id: i64) -> ApiResult<Json<Value>> {
    load(
        "SELECT name, is_active, from_date, to_date, simple_action, amount, skus, category_ids, \
         sort_order, stop_rules_processing, group_ids, website_ids FROM catalog_rules WHERE rule_id = $1",
        id,
    )
    .await
    .map(Json)
}

async fn load_sales(id: i64) -> ApiResult<Json<Value>> {
    let mut rule = load(
        "SELECT name, is_active, from_date, to_date, simple_action, amount, skus, category_ids, \
         sort_order, stop_rules_processing, group_ids, website_ids FROM sales_rules WHERE rule_id = $1",
        id,
    )
    .await?;
    let (coupon, qty, step, minimum, per_coupon, per_customer, used): (Option<String>, i64, i64, i64, i64, i64, i64) =
        sqlx::query_as(
            "SELECT coupon_code, discount_qty, discount_step, min_subtotal_cents, uses_per_coupon, \
             uses_per_customer, times_used FROM sales_rules WHERE rule_id = $1",
        )
        .bind(id)
        .fetch_optional(pool()?)
        .await?
        .ok_or_else(no_rule)?;
    rule["coupon_code"] = json!(coupon);
    rule["discount_qty"] = json!(qty);
    rule["discount_step"] = json!(step);
    rule["min_subtotal"] = json!(money(minimum));
    rule["uses_per_coupon"] = json!(per_coupon);
    rule["uses_per_customer"] = json!(per_customer);
    rule["times_used"] = json!(used);
    Ok(Json(rule))
}

async fn delete(query: &'static str, id: i64) -> ApiResult<()> {
    let removed = sqlx::query(query).bind(id).execute(pool()?).await?;
    if removed.rows_affected() == 0 { Err(no_rule()) } else { Ok(()) }
}

pub async fn create_catalog(headers: HeaderMap, Json(body): Json<SaveRule>) -> ApiResult<Json<Value>> {
    authorize(&headers, CATALOG_ACL).await?;
    save_catalog(None, body.rule).await
}

pub async fn update_catalog(
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(body): Json<SaveRule>,
) -> ApiResult<Json<Value>> {
    authorize(&headers, CATALOG_ACL).await?;
    save_catalog(Some(id), body.rule).await
}

pub async fn show_catalog(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    authorize(&headers, CATALOG_ACL).await?;
    load_catalog(id).await
}

pub async fn delete_catalog(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, CATALOG_ACL).await?;
    delete("DELETE FROM catalog_rules WHERE rule_id = $1", id).await?;
    price_rules::reindex(None).await?;
    Ok(Json(true))
}

pub async fn create_sales(headers: HeaderMap, Json(body): Json<SaveRule>) -> ApiResult<Json<Value>> {
    authorize(&headers, SALES_ACL).await?;
    save_sales(None, body.rule).await
}

pub async fn update_sales(
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(body): Json<SaveRule>,
) -> ApiResult<Json<Value>> {
    authorize(&headers, SALES_ACL).await?;
    save_sales(Some(id), body.rule).await
}

pub async fn show_sales(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    authorize(&headers, SALES_ACL).await?;
    load_sales(id).await
}

pub async fn delete_sales(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, SALES_ACL).await?;
    delete("DELETE FROM sales_rules WHERE rule_id = $1", id).await?;
    Ok(Json(true))
}
