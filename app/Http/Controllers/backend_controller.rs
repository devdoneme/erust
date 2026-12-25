//! The admin's pages. The session holds an ordinary admin token, so expiry,
//! ACL resources and every action are exactly those of the REST API. The
//! screens themselves are the React app in `admin/`, built to static files.
use std::sync::OnceLock;

use larust_http::axum::extract::{Path, Request};
use larust_http::axum::http::{header, HeaderMap, StatusCode};
use larust_http::axum::response::{Html, IntoResponse, Redirect, Response};
use larust_http::axum::{Form, Json, Router};
use larust_http::session::Session;
use larust_support::serde_json::{json, Value};
use larust_support::view;
use serde::Deserialize;
use tower::ServiceExt;

use crate::middleware::admin::{authorize, username};
use crate::services::{admin, store, ApiError, ApiResult};

const TOKEN_KEY: &str = "admin_token";

/// The signed-in admin's headers, or `None` to show the sign-in page.
pub(crate) async fn signed_in(session: &Session) -> Option<HeaderMap> {
    let token: String = session.get(TOKEN_KEY).await.ok().flatten()?;
    admin::resources(&token).await.ok().flatten()?;
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, format!("Bearer {token}").parse().ok()?);
    Some(headers)
}

pub(crate) fn to_login() -> Response {
    Redirect::to("/admin/login").into_response()
}

fn signed_out() -> ApiError {
    ApiError::unauthorized("Please sign in again.")
}

async fn login_view(session: &Session, error: String) -> Response {
    let csrf_token = larust_http::csrf::token(session).await;
    view!("admin.login", { error, csrf_token }).into_response()
}

pub async fn login_page(session: Session) -> Response {
    login_view(&session, String::new()).await
}

#[derive(Deserialize)]
pub struct Login {
    username: String,
    password: String,
}

pub async fn login(session: Session, Form(form): Form<Login>) -> ApiResult<Response> {
    match admin::issue_token(&form.username, form.password).await {
        Ok(token) => {
            let failed = |_| ApiError::bad_request("Could not start the session.");
            // A new session id on sign-in defeats session fixation.
            session.cycle_id().await.map_err(failed)?;
            session.insert(TOKEN_KEY, token).await.map_err(failed)?;
            // A cashier may not be allowed to see the orders.
            let headers = signed_in(&session).await.unwrap_or_default();
            let orders = authorize(&headers, "Magento_Sales::actions_view").await.is_ok();
            let cashier = authorize(&headers, crate::controllers::pos_controller::SELL).await.is_ok();
            Ok(Redirect::to(if cashier && !orders { "/pos" } else { "/admin" }).into_response())
        }
        Err(error) if error.0 == StatusCode::UNAUTHORIZED => {
            let text = "Sai tên đăng nhập hoặc mật khẩu, hoặc tài khoản đang bị tạm khóa.";
            Ok(login_view(&session, text.into()).await)
        }
        Err(error) => Err(error),
    }
}

/// POST /admin/api/logout - the shop's cart in the same session stays.
pub async fn logout(session: Session) -> ApiResult<Json<bool>> {
    if let Some(token) = session.get::<String>(TOKEN_KEY).await.ok().flatten() {
        admin::revoke(&token).await?;
    }
    let failed = |_| ApiError::bad_request("Could not end the session.");
    session.remove::<String>(TOKEN_KEY).await.map_err(failed)?;
    session.cycle_id().await.map_err(failed)?;
    Ok(Json(true))
}

/// GET /admin and everything below it: the app finds the screen by itself.
pub async fn app(session: Session) -> Response {
    if signed_in(&session).await.is_none() {
        return to_login();
    }
    match std::fs::read_to_string(crate::paths().public().join("assets/admin/index.html")) {
        // Never cached: it names the files of the current build.
        Ok(page) => ([(header::CACHE_CONTROL, "no-store")], Html(page)).into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Html("<!doctype html><meta charset=utf-8><p>Giao diện admin chưa được build: chạy <code>npm ci &amp;&amp; npm run build</code> trong thư mục <code>admin/</code>."),
        )
            .into_response(),
    }
}

/// GET /admin/api/session - who is signed in and what the app may show.
pub async fn session_info(session: Session) -> ApiResult<Response> {
    let headers = signed_in(&session).await.ok_or_else(signed_out)?;
    let token: String = session.get(TOKEN_KEY).await.ok().flatten().unwrap_or_default();
    let resources = admin::resources(&token).await?.unwrap_or_default();
    let store = store::current().await?;
    let body: Value = json!({
        "username": username(&headers).await?,
        "resources": resources.split(',').map(str::trim).collect::<Vec<_>>(),
        "layout": larust_support::serde_json::from_str::<Value>(&admin::layout(&token).await?).unwrap_or_default(),
        "csrf": larust_http::csrf::token(&session).await,
        "base_currency": store.base,
        "store_name": store.config("general/store_information/name").unwrap_or("erust"),
    });
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response())
}

/// Sends the request to an API route as the session's admin. Only what is
/// passed on is taken from the browser; the web middleware checked CSRF.
pub(crate) async fn forward(session: &Session, routes: Router, path: &str, request: Request) -> ApiResult<Response> {
    let headers = signed_in(session).await.ok_or_else(signed_out)?;
    let query = request.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let mut inner = Request::builder().method(request.method().clone()).uri(format!("{path}{query}"));
    if let Some(sent) = inner.headers_mut() {
        sent.extend(headers);
        if let Some(kind) = request.headers().get(header::CONTENT_TYPE) {
            sent.insert(header::CONTENT_TYPE, kind.clone());
        }
    }
    let inner = inner.body(request.into_body()).map_err(|_| ApiError::not_found("Request does not match any route."))?;
    Ok(routes.oneshot(inner).await.unwrap_or_else(|never| match never {}))
}

/// The path as sent: SKUs in it stay percent-encoded.
fn after<'a>(request: &'a Request, prefix: &str) -> &'a str {
    request.uri().path().strip_prefix(prefix).unwrap_or_default()
}

/// /admin/api/rest/{path} is /rest/V1/{path}.
pub async fn rest(session: Session, Path(_): Path<String>, request: Request) -> ApiResult<Response> {
    static ROUTES: OnceLock<Router> = OnceLock::new();
    let routes = ROUTES.get_or_init(|| crate::routes::api::v1().into_axum_router()).clone();
    let path = format!("/V1{}", after(&request, "/admin/api/rest"));
    forward(&session, routes, &path, request).await
}

/// /admin/api/v1/{path} is /api/v1/{path}.
pub async fn api(session: Session, Path(_): Path<String>, request: Request) -> ApiResult<Response> {
    static ROUTES: OnceLock<Router> = OnceLock::new();
    let make = || crate::routes::api::catalog().merge("", crate::routes::api::channels()).merge("", crate::routes::api::lists());
    let routes = ROUTES.get_or_init(|| make().into_axum_router()).clone();
    let path = after(&request, "/admin/api/v1").to_string();
    forward(&session, routes, &path, request).await
}
