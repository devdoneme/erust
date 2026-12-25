//! Customer pages. The session holds an ordinary customer token, and
//! registration and sign-in are the REST handlers.
use larust_http::axum::http::{header, HeaderMap};
use larust_http::axum::response::{IntoResponse, Redirect, Response};
use larust_http::axum::{Form, Json};
use larust_http::session::Session;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use serde::Deserialize;

use crate::controllers::customer_controller as customer;
use crate::controllers::storefront_controller::{cart_key, CUSTOMER_KEY as TOKEN_KEY};
use crate::controllers::theme_controller as theme;
use crate::services::{currency, downloads, ApiError, ApiResult};


/// `form` is what was typed, without the passwords.
async fn signin_view(session: &Session, error: String, form: Value) -> ApiResult<Response> {
    theme::page(session, "signin", json!({ "error": error, "form": form })).await
}

/// GET /account - the sign-in page until there is a valid token.
pub async fn account(session: Session) -> ApiResult<Response> {
    let token: Option<String> = session.get(TOKEN_KEY).await.ok().flatten();
    let mut headers = HeaderMap::new();
    if let Some(value) = token.and_then(|t| format!("Bearer {t}").parse().ok()) {
        headers.insert(header::AUTHORIZATION, value);
    }
    let Ok(Json(me)) = customer::me(headers).await else {
        return signin_view(&session, String::new(), json!({})).await;
    };

    let rows: Vec<(i64, i64, String, String, i64)> = sqlx::query_as(
        "SELECT entity_id, order_grand_total_cents, order_currency_code, status, created_at FROM sales_orders \
         WHERE customer_id = $1 ORDER BY entity_id DESC LIMIT 50",
    )
    .bind(me["id"].as_i64().unwrap_or_default())
    .fetch_all(pool()?)
    .await?;
    let orders: Vec<Value> = rows
        .into_iter()
        .map(|(id, cents, code, status, at)| {
            json!({ "id": id, "total": currency::format(cents, &code), "status": status, "created_at": at })
        })
        .collect();
    let downloads: Vec<Value> = downloads::of_customer(me["id"].as_i64().unwrap_or_default())
        .await?
        .iter()
        // The path is empty until it can be downloaded.
        .map(|d| json!({ "product": d["product_name"], "title": d["title"], "path": d["path"] }))
        .collect();
    let context = json!({ "customer": me, "orders": orders, "downloads": downloads });
    theme::page(&session, "account", context).await
}

async fn sign_in(session: &Session, email: String, password: String) -> ApiResult<Response> {
    let credentials = serde_json::from_value(json!({ "username": email.as_str(), "password": password }))
        .map_err(|_| ApiError::bad_request("Invalid sign-in."))?;
    let Json(token) = match customer::token(Json(credentials)).await {
        Ok(token) => token,
        Err(error) => return signin_view(session, error.1, json!({ "email": email })).await,
    };
    let failed = |_| ApiError::bad_request("Could not start the session.");
    // A new session id on sign-in defeats session fixation.
    session.cycle_id().await.map_err(failed)?;
    session.insert(TOKEN_KEY, &token).await.map_err(failed)?;

    // The cart filled before signing in becomes the customer's, unless the
    // account already has an active one.
    if let Some(cart) = session.get::<String>(&cart_key().await?).await.ok().flatten() {
        sqlx::query(
            "UPDATE quotes SET customer_id = (SELECT id FROM customers WHERE email = $1) \
             WHERE id = $2 AND is_active = 1 AND customer_id IS NULL \
             AND NOT EXISTS (SELECT 1 FROM quotes o JOIN customers c ON c.id = o.customer_id \
                 WHERE c.email = $1 AND o.is_active = 1 AND o.website_id = quotes.website_id)",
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
    let form = json!({ "register": true, "email": f.email, "firstname": f.firstname, "lastname": f.lastname });
    let body = serde_json::from_value(json!({
        "customer": { "email": f.email, "firstname": f.firstname, "lastname": f.lastname },
        "password": f.password,
    }))
    .map_err(|_| ApiError::bad_request("Invalid registration."))?;
    if let Err(error) = customer::register(Json(body)).await {
        return signin_view(&session, error.1, form).await;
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
