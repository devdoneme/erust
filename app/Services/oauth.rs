//! Magento_Integration: other systems with keys of their own, which sign their
//! requests as OAuth 1.0a says (HMAC-SHA256), like those made for Magento do.
use std::collections::BTreeMap;
use std::sync::OnceLock;

use base64::Engine;
use hmac::{Hmac, Mac};
use larust_http::axum::extract::Request;
use larust_http::axum::http::{header, HeaderMap, HeaderValue, Method, Uri};
use larust_http::axum::middleware::Next;
use larust_http::axum::response::{IntoResponse, Response};
use larust_support::orm::{pool, sqlx};
use sha2::Sha256;

use super::{admin, token::now, ApiError, ApiResult};

/// How far the other system's clock may be off.
const DEVIATION: i64 = 600;
/// How long it has to fetch its token after it was sent its keys.
const EXCHANGE_SECONDS: i64 = 300;
pub const BEARER_SETTING: &str = "oauth/consumer/enable_integration_as_bearer";

pub struct Integration {
    pub id: i64,
    pub name: String,
    pub resources: String,
}

#[derive(sqlx::FromRow)]
struct Keys {
    id: i64,
    consumer_secret: String,
    token_type: String,
    token: Option<String>,
    token_secret: Option<String>,
    verifier: Option<String>,
    exchange_started_at: i64,
    is_active: i64,
}

fn refused(why: &str) -> ApiError {
    ApiError::unauthorized(why)
}

/// As RFC 3986 has it: all but letters, digits and -._~
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(u8::from_str_radix(text.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `OAuth oauth_consumer_key="...", ...`
fn parameters(headers: &HeaderMap) -> Option<BTreeMap<String, String>> {
    let text = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let list = text.get(..6).filter(|s| s.eq_ignore_ascii_case("OAuth ")).map(|_| &text[6..])?;
    let mut found = BTreeMap::new();
    for part in list.split(',') {
        let (name, value) = part.trim().split_once('=')?;
        let value = value.trim().strip_prefix('"')?.strip_suffix('"')?;
        // Twice the same name could be read differently by whoever signed it.
        if found.insert(decode(name.trim())?, decode(value)?).is_some() {
            return None;
        }
    }
    found.remove("realm");
    Some(found)
}

pub fn signature(method: &str, url: &str, parameters: &[(String, String)], consumer_secret: &str, token_secret: &str) -> String {
    let mut pairs: Vec<(String, String)> = parameters.iter().map(|(k, v)| (encode(k), encode(v))).collect();
    pairs.sort();
    let list: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let text = format!("{}&{}&{}", method.to_uppercase(), encode(url), encode(&list.join("&")));
    let key = format!("{}&{}", encode(consumer_secret), encode(token_secret));
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("any length is a key");
    mac.update(text.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

/// Checks a signed request, and that it is new. `kind` is the token it has to
/// be signed with; a verifier has no secret yet.
async fn verify(kind: &str, method: &Method, uri: &Uri, headers: &HeaderMap) -> ApiResult<(Keys, BTreeMap<String, String>)> {
    let given = parameters(headers).ok_or_else(|| refused("The OAuth header cannot be read."))?;
    let get = |name: &str| given.get(name).map(String::as_str).filter(|v| !v.is_empty())
        .ok_or_else(|| refused(&format!("{name:?} is required. Enter and try again.")));
    if given.get("oauth_version").is_some_and(|v| v != "1.0") {
        return Err(refused("Only OAuth version 1.0 is supported."));
    }
    if get("oauth_signature_method")? != "HMAC-SHA256" {
        return Err(refused("Only the signature method HMAC-SHA256 is supported."));
    }
    let sent = get("oauth_signature")?;
    let nonce = get("oauth_nonce")?;
    let at: i64 = get("oauth_timestamp")?.parse().map_err(|_| refused("The oauth_timestamp is not a number."))?;
    if (now() - at).abs() > DEVIATION || nonce.len() > 128 {
        return Err(refused("The timestamp is too far from the current time, or the nonce is too long."));
    }
    let keys: Option<Keys> = sqlx::query_as(
        "SELECT id, consumer_secret, token_type, token, token_secret, verifier, COALESCE(exchange_started_at, 0) AS exchange_started_at, \
         is_active FROM integrations WHERE consumer_key = $1 AND consumer_secret IS NOT NULL AND token_type IS NOT NULL",
    )
    .bind(get("oauth_consumer_key")?)
    .fetch_optional(pool()?)
    .await?;
    // The same answer for unknown keys and wrong signatures.
    let invalid = || refused("The signature is invalid. Verify and try again.");
    let keys = keys.ok_or_else(invalid)?;
    let token_secret = if kind == "verifier" { "" } else { keys.token_secret.as_deref().unwrap_or_default() };

    let mut signed: Vec<(String, String)> = given.iter().filter(|(k, _)| *k != "oauth_signature").map(|(k, v)| (k.clone(), v.clone())).collect();
    for pair in uri.query().unwrap_or_default().split('&').filter(|p| !p.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let plain = |t: &str| decode(&t.replace('+', " ")).ok_or_else(|| refused("The query cannot be read."));
        signed.push((plain(name)?, plain(value)?));
    }
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).or(uri.authority().map(|a| a.as_str())).unwrap_or_default().to_lowercase();
    // Behind a proxy it is not known here whether the client used https.
    let good = [("http", ":80"), ("https", ":443")].iter().any(|(scheme, port)| {
        let url = format!("{scheme}://{}{}", host.strip_suffix(port).unwrap_or(&host), uri.path());
        same(&signature(method.as_str(), &url, &signed, &keys.consumer_secret, token_secret), sent)
    });
    if !good || keys.token_type != kind {
        return Err(invalid());
    }
    if kind != "verifier" && !same(get("oauth_token")?, keys.token.as_deref().unwrap_or_default()) {
        return Err(invalid());
    }
    let fresh = sqlx::query("INSERT INTO oauth_nonces (integration_id, nonce, timestamp) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
        .bind(keys.id)
        .bind(nonce)
        .bind(at)
        .execute(pool()?)
        .await?;
    if fresh.rows_affected() == 0 {
        return Err(refused("The nonce is already being used by the consumer."));
    }
    Ok((keys, given))
}

// --- requests to the API ---

/// Known to this process only: marks a request whose signature was checked.
fn mark() -> &'static str {
    static MARK: OnceLock<String> = OnceLock::new();
    MARK.get_or_init(|| {
        format!("signed:{}{}:", random(), random())
    })
}

fn random() -> String {
    // As long as Magento's keys are, from the operating system.
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the operating system has random numbers");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Outermost, as the signature covers the address as it was sent. Replaces the
/// signature by a note of whose it was.
pub async fn layer(mut request: Request, next: Next) -> Response {
    let signed = request.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("OAuth ")));
    if signed && !request.uri().path().starts_with("/oauth/token/") {
        match verify("access", request.method(), request.uri(), request.headers()).await {
            Ok((keys, _)) if keys.is_active == 1 => {
                let note = HeaderValue::from_str(&format!("Bearer {}{}", mark(), keys.id)).expect("plain text");
                request.headers_mut().insert(header::AUTHORIZATION, note);
            }
            Ok(_) => return refused("The integration is not active.").into_response(),
            Err(error) => return error.into_response(),
        }
    }
    next.run(request).await
}

/// The integration a request is from: signed, or with its access token alone
/// if the shop allows that.
pub async fn integration(bearer: &str) -> ApiResult<Option<Integration>> {
    let Ok(pool) = pool() else { return Ok(None) };
    let (column, value) = match bearer.strip_prefix(mark()) {
        Some(id) => ("id::TEXT", id),
        None => ("token", bearer),
    };
    let row: Option<(i64, String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, name, resources FROM integrations WHERE {column} = $1 AND is_active = 1 AND token_type = 'access'"
    )))
    .bind(value)
    .fetch_optional(pool)
    .await?;
    let Some((id, name, resources)) = row else { return Ok(None) };
    if column == "token" && admin::setting(BEARER_SETTING).await?.as_deref() != Some("1") {
        return Ok(None);
    }
    Ok(Some(Integration { id, name, resources }))
}

// --- keys ---

/// New keys; the ones before stop working. An integration with an endpoint
/// gets a verifier to fetch its token with, others get the token at once.
pub async fn new_keys(id: i64, endpoint: bool) -> ApiResult<()> {
    let (token, secret, verifier) = if endpoint { (None, None, Some(random())) } else { (Some(random()), Some(random()), None) };
    sqlx::query(
        "UPDATE integrations SET consumer_key = $1, consumer_secret = $2, token_type = $3, token = $4, token_secret = $5, \
         verifier = $6, exchange_started_at = $7, is_active = $8, updated_at = $7 WHERE id = $9",
    )
    .bind(random())
    .bind(random())
    .bind(if endpoint { "verifier" } else { "access" })
    .bind(token)
    .bind(secret)
    .bind(verifier)
    .bind(now())
    .bind(i64::from(!endpoint))
    .bind(id)
    .execute(pool()?)
    .await?;
    Ok(())
}

pub async fn forget_keys(id: i64) -> ApiResult<()> {
    sqlx::query(
        "UPDATE integrations SET consumer_key = NULL, consumer_secret = NULL, token_type = NULL, token = NULL, \
         token_secret = NULL, verifier = NULL, exchange_started_at = NULL, is_active = 0, updated_at = $1 WHERE id = $2",
    )
    .bind(now())
    .bind(id)
    .execute(pool()?)
    .await?;
    Ok(())
}

/// Sends the keys to the other system, which then fetches its token.
pub async fn send_keys(id: i64, endpoint: &str, shop: &str) -> ApiResult<()> {
    let (key, secret, verifier): (String, String, String) =
        sqlx::query_as("SELECT consumer_key, consumer_secret, verifier FROM integrations WHERE id = $1").bind(id).fetch_one(pool()?).await?;
    let failed = |e: reqwest::Error| {
        eprintln!("integration {id}: {}", e.without_url());
        ApiError::bad_request("The attempt to post data to consumer failed due to an unexpected error. Please try again later.")
    };
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        // Not to anywhere but the address that was entered.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(failed)?;
    let form = [
        ("oauth_consumer_key", key), ("oauth_consumer_secret", secret), ("oauth_verifier", verifier),
        ("store_base_url", format!("{shop}/")),
    ];
    let body: Vec<String> = form.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect();
    let sent = client.post(endpoint).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(body.join("&")).send().await;
    let answer = sent.map_err(failed)?;
    if !answer.status().is_success() {
        return Err(ApiError::bad_request(format!("The integration's endpoint answered {}.", answer.status())));
    }
    Ok(())
}

/// POST /oauth/token/request: the keys and the verifier for a request token.
pub async fn request_token(method: &Method, uri: &Uri, headers: &HeaderMap) -> ApiResult<(String, String)> {
    let (keys, _) = verify("verifier", method, uri, headers).await?;
    exchange(&keys, "verifier", "request").await
}

/// POST /oauth/token/access: the request token and the verifier for the
/// access token, which makes the integration active.
pub async fn access_token(method: &Method, uri: &Uri, headers: &HeaderMap) -> ApiResult<(String, String)> {
    let (keys, given) = verify("request", method, uri, headers).await?;
    let verifier = given.get("oauth_verifier").map(String::as_str).unwrap_or_default();
    if !same(verifier, keys.verifier.as_deref().unwrap_or_default()) || verifier.is_empty() {
        return Err(refused("Token verifier and verifier token do not match"));
    }
    exchange(&keys, "request", "access").await
}

async fn exchange(keys: &Keys, from: &str, to: &str) -> ApiResult<(String, String)> {
    if now() - keys.exchange_started_at > EXCHANGE_SECONDS {
        return Err(refused("Consumer key has expired"));
    }
    let (token, secret) = (random(), random());
    // Only one of two requests at the same time gets it.
    let done = sqlx::query(
        "UPDATE integrations SET token_type = $1, token = $2, token_secret = $3, is_active = CASE WHEN $1 = 'access' THEN 1 ELSE 0 END, \
         verifier = CASE WHEN $1 = 'access' THEN NULL ELSE verifier END, updated_at = $4 \
         WHERE id = $5 AND token_type = $6 AND consumer_secret = $7",
    )
    .bind(to)
    .bind(&token)
    .bind(&secret)
    .bind(now())
    .bind(keys.id)
    .bind(from)
    .bind(&keys.consumer_secret)
    .execute(pool()?)
    .await?;
    if done.rows_affected() == 0 {
        return Err(refused("Token is already being used"));
    }
    Ok((token, secret))
}

#[cfg(test)]
mod tests {
    #[test]
    fn signs_as_other_implementations_do() {
        let pairs = [
            ("oauth_consumer_key", "ck"), ("oauth_token", "tk"), ("oauth_nonce", "n/1"), ("oauth_timestamp", "1700000000"),
            ("oauth_signature_method", "HMAC-SHA256"), ("oauth_version", "1.0"), ("searchCriteria[pageSize]", "2"), ("q", "áo thun+x"),
        ];
        let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        // Worked out with Python's hmac and urllib.
        assert_eq!(super::signature("get", "https://shop.test/rest/V1/products", &pairs, "c&s", "ts"), "ILXcaMC7b2HS3LRwgoEJjMVI2UmPQo86f4g7zNLZDKM=");
    }
}
