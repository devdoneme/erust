//! The admin's pages. The session holds an ordinary admin token, so expiry,
//! ACL resources and every action are exactly those of the REST API. The
//! screens themselves are the React app in `admin/`, built to static files.
use std::sync::OnceLock;

use larust_http::axum::extract::{Path, Query, Request};
use larust_http::axum::http::{header, HeaderMap, StatusCode};
use larust_http::axum::response::{Html, IntoResponse, Redirect, Response};
use larust_http::axum::{Form, Json, Router};
use larust_http::session::Session;
use larust_support::serde_json::{json, Value};
use larust_support::view;
use serde::{Deserialize, Serialize};
use tower::ServiceExt;

use crate::middleware::admin::{authorize, username};
use crate::services::token::now;
use crate::services::{admin, captcha, store, totp, ApiError, ApiResult};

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

/// Someone who gave the right password and still owes the second step.
const PENDING_KEY: &str = "admin_pending";
const PENDING_SECONDS: i64 = 600;
const WRONG_LETTERS: &str = "Chữ trong hình chưa đúng. Hãy nhập lại theo hình mới.";

#[derive(Serialize, Deserialize)]
struct Pending {
    id: i64,
    username: String,
    at: i64,
    /// For an account that still has to set its app up.
    secret: Option<String>,
}

fn no_session<E>(_: E) -> ApiError {
    ApiError::bad_request("Could not start the session.")
}

async fn login_view(session: &Session, typed: &str, error: &str, notice: &str) -> ApiResult<Response> {
    let csrf_token = larust_http::csrf::token(session).await;
    let captcha = captcha::show(session, captcha::ADMIN_LOGIN, typed).await?;
    let (error, notice, username) = (error.to_string(), notice.to_string(), typed.to_string());
    Ok(view!("admin.login", { error, notice, username, captcha, csrf_token }).into_response())
}

pub async fn login_page(session: Session) -> ApiResult<Response> {
    login_view(&session, "", "", "").await
}

#[derive(Deserialize)]
pub struct Login {
    username: String,
    password: String,
    captcha: Option<String>,
}

pub async fn login(session: Session, Form(form): Form<Login>) -> ApiResult<Response> {
    if captcha::check(&session, captcha::ADMIN_LOGIN, &form.username, form.captcha.as_deref()).await.is_err() {
        return login_view(&session, &form.username, WRONG_LETTERS, "").await;
    }
    let (id, next) = match admin::first_step(&form.username, form.password).await {
        Ok(found) => found,
        Err(error) if error.0 == StatusCode::UNAUTHORIZED => {
            captcha::failed(captcha::ADMIN_LOGIN, &form.username).await?;
            let text = "Sai tên đăng nhập hoặc mật khẩu, hoặc tài khoản đang bị tạm khóa.";
            return login_view(&session, &form.username, text, "").await;
        }
        Err(error) => return Err(error),
    };
    captcha::succeeded(captcha::ADMIN_LOGIN, &form.username).await?;
    if next == admin::Next::Nothing {
        return enter(&session, id).await;
    }
    session.cycle_id().await.map_err(no_session)?;
    let secret = (next == admin::Next::SetUp).then(totp::secret);
    let pending = Pending { id, username: form.username.trim().into(), at: now(), secret };
    session.insert(PENDING_KEY, pending).await.map_err(no_session)?;
    Ok(Redirect::to("/admin/two-factor").into_response())
}

/// Opens the session of an account that has done all steps.
async fn enter(session: &Session, id: i64) -> ApiResult<Response> {
    let token = admin::open(id).await?;
    // A new session id on sign-in defeats session fixation.
    session.cycle_id().await.map_err(no_session)?;
    session.insert(TOKEN_KEY, token).await.map_err(no_session)?;
    // A cashier may not be allowed to see the orders.
    let headers = signed_in(session).await.unwrap_or_default();
    let orders = authorize(&headers, "Magento_Sales::actions_view").await.is_ok();
    let cashier = authorize(&headers, crate::controllers::pos_controller::SELL).await.is_ok();
    Ok(Redirect::to(if cashier && !orders { "/pos" } else { "/admin" }).into_response())
}

async fn pending(session: &Session) -> Option<Pending> {
    let found: Option<Pending> = session.get(PENDING_KEY).await.ok().flatten();
    found.filter(|p| now() - p.at <= PENDING_SECONDS)
}

async fn two_factor_view(session: &Session, p: Pending, error: String) -> ApiResult<Response> {
    let csrf_token = larust_http::csrf::token(session).await;
    let store = store::current().await?;
    let shop = store.config("general/store_information/name").unwrap_or("erust");
    let picture = p.secret.as_ref().map(|s| totp::picture(s, &p.username, shop)).unwrap_or_default();
    let secret = p.secret.unwrap_or_default();
    // The page may hold a secret.
    Ok(([(header::CACHE_CONTROL, "no-store")], view!("admin.two_factor", { error, picture, secret, csrf_token })).into_response())
}

/// GET /admin/two-factor - asks for the code, or first shows how to set the
/// app up when the shop requires it.
pub async fn two_factor_page(session: Session) -> ApiResult<Response> {
    match pending(&session).await {
        Some(p) => two_factor_view(&session, p, String::new()).await,
        None => Ok(to_login()),
    }
}

#[derive(Deserialize)]
pub struct Code {
    code: String,
}

pub async fn two_factor(session: Session, Form(form): Form<Code>) -> ApiResult<Response> {
    let Some(p) = pending(&session).await else { return Ok(to_login()) };
    let right = match &p.secret {
        Some(secret) => admin::set_up(p.id, secret, &form.code, "").await?,
        None => admin::check_code(p.id, &form.code).await?,
    };
    if !right {
        let text = "Mã chưa đúng, đã dùng rồi, hoặc tài khoản đang bị tạm khóa. Hãy nhập mã mới nhất trên điện thoại.";
        return two_factor_view(&session, p, text.into()).await;
    }
    session.remove::<Pending>(PENDING_KEY).await.map_err(no_session)?;
    if p.secret.is_some() {
        crate::services::audit::sign_in(&p.username, true);
    }
    enter(&session, p.id).await
}

// --- a forgotten password ---

async fn forgot_view(session: &Session, email: String, error: String) -> ApiResult<Response> {
    let csrf_token = larust_http::csrf::token(session).await;
    let captcha = captcha::show(session, captcha::ADMIN_FORGOT, "").await?;
    Ok(view!("admin.forgot", { error, email, captcha, csrf_token }).into_response())
}

pub async fn forgot_page(session: Session) -> ApiResult<Response> {
    forgot_view(&session, String::new(), String::new()).await
}

#[derive(Deserialize)]
pub struct Forgot {
    email: String,
    captcha: Option<String>,
}

/// Says the same whether there is such an account or not.
pub async fn forgot(session: Session, Form(form): Form<Forgot>) -> ApiResult<Response> {
    if captcha::check(&session, captcha::ADMIN_FORGOT, "", form.captcha.as_deref()).await.is_err() {
        return forgot_view(&session, form.email, WRONG_LETTERS.into()).await;
    }
    admin::forgot_password(&form.email).await?;
    login_view(&session, "", "", "Nếu email này có tài khoản, bạn sẽ nhận được liên kết đặt lại mật khẩu.").await
}

#[derive(Default, Deserialize)]
pub struct ResetLink {
    #[serde(default)]
    token: String,
}

async fn reset_view(session: &Session, token: String, error: String) -> Response {
    let csrf_token = larust_http::csrf::token(session).await;
    // The address holds the key to the account: no other site is told it.
    let safe = [(header::REFERRER_POLICY, "no-referrer"), (header::CACHE_CONTROL, "no-store")];
    (safe, view!("admin.reset", { error, token, csrf_token })).into_response()
}

/// GET /admin/reset?token= - the link from the mail.
pub async fn reset_page(session: Session, Query(link): Query<ResetLink>) -> Response {
    reset_view(&session, link.token, String::new()).await
}

#[derive(Deserialize)]
pub struct Reset {
    token: String,
    password: String,
}

pub async fn reset(session: Session, Form(form): Form<Reset>) -> ApiResult<Response> {
    match admin::reset_password(&form.token, form.password).await {
        Ok(()) => login_view(&session, "", "", "Đã đổi mật khẩu. Hãy đăng nhập bằng mật khẩu mới.").await,
        Err(error) if error.0 == StatusCode::BAD_REQUEST => {
            let text = match error.1.as_str() {
                e if e.starts_with("The password must be 8") => "Mật khẩu phải từ 8 ký tự, có cả chữ và số.",
                e if e.starts_with("Sorry, but this password") => "Mật khẩu này đã dùng trước đây. Hãy chọn mật khẩu khác.",
                _ => "Liên kết đã hết hạn hoặc đã dùng. Hãy yêu cầu liên kết mới.",
            };
            Ok(reset_view(&session, form.token, text.into()).await)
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
