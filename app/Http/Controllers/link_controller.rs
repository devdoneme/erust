//! Ways from one product to another, or from a shopper to a product: product
//! links, Magento_GroupedProduct, comparison, Magento_ProductAlert and
//! Magento_SendFriend.
use larust_http::axum::extract::Path;
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use serde::Deserialize;

use crate::controllers::cart_controller as cart;
use crate::controllers::customer_controller::{customer_id, my_cart};
use crate::middleware::admin::authorize;
use crate::models::Product;
use crate::services::{emails, store, ApiError, ApiResult};

const TYPES: [&str; 4] = ["related", "upsell", "crosssell", "associated"];

fn no_product() -> ApiError {
    ApiError::not_found("The product that was requested doesn't exist.")
}

/// Any product, for admins: (id, type).
async fn any(sku: &str) -> ApiResult<(i64, String)> {
    sqlx::query_as("SELECT id, type_id FROM products WHERE sku = $1")
        .bind(sku)
        .fetch_optional(pool()?)
        .await?
        .ok_or_else(no_product)
}

/// A product this store view shows.
async fn visible(sku: &str) -> ApiResult<Product> {
    sqlx::query_as(
        "SELECT p.id, p.sku, p.name, p.price_cents, p.status, p.type_id, p.qty, p.final_cents \
         FROM store_products p WHERE p.store_id = $1 AND p.sku = $2 AND p.status = 1",
    )
    .bind(store::current().await?.id)
    .bind(sku)
    .fetch_optional(pool()?)
    .await?
    .ok_or_else(no_product)
}

#[derive(Deserialize)]
pub struct SaveLinks {
    items: Vec<Link>,
}

#[derive(Deserialize)]
struct Link {
    link_type: String,
    linked_product_sku: String,
    #[serde(default)]
    position: i64,
    qty: Option<i64>,
}

/// POST /V1/products/{sku}/links - adds or updates the listed links.
pub async fn save_links(
    headers: HeaderMap,
    Path(sku): Path<String>,
    Json(body): Json<SaveLinks>,
) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Catalog::products").await?;
    let (product, type_id) = any(&sku).await?;
    let mut rows = Vec::new();
    for link in body.items {
        let (linked, linked_type) = any(&link.linked_product_sku).await?;
        let qty = link.qty.unwrap_or(1);
        if !TYPES.contains(&link.link_type.as_str()) || linked == product || !(1..=10_000).contains(&qty) {
            return Err(ApiError::bad_request(format!("Invalid link to {}.", link.linked_product_sku)));
        }
        if link.link_type == "associated" && (type_id != "grouped" || ["configurable", "bundle", "grouped"].contains(&linked_type.as_str())) {
            return Err(ApiError::bad_request("Only products without options can be associated, with a grouped product."));
        }
        rows.push((linked, link.link_type, link.position, qty));
    }
    let mut tx = pool()?.begin().await?;
    for (linked, kind, position, qty) in rows {
        sqlx::query(
            "INSERT INTO product_links (product_id, linked_id, link_type, position, qty) VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (product_id, link_type, linked_id) DO UPDATE SET position = excluded.position, qty = excluded.qty",
        )
        .bind(product)
        .bind(linked)
        .bind(kind)
        .bind(position)
        .bind(qty)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(true))
}

/// GET /V1/products/{sku}/links/{type} - linked products this store view shows.
pub async fn links(Path((sku, kind)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    if !TYPES.contains(&kind.as_str()) {
        return Err(ApiError::bad_request("Unknown link type."));
    }
    let store = store::current().await?;
    let product = visible(&sku).await?;
    let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT p.sku, p.type_id, l.position, l.qty FROM product_links l \
         JOIN store_products p ON p.id = l.linked_id AND p.store_id = $1 AND p.status = 1 \
         WHERE l.product_id = $2 AND l.link_type = $3 ORDER BY l.position, l.linked_id",
    )
    .bind(store.id)
    .bind(product.id)
    .bind(&kind)
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(linked, type_id, position, qty)| json!({
        "sku": sku, "link_type": kind, "linked_product_sku": linked, "linked_product_type": type_id,
        "position": position, "extension_attributes": { "qty": qty },
    })).collect()))
}

pub async fn remove_link(
    headers: HeaderMap,
    Path((sku, kind, linked)): Path<(String, String, String)>,
) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Catalog::products").await?;
    let done = sqlx::query("DELETE FROM product_links WHERE product_id = $1 AND link_type = $2 AND linked_id = $3")
        .bind(any(&sku).await?.0)
        .bind(kind)
        .bind(any(&linked).await?.0)
        .execute(pool()?)
        .await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::not_found("The products are not linked."));
    }
    Ok(Json(true))
}

#[derive(Deserialize)]
pub struct AddGrouped {
    sku: String,
    /// Quantity per member; members left out get their default quantity.
    #[serde(default)]
    qty: std::collections::BTreeMap<String, i64>,
}

/// Puts a grouped product's members into the cart as lines of their own. If
/// one is refused, the lines already changed are put back.
async fn add_members(cart_id: String, body: AddGrouped) -> ApiResult<Json<Value>> {
    let product = visible(&body.sku).await?;
    if product.type_id != "grouped" {
        return Err(ApiError::bad_request("This is not a grouped product."));
    }
    let members: Vec<(String, i64)> = sqlx::query_as(
        "SELECT p.sku, l.qty FROM product_links l JOIN store_products p ON p.id = l.linked_id AND p.store_id = $1 \
         AND p.status = 1 WHERE l.product_id = $2 AND l.link_type = 'associated' ORDER BY l.position, l.linked_id",
    )
    .bind(store::current().await?.id)
    .bind(product.id)
    .fetch_all(pool()?)
    .await?;
    if let Some(sku) = body.qty.keys().find(|sku| !members.iter().any(|(m, _)| m == *sku)) {
        return Err(ApiError::bad_request(format!("{sku} is not part of this product.")));
    }
    let wanted: Vec<(String, i64)> = members
        .into_iter()
        .map(|(sku, default)| { let qty = body.qty.get(&sku).copied().unwrap_or(default); (sku, qty) })
        .filter(|(_, qty)| *qty != 0)
        .collect();
    if wanted.is_empty() {
        return Err(ApiError::bad_request("Please specify the quantity of product(s)."));
    }
    let mut added: Vec<(Value, i64)> = Vec::new();
    for (sku, qty) in wanted {
        let item = serde_json::from_value(json!({ "cartItem": { "sku": sku, "qty": qty } }))
            .map_err(|_| ApiError::bad_request("Invalid cart item."))?;
        match cart::add_item(Path(cart_id.clone()), Json(item)).await {
            Ok(Json(line)) => added.push((line, qty)),
            Err(error) => {
                for (line, qty) in added {
                    undo(&line, qty).await?;
                }
                return Err(error);
            }
        }
    }
    Ok(Json(added.into_iter().map(|(mut line, _)| {
        if let Some(fields) = line.as_object_mut() {
            fields.remove("quote_id");
        }
        line
    }).collect()))
}

async fn undo(line: &Value, qty: i64) -> ApiResult<()> {
    let id = line["item_id"].as_i64();
    let mut tx = pool()?.begin().await?;
    sqlx::query("DELETE FROM quote_items WHERE item_id = $1 AND qty <= $2").bind(id).bind(qty).execute(&mut *tx).await?;
    sqlx::query("UPDATE quote_items SET qty = qty - $1 WHERE item_id = $2 AND qty > $3")
        .bind(qty)
        .bind(id)
        .bind(qty)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn add_grouped(Path(cart_id): Path<String>, Json(body): Json<AddGrouped>) -> ApiResult<Json<Value>> {
    cart::ensure_active(&cart_id).await?;
    add_members(cart_id, body).await
}

pub async fn add_grouped_mine(headers: HeaderMap, Json(body): Json<AddGrouped>) -> ApiResult<Json<Value>> {
    add_members(my_cart(&headers).await?, body).await
}

/// POST /V1/compareLists - a guest's list; its unguessable id is the key to it.
pub async fn create_compare() -> ApiResult<Json<String>> {
    let (id,): (String,) =
        sqlx::query_as("INSERT INTO compare_lists (id) VALUES (random_hex(16)) RETURNING id")
            .fetch_one(pool()?)
            .await?;
    Ok(Json(id))
}

/// `mine` is the signed-in customer's list, made on first use. A customer's
/// list cannot be reached through its id.
pub(crate) async fn compare_id(headers: &HeaderMap, id: &str) -> ApiResult<String> {
    let found: Option<(String,)> = if id == "mine" {
        let customer = customer_id(headers).await?;
        sqlx::query("INSERT INTO compare_lists (id, customer_id) VALUES (random_hex(16), $1) ON CONFLICT DO NOTHING")
            .bind(customer)
            .execute(pool()?)
            .await?;
        sqlx::query_as("SELECT id FROM compare_lists WHERE customer_id = $1").bind(customer).fetch_optional(pool()?).await?
    } else {
        sqlx::query_as("SELECT id FROM compare_lists WHERE id = $1 AND customer_id IS NULL")
            .bind(id)
            .fetch_optional(pool()?)
            .await?
    };
    found.map(|(id,)| id).ok_or_else(|| ApiError::not_found("The compare list doesn't exist."))
}

pub async fn compare(headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let id = compare_id(&headers, &id).await?;
    let store = store::current().await?;
    let products: Vec<Product> = sqlx::query_as(
        "SELECT p.id, p.sku, p.name, p.price_cents, p.status, p.type_id, p.qty, p.final_cents \
         FROM compare_items c JOIN store_products p ON p.id = c.product_id AND p.store_id = $1 \
         WHERE c.list_id = $2 AND p.status = 1 ORDER BY p.id",
    )
    .bind(store.id)
    .bind(&id)
    .fetch_all(pool()?)
    .await?;
    let attributes: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT a.product_id, a.attribute_code, a.value FROM product_attributes a \
         JOIN compare_items c ON c.product_id = a.product_id WHERE c.list_id = $1 ORDER BY a.attribute_code",
    )
    .bind(&id)
    .fetch_all(pool()?)
    .await?;
    let items: Vec<Value> = products
        .iter()
        .map(|p| {
            let own: serde_json::Map<String, Value> =
                attributes.iter().filter(|a| a.0 == p.id).map(|a| (a.1.clone(), json!(a.2))).collect();
            json!({ "product": p.to_magento(&store), "attributes": own })
        })
        .collect();
    Ok(Json(json!({ "item_count": items.len(), "items": items })))
}

pub async fn compare_add(headers: HeaderMap, Path((id, sku)): Path<(String, String)>) -> ApiResult<Json<bool>> {
    let id = compare_id(&headers, &id).await?;
    let product = visible(&sku).await?;
    let mut tx = pool()?.begin().await?;
    sqlx::query("UPDATE compare_lists SET updated_at = unixepoch() WHERE id = $1").bind(&id).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO compare_items (list_id, product_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(&id)
        .bind(product.id)
        .execute(&mut *tx)
        .await?;
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM compare_items WHERE list_id = $1")
        .bind(&id)
        .fetch_one(&mut *tx)
        .await?;
    if count > 100 {
        return Err(ApiError::bad_request("A compare list can hold at most 100 products."));
    }
    tx.commit().await?;
    Ok(Json(true))
}

pub async fn compare_remove(headers: HeaderMap, Path((id, sku)): Path<(String, String)>) -> ApiResult<Json<bool>> {
    let id = compare_id(&headers, &id).await?;
    sqlx::query("DELETE FROM compare_items WHERE list_id = $1 AND product_id = (SELECT id FROM products WHERE sku = $2)")
        .bind(id)
        .bind(sku)
        .execute(pool()?)
        .await?;
    Ok(Json(true))
}

fn alert_kind(kind: &str) -> ApiResult<()> {
    if kind == "price" || kind == "stock" { Ok(()) } else { Err(ApiError::not_found("Unknown alert type.")) }
}

/// PUT /V1/products/{sku}/alerts/{price|stock} - mailed once by `schedule:work`.
pub async fn alert_add(headers: HeaderMap, Path((sku, kind)): Path<(String, String)>) -> ApiResult<Json<bool>> {
    let customer = customer_id(&headers).await?;
    alert_kind(&kind)?;
    let product = visible(&sku).await?;
    if kind == "stock" && product.qty > 0 {
        return Err(ApiError::bad_request("The product is in stock."));
    }
    sqlx::query(
        "INSERT INTO product_alerts (customer_id, product_id, website_id, kind, price_cents) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (customer_id, product_id, website_id, kind) DO UPDATE SET price_cents = excluded.price_cents",
    )
    .bind(customer)
    .bind(product.id)
    .bind(store::current().await?.website_id)
    .bind(kind)
    .bind(product.final_cents)
    .execute(pool()?)
    .await?;
    Ok(Json(true))
}

pub async fn alert_remove(headers: HeaderMap, Path((sku, kind)): Path<(String, String)>) -> ApiResult<Json<bool>> {
    let customer = customer_id(&headers).await?;
    alert_kind(&kind)?;
    sqlx::query(
        "DELETE FROM product_alerts WHERE customer_id = $1 AND kind = $2 AND website_id = $3 \
         AND product_id = (SELECT id FROM products WHERE sku = $4)",
    )
    .bind(customer)
    .bind(kind)
    .bind(store::current().await?.website_id)
    .bind(sku)
    .execute(pool()?)
    .await?;
    Ok(Json(true))
}

#[derive(Deserialize)]
pub struct SendFriend {
    recipients: Vec<String>,
}

/// POST /V1/products/{sku}/send-friend - customers only, up to 5 addresses. The
/// mail has no free text, so it cannot be used to send somebody else's message.
pub async fn send_friend(
    headers: HeaderMap,
    Path(sku): Path<String>,
    Json(body): Json<SendFriend>,
) -> ApiResult<Json<bool>> {
    customer_id(&headers).await?;
    let store = store::current().await?;
    if store.config("sendfriend/email/enabled") != Some("1") {
        return Err(ApiError::not_found("Sending products to friends is not enabled."));
    }
    let valid = |r: &String| r.contains('@') && r.len() <= 254 && !r.contains(['\r', '\n', ',']);
    if !(1..=5).contains(&body.recipients.len()) || !body.recipients.iter().all(valid) {
        return Err(ApiError::bad_request("One to five valid email addresses are required."));
    }
    let product = visible(&sku).await?;
    for recipient in &body.recipients {
        let message = emails::ProductNotice {
            subject: "A friend recommends a product",
            name: product.name.clone(),
            price: store.format(store.convert(product.final_cents)),
        };
        emails::send(recipient, message).await;
    }
    Ok(Json(true))
}
