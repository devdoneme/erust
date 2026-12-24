//! Server-rendered storefront. The cart id lives in the session, and every
//! cart action goes through the REST cart handlers so the rules are the same.
use std::collections::HashMap;

use larust_http::axum::extract::{Path, Query};
use larust_http::axum::response::{IntoResponse, Redirect, Response};
use larust_http::axum::{Form, Json};
use larust_http::session::Session;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use larust_support::view;
use serde::Deserialize;

use crate::controllers::cart_controller as cart;
use crate::models::product::COLUMNS;
use crate::models::Product;
use crate::services::store::{self, Store};
use crate::services::{methods, search, ApiError, ApiResult};

/// Carts belong to a website, so the session keeps one for each.
pub(crate) async fn cart_key() -> ApiResult<String> {
    Ok(match store::current().await?.website_id {
        1 => "cart_id".into(),
        id => format!("cart_id_{id}"),
    })
}

struct Card {
    id: i64,
    sku: String,
    name: String,
    price: String,
}

/// An amount from a REST answer, already in the shopper's currency.
fn amount(store: &Store, value: &Value) -> String {
    store.format((value.as_f64().unwrap_or_default() * 100.0).round() as i64)
}

fn card(store: &Store, p: Product) -> Card {
    Card { id: p.id, price: store.format(store.convert(p.final_cents)), sku: p.sku, name: p.name }
}

/// The theme named by `THEME`. Only built-in names, so no path comes from config.
pub async fn theme() -> Response {
    let css = match larust_support::config_env::env("THEME").as_str() {
        "dark" => include_str!("../../../resources/themes/dark.css"),
        _ => include_str!("../../../resources/themes/default.css"),
    };
    ([(larust_http::axum::http::header::CONTENT_TYPE, "text/css")], css).into_response()
}

pub async fn home(Query(query): Query<HashMap<String, String>>) -> ApiResult<Response> {
    let q = query.get("q").cloned().unwrap_or_default();
    let store = store::current().await?;
    let items: Vec<Product> = if q.trim().is_empty() {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM store_products p WHERE p.store_id = ? AND p.status = 1 ORDER BY p.id LIMIT 50"
        )))
        .bind(store.id)
        .fetch_all(pool()?)
        .await?
    } else {
        search::products(&q, 50, 0).await?.0
    };
    let products: Vec<Card> = items.into_iter().map(|p| card(&store, p)).collect();
    Ok(view!("shop.home", { q, products }).into_response())
}

// Pages are addressed by id because a SKU may contain slashes.
async fn product_page(session: &Session, id: i64, error: String) -> ApiResult<Response> {
    let store = store::current().await?;
    let product: Product = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM store_products p WHERE p.store_id = ? AND p.id = ? AND p.status = 1"
    )))
    .bind(store.id)
    .bind(id)
    .fetch_optional(pool()?)
    .await?
    .ok_or_else(|| ApiError::not_found("Page not found."))?;

    // A configurable product is bought through one of its variants.
    let choices: Vec<Card> = if product.type_id == "configurable" {
        let variants: Vec<Product> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM product_relations r JOIN store_products p ON p.id = r.child_id \
             WHERE p.store_id = ? AND r.parent_id = ? AND p.status = 1 ORDER BY p.id"
        )))
        .bind(store.id)
        .bind(id)
        .fetch_all(pool()?)
        .await?;
        variants.into_iter().map(|p| card(&store, p)).collect()
    } else {
        vec![Card { id, sku: product.sku.clone(), name: product.name.clone(), price: String::new() }]
    };

    let csrf_token = larust_http::csrf::token(session).await;
    let Card { sku, name, price, .. } = card(&store, product);
    Ok(view!("shop.product", { id, sku, name, price, choices, error, csrf_token }).into_response())
}

pub async fn product(session: Session, Path(id): Path<i64>) -> ApiResult<Response> {
    product_page(&session, id, String::new()).await
}

/// The session's cart, if it has not been ordered or cleaned up since.
async fn current_cart(session: &Session) -> Option<String> {
    let id: String = session.get(&cart_key().await.ok()?).await.ok().flatten()?;
    let _ = cart::items(Path(id.clone())).await.ok()?;
    Some(id)
}

#[derive(Deserialize)]
pub struct AddForm {
    product_id: i64,
    sku: String,
    qty: i64,
}

pub async fn add(session: Session, Form(form): Form<AddForm>) -> ApiResult<Response> {
    let cart_id = match current_cart(&session).await {
        Some(id) => id,
        None => {
            let Json(id) = cart::create().await?;
            session
                .insert(&cart_key().await?, &id)
                .await
                .map_err(|_| ApiError::bad_request("Could not start a cart."))?;
            id
        }
    };
    let body = serde_json::from_value(json!({ "cartItem": { "sku": form.sku, "qty": form.qty } }))
        .map_err(|_| ApiError::bad_request("Invalid cart item."))?;
    match cart::add_item(Path(cart_id), Json(body)).await {
        Ok(_) => Ok(Redirect::to("/cart").into_response()),
        Err(error) => product_page(&session, form.product_id, error.1).await,
    }
}

struct Line {
    id: i64,
    name: String,
    qty: i64,
    price: String,
}

struct Choice {
    code: String,
    title: String,
}

async fn cart_page(session: &Session, error: String) -> ApiResult<Response> {
    let store = store::current().await?;
    let mut items = Vec::new();
    let (mut subtotal, mut shipping, mut total) = (String::new(), String::new(), String::new());
    let (mut discount, mut tax) = (String::new(), String::new());
    let (mut coupon, mut cents) = (String::new(), -1);
    if let Some(id) = current_cart(session).await {
        let Json(rows) = cart::items(Path(id.clone())).await?;
        items = rows
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| Line {
                id: row["item_id"].as_i64().unwrap_or_default(),
                name: row["name"].as_str().unwrap_or_default().to_string(),
                qty: row["qty"].as_i64().unwrap_or_default(),
                price: amount(&store, &row["price"]),
            })
            .collect();
        let Json(totals) = cart::totals(Path(id.clone())).await?;
        subtotal = amount(&store, &totals["subtotal"]);
        // Only shown when there is one.
        let some = |v: &Value| if v.as_f64() == Some(0.0) { String::new() } else { amount(&store, v) };
        discount = some(&json!(-totals["discount_amount"].as_f64().unwrap_or_default()));
        tax = some(&totals["tax_amount"]);
        shipping = amount(&store, &totals["shipping_amount"]);
        total = amount(&store, &totals["grand_total"]);
        cents = (totals["base_grand_total"].as_f64().unwrap_or_default() * 100.0).round() as i64;
        let saved: Option<(Option<String>,)> = sqlx::query_as("SELECT coupon_code FROM quotes WHERE id = ?")
            .bind(&id)
            .fetch_optional(pool()?)
            .await?;
        coupon = saved.and_then(|(code,)| code).unwrap_or_default();
    }
    let option = |code: &str, title: &str| Choice { code: code.into(), title: title.into() };
    let carriers: Vec<Choice> = methods::carriers(&store).iter().map(|c| option(c.0, c.2)).collect();
    let payments: Vec<Choice> = methods::payments_for(&store, cents).iter().map(|p| option(p.0, p.1)).collect();
    let csrf_token = larust_http::csrf::token(session).await;
    Ok(view!("shop.cart", {
        items, subtotal, discount, tax, shipping, total, carriers, payments, coupon, error, csrf_token
    })
    .into_response())
}

pub async fn cart_view(session: Session) -> ApiResult<Response> {
    cart_page(&session, String::new()).await
}

/// Back to the cart, or the cart page with the reason it did not work.
async fn cart_result<T>(session: &Session, result: ApiResult<T>) -> ApiResult<Response> {
    match result {
        Ok(_) => Ok(Redirect::to("/cart").into_response()),
        Err(error) => cart_page(session, error.1).await,
    }
}

#[derive(Deserialize)]
pub struct ItemForm {
    qty: i64,
}

/// POST /cart/items/{id} - sets the quantity; 0 removes the item.
pub async fn update_item(session: Session, Path(item): Path<i64>, Form(f): Form<ItemForm>) -> ApiResult<Response> {
    let Some(id) = current_cart(&session).await else {
        return Ok(Redirect::to("/cart").into_response());
    };
    let path = Path((id, item));
    if f.qty == 0 {
        return cart_result(&session, cart::remove_item(path).await).await;
    }
    let body = serde_json::from_value(json!({ "cartItem": { "qty": f.qty } }))
        .map_err(|_| ApiError::bad_request("Invalid quantity."))?;
    cart_result(&session, cart::update_item(path, Json(body)).await).await
}

#[derive(Deserialize)]
pub struct CouponForm {
    code: String,
}

/// POST /cart/coupon - an empty code removes the coupon.
pub async fn coupon(session: Session, Form(f): Form<CouponForm>) -> ApiResult<Response> {
    let Some(id) = current_cart(&session).await else {
        return Ok(Redirect::to("/cart").into_response());
    };
    let code = f.code.trim();
    if code.is_empty() {
        return cart_result(&session, cart::remove_coupon(Path(id)).await).await;
    }
    cart_result(&session, cart::apply_coupon(Path((id, code.to_string()))).await).await
}

#[derive(Deserialize)]
pub struct CheckoutForm {
    // Without a choice the first enabled method is used.
    shipping: Option<String>,
    payment: Option<String>,
    po_number: Option<String>,
    email: String,
    firstname: String,
    lastname: String,
    street: String,
    city: String,
    postcode: String,
    country_id: String,
    telephone: String,
}

pub async fn checkout(session: Session, Form(f): Form<CheckoutForm>) -> ApiResult<Response> {
    let store = store::current().await?;
    let Some(cart_id) = current_cart(&session).await else {
        return Ok(Redirect::to("/cart").into_response());
    };
    let carriers = methods::carriers(&store);
    let carrier = match &f.shipping {
        Some(code) => carriers.iter().find(|c| c.0 == code),
        None => carriers.first(),
    };
    let Some((carrier, method, ..)) = carrier else {
        return cart_page(&session, "The requested shipping method is not available.".into()).await;
    };
    let shipping = serde_json::from_value(json!({ "addressInformation": {
        "shipping_address": {
            "email": f.email, "firstname": f.firstname, "lastname": f.lastname,
            "street": [f.street], "city": f.city, "postcode": f.postcode,
            "country_id": f.country_id, "telephone": f.telephone,
        },
        "shipping_carrier_code": carrier, "shipping_method_code": method,
    }}))
    .map_err(|_| ApiError::bad_request("Invalid address."))?;
    if let Err(error) = cart::shipping_information(Path(cart_id.clone()), Json(shipping)).await {
        return cart_page(&session, error.1).await;
    }
    let payment = f.payment.or_else(|| methods::payments(&store).first().map(|p| p.0.to_string()));
    let payment = serde_json::from_value(json!({ "paymentMethod": { "method": payment, "po_number": f.po_number } }))
        .map_err(|_| ApiError::bad_request("Invalid payment."))?;
    match cart::place_order(Path(cart_id), Json(payment)).await {
        Ok(Json(order_id)) => {
            let _ = session.remove::<String>(&cart_key().await?).await;
            Ok(view!("shop.success", { order_id }).into_response())
        }
        Err(error) => cart_page(&session, error.1).await,
    }
}
