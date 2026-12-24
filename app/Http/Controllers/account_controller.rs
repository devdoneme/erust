//! Customer pages. The session holds an ordinary customer token, and
//! registration and sign-in are the REST handlers.
use larust_http::axum::http::{header, HeaderMap};
use larust_http::axum::response::{IntoResponse, Redirect, Response};
use larust_http::axum::{Form, Json};
use larust_http::session::Session;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json};
use larust_support::view;
use serde::Deserialize;

use crate::controllers::customer_controller as customer;
use crate::controllers::storefront_controller::cart_key;
use crate::services::{currency, ApiError, ApiResult};

const TOKEN_KEY: &str = "customer_token";

async fn signin_view(session: &Session, error: String) -> Response {
    let csrf_token = larust_http::csrf::token(session).await;
    view!("shop.signin", { error, csrf_token }).into_response()
}

struct OrderRow {
    id: i64,
    total: String,
    status: String,
}

/// GET /account - the sign-in page until there is a valid token.
pub async fn account(session: Session) -> ApiResult<Response> {
    let token: Option<String> = session.get(TOKEN_KEY).await.ok().flatten();
    let mut headers = HeaderMap::new();
    if let Some(value) = token.and_then(|t| format!("Bearer {t}").parse().ok()) {
        headers.insert(header::AUTHORIZATION, value);
    }
    let Ok(Json(me)) = customer::me(headers).await else {
        return Ok(signin_view(&session, String::new()).await);
    };

    let rows: Vec<(i64, i64, String, String)> = sqlx::query_as(
        "SELECT entity_id, order_grand_total_cents, order_currency_code, status FROM sales_orders \
         WHERE customer_id = ? ORDER BY entity_id DESC LIMIT 50",
    )
    .bind(me["id"].as_i64().unwrap_or_default())
    .fetch_all(pool()?)
    .await?;
    let orders: Vec<OrderRow> = rows
        .into_iter()
        .map(|(id, cents, code, status)| OrderRow { id, total: currency::format(cents, &code), status })
        .collect();
    let name = format!(
        "{} {}",
        me["firstname"].as_str().unwrap_or_default(),
        me["lastname"].as_str().unwrap_or_default()
    );
    let email = me["email"].as_str().unwrap_or_default().to_string();
    let csrf_token = larust_http::csrf::token(&session).await;
    Ok(view!("shop.account", { name, email, orders, csrf_token }).into_response())
}

async fn sign_in(session: &Session, email: String, password: String) -> ApiResult<Response> {
    let credentials = serde_json::from_value(json!({ "username": email, "password": password }))
        .map_err(|_| ApiError::bad_request("Invalid sign-in."))?;
    let Json(token) = match customer::token(Json(credentials)).await {
        Ok(token) => token,
        Err(error) => return Ok(signin_view(session, error.1).await),
    };
    let failed = |_| ApiError::bad_request("Could not start the session.");
    // A new session id on sign-in defeats session fixation.
    session.cycle_id().await.map_err(failed)?;
    session.insert(TOKEN_KEY, &token).await.map_err(failed)?;

    // The cart filled before signing in becomes the customer's, unless the
    // account already has an active one.
    if let Some(cart) = session.get::<String>(&cart_key().await?).await.ok().flatten() {
        sqlx::query(
            "UPDATE OR IGNORE quotes SET customer_id = (SELECT id FROM customers WHERE email = ?) \
             WHERE id = ? AND is_active = 1 AND customer_id IS NULL",
        )
        .bind(email.trim())
        .bind(cart)
        .execute(pool()?)
        .await?;
    }
    Ok(Redirect::to("/account").into_response())
}

#[derive(Deserialize)]
pub struct SignIn {
    email: String,
    password: String,
}

pub async fn login(session: Session, Form(f): Form<SignIn>) -> ApiResult<Response> {
    sign_in(&session, f.email, f.password).await
}

#[derive(Deserialize)]
pub struct Register {
    firstname: String,
    lastname: String,
    email: String,
    password: String,
}

pub async fn register(session: Session, Form(f): Form<Register>) -> ApiResult<Response> {
    let body = serde_json::from_value(json!({
        "customer": { "email": f.email, "firstname": f.firstname, "lastname": f.lastname },
        "password": f.password,
    }))
    .map_err(|_| ApiError::bad_request("Invalid registration."))?;
    if let Err(error) = customer::register(Json(body)).await {
        return Ok(signin_view(&session, error.1).await);
    }
    sign_in(&session, f.email, f.password).await
}

/// Ends the whole session, so the next person does not inherit the cart.
pub async fn logout(session: Session) -> ApiResult<Response> {
    session
        .flush()
        .await
        .map_err(|_| ApiError::bad_request("Could not sign out."))?;
    Ok(Redirect::to("/account").into_response())
}
