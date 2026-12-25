//! Which store view and currency a request is for, and its scoped settings.
//!
//! `wrap` resolves them once per request and `current` returns them anywhere
//! below, so handlers that call each other need not pass them along. Code
//! running outside a request (commands, jobs) gets the default store.
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use larust_http::axum::extract::Request;
use larust_http::axum::http::{header, HeaderMap, Method, Uri};
use larust_http::axum::response::{IntoResponse, Redirect, Response};
use larust_http::axum::Router;
use larust_support::orm::{pool, sqlx};
use tower::ServiceExt;

use super::{currency, ApiError, ApiResult};
use crate::middleware::admin::is_admin;

pub const STORE_COOKIE: &str = "store";
pub const CURRENCY_COOKIE: &str = "currency";

tokio::task_local! {
    static CURRENT: Arc<Store>;
}

pub struct Store {
    pub id: i64,
    pub code: String,
    pub name: String,
    pub website_id: i64,
    pub website_code: String,
    pub root_category_id: i64,
    /// Named by the client (`/rest/{code}/V1`, `Store` header), not a default.
    /// Only then do saves write store view values.
    pub explicit: bool,
    pub base: String,
    pub currency: String,
    pub default_currency: String,
    /// Base to display currency.
    pub rate_e12: i64,
    /// Every currency a shopper may choose, with its rate.
    pub available: BTreeMap<String, i64>,
    config: HashMap<String, String>,
}

impl Store {
    pub fn config(&self, path: &str) -> Option<&str> {
        self.config.get(path).map(String::as_str)
    }

    /// A setting holding an amount in the base currency.
    pub fn config_cents(&self, path: &str) -> Option<i64> {
        self.config(path)?.parse::<f64>().ok().map(|v| (v * 100.0).round() as i64)
    }

    /// The store's own web address, without a trailing slash.
    pub fn base_url(&self) -> String {
        let url = self
            .config("web/unsecure/base_url")
            .map(str::to_string)
            .unwrap_or_else(|| larust_support::config_env::env("APP_URL"));
        url.trim_end_matches('/').to_string()
    }

    /// The current store view with its settings read again after a change.
    pub async fn again() -> ApiResult<Store> {
        named(&current().await?.code).await
    }

    /// The store view to save values for; `None` saves the default values.
    pub fn write_scope(&self) -> Option<i64> {
        (self.explicit && self.id != 0).then_some(self.id)
    }

    pub fn website_prices(&self) -> bool {
        self.config("catalog/price/scope") == Some("1")
    }

    pub fn base_unit(&self) -> i64 {
        currency::unit(&self.base)
    }

    /// Base amount to the display currency.
    pub fn convert(&self, cents: i64) -> i64 {
        currency::ratio(cents, self.rate_e12, currency::ONE, currency::unit(&self.currency))
    }

    pub fn to_base(&self, cents: i64) -> i64 {
        currency::ratio(cents, currency::ONE, self.rate_e12, 1)
    }

    /// An amount already in the display currency.
    pub fn format(&self, cents: i64) -> String {
        currency::format(cents, &self.currency)
    }
}

/// What a request asks for. The first match wins, in this order.
#[derive(Default)]
struct Choice {
    code: Option<String>,
    cookie: Option<String>,
    host: Option<String>,
    /// Refused when not available, unlike the cookie.
    currency: Option<String>,
    currency_cookie: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    code: String,
    name: String,
    website_id: i64,
    website_code: String,
    root_category_id: i64,
}

macro_rules! store_where {
    ($condition:literal) => {
        concat!(
            "SELECT s.id, s.code, s.name, s.website_id, w.code AS website_code, g.root_category_id ",
            "FROM stores s JOIN websites w ON w.id = s.website_id JOIN store_groups g ON g.id = s.group_id ",
            "WHERE s.is_active = 1 AND ", $condition
        )
    };
}

async fn by_code(code: &str) -> ApiResult<Option<Row>> {
    // Magento's REST API calls the admin scope "all".
    let code = if code == "all" { "admin" } else { code };
    Ok(sqlx::query_as(store_where!("s.code = $1")).bind(code).fetch_optional(pool()?).await?)
}

/// The store whose `web/unsecure/base_url` has this host (and port).
async fn by_host(host: &str) -> ApiResult<Option<Row>> {
    let urls: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT scope, scope_id, value FROM core_config_data \
         WHERE path = 'web/unsecure/base_url' AND scope <> 'default' ORDER BY scope, scope_id",
    )
    .fetch_all(pool()?)
    .await?;
    let matches = |url: &str| {
        url.parse::<Uri>().ok().and_then(|u| u.authority().map(|a| a.as_str().eq_ignore_ascii_case(host))) == Some(true)
    };
    let Some((scope, id, _)) = urls.into_iter().find(|(_, _, url)| matches(url)) else { return Ok(None) };
    let query = if scope == "stores" {
        store_where!("s.id > 0 AND s.id = $1")
    } else {
        store_where!("s.id > 0 AND g.id = w.default_group_id AND s.id = g.default_store_id AND w.id = $1")
    };
    Ok(sqlx::query_as(query).bind(id).fetch_optional(pool()?).await?)
}

async fn resolve(choice: Choice) -> ApiResult<Store> {
    let mut found = None;
    let explicit = choice.code.is_some();
    if let Some(code) = &choice.code {
        let row = by_code(code).await?;
        found = Some(row.ok_or_else(|| ApiError::not_found("The store that was requested wasn't found."))?);
    }
    if let (None, Some(code)) = (&found, &choice.cookie) {
        // A cookie must not reach the admin scope.
        found = by_code(code).await?.filter(|r| r.id != 0);
    }
    if let (None, Some(host)) = (&found, &choice.host) {
        found = by_host(host).await?;
    }
    let row = match found {
        Some(row) => row,
        None => sqlx::query_as(store_where!(
            "w.is_default = 1 AND g.id = w.default_group_id AND s.id = g.default_store_id"
        ))
        .fetch_optional(pool()?)
        .await?
        .ok_or_else(|| ApiError::not_found("No default store view."))?,
    };

    // Least specific first, so later rows replace earlier ones.
    let settings: Vec<(String, String)> = sqlx::query_as(
        "SELECT path, value FROM core_config_data WHERE scope = 'default' \
         OR (scope = 'websites' AND scope_id = $1) OR (scope = 'stores' AND scope_id = $2) \
         ORDER BY CASE scope WHEN 'default' THEN 0 WHEN 'websites' THEN 1 ELSE 2 END",
    )
    .bind(row.website_id)
    .bind(row.id)
    .fetch_all(pool()?)
    .await?;
    let config: HashMap<String, String> = settings.into_iter().collect();

    let setting = |path: &str| config.get(path).cloned();
    let base = setting("currency/options/base").unwrap_or_else(|| "USD".into());
    let default = setting("currency/options/default").unwrap_or_else(|| base.clone());
    let mut allowed: Vec<String> = setting("currency/options/allow")
        .map(|v| v.split(',').map(|c| c.trim().to_string()).collect())
        .unwrap_or_else(|| vec![base.clone()]);
    allowed.push(default.clone());
    let rates: Vec<(String, i64)> =
        sqlx::query_as("SELECT currency_to, rate_e12 FROM directory_currency_rate WHERE currency_from = $1")
            .bind(&base)
            .fetch_all(pool()?)
            .await?;
    // A currency without a rate cannot be offered.
    let mut available: BTreeMap<String, i64> =
        rates.into_iter().filter(|(code, _)| *code != base && allowed.contains(code)).collect();
    if allowed.contains(&base) || available.is_empty() {
        available.insert(base.clone(), currency::ONE);
    }
    let default = if available.contains_key(&default) { default } else { base.clone() };
    available.entry(default.clone()).or_insert(currency::ONE);

    let currency = match choice.currency {
        Some(code) if row.id == 0 || available.contains_key(&code) => code,
        Some(_) => return Err(ApiError::bad_request("Please correct the target currency.")),
        None => choice.currency_cookie.filter(|c| available.contains_key(c)).unwrap_or_else(|| default.clone()),
    };
    // The admin scope always works in the base currency.
    let currency = if row.id == 0 { base.clone() } else { currency };
    let rate_e12 = available.get(&currency).copied().unwrap_or(currency::ONE);
    Ok(Store {
        id: row.id,
        code: row.code,
        name: row.name,
        website_id: row.website_id,
        website_code: row.website_code,
        root_category_id: row.root_category_id,
        explicit,
        base,
        currency,
        default_currency: default,
        rate_e12,
        available,
        config,
    })
}

pub async fn current() -> ApiResult<Arc<Store>> {
    match CURRENT.try_with(Arc::clone) {
        Ok(store) => Ok(store),
        Err(_) => Ok(Arc::new(resolve(Choice::default()).await?)),
    }
}

/// The store view with this code, as a visitor would get it.
pub async fn named(code: &str) -> ApiResult<Store> {
    resolve(Choice { code: Some(code.into()), ..Choice::default() }).await
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(name)?.strip_prefix('=').map(str::to_string))
}

/// Splits `{prefix}/{code}/V1/...` into the code and `{prefix}/V1/...`.
fn store_path(path: &str, prefix: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix(prefix)?.strip_prefix('/')?;
    let (code, tail) = rest.split_once('/')?;
    (code != "V1" && tail.starts_with("V1/")).then(|| (code.to_string(), format!("{prefix}/{tail}")))
}

async fn dispatch(inner: Router, prefix: &str, mut request: Request) -> ApiResult<Response> {
    let headers = request.headers();
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    let mut choice = Choice { host: text("host"), currency: text("content-currency"), ..Choice::default() };
    let path = request.uri().path().to_string();
    if path.starts_with(&format!("{prefix}/")) && path.contains("/V1/") {
        if let Some((code, path)) = store_path(&path, prefix) {
            let query = request.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
            let uri = format!("{path}{query}").parse().map_err(|_| ApiError::not_found("Request does not match any route."))?;
            choice.code = Some(code);
            *request.uri_mut() = uri;
        }
    } else if path == "/graphql" {
        choice.code = text("store");
    } else {
        choice.cookie = cookie(headers, STORE_COOKIE);
        choice.currency = None;
        choice.currency_cookie = cookie(headers, CURRENCY_COOKIE);
    }
    let store = Arc::new(resolve(choice).await?);
    // The admin scope shows products that are on no website.
    let signing_in = request.uri().path().ends_with("/V1/integration/admin/token");
    if store.id == 0 && !signing_in && !is_admin(request.headers()).await? {
        return Err(ApiError::unauthorized("The consumer isn't authorized to access this resource."));
    }
    let api = request.uri().path().starts_with(&format!("{prefix}/")) || request.uri().path() == "/graphql";
    if !api && request.method() == Method::GET {
        let path = request.uri().path().trim_start_matches('/').to_string();
        match super::rewrites::find(&store, &path).await? {
            Some((target, 0)) => {
                let uri = format!("/{target}").parse().map_err(|_| ApiError::not_found("Page not found."))?;
                *request.uri_mut() = uri;
            }
            Some((target, 301)) => return Ok(Redirect::permanent(&format!("/{target}")).into_response()),
            Some((target, _)) => return Ok(Redirect::to(&format!("/{target}")).into_response()),
            None => {}
        }
    }
    let response = CURRENT.scope(store, inner.oneshot(request)).await;
    Ok(response.unwrap_or_else(|never| match never {}))
}

/// Puts store resolution in front of the whole application. It has to be
/// outside the router because it removes the store code from REST paths.
pub fn wrap(inner: Router, api_prefix: &str) -> Router {
    let prefix: Arc<str> = api_prefix.trim_end_matches('/').into();
    let all = Router::new().fallback(move |request: Request| {
        let (inner, prefix) = (inner.clone(), prefix.clone());
        async move { dispatch(inner, &prefix, request).await.unwrap_or_else(IntoResponse::into_response) }
    });
    // Larust replaces the outermost fallback with its own when it starts, so
    // this one has to sit below a route.
    Router::new().nest_service("/", all)
}
