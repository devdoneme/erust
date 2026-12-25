//! Customer pages. The session holds an ordinary customer token, and
//! registration and sign-in are the REST handlers.
use larust_http::axum::extract::{Path, Query};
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
use crate::services::{captcha, checkout, currency, downloads, store, ApiError, ApiResult};

/// Where to go after signing in.
const NEXT_KEY: &str = "after_signin";

/// The signed-in customer, with the headers the REST handlers want.
pub(crate) async fn signed_in(session: &Session) -> Option<(i64, HeaderMap)> {
    let token: String = session.get(TOKEN_KEY).await.ok().flatten()?;
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, format!("Bearer {token}").parse().ok()?);
    let id = customer::customer_id(&headers).await.ok()?;
    Some((id, headers))
}

/// To the sign-in page, and from there to `next`, a path of this shop.
pub(crate) async fn ask_signin(session: &Session, next: &str) -> Response {
    let _ = session.insert(NEXT_KEY, next).await;
    theme::notice(session, "account.signin_first").await;
    Redirect::to("/account").into_response()
}

/// Makes the session's cart the customer's. One they already have, from
/// another device, takes in what is in the session's.
pub(crate) async fn claim_cart(session: &Session, customer: i64) -> ApiResult<()> {
    let key = cart_key().await?;
    let website = store::current().await?.website_id;
    let here: Option<String> = session.get(&key).await.ok().flatten();
    let own: Option<(String,)> = sqlx::query_as("SELECT id FROM quotes WHERE customer_id = $1 AND is_active = 1 AND website_id = $2")
        .bind(customer)
        .bind(website)
        .fetch_optional(pool()?)
        .await?;
    let Some((own,)) = own else {
        if let Some(cart) = here {
            sqlx::query("UPDATE quotes SET customer_id = $1 WHERE id = $2 AND is_active = 1 AND customer_id IS NULL AND website_id = $3")
                .bind(customer)
                .bind(cart)
                .bind(website)
                .execute(pool()?)
                .await?;
        }
        return Ok(());
    };
    if let Some(cart) = here.filter(|cart| *cart != own) {
        checkout::unhold(&cart).await?;
        checkout::unhold(&own).await?;
        let mut tx = pool()?.begin().await?;
        // Only a guest's, and only once.
        let taken = sqlx::query("UPDATE quotes SET is_active = 0 WHERE id = $1 AND is_active = 1 AND customer_id IS NULL AND website_id = $2")
            .bind(&cart)
            .bind(website)
            .execute(&mut *tx)
            .await?;
        if taken.rows_affected() > 0 {
            sqlx::query(
                "INSERT INTO quote_items (quote_id, product_id, qty) SELECT $1, product_id, qty FROM quote_items WHERE quote_id = $2 \
                 ON CONFLICT (quote_id, product_id) DO UPDATE SET qty = LEAST(quote_items.qty + excluded.qty, 10000)",
            )
            .bind(&own)
            .bind(&cart)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
    }
    session.insert(&key, own).await.map_err(|_| ApiError::bad_request("Could not start the session."))
}

/// `form` is what was typed, without the passwords.
async fn signin_view(session: &Session, error: String, form: Value) -> ApiResult<Response> {
    let email = form["email"].as_str().unwrap_or_default();
    let shown = json!({
        captcha::LOGIN: captcha::show(session, captcha::LOGIN, email).await?,
        captcha::CREATE: captcha::show(session, captcha::CREATE, "").await?,
    });
    theme::page(session, "signin", json!({ "error": error, "form": form, "captcha": shown })).await
}

#[derive(Deserialize)]
pub struct Another {
    new: Option<String>,
}

/// GET /captcha/{form} - the picture of the form's letters; `?new=` changes them.
pub async fn captcha_picture(session: Session, Path(form): Path<String>, Query(q): Query<Another>) -> ApiResult<Response> {
    let png = captcha::picture(&session, &form, q.new.is_some()).await?;
    Ok(([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "no-store")], png).into_response())
}

/// GET /account - the sign-in page until there is a valid token.
pub async fn account(session: Session) -> ApiResult<Response> {
    let Some((_, headers)) = signed_in(&session).await else {
        return signin_view(&session, String::new(), json!({})).await;
    };
    let Json(me) = customer::me(headers).await?;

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
        Err(error) => {
            captcha::failed(captcha::LOGIN, &email).await?;
            return signin_view(session, error.1, json!({ "email": email })).await;
        }
    };
    captcha::succeeded(captcha::LOGIN, &email).await?;
    let failed = |_| ApiError::bad_request("Could not start the session.");
    // A new session id on sign-in defeats session fixation.
    session.cycle_id().await.map_err(failed)?;
    session.insert(TOKEN_KEY, &token).await.map_err(failed)?;

    if let Some((customer, headers)) = signed_in(session).await {
        claim_cart(session, customer).await?;
        crate::controllers::shopper_controller::claim_compare(session, headers).await?;
    }
    // Back to what needed an account, if anything did. Only pages put it there.
    let next: Option<String> = session.remove(NEXT_KEY).await.ok().flatten();
    Ok(Redirect::to(next.as_deref().unwrap_or("/account")).into_response())
}

#[derive(Deserialize)]
pub struct SignIn {
    email: String,
    password: String,
    captcha: Option<String>,
}

pub async fn login(session: Session, Form(f): Form<SignIn>) -> ApiResult<Response> {
    if let Err(error) = captcha::check(&session, captcha::LOGIN, &f.email, f.captcha.as_deref()).await {
        return signin_view(&session, error.1, json!({ "email": f.email })).await;
    }
    sign_in(&session, f.email, f.password).await
}

#[derive(Deserialize)]
pub struct Register {
    firstname: String,
    lastname: String,
    email: String,
    password: String,
    captcha: Option<String>,
}

pub async fn register(session: Session, Form(f): Form<Register>) -> ApiResult<Response> {
    let form = json!({ "register": true, "email": f.email, "firstname": f.firstname, "lastname": f.lastname });
    if let Err(error) = captcha::check(&session, captcha::CREATE, "", f.captcha.as_deref()).await {
        return signin_view(&session, error.1, form).await;
    }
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
