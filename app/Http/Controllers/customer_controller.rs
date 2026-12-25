//! Customer accounts, tokens and the `/carts/mine` routes, which resolve the
//! caller's own cart and then reuse the guest-cart handlers.
use larust_http::axum::extract::Path;
use larust_http::axum::http::{header, HeaderMap};
use larust_http::axum::Json;
use larust_support::auth::{hash_password, verify_password};
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use crate::controllers::cart_controller as cart;
use crate::services::token::{digest, now};
use crate::services::{store, ApiError, ApiResult};

/// Magento defaults: 1 hour token lifetime, 6 failures lock for 30 minutes.
const TOKEN_SECONDS: i64 = 3600;
const MAX_FAILURES: i64 = 6;
const LOCK_SECONDS: i64 = 1800;

pub(crate) async fn customer_id(headers: &HeaderMap) -> ApiResult<i64> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    sqlx::query_as::<_, (i64,)>(
        "SELECT customer_id FROM customer_tokens WHERE token_hash = $1 AND expires_at > $2",
    )
    .bind(digest(token))
    .bind(now())
    .fetch_optional(pool()?)
    .await?
    .map(|(id,)| id)
    .ok_or_else(|| ApiError::unauthorized("The consumer isn't authorized to access this resource."))
}

#[derive(Deserialize)]
pub struct Register {
    customer: NewCustomer,
    password: String,
}

#[derive(Deserialize)]
struct NewCustomer {
    email: String,
    firstname: String,
    lastname: String,
}

pub async fn register(Json(body): Json<Register>) -> ApiResult<Json<Value>> {
    let Register { customer, password } = body;
    let email = customer.email.trim().to_string();
    if !email.contains('@') || customer.firstname.trim().is_empty() || customer.lastname.trim().is_empty() {
        return Err(ApiError::bad_request("Email, first name and last name are required."));
    }
    if !(8..=256).contains(&password.len()) {
        return Err(ApiError::bad_request("The password must be 8 to 256 characters."));
    }
    // Argon2 is deliberately slow; keep it off the async workers.
    let hash = tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|_| ApiError::bad_request("Could not process the password."))??;

    let created: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO customers (email, firstname, lastname, password_hash, store_id) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (email) DO NOTHING RETURNING id",
    )
    .bind(&email)
    .bind(customer.firstname.trim())
    .bind(customer.lastname.trim())
    .bind(hash)
    .bind(store::current().await?.id)
    .fetch_optional(pool()?)
    .await?;
    let (id,) = created.ok_or_else(|| {
        ApiError::bad_request("A customer with the same email address already exists.")
    })?;
    Ok(Json(json!({
        "id": id, "email": email,
        "firstname": customer.firstname.trim(), "lastname": customer.lastname.trim(),
    })))
}

#[derive(Deserialize)]
pub struct Credentials {
    username: String,
    password: String,
}

pub async fn token(Json(body): Json<Credentials>) -> ApiResult<Json<String>> {
    const DENIED: &str = "The account sign-in was incorrect or your account is disabled temporarily.";
    let found: Option<(i64, String)> = sqlx::query_as(
        "SELECT id, password_hash FROM customers WHERE email = $1 AND locked_until <= $2",
    )
    .bind(body.username.trim())
    .bind(now())
    .fetch_optional(pool()?)
    .await?;
    let Some((id, hash)) = found else {
        return Err(ApiError::unauthorized(DENIED));
    };

    let password = body.password;
    let valid = tokio::task::spawn_blocking(move || verify_password(&hash, &password))
        .await
        .map_err(|_| ApiError::unauthorized(DENIED))??;
    if !valid {
        sqlx::query(
            "UPDATE customers SET \
             locked_until = CASE WHEN failures + 1 >= $1 THEN $2 ELSE locked_until END, \
             failures = CASE WHEN failures + 1 >= $3 THEN 0 ELSE failures + 1 END WHERE id = $4",
        )
        .bind(MAX_FAILURES)
        .bind(now() + LOCK_SECONDS)
        .bind(MAX_FAILURES)
        .bind(id)
        .execute(pool()?)
        .await?;
        return Err(ApiError::unauthorized(DENIED));
    }

    sqlx::query("UPDATE customers SET failures = 0 WHERE id = $1")
        .bind(id)
        .execute(pool()?)
        .await?;
    let (token,): (String,) = sqlx::query_as("SELECT random_hex(32)")
        .fetch_one(pool()?)
        .await?;
    sqlx::query("INSERT INTO customer_tokens (token_hash, customer_id, expires_at) VALUES ($1, $2, $3)")
        .bind(digest(&token))
        .bind(id)
        .bind(now() + TOKEN_SECONDS)
        .execute(pool()?)
        .await?;
    Ok(Json(token))
}

pub async fn me(headers: HeaderMap) -> ApiResult<Json<Value>> {
    let id = customer_id(&headers).await?;
    let (email, firstname, lastname, group_id, store_id): (String, String, String, i64, i64) =
        sqlx::query_as("SELECT email, firstname, lastname, group_id, store_id FROM customers WHERE id = $1")
            .bind(id)
            .fetch_one(pool()?)
            .await?;
    Ok(Json(json!({ "id": id, "email": email, "firstname": firstname, "lastname": lastname, "group_id": group_id,
        "store_id": store_id })))
}

pub(crate) async fn my_cart(headers: &HeaderMap) -> ApiResult<String> {
    let id = customer_id(headers).await?;
    sqlx::query_as::<_, (String,)>("SELECT id FROM quotes WHERE customer_id = $1 AND is_active = 1 AND website_id = $2")
        .bind(id)
        .bind(store::current().await?.website_id)
        .fetch_optional(pool()?)
        .await?
        .map(|(cart,)| cart)
        .ok_or_else(|| ApiError::not_found("No such active cart."))
}

/// Returns the existing active cart, or creates one. The internal cart id is
/// never sent out, so `/guest-carts` cannot be used on a customer's cart.
pub async fn create_cart(headers: HeaderMap) -> ApiResult<Json<bool>> {
    let id = customer_id(&headers).await?;
    let store = cart::shop().await?;
    sqlx::query(
        "INSERT INTO quotes (id, customer_id, store_id, website_id) \
         VALUES (random_hex(16), $1, $2, $3) ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(store.id)
    .bind(store.website_id)
    .execute(pool()?)
    .await?;
    Ok(Json(true))
}

pub async fn items(headers: HeaderMap) -> ApiResult<Json<Value>> {
    let Json(mut items) = cart::items(Path(my_cart(&headers).await?)).await?;
    if let Some(list) = items.as_array_mut() {
        list.iter_mut().for_each(hide_cart_id);
    }
    Ok(Json(items))
}

fn hide_cart_id(item: &mut Value) {
    if let Some(fields) = item.as_object_mut() {
        fields.remove("quote_id");
    }
}

pub async fn add_item(headers: HeaderMap, body: Json<cart::AddItem>) -> ApiResult<Json<Value>> {
    let Json(mut item) = cart::add_item(Path(my_cart(&headers).await?), body).await?;
    hide_cart_id(&mut item);
    Ok(Json(item))
}

pub async fn totals(headers: HeaderMap) -> ApiResult<Json<Value>> {
    cart::totals(Path(my_cart(&headers).await?)).await
}

pub async fn shipping_information(
    headers: HeaderMap,
    body: Json<cart::ShippingInformation>,
) -> ApiResult<Json<Value>> {
    cart::shipping_information(Path(my_cart(&headers).await?), body).await
}

pub async fn apply_coupon(headers: HeaderMap, Path(code): Path<String>) -> ApiResult<Json<bool>> {
    cart::apply_coupon(Path((my_cart(&headers).await?, code))).await
}

pub async fn remove_coupon(headers: HeaderMap) -> ApiResult<Json<bool>> {
    cart::remove_coupon(Path(my_cart(&headers).await?)).await
}

pub async fn place_order(headers: HeaderMap, body: Json<cart::PlaceOrder>) -> ApiResult<Json<i64>> {
    cart::place_order(Path(my_cart(&headers).await?), body).await
}

pub async fn update_item(
    headers: HeaderMap,
    Path(item_id): Path<i64>,
    body: Json<cart::UpdateItem>,
) -> ApiResult<Json<Value>> {
    let Json(mut item) = cart::update_item(Path((my_cart(&headers).await?, item_id)), body).await?;
    hide_cart_id(&mut item);
    Ok(Json(item))
}

pub async fn remove_item(headers: HeaderMap, Path(item_id): Path<i64>) -> ApiResult<Json<bool>> {
    cart::remove_item(Path((my_cart(&headers).await?, item_id))).await
}

pub async fn estimate_shipping(
    headers: HeaderMap,
    body: Json<cart::EstimateShipping>,
) -> ApiResult<Json<Value>> {
    cart::estimate_shipping(Path(my_cart(&headers).await?), body).await
}

pub async fn shipping_methods(headers: HeaderMap) -> ApiResult<Json<Value>> {
    cart::shipping_methods(Path(my_cart(&headers).await?)).await
}

pub async fn payment_methods(headers: HeaderMap) -> ApiResult<Json<Value>> {
    cart::payment_methods(Path(my_cart(&headers).await?)).await
}
