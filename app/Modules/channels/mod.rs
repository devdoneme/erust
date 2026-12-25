//! Marketplaces. Each one is a module of its own, enabled by name in `MODULES`
//! like any other. This file is what they have in common; `services::channels`
//! uses them and knows nothing about a particular one.
mod lazada;
mod shopee;
mod tiktok;

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use hmac::{Hmac, Mac};
use larust_support::config_env::env;
use larust_support::serde_json::Value;
use sha2::Sha256;

use crate::services::{ApiError, ApiResult};

pub type Answer<'a, T> = Pin<Box<dyn Future<Output = ApiResult<T>> + Send + 'a>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    /// Sold, paid or not, and still here.
    Open,
    Shipped,
    Cancelled,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Open => "open",
            State::Shipped => "shipped",
            State::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug)]
pub struct Order {
    pub state: State,
    /// The marketplace's own word for it.
    pub status: String,
    pub lines: Vec<Line>,
}

#[derive(Debug)]
pub struct Line {
    pub item: String,
    /// '' when the item has no variants.
    pub sku: String,
    pub qty: i64,
}

pub struct Listing {
    pub item: String,
    pub sku: String,
}

pub struct Tokens {
    pub access: String,
    pub refresh: String,
    /// Unix seconds.
    pub expires_at: i64,
}

pub trait Channel: Sync {
    /// Also the prefix of its settings: `SHOPEE_...`.
    fn name(&self) -> &'static str;

    /// Whether the marketplace itself sent this.
    fn verify(&self, authorization: &str, body: &[u8]) -> bool;

    /// The order a message is about. What was sold is not in the message: it
    /// is fetched, which also makes the order of messages unimportant.
    fn order_id(&self, message: &Value) -> Option<String>;

    fn order<'a>(&'a self, token: &'a str, id: &'a str) -> Answer<'a, Order>;

    fn set_stock<'a>(&'a self, token: &'a str, listing: &'a Listing, qty: i64) -> Answer<'a, ()>;

    fn set_price<'a>(&'a self, token: &'a str, listing: &'a Listing, cents: i64) -> Answer<'a, ()>;

    /// New tokens for a refresh token; the old one stops working.
    fn refresh<'a>(&'a self, token: &'a str) -> Answer<'a, Tokens>;
}

const ALL: &[&dyn Channel] = &[&shopee::Shopee, &tiktok::TikTok, &lazada::Lazada];

pub fn enabled() -> impl Iterator<Item = &'static dyn Channel> {
    let names = super::names();
    ALL.iter().copied().filter(move |c| names.iter().any(|n| n == c.name()))
}

pub fn is_known(name: &str) -> bool {
    ALL.iter().any(|c| c.name() == name)
}

pub fn named(name: &str) -> ApiResult<&'static dyn Channel> {
    enabled().find(|c| c.name() == name).ok_or_else(|| ApiError::not_found("This marketplace is not enabled."))
}

// --- for the modules ---

fn setting(name: &str) -> ApiResult<String> {
    Some(env(name)).filter(|v| !v.is_empty()).ok_or_else(|| ApiError::bad_request(format!("{name} is not set.")))
}

fn setting_or(name: &str, default: &str) -> String {
    let value = env(name);
    if value.is_empty() { default.into() } else { value.trim_end_matches('/').into() }
}

fn hmac(key: &str, parts: &[&[u8]]) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("any key length works");
    parts.iter().for_each(|p| mac.update(p));
    mac.finalize().into_bytes().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Compares every byte, so timing does not tell how much was right.
fn same(given: &str, key: &str, parts: &[&[u8]]) -> bool {
    let expected = hex(&hmac(key, parts));
    !key.is_empty()
        && given.len() == expected.len()
        && given.bytes().zip(expected.bytes()).fold(0, |d, (a, b)| d | (a.to_ascii_lowercase() ^ b)) == 0
}

fn client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(reqwest::Client::new)
}

/// The answer as JSON. Addresses hold tokens, so errors never show them.
async fn send(name: &str, request: reqwest::RequestBuilder) -> ApiResult<Value> {
    let failed = |e: reqwest::Error| ApiError::bad_request(format!("{name}: {}", e.without_url()));
    let response = request.timeout(Duration::from_secs(10)).send().await.map_err(failed)?;
    let status = response.status();
    match response.json::<Value>().await {
        Ok(answer) => Ok(answer),
        Err(_) => Err(ApiError::bad_request(format!("{name}: HTTP {status}"))),
    }
}

fn refused(name: &str, code: &Value, message: &Value) -> ApiError {
    let text: String = format!("{name}: {code} {message}").chars().take(300).collect();
    ApiError::bad_request(text)
}

/// Ids come as numbers or texts.
fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn seconds() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// "150000" or "10.50".
fn amount(cents: i64) -> String {
    if cents % 100 == 0 { (cents / 100).to_string() } else { format!("{}.{:02}", cents / 100, cents % 100) }
}

/// One line for each product, however often the marketplace repeats it.
fn joined(units: impl Iterator<Item = (String, String, i64)>) -> Vec<Line> {
    let mut sums = std::collections::BTreeMap::new();
    for (item, sku, qty) in units {
        *sums.entry((item, sku)).or_insert(0) += qty;
    }
    sums.into_iter().map(|((item, sku), qty)| Line { item, sku, qty }).collect()
}
