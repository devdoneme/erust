//! Websites, store groups, store views, scoped settings and currency rates.
//! Magento's REST API only reads these; the writing routes are erust's own.
use larust_http::axum::http::header::SET_COOKIE;
use larust_http::axum::http::{HeaderMap, HeaderValue};
use larust_http::axum::extract::Path;
use larust_http::axum::response::{IntoResponse, Redirect, Response};
use larust_http::axum::{Form, Json};
use larust_http::session::Session;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use crate::middleware::admin::authorize;
use crate::services::{captcha, currency, methods, opensearch, price_rules, store, ApiError, ApiResult};

const STORES: &str = "Magento_Backend::store";
const CONFIG: &str = "Magento_Config::config";
const RATES: &str = "Magento_CurrencySymbol::currency_rates";

/// `[a-z][a-z0-9_]*`, as in Magento. The codes with a meaning in URLs are taken.
fn check_code(code: &str) -> ApiResult<()> {
    let valid = code.len() <= 32
        && code.starts_with(|c: char| c.is_ascii_lowercase())
        && code.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !valid || code == "all" || code == "admin" {
        return Err(ApiError::bad_request("A code has lowercase letters, digits and _ only, and is not all or admin."));
    }
    Ok(())
}

fn check_name(name: &str) -> ApiResult<&str> {
    match name.trim() {
        "" => Err(ApiError::bad_request("A name is required.")),
        name => Ok(name),
    }
}

fn taken() -> ApiError {
    ApiError::bad_request("This code is already in use.")
}

pub async fn websites(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, STORES).await?;
    let rows: Vec<(i64, String, String, i64, i64, i64)> =
        sqlx::query_as("SELECT id, code, name, default_group_id, sort_order, is_default FROM websites ORDER BY sort_order, id")
            .fetch_all(pool()?)
            .await?;
    Ok(Json(rows.into_iter().map(|(id, code, name, group, order, default)| {
        json!({ "id": id, "code": code, "name": name, "default_group_id": group, "sort_order": order, "is_default": default == 1 })
    }).collect()))
}

pub async fn groups(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, STORES).await?;
    let rows: Vec<(i64, i64, String, String, i64, i64)> = sqlx::query_as(
        "SELECT id, website_id, code, name, root_category_id, default_store_id FROM store_groups ORDER BY id",
    )
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(id, website, code, name, root, store)| {
        json!({ "id": id, "website_id": website, "code": code, "name": name,
            "root_category_id": root, "default_store_id": store })
    }).collect()))
}

pub async fn views(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, STORES).await?;
    let rows: Vec<(i64, String, String, i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT id, code, name, website_id, group_id, is_active, sort_order FROM stores ORDER BY sort_order, id",
    )
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(id, code, name, website, group, active, order)| {
        json!({ "id": id, "code": code, "name": name, "website_id": website,
            "store_group_id": group, "is_active": active, "sort_order": order })
    }).collect()))
}

/// GET /V1/store/storeConfigs - the resolved settings of every active store.
pub async fn store_configs(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, STORES).await?;
    let codes: Vec<(String,)> =
        sqlx::query_as("SELECT code FROM stores WHERE id > 0 AND is_active = 1 ORDER BY sort_order, id")
            .fetch_all(pool()?)
            .await?;
    let mut configs = Vec::with_capacity(codes.len());
    for (code,) in codes {
        let s = store::named(&code).await?;
        configs.push(json!({
            "id": s.id,
            "code": s.code,
            "website_id": s.website_id,
            "locale": s.config("general/locale/code").unwrap_or("en_US"),
            "base_currency_code": s.base,
            "default_display_currency_code": s.default_currency,
            "base_url": s.config("web/unsecure/base_url"),
        }));
    }
    Ok(Json(json!(configs)))
}

#[derive(Deserialize)]
pub struct SaveWebsite {
    website: NewWebsite,
}

#[derive(Deserialize)]
struct NewWebsite {
    code: String,
    name: String,
    #[serde(default)]
    sort_order: i64,
}

/// A website needs a group and a store view before it can be visited.
pub async fn create_website(headers: HeaderMap, Json(body): Json<SaveWebsite>) -> ApiResult<Json<i64>> {
    authorize(&headers, STORES).await?;
    let NewWebsite { code, name, sort_order } = body.website;
    check_code(&code)?;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO websites (code, name, sort_order) VALUES ($1, $2, $3) \
         ON CONFLICT (code) DO NOTHING RETURNING id",
    )
    .bind(&code)
    .bind(check_name(&name)?)
    .bind(sort_order)
    .fetch_optional(pool()?)
    .await?
    .ok_or_else(taken)?;
    // Rules without a website restriction cover the new one too.
    price_rules::reindex(None).await?;
    Ok(Json(id))
}

#[derive(Deserialize)]
pub struct ChangeWebsite {
    website: WebsiteChanges,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebsiteChanges {
    name: Option<String>,
    sort_order: Option<i64>,
    default_group_id: Option<i64>,
    /// Only `true`: another website takes its place.
    #[serde(default)]
    is_default: bool,
}

/// PUT /V1/store/websites/{id}
pub async fn update_website(headers: HeaderMap, Path(id): Path<i64>, Json(body): Json<ChangeWebsite>) -> ApiResult<Json<bool>> {
    authorize(&headers, STORES).await?;
    let w = body.website;
    if let Some(name) = &w.name {
        check_name(name)?;
    }
    let mut tx = pool()?.begin().await?;
    let done = sqlx::query(
        "UPDATE websites SET name = COALESCE($1, name), sort_order = COALESCE($2, sort_order), \
         default_group_id = COALESCE($3, default_group_id) WHERE id = $4 AND id > 0",
    )
    .bind(w.name.as_deref().map(str::trim))
    .bind(w.sort_order)
    .bind(w.default_group_id)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::not_found("No such website."));
    }
    if w.is_default {
        sqlx::query("UPDATE websites SET is_default = CASE WHEN id = $1 THEN 1 ELSE 0 END").bind(id).execute(&mut *tx).await?;
    }
    // Every address without a store of its own opens the default one.
    if w.is_default || w.default_group_id.is_some() {
        let (own, open): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(g.id), COUNT(s.id) FROM websites w LEFT JOIN store_groups g ON g.id = w.default_group_id AND g.website_id = w.id \
             LEFT JOIN stores s ON s.id = g.default_store_id AND s.is_active = 1 AND s.id > 0 WHERE w.id = $1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if own == 0 {
            return Err(ApiError::bad_request("The default group must be one of this website."));
        }
        if open == 0 {
            return Err(ApiError::bad_request("The default group needs an active store view first."));
        }
    }
    tx.commit().await?;
    Ok(Json(true))
}

/// DELETE /V1/store/websites/{id} - once it has no groups.
pub async fn delete_website(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, STORES).await?;
    let mut tx = pool()?.begin().await?;
    let found: Option<(i64, i64)> = sqlx::query_as(
        "SELECT is_default, (SELECT COUNT(*) FROM store_groups g WHERE g.website_id = w.id) FROM websites w WHERE id = $1 AND id > 0 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    match found {
        None => return Err(ApiError::not_found("No such website.")),
        Some((1, _)) => return Err(ApiError::bad_request("The default website cannot be deleted.")),
        Some((_, 0)) => {}
        Some(_) => return Err(ApiError::bad_request("Delete its groups first.")),
    }
    for query in [
        "DELETE FROM product_websites WHERE website_id = $1",
        "DELETE FROM product_website_prices WHERE website_id = $1",
        "DELETE FROM product_alerts WHERE website_id = $1",
        "DELETE FROM core_config_data WHERE scope = 'websites' AND scope_id = $1",
        "DELETE FROM websites WHERE id = $1",
    ] {
        sqlx::query(query).bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    price_rules::reindex(None).await?;
    Ok(Json(true))
}

/// DELETE /V1/store/storeGroups/{id} - once it has no store views.
pub async fn delete_group(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, STORES).await?;
    let mut tx = pool()?.begin().await?;
    let found: Option<(i64, i64)> = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM stores s WHERE s.group_id = g.id), \
         (SELECT COUNT(*) FROM store_groups o JOIN websites w ON w.id = o.website_id AND w.default_group_id = g.id WHERE o.id <> g.id) \
         FROM store_groups g WHERE id = $1 AND id > 0 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    match found {
        None => return Err(ApiError::not_found("No such store group.")),
        Some((0, 0)) => {}
        Some((0, _)) => return Err(ApiError::bad_request("It is its website's default group. Choose another one first.")),
        Some(_) => return Err(ApiError::bad_request("Delete its store views first.")),
    }
    sqlx::query("UPDATE websites SET default_group_id = 0 WHERE default_group_id = $1").bind(id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM store_groups WHERE id = $1").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(true))
}

/// DELETE /V1/store/storeViews/{id} - with its own texts and settings. One
/// that was in use stays, for its orders; it can be disabled.
pub async fn delete_view(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, STORES).await?;
    let mut tx = pool()?.begin().await?;
    let found: Option<(i64, i64, i64)> = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM store_groups g WHERE g.default_store_id = s.id AND EXISTS (SELECT 1 FROM stores o WHERE o.group_id = g.id AND o.id <> s.id)), \
         (SELECT COUNT(*) FROM websites w JOIN store_groups g ON g.id = w.default_group_id WHERE w.is_default = 1 AND g.default_store_id = s.id), \
         (SELECT COUNT(*) FROM (SELECT store_id FROM sales_orders UNION ALL SELECT store_id FROM quotes UNION ALL SELECT store_id FROM customers \
            UNION ALL SELECT store_id FROM pos_registers UNION ALL SELECT store_id FROM contact_messages) u WHERE u.store_id = s.id) \
         FROM stores s WHERE id = $1 AND id > 0 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    match found {
        None => return Err(ApiError::not_found("No such store view.")),
        Some((0, 0, 0)) => {}
        Some((0, 0, _)) => return Err(ApiError::bad_request("It has orders, carts, customers, tills or messages. Disable it instead.")),
        Some(_) => return Err(ApiError::bad_request("It is a default store view. Choose another one first.")),
    }
    for query in [
        "DELETE FROM product_store_values WHERE store_id = $1",
        "DELETE FROM category_store_values WHERE store_id = $1",
        "DELETE FROM cms_pages WHERE store_id = $1",
        "DELETE FROM cms_blocks WHERE store_id = $1",
        "DELETE FROM variables WHERE store_id = $1",
        "DELETE FROM url_rewrites WHERE store_id = $1",
        "DELETE FROM checkout_agreements WHERE store_id = $1",
        "DELETE FROM search_synonyms WHERE store_id = $1",
        "DELETE FROM core_config_data WHERE scope = 'stores' AND scope_id = $1",
        "UPDATE store_groups SET default_store_id = 0 WHERE default_store_id = $1",
        "DELETE FROM stores WHERE id = $1",
    ] {
        sqlx::query(query).bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Json(true))
}

async fn check_root(id: i64) -> ApiResult<()> {
    let found: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM categories WHERE id = $1").bind(id).fetch_optional(pool()?).await?;
    found.map(|_| ()).ok_or_else(|| ApiError::bad_request("The root category does not exist."))
}

#[derive(Deserialize)]
pub struct SaveGroup {
    group: NewGroup,
}

#[derive(Deserialize)]
struct NewGroup {
    website_id: i64,
    code: String,
    name: String,
    root_category_id: i64,
}

/// The first group of a website becomes its default.
pub async fn create_group(headers: HeaderMap, Json(body): Json<SaveGroup>) -> ApiResult<Json<i64>> {
    authorize(&headers, STORES).await?;
    let g = body.group;
    check_code(&g.code)?;
    check_root(g.root_category_id).await?;
    let mut tx = pool()?.begin().await?;
    let known: Option<(i64,)> = sqlx::query_as("SELECT id FROM websites WHERE id = $1 AND id > 0")
        .bind(g.website_id)
        .fetch_optional(&mut *tx)
        .await?;
    if known.is_none() {
        return Err(ApiError::bad_request("No such website."));
    }
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO store_groups (website_id, code, name, root_category_id) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (code) DO NOTHING RETURNING id",
    )
    .bind(g.website_id)
    .bind(&g.code)
    .bind(check_name(&g.name)?)
    .bind(g.root_category_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(taken)?;
    sqlx::query("UPDATE websites SET default_group_id = $1 WHERE id = $2 AND default_group_id = 0")
        .bind(id)
        .bind(g.website_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(id))
}

#[derive(Deserialize)]
pub struct ChangeGroup {
    group: GroupChanges,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupChanges {
    name: Option<String>,
    root_category_id: Option<i64>,
    default_store_id: Option<i64>,
}

pub async fn update_group(
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(body): Json<ChangeGroup>,
) -> ApiResult<Json<bool>> {
    authorize(&headers, STORES).await?;
    let g = body.group;
    if let Some(name) = &g.name {
        check_name(name)?;
    }
    if let Some(root) = g.root_category_id {
        check_root(root).await?;
    }
    if let Some(store) = g.default_store_id {
        let own: Option<(i64,)> =
            sqlx::query_as("SELECT id FROM stores WHERE id = $1 AND group_id = $2 AND is_active = 1")
                .bind(store)
                .bind(id)
                .fetch_optional(pool()?)
                .await?;
        own.ok_or_else(|| ApiError::bad_request("The default store view must be an active one of this group."))?;
    }
    let done = sqlx::query(
        "UPDATE store_groups SET name = COALESCE($1, name), root_category_id = COALESCE($2, root_category_id), \
         default_store_id = COALESCE($3, default_store_id) WHERE id = $4 AND id > 0",
    )
    .bind(g.name.as_deref().map(str::trim))
    .bind(g.root_category_id)
    .bind(g.default_store_id)
    .bind(id)
    .execute(pool()?)
    .await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::not_found("No such store group."));
    }
    Ok(Json(true))
}

#[derive(Deserialize)]
pub struct SaveView {
    store: NewView,
}

#[derive(Deserialize)]
struct NewView {
    group_id: i64,
    code: String,
    name: String,
    #[serde(default)]
    sort_order: i64,
}

/// The first store view of a group becomes its default.
pub async fn create_view(headers: HeaderMap, Json(body): Json<SaveView>) -> ApiResult<Json<i64>> {
    authorize(&headers, STORES).await?;
    let v = body.store;
    check_code(&v.code)?;
    let mut tx = pool()?.begin().await?;
    let (website,): (i64,) = sqlx::query_as("SELECT website_id FROM store_groups WHERE id = $1 AND id > 0")
        .bind(v.group_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::bad_request("No such store group."))?;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO stores (code, website_id, group_id, name, sort_order) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (code) DO NOTHING RETURNING id",
    )
    .bind(&v.code)
    .bind(website)
    .bind(v.group_id)
    .bind(check_name(&v.name)?)
    .bind(v.sort_order)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(taken)?;
    sqlx::query("UPDATE store_groups SET default_store_id = $1 WHERE id = $2 AND default_store_id = 0")
        .bind(id)
        .bind(v.group_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    opensearch::index_store(id).await;
    Ok(Json(id))
}

#[derive(Deserialize)]
pub struct ChangeView {
    store: ViewChanges,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewChanges {
    name: Option<String>,
    sort_order: Option<i64>,
    is_active: Option<bool>,
}

pub async fn update_view(
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(body): Json<ChangeView>,
) -> ApiResult<Json<bool>> {
    authorize(&headers, STORES).await?;
    let v = body.store;
    if let Some(name) = &v.name {
        check_name(name)?;
    }
    // One statement, so the default store of a group cannot be switched off.
    let done = sqlx::query(
        "UPDATE stores SET name = COALESCE($1, name), sort_order = COALESCE($2, sort_order), \
         is_active = COALESCE($3, is_active) WHERE id = $4 AND id > 0 \
         AND (COALESCE($5, 1) = 1 OR id NOT IN (SELECT default_store_id FROM store_groups))",
    )
    .bind(v.name.as_deref().map(str::trim))
    .bind(v.sort_order)
    .bind(v.is_active.map(i64::from))
    .bind(id)
    .bind(v.is_active.map(i64::from))
    .execute(pool()?)
    .await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::bad_request("No such store view, or it is its group's default and cannot be disabled."));
    }
    Ok(Json(true))
}

/// GET /V1/config - every saved setting.
pub async fn settings(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, CONFIG).await?;
    let rows: Vec<(String, i64, String, String)> =
        sqlx::query_as("SELECT scope, scope_id, path, value FROM core_config_data ORDER BY path, scope, scope_id")
            .fetch_all(pool()?)
            .await?;
    Ok(Json(rows.into_iter().map(|(scope, id, path, value)| {
        json!({ "scope": scope, "scope_id": id, "path": path, "value": value })
    }).collect()))
}

#[derive(Deserialize)]
pub struct Setting {
    scope: String,
    #[serde(default)]
    scope_id: i64,
    path: String,
    /// `null` removes the setting, so the wider scope applies again.
    value: Option<String>,
}

/// Prices, orders and rates are stored in the base currency, and one catalog
/// index serves all websites, so these cannot differ between scopes.
const GLOBAL_ONLY: [&str; 13] = [
    "currency/options/base", "catalog/price/scope", "admin/security/lockout_failures", "admin/security/lockout_threshold",
    "oauth/access_token_lifetime/admin", crate::services::oauth::BEARER_SETTING, "twofactorauth/general/force",
    "admin/captcha/enable", "admin/captcha/forms", "admin/captcha/mode", "admin/captcha/timeout",
    "admin/captcha/failed_attempts_login", "admin/captcha/failed_attempts_ip",
];

fn valid_setting(path: &str, value: &str) -> bool {
    let amount = || value.parse::<f64>().is_ok_and(|v| (0.0..=1_000_000_000.0).contains(&v));
    match path {
        "catalog/price/scope" | "checkout/options/enable_agreements" | "sendfriend/email/enabled" | "sales/gift_options/allow_order"
        | "customer/captcha/enable" | "admin/captcha/enable" | "twofactorauth/general/force"
        | "oauth/consumer/enable_integration_as_bearer" | "sales_email/invoice/enabled" | "sales_email/shipment/enabled" | "sales_email/creditmemo/enabled" => {
            value == "0" || value == "1"
        }
        "customer/captcha/forms" => value.split(',').all(|f| captcha::SHOP_FORMS.contains(&f.trim())),
        "admin/captcha/forms" => value.split(',').all(|f| captcha::ADMIN_FORMS.contains(&f.trim())),
        "customer/captcha/mode" | "admin/captcha/mode" => value == "always" || value == "after_fail",
        "customer/captcha/timeout" | "admin/captcha/timeout" => value.parse().is_ok_and(|v: i64| (1..=1440).contains(&v)),
        "customer/captcha/failed_attempts_login" | "admin/captcha/failed_attempts_login" | "customer/captcha/failed_attempts_ip"
        | "admin/captcha/failed_attempts_ip" => value.parse().is_ok_and(|v: i64| (0..=100_000).contains(&v)),
        "admin/security/lockout_failures" => value.parse().is_ok_and(|v: i64| (0..=100).contains(&v)),
        "admin/security/lockout_threshold" => value.parse().is_ok_and(|v: i64| (1..=100_000).contains(&v)),
        "oauth/access_token_lifetime/admin" => value.parse().is_ok_and(|v: i64| (1..=720).contains(&v)),
        "currency/options/base" | "currency/options/default" => currency::is_code(value),
        "currency/options/allow" => value.split(',').all(|c| currency::is_code(c.trim())),
        "general/locale/code" => {
            value.len() == 5
                && value.as_bytes()[2] == b'_'
                && value[..2].bytes().all(|b| b.is_ascii_lowercase())
                && value[3..].bytes().all(|b| b.is_ascii_uppercase())
        }
        "design/theme/name" => crate::services::theme::exists(value),
        "general/store_information/name" => !value.trim().is_empty(),
        "web/unsecure/base_url" => {
            (value.starts_with("http://") || value.starts_with("https://"))
                && value.parse::<larust_http::axum::http::Uri>().is_ok_and(|u| u.host().is_some_and(|h| !h.is_empty()))
        }
        "carriers/flatrate/price" | "carriers/freeshipping/free_shipping_subtotal" => amount(),
        _ => match path.split('/').collect::<Vec<_>>()[..] {
            ["carriers", code, "active"] => methods::is_carrier(code) && (value == "0" || value == "1"),
            ["payment", code, name] => methods::is_payment_setting(code, name, value),
            _ => false,
        },
    }
}

/// PUT /V1/config - only settings erust reads, with a value it understands.
pub async fn save_setting(headers: HeaderMap, Json(s): Json<Setting>) -> ApiResult<Json<bool>> {
    authorize(&headers, CONFIG).await?;
    let known = match s.scope.as_str() {
        "default" => s.scope_id == 0,
        "websites" => exists("SELECT id FROM websites WHERE id = $1 AND id > 0", s.scope_id).await?,
        "stores" => exists("SELECT id FROM stores WHERE id = $1 AND id > 0", s.scope_id).await?,
        _ => false,
    };
    if !known {
        return Err(ApiError::bad_request("The scope must be default (0), or an existing websites or stores id."));
    }
    if s.scope != "default" && GLOBAL_ONLY.contains(&s.path.as_str()) {
        return Err(ApiError::bad_request(format!("{} can only be set in the default scope.", s.path)));
    }
    match &s.value {
        None => {
            sqlx::query("DELETE FROM core_config_data WHERE scope = $1 AND scope_id = $2 AND path = $3")
                .bind(&s.scope)
                .bind(s.scope_id)
                .bind(&s.path)
                .execute(pool()?)
                .await?;
        }
        Some(value) => {
            if !valid_setting(&s.path, value) {
                return Err(ApiError::bad_request(format!("Unknown setting or invalid value for {}.", s.path)));
            }
            if s.path == "currency/options/default" {
                let base = store::current().await?.base.clone();
                let (rates,): (i64,) = sqlx::query_as(
                    "SELECT COUNT(*) FROM directory_currency_rate WHERE currency_from = $1 AND currency_to = $2",
                )
                .bind(&base)
                .bind(value)
                .fetch_one(pool()?)
                .await?;
                if *value != base && rates == 0 {
                    return Err(ApiError::bad_request(format!("Set a {base} to {value} rate first.")));
                }
            }
            sqlx::query(
                "INSERT INTO core_config_data (scope, scope_id, path, value) VALUES ($1, $2, $3, $4) \
                 ON CONFLICT (scope, scope_id, path) DO UPDATE SET value = excluded.value",
            )
            .bind(&s.scope)
            .bind(s.scope_id)
            .bind(&s.path)
            .bind(value.trim())
            .execute(pool()?)
            .await?;
        }
    }
    if GLOBAL_ONLY.contains(&s.path.as_str()) {
        price_rules::reindex(None).await?;
    }
    Ok(Json(true))
}

async fn exists(query: &'static str, id: i64) -> ApiResult<bool> {
    Ok(sqlx::query_as::<_, (i64,)>(query).bind(id).fetch_optional(pool()?).await?.is_some())
}

/// GET /V1/directory/currency
pub async fn currency_info() -> ApiResult<Json<Value>> {
    let s = store::current().await?;
    Ok(Json(json!({
        "base_currency_code": s.base,
        "base_currency_symbol": currency::symbol(&s.base),
        "default_display_currency_code": s.default_currency,
        "default_display_currency_symbol": currency::symbol(&s.default_currency),
        "available_currency_codes": s.available.keys().collect::<Vec<_>>(),
        "exchange_rates": s.available.iter().map(|(code, rate)| {
            json!({ "currency_to": code, "rate": *rate as f64 / currency::ONE as f64 })
        }).collect::<Vec<_>>(),
    })))
}

/// GET /V1/directory/currency/rates - all of them, also those no store offers.
pub async fn rates(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, RATES).await?;
    let rows: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT currency_from, currency_to, rate_e12 FROM directory_currency_rate ORDER BY currency_from, currency_to")
            .fetch_all(pool()?)
            .await?;
    let rates: Vec<Value> = rows
        .into_iter()
        .map(|(from, to, rate)| json!({ "currency_from": from, "currency_to": to, "rate": rate as f64 / currency::ONE as f64 }))
        .collect();
    Ok(Json(json!({ "base_currency_code": store::current().await?.base, "rates": rates })))
}

#[derive(Deserialize)]
pub struct SaveRates {
    rates: Vec<NewRate>,
}

#[derive(Deserialize)]
struct NewRate {
    /// The base currency when left out.
    currency_from: Option<String>,
    currency_to: String,
    /// `null` removes the rate and with it the currency from every store.
    rate: Option<f64>,
}

/// PUT /V1/directory/currency/rates - all of them or none.
pub async fn save_rates(headers: HeaderMap, Json(body): Json<SaveRates>) -> ApiResult<Json<bool>> {
    authorize(&headers, RATES).await?;
    let base = store::current().await?.base.clone();
    let mut tx = pool()?.begin().await?;
    for r in &body.rates {
        let from = r.currency_from.as_deref().unwrap_or(&base);
        if !currency::is_code(from) || !currency::is_code(&r.currency_to) || from == r.currency_to {
            return Err(ApiError::bad_request("Currencies are two different codes such as USD and JPY."));
        }
        let Some(rate) = r.rate else {
            sqlx::query("DELETE FROM directory_currency_rate WHERE currency_from = $1 AND currency_to = $2")
                .bind(from)
                .bind(&r.currency_to)
                .execute(&mut *tx)
                .await?;
            continue;
        };
        if !(0.000_000_1..=1_000_000.0).contains(&rate) {
            return Err(ApiError::bad_request(format!("The rate for {} is out of range.", r.currency_to)));
        }
        sqlx::query(
            "INSERT INTO directory_currency_rate (currency_from, currency_to, rate_e12) VALUES ($1, $2, $3) \
             ON CONFLICT (currency_from, currency_to) DO UPDATE SET rate_e12 = excluded.rate_e12",
        )
        .bind(from)
        .bind(&r.currency_to)
        .bind((rate * currency::ONE as f64).round() as i64)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(true))
}

/// GET /store - choose a store view and a currency.
pub async fn page(session: Session) -> ApiResult<Response> {
    let store = store::current().await?;
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT s.code, w.name || ' - ' || s.name FROM stores s JOIN websites w ON w.id = s.website_id \
         WHERE s.id > 0 AND s.is_active = 1 ORDER BY w.sort_order, w.id, s.sort_order, s.id",
    )
    .fetch_all(pool()?)
    .await?;
    let stores: Vec<Value> = rows.into_iter().map(|(code, name)| json!({ "code": code, "name": name })).collect();
    let currencies: Vec<&String> = store.available.keys().collect();
    let context = json!({ "current": store.name, "currency": store.currency, "stores": stores, "currencies": currencies });
    crate::controllers::theme_controller::page(&session, "store", context).await
}

#[derive(Deserialize)]
pub struct Switch {
    store: Option<String>,
    currency: Option<String>,
}

/// POST /store - remembered in cookies. A store view with its own address is
/// opened there.
pub async fn switch(Form(f): Form<Switch>) -> ApiResult<Response> {
    let mut to = "/".to_string();
    let mut cookies = Vec::new();
    if let Some(code) = &f.store {
        let target = store::named(code).await?;
        if target.id == 0 {
            return Err(ApiError::not_found("The store that was requested wasn't found."));
        }
        if let Some(url) = target.config("web/unsecure/base_url") {
            to = url.to_string();
        }
        cookies.push((store::STORE_COOKIE, target.code));
    }
    if let Some(code) = f.currency {
        if !store::current().await?.available.contains_key(&code) {
            return Err(ApiError::bad_request("Please correct the target currency."));
        }
        cookies.push((store::CURRENCY_COOKIE, code));
    }
    let mut response = Redirect::to(&to).into_response();
    for (name, value) in cookies {
        // Both values were checked above, so they hold no separators.
        let cookie = format!("{name}={value}; Path=/; Max-Age=31536000; HttpOnly; SameSite=Lax");
        let cookie = HeaderValue::from_str(&cookie).map_err(|_| ApiError::bad_request("Invalid choice."))?;
        response.headers_mut().append(SET_COOKIE, cookie);
    }
    Ok(response)
}
