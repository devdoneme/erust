use larust_http::axum::extract::Path;
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use serde::{Deserialize, Serialize};

use crate::controllers::content_controller::check_agreements;
use crate::models::product::money;
use crate::services::checkout::{self, Line};
use crate::services::store::{self, Store};
use crate::services::{methods, price_rules, tax, ApiError, ApiResult};

/// The cart must be active and belong to the current website. Its store view
/// follows the shopper, as the cart's names and rules depend on it.
pub(crate) async fn ensure_active(cart_id: &str) -> ApiResult<()> {
    let store = store::current().await?;
    let (store_id,): (i64,) =
        sqlx::query_as("SELECT store_id FROM quotes WHERE id = $1 AND is_active = 1 AND website_id = $2")
            .bind(cart_id)
            .bind(store.website_id)
            .fetch_optional(pool()?)
            .await?
            .ok_or_else(|| ApiError::not_found("No such active cart."))?;
    if store_id != store.id {
        sqlx::query("UPDATE quotes SET store_id = $1 WHERE id = $2 AND is_active = 1")
            .bind(store.id)
            .bind(cart_id)
            .execute(pool()?)
            .await?;
    }
    Ok(())
}

/// Nothing can be bought in the admin scope.
pub(crate) async fn shop() -> ApiResult<std::sync::Arc<Store>> {
    let store = store::current().await?;
    if store.id == 0 {
        return Err(ApiError::bad_request("A cart needs a store view."));
    }
    Ok(store)
}

fn item_json(cart_id: &str, line: &Line, store: &Store) -> Value {
    json!({
        "item_id": line.item_id,
        "sku": line.sku,
        "name": line.name,
        "qty": line.qty,
        "price": money(store.convert(line.price_cents)),
        "base_price": money(line.price_cents),
        "product_type": line.type_id,
        "quote_id": cart_id,
    })
}

/// POST /V1/guest-carts - returns the unguessable cart id as a JSON string.
pub async fn create() -> ApiResult<Json<String>> {
    let store = shop().await?;
    let (id,): (String,) = sqlx::query_as(
        "INSERT INTO quotes (id, store_id, website_id) VALUES (random_hex(16), $1, $2) RETURNING id",
    )
    .bind(store.id)
    .bind(store.website_id)
    .fetch_one(pool()?)
    .await?;
    Ok(Json(id))
}

pub async fn items(Path(cart_id): Path<String>) -> ApiResult<Json<Value>> {
    ensure_active(&cart_id).await?;
    let lines = checkout::lines(&cart_id).await?;
    let store = store::current().await?;
    Ok(Json(lines.iter().map(|l| item_json(&cart_id, l, &store)).collect()))
}

#[derive(Deserialize)]
pub struct AddItem {
    #[serde(rename = "cartItem")]
    cart_item: CartItem,
}

#[derive(Deserialize)]
struct CartItem {
    sku: String,
    qty: i64,
    product_option: Option<ProductOption>,
}

#[derive(Deserialize)]
struct ProductOption {
    extension_attributes: OptionAttributes,
}

#[derive(Deserialize)]
struct OptionAttributes {
    configurable_item_options: Vec<ChosenOption>,
}

/// Magento sends numeric attribute ids here; erust uses attribute codes.
#[derive(Deserialize)]
struct ChosenOption {
    option_id: String,
    option_value: String,
}

/// The single variant of `parent` matching every chosen option.
async fn variant(parent: &str, options: &[ChosenOption]) -> ApiResult<String> {
    let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT c.sku, a.attribute_code, a.value FROM store_products p \
         JOIN product_relations r ON r.parent_id = p.id \
         JOIN store_products c ON c.id = r.child_id AND c.store_id = p.store_id \
         LEFT JOIN product_attributes a ON a.product_id = c.id \
         WHERE p.store_id = $1 AND p.sku = $2 AND p.type_id = 'configurable' AND p.status = 1 AND c.status = 1",
    )
    .bind(store::current().await?.id)
    .bind(parent)
    .fetch_all(pool()?)
    .await?;

    let mut matches: Vec<&String> = rows
        .iter()
        .map(|(sku, _, _)| sku)
        .filter(|sku| {
            options.iter().all(|o| {
                rows.iter().any(|(s, code, value)| {
                    s == *sku
                        && code.as_deref() == Some(&o.option_id)
                        && value.as_deref() == Some(&o.option_value)
                })
            })
        })
        .collect();
    matches.sort();
    matches.dedup();
    match matches.as_slice() {
        [only] if !options.is_empty() => Ok((*only).clone()),
        _ => Err(ApiError::bad_request("You need to choose options for your item.")),
    }
}

pub async fn add_item(
    Path(cart_id): Path<String>,
    Json(body): Json<AddItem>,
) -> ApiResult<Json<Value>> {
    let CartItem { mut sku, qty, product_option } = body.cart_item;
    if !(1..=10_000).contains(&qty) {
        return Err(ApiError::bad_request("The quantity must be between 1 and 10000."));
    }
    ensure_active(&cart_id).await?;
    if let Some(option) = product_option {
        sku = variant(&sku, &option.extension_attributes.configurable_item_options).await?;
    }

    let in_cart: i64 = checkout::lines(&cart_id)
        .await?
        .iter()
        .filter(|l| l.sku == sku)
        .map(|l| l.qty)
        .sum();
    checkout::check_line(&sku, in_cart + qty)?;

    checkout::unhold(&cart_id).await?;
    // One statement, so the stock check also covers what is already in the cart.
    let added = sqlx::query(
        "INSERT INTO quote_items (quote_id, product_id, qty) \
         SELECT q.id, p.id, $1 FROM store_products p JOIN quotes q ON q.id = $2 AND q.is_active = 1 \
             AND q.store_id = p.store_id \
         CROSS JOIN (SELECT $3 + COALESCE((SELECT i.qty FROM quote_items i \
             JOIN products x ON x.id = i.product_id WHERE i.quote_id = $4 AND x.sku = $5), 0) AS total) w \
         WHERE p.sku = $6 AND p.status = 1 AND ( \
             (p.type_id IN ('simple', 'virtual', 'downloadable') AND p.qty >= w.total) \
             OR (p.type_id = 'bundle' \
                 AND EXISTS (SELECT 1 FROM bundle_components b WHERE b.bundle_id = p.id) \
                 AND NOT EXISTS (SELECT 1 FROM bundle_components b JOIN products c ON c.id = b.child_id \
                     WHERE b.bundle_id = p.id AND (c.status <> 1 OR online_qty(c.id) < b.qty * w.total)))) \
         ON CONFLICT (quote_id, product_id) DO UPDATE SET qty = quote_items.qty + excluded.qty",
    )
    .bind(qty)
    .bind(&cart_id)
    .bind(qty)
    .bind(&cart_id)
    .bind(&sku)
    .bind(&sku)
    .execute(pool()?)
    .await?;
    if added.rows_affected() == 0 {
        return Err(ApiError::bad_request(
            "The product is not available in the requested quantity.",
        ));
    }

    let lines = checkout::lines(&cart_id).await?;
    let line = lines
        .iter()
        .find(|l| l.sku == sku)
        .ok_or_else(|| ApiError::not_found("No such cart item."))?;
    Ok(Json(item_json(&cart_id, line, &*store::current().await?)))
}

#[derive(Deserialize)]
pub struct UpdateItem {
    #[serde(rename = "cartItem")]
    cart_item: NewQty,
}

#[derive(Deserialize)]
struct NewQty {
    qty: i64,
}

/// PUT /V1/guest-carts/{cartId}/items/{itemId} - sets the quantity.
pub async fn update_item(
    Path((cart_id, item_id)): Path<(String, i64)>,
    Json(body): Json<UpdateItem>,
) -> ApiResult<Json<Value>> {
    let qty = body.cart_item.qty;
    if !(1..=10_000).contains(&qty) {
        return Err(ApiError::bad_request("The quantity must be between 1 and 10000."));
    }
    ensure_active(&cart_id).await?;
    let missing = || ApiError::not_found("No such cart item.");
    let lines = checkout::lines(&cart_id).await?;
    let line = lines.iter().find(|l| l.item_id == item_id).ok_or_else(missing)?;
    checkout::check_line(&line.sku, qty)?;
    checkout::unhold(&cart_id).await?;
    let updated = sqlx::query(
        "UPDATE quote_items SET qty = $1 WHERE item_id = $2 AND quote_id = $3 \
         AND EXISTS (SELECT 1 FROM quotes q WHERE q.id = quote_id AND q.is_active = 1) \
         AND EXISTS (SELECT 1 FROM store_products p WHERE p.id = product_id AND p.status = 1 \
             AND p.store_id = (SELECT q.store_id FROM quotes q WHERE q.id = quote_id) AND ( \
             (p.type_id IN ('simple', 'virtual', 'downloadable') AND p.qty >= $4) \
             OR (p.type_id = 'bundle' \
                 AND EXISTS (SELECT 1 FROM bundle_components b WHERE b.bundle_id = p.id) \
                 AND NOT EXISTS (SELECT 1 FROM bundle_components b JOIN products c ON c.id = b.child_id \
                     WHERE b.bundle_id = p.id AND (c.status <> 1 OR online_qty(c.id) < b.qty * $5)))))",
    )
    .bind(qty)
    .bind(item_id)
    .bind(&cart_id)
    .bind(qty)
    .bind(qty)
    .execute(pool()?)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::bad_request("The product is not available in the requested quantity."));
    }
    // Read again: a tier price may have changed the unit price.
    let lines = checkout::lines(&cart_id).await?;
    let line = lines.iter().find(|l| l.item_id == item_id).ok_or_else(missing)?;
    Ok(Json(item_json(&cart_id, line, &*store::current().await?)))
}

/// DELETE /V1/guest-carts/{cartId}/items/{itemId}
pub async fn remove_item(Path((cart_id, item_id)): Path<(String, i64)>) -> ApiResult<Json<bool>> {
    ensure_active(&cart_id).await?;
    let removed = sqlx::query(
        "DELETE FROM quote_items WHERE item_id = $1 AND quote_id = $2 \
         AND EXISTS (SELECT 1 FROM quotes q WHERE q.id = quote_id AND q.is_active = 1)",
    )
    .bind(item_id)
    .bind(&cart_id)
    .execute(pool()?)
    .await?;
    if removed.rows_affected() == 0 {
        return Err(ApiError::not_found("No such cart item."));
    }
    Ok(Json(true))
}

#[derive(Deserialize)]
pub struct EstimateShipping {
    address: Destination,
}

#[derive(Deserialize)]
struct Destination {
    country_id: String,
    #[serde(default)]
    postcode: String,
}

/// POST /V1/guest-carts/{cartId}/estimate-shipping-methods
pub async fn estimate_shipping(
    Path(cart_id): Path<String>,
    Json(body): Json<EstimateShipping>,
) -> ApiResult<Json<Value>> {
    ensure_active(&cart_id).await?;
    let to = (body.address.country_id, body.address.postcode);
    let rates = checkout::estimate(&cart_id, Some(to)).await?;
    let store = store::current().await?;
    Ok(Json(rates.iter().map(|r| r.to_magento(&store)).collect()))
}

/// GET /V1/guest-carts/{cartId}/shipping-methods - for the saved address.
pub async fn shipping_methods(Path(cart_id): Path<String>) -> ApiResult<Json<Value>> {
    ensure_active(&cart_id).await?;
    let rates = checkout::estimate(&cart_id, None).await?;
    let store = store::current().await?;
    Ok(Json(rates.iter().map(|r| r.to_magento(&store)).collect()))
}

/// GET /V1/guest-carts/{cartId}/payment-methods
pub async fn payment_methods(Path(cart_id): Path<String>) -> ApiResult<Json<Value>> {
    ensure_active(&cart_id).await?;
    Ok(Json(payment_json(&cart_id).await?))
}

async fn payment_json(cart_id: &str) -> ApiResult<Value> {
    let (base, _) = checkout::cart_totals(cart_id).await?;
    let store = store::current().await?;
    let (address,): (Option<String>,) =
        sqlx::query_as("SELECT shipping_address FROM quotes WHERE id = $1").bind(cart_id).fetch_one(pool()?).await?;
    let country = address.as_deref().and_then(checkout::country_of);
    Ok(methods::payments_for(&store, base.grand_total)
        .iter()
        .filter(|p| p.is_for(country.as_deref()))
        .map(|p| json!({ "code": p.code, "title": p.title }))
        .collect())
}

pub async fn totals(Path(cart_id): Path<String>) -> ApiResult<Json<Value>> {
    ensure_active(&cart_id).await?;
    Ok(Json(totals_json(&cart_id).await?))
}

async fn totals_json(cart_id: &str) -> ApiResult<Value> {
    let (base, t) = checkout::cart_totals(cart_id).await?;
    let store = store::current().await?;
    Ok(json!({
        "items_qty": t.items_qty,
        "subtotal": money(t.subtotal),
        "discount_amount": money(-t.discount),
        "shipping_amount": money(t.shipping),
        "tax_amount": money(t.tax),
        "grand_total": money(t.grand_total),
        "base_subtotal": money(base.subtotal),
        "base_discount_amount": money(-base.discount),
        "base_shipping_amount": money(base.shipping),
        "base_tax_amount": money(base.tax),
        "base_grand_total": money(base.grand_total),
        "base_currency_code": store.base,
        "quote_currency_code": store.currency,
    }))
}

async fn set_coupon(cart_id: &str, code: Option<&str>) -> ApiResult<Json<bool>> {
    ensure_active(cart_id).await?;
    let store = store::current().await?;
    let mut tx = pool()?.begin().await?;
    let updated = sqlx::query("UPDATE quotes SET coupon_code = $1 WHERE id = $2 AND is_active = 1")
        .bind(code)
        .bind(cart_id)
        .execute(&mut *tx)
        .await?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::not_found("No such active cart."));
    }
    if code.is_some() {
        // Dates, limits and conditions are those of the totals themselves.
        let lines = checkout::lines_in(&mut tx, &store, cart_id).await?;
        if !price_rules::cart_discount(&mut tx, &store, cart_id, &lines).await?.coupon_valid {
            return Err(ApiError::not_found("The coupon code isn't valid."));
        }
    }
    tx.commit().await?;
    Ok(Json(true))
}

pub async fn apply_coupon(Path((cart_id, code)): Path<(String, String)>) -> ApiResult<Json<bool>> {
    set_coupon(&cart_id, Some(&code)).await
}

pub async fn remove_coupon(Path(cart_id): Path<String>) -> ApiResult<Json<bool>> {
    set_coupon(&cart_id, None).await
}

/// Magento's `general/country/optional_zip_countries`, and Vietnam, where
/// hardly anyone knows theirs.
pub(crate) const NO_POSTCODE: [&str; 6] = ["HK", "IE", "MO", "PA", "GB", "VN"];

#[derive(Deserialize)]
pub struct ShippingInformation {
    #[serde(rename = "addressInformation")]
    address_information: AddressInformation,
}

#[derive(Deserialize)]
struct AddressInformation {
    shipping_address: Address,
    // Not needed when the cart has nothing to ship.
    #[serde(default)]
    shipping_carrier_code: String,
    #[serde(default)]
    shipping_method_code: String,
}

#[derive(Deserialize, Serialize)]
struct Address {
    email: String,
    firstname: String,
    lastname: String,
    street: Vec<String>,
    city: String,
    postcode: String,
    country_id: String,
    telephone: String,
    /// Either names the state; both are filled in where it is known.
    region_code: Option<String>,
    region: Option<String>,
}

pub async fn shipping_information(
    Path(cart_id): Path<String>,
    Json(body): Json<ShippingInformation>,
) -> ApiResult<Json<Value>> {
    let mut info = body.address_information;
    let method = format!("{}_{}", info.shipping_carrier_code, info.shipping_method_code);
    let a = &info.shipping_address;
    let postcode = if NO_POSTCODE.contains(&a.country_id.as_str()) { &a.city } else { &a.postcode };
    let required = [&a.firstname, &a.lastname, &a.city, postcode, &a.country_id, &a.telephone];
    if !a.email.contains('@')
        || required.iter().any(|v| v.trim().is_empty())
        || a.street.iter().all(|v| v.trim().is_empty())
    {
        return Err(ApiError::bad_request("The shipping address is incomplete."));
    }

    let (code, region) = tax::address_region(&a.country_id, a.region_code.as_deref(), a.region.as_deref()).await?;
    info.shipping_address.region_code = (!code.is_empty()).then_some(code);
    info.shipping_address.region = (!region.is_empty()).then_some(region);
    let a = &info.shipping_address;
    let address = serde_json::to_string(a)
        .map_err(|_| ApiError::bad_request("The shipping address is invalid."))?;
    let to = (a.country_id.clone(), a.postcode.clone());
    ensure_active(&cart_id).await?;
    let virtual_cart = checkout::is_virtual(&checkout::lines(&cart_id).await?);
    let method = if virtual_cart { String::new() } else { method };
    if !virtual_cart && !checkout::estimate(&cart_id, Some(to)).await?.iter().any(|r| r.code() == method) {
        return Err(ApiError::bad_request("The requested shipping method is not available."));
    }
    let updated = sqlx::query(
        "UPDATE quotes SET email = $1, shipping_address = $2, shipping_method = $3 WHERE id = $4 AND is_active = 1",
    )
    .bind(&a.email)
    .bind(address)
    .bind(method)
    .bind(&cart_id)
    .execute(pool()?)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::not_found("No such active cart."));
    }
    checkout::hold(&cart_id).await?;

    Ok(Json(json!({
        "payment_methods": payment_json(&cart_id).await?,
        "totals": totals_json(&cart_id).await?,
    })))
}

#[derive(Deserialize)]
pub struct PlaceOrder {
    #[serde(rename = "paymentMethod")]
    payment_method: PaymentMethod,
}

#[derive(Deserialize)]
struct PaymentMethod {
    method: String,
    po_number: Option<String>,
    #[serde(default)]
    extension_attributes: PaymentExtension,
}

#[derive(Default, Deserialize)]
struct PaymentExtension {
    #[serde(default)]
    agreement_ids: Vec<i64>,
}

/// PUT /V1/guest-carts/{cartId}/order - returns the new order id.
pub async fn place_order(
    Path(cart_id): Path<String>,
    Json(body): Json<PlaceOrder>,
) -> ApiResult<Json<i64>> {
    ensure_active(&cart_id).await?;
    let PaymentMethod { method, po_number, extension_attributes } = body.payment_method;
    check_agreements(&extension_attributes.agreement_ids).await?;
    Ok(Json(checkout::place_order(&cart_id, &checkout::Payment { method, po_number }).await?))
}
