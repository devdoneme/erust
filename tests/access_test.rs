//! Admin accounts, roles, and integrations with their signed requests.
mod support;

use std::sync::{Arc, Mutex};

use erust::services::{acl, admin, oauth};
use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{Request, StatusCode};
use larust_support::axum::Router;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

const OK: StatusCode = StatusCode::OK;
const BAD: StatusCode = StatusCode::BAD_REQUEST;
const DENIED: StatusCode = StatusCode::UNAUTHORIZED;
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;

#[derive(Clone)]
struct Api(Router);

impl Api {
    async fn text(&self, method: &str, path: &str, auth: &str, body: Value) -> (StatusCode, String) {
        let request = Request::builder().method(method).uri(path).header("host", "shop.test")
            .header("content-type", "application/json").header("authorization", auth);
        let response = self.0.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = response.status();
        (status, String::from_utf8_lossy(&to_bytes(response.into_body(), 1 << 22).await.unwrap()).into_owned())
    }

    async fn call(&self, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        let (status, text) = self.text(method, &format!("/api/v1/admin/{path}"), &format!("Bearer {token}"), body).await;
        (status, serde_json::from_str(&text).unwrap_or(json!(text)))
    }

    async fn sign_in(&self, name: &str, password: &str) -> Option<String> {
        let (status, text) = self.text("POST", "/rest/V1/integration/admin/token", "", json!({ "username": name, "password": password })).await;
        (status == OK).then(|| serde_json::from_str(&text).unwrap())
    }
}

/// The header of a request signed for `url`.
fn signed(method: &str, url: &str, more: &[(&str, &str)], key: &str, secret: &str, token_secret: &str) -> String {
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nonce = format!("n{}", COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let time = erust::services::token::now().to_string();
    let mut own: Vec<(String, String)> = [("oauth_consumer_key", key), ("oauth_nonce", nonce.as_str()), ("oauth_timestamp", time.as_str()),
        ("oauth_signature_method", "HMAC-SHA256"), ("oauth_version", "1.0")].iter().chain(more)
        .map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let (base, query) = url.split_once('?').unwrap_or((url, ""));
    let mut all = own.clone();
    all.extend(query.split('&').filter(|p| !p.is_empty()).map(|p| p.split_once('=').unwrap()).map(|(k, v)| (k.into(), v.into())));
    own.push(("oauth_signature".into(), oauth::signature(method, base, &all, secret, token_secret)));
    let list: Vec<String> = own.iter().map(|(k, v)| format!("{k}=\"{}\"", oauth::encode(v))).collect();
    format!("OAuth {}", list.join(", "))
}

async fn start(name: &str) -> Api {
    support::database(name).await;
    std::env::set_var("ADMIN_TOKEN", "test-token");
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let app = erust::application().unwrap();
    Api(erust::http(&app).await.unwrap())
}

async fn sql(text: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(text.to_string())).execute(pool().unwrap()).await.unwrap();
}

/// Every resource the code asks for can be given to someone.
#[test]
fn every_resource_is_in_the_tree() {
    fn files(dir: &std::path::Path, all: &mut String) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            if entry.path().is_dir() { files(&entry.path(), all) } else { all.push_str(&std::fs::read_to_string(entry.path()).unwrap_or_default()) }
        }
    }
    let mut code = String::new();
    files(&erust::paths().join("app"), &mut code);
    let tree = acl::tree().to_string();
    let asked: Vec<&str> = code.split('"').filter(|t| (t.starts_with("Magento_") || t.starts_with("Erust_")) && t.contains("::") && !t.contains([' ', ','])).collect();
    assert!(asked.len() > 40);
    for id in asked.into_iter().filter(|id| *id != admin::ALL) {
        assert!(tree.contains(&format!("\"{id}\"")), "{id} is missing in config/acl.json");
    }
}

#[tokio::test]
async fn access() {
    let api = start("access").await;
    admin::save("boss", "boss-pass-1".into(), admin::ALL).await.unwrap();
    let boss = api.sign_in("boss", "boss-pass-1").await.unwrap();

    // --- roles ---
    let role = |name: &str, resources: &[&str], password: &str| json!({ "name": name, "resources": resources, "current_password": password });
    let (status, _) = api.call("POST", "roles", &boss, role("Kho", &["Erust_Pos::stock"], "wrong")).await;
    assert_eq!(status, BAD, "one's own password is needed");
    for bad in [role("", &["Erust_Pos::stock"], "boss-pass-1"), role("X", &[], "boss-pass-1"), role("X", &["Magento_No::such"], "boss-pass-1")] {
        assert_eq!(api.call("POST", "roles", &boss, bad.clone()).await.0, BAD, "{bad}");
    }
    let (status, hr) = api.call("POST", "roles", &boss, role("Nhân sự", &["Magento_User::acl_users", "Magento_User::acl_roles", "Magento_Sales::actions_view"], "boss-pass-1")).await;
    assert_eq!(status, OK, "{hr}");
    assert_eq!(api.call("POST", "roles", &boss, role("nhân sự", &["Erust_Pos::stock"], "boss-pass-1")).await.0, BAD, "names are unique");
    let (_, stock) = api.call("POST", "roles", &boss, role("Kho", &["Erust_Pos::stock"], "boss-pass-1")).await;
    let (_, roles) = api.call("GET", "roles", &boss, Value::Null).await;
    let full = roles.as_array().unwrap().iter().find(|r| r["resources"] == json!([admin::ALL])).unwrap()["id"].clone();

    // --- accounts ---
    let user = |name: &str, role: &Value, password: &str, own: &str| json!({
        "username": name, "firstname": "A", "lastname": "B", "email": format!("{name}@example.com"), "password": password,
        "is_active": true, "role_id": role, "current_password": own,
    });
    for weak in ["short1", "onlyletters", "1234567890"] {
        assert_eq!(api.call("POST", "users", &boss, user("lan", &hr, weak, "boss-pass-1")).await.0, BAD, "{weak}");
    }
    let (status, lan) = api.call("POST", "users", &boss, user("lan", &hr, "lan-pass-1", "boss-pass-1")).await;
    assert_eq!(status, OK, "{lan}");
    assert_eq!(api.call("POST", "users", &boss, user("LAN", &hr, "lan-pass-1", "boss-pass-1")).await.0, BAD, "taken");
    let hers = api.sign_in("lan", "lan-pass-1").await.unwrap();
    let (_, users) = api.call("GET", "users", &hers, Value::Null).await;
    assert!(users.as_array().unwrap().iter().any(|u| u["username"] == "lan" && u["is_self"] == true && u["role"] == "Nhân sự"), "{users}");
    assert!(!users.to_string().contains("argon2") && !users.to_string().contains("password"));
    let bosses = users.as_array().unwrap().iter().find(|u| u["username"] == "boss").unwrap()["id"].clone();

    // Nobody gets further than they are allowed to themselves.
    let mine = "lan-pass-1";
    let me = format!("users/{lan}");
    for (method, path, body) in [
        ("POST", "users".to_string(), user("helper", &full, "helper-1", mine)),
        ("POST", "users".into(), user("helper", &stock, "helper-1", mine)),
        ("PUT", me.clone(), user("lan", &full, "", mine)),
        ("PUT", format!("users/{bosses}"), user("boss", &hr, "taken-over-1", mine)),
        ("DELETE", format!("users/{bosses}"), json!({ "current_password": mine })),
        ("POST", format!("users/{bosses}/sign-out"), json!({})),
        ("POST", "roles".into(), role("Mới", &[admin::ALL], mine)),
        ("PUT", format!("roles/{hr}"), role("Nhân sự", &["Magento_User::acl_users", "Magento_Config::config"], mine)),
        ("PUT", format!("roles/{full}"), role("Yếu", &["Magento_User::acl_users"], mine)),
        ("GET", "integrations".into(), Value::Null),
    ] {
        assert_eq!(api.call(method, &path, &hers, body).await.0, FORBIDDEN, "{method} {path}");
    }
    let (status, helper) = api.call("POST", "users", &hers, user("helper", &hr, "helper-1", mine)).await;
    assert_eq!(status, OK, "within her own access: {helper}");

    // The last administrator cannot be removed, by oneself or otherwise.
    let own = "boss-pass-1";
    let myself = format!("users/{bosses}");
    let mut off = user("boss", &full, "", own);
    off["is_active"] = json!(false);
    for (method, path, body) in [
        ("DELETE", myself.clone(), json!({ "current_password": own })), ("PUT", myself.clone(), off), ("PUT", myself.clone(), user("boss", &hr, "", own)),
        ("PUT", format!("roles/{full}"), role("Yếu", &["Magento_User::acl_users"], own)), ("DELETE", format!("roles/{hr}"), json!({ "current_password": own })),
    ] {
        assert_eq!(api.call(method, &path, &boss, body).await.0, BAD, "{method} {path}");
    }

    // A role's change counts at once, and so does turning an account off.
    assert_eq!(api.call("PUT", &format!("roles/{hr}"), &boss, role("Nhân sự", &["Magento_User::acl_roles"], own)).await.0, OK);
    assert_eq!(api.call("GET", "users", &hers, Value::Null).await.0, FORBIDDEN);
    let mut off = user("lan", &hr, "", own);
    off["is_active"] = json!(false);
    assert_eq!(api.call("PUT", &me, &boss, off).await.0, OK);
    assert_eq!(api.call("GET", "roles", &hers, Value::Null).await.0, DENIED);
    assert!(api.sign_in("lan", "lan-pass-1").await.is_none());
    assert_eq!(api.call("DELETE", &me, &boss, json!({ "current_password": own })).await.0, OK);

    // --- one's own account ---
    let theirs = api.sign_in("helper", "helper-1").await.unwrap();
    let elsewhere = api.sign_in("helper", "helper-1").await.unwrap();
    let profile = |new: &str, now: &str| json!({ "firstname": "H", "lastname": "P", "email": "h@example.com", "password": new, "current_password": now });
    assert_eq!(api.call("PUT", "account", &theirs, profile("helper-1", "helper-1")).await.0, BAD, "the same password again");
    assert_eq!(api.call("PUT", "account", &theirs, profile("helper-2", "helper-1")).await.0, OK);
    assert_eq!(api.call("GET", "account", &theirs, Value::Null).await.1["firstname"], "H", "still signed in here");
    assert_eq!(api.call("GET", "account", &elsewhere, Value::Null).await.0, DENIED, "but nowhere else");
    assert_eq!(api.call("PUT", "account", &theirs, profile("helper-1", "helper-2")).await.0, BAD, "used before");

    // --- lockout, as configured ---
    let setting = json!({ "scope": "default", "path": "admin/security/lockout_failures", "value": "2" });
    assert_eq!(api.text("PUT", "/rest/V1/config", "Bearer test-token", setting).await.0, OK);
    for _ in 0..2 {
        assert!(api.sign_in("helper", "nope").await.is_none());
    }
    assert!(api.sign_in("helper", "helper-2").await.is_none(), "locked");
    assert_eq!(api.call("POST", &format!("users/{helper}/unlock"), &boss, json!({})).await.0, OK);
    assert!(api.sign_in("helper", "helper-2").await.is_some());

    integrations(&api, &boss).await;
}

async fn integrations(api: &Api, boss: &str) {
    let own = "boss-pass-1";
    let wanted = |name: &str, endpoint: &str, resources: &[&str]| json!({
        "name": name, "email": "it@example.com", "endpoint": endpoint, "identity_link_url": endpoint, "resources": resources, "current_password": own,
    });
    for bad in ["http://evil.test/x", "ftp://x.test", "https://user:pass@x.test/", "x"] {
        assert_eq!(api.call("POST", "integrations", boss, wanted("X", bad, &["Magento_Sales::actions_view"])).await.0, BAD, "{bad}");
    }
    let (status, id) = api.call("POST", "integrations", boss, wanted("Kế toán", "", &["Magento_Catalog::products", "Magento_User::acl_users"])).await;
    assert_eq!(status, OK, "{id}");
    let path = format!("integrations/{id}");
    let password = json!({ "current_password": own });
    assert_eq!(api.call("POST", &format!("{path}/activate"), boss, json!({ "current_password": "x" })).await.0, BAD);
    let (status, keys) = api.call("POST", &format!("{path}/activate"), boss, password.clone()).await;
    assert_eq!(status, OK, "{keys}");
    let k = |name: &str| keys[name].as_str().unwrap().to_string();
    let (key, secret, token, token_secret) = (k("consumer_key"), k("consumer_secret"), k("access_token"), k("access_token_secret"));
    assert!([&key, &secret, &token, &token_secret].iter().all(|v| v.len() == 32));
    let (_, list) = api.call("GET", "integrations", boss, Value::Null).await;
    assert!(list[0]["status"] == "active" && !list.to_string().contains(&secret), "{list}");

    let get = |path: &str| {
        let header = signed("GET", &format!("https://shop.test{path}"), &[("oauth_token", &token)], &key, &secret, &token_secret);
        (path.to_string(), header)
    };
    let send = |(path, header): (String, String)| async move { api.text("GET", &path, &header, Value::Null).await.0 };
    // Products need no rights; the export does.
    let export = "/rest/V1/stockItems/lowStock?qty=5";
    let products = "/api/v1/admin/products?q=a%20b&page=1";
    let header = signed("GET", "https://shop.test/api/v1/admin/products?q=a b&page=1", &[("oauth_token", &token)], &key, &secret, &token_secret);
    assert_eq!(api.text("GET", products, &header, Value::Null).await.0, OK);
    assert_eq!(api.text("GET", products, &header, Value::Null).await.0, DENIED, "a request counts once");
    assert_eq!(send(get(export)).await, FORBIDDEN, "it was not given this");
    let (path_only, other) = get("/api/v1/admin/products?page=2");
    assert_eq!(api.text("GET", "/api/v1/admin/products?page=3", &other, Value::Null).await.0, DENIED, "signed for another address: {path_only}");
    let plain = "/api/v1/admin/products";
    for (key, secret, token_secret) in [(&key, &token_secret, &secret), (&token, &secret, &token_secret)] {
        let header = signed("GET", &format!("http://shop.test{plain}"), &[("oauth_token", &token)], key, secret, token_secret);
        assert_eq!(api.text("GET", plain, &header, Value::Null).await.0, DENIED);
    }
    for broken in ["OAuth ", "OAuth oauth_consumer_key=\"%\"", "OAuth x", "oauth oauth_nonce=\"a\", oauth_nonce=\"b\"",
        &get(plain).1.replace("HMAC-SHA256", "PLAINTEXT"), &get(plain).1.replace("oauth_signature=", "oauth_other=")] {
        assert_eq!(api.text("GET", plain, broken, Value::Null).await.0, DENIED, "{broken}");
    }
    // Leaked keys do not turn into new ones, even with the right to see accounts.
    let header = signed("POST", "http://shop.test/api/v1/admin/users", &[("oauth_token", &token)], &key, &secret, &token_secret);
    let body = json!({ "username": "x", "firstname": "x", "lastname": "x", "email": "x@x.xx", "password": "xxxxxxxx1", "is_active": true, "role_id": 1 });
    assert_eq!(api.text("POST", "/api/v1/admin/users", &header, body).await.0, FORBIDDEN);

    // The token alone only where the shop allows it, as in Magento.
    let bearer = format!("Bearer {token}");
    assert_eq!(api.text("GET", plain, &bearer, Value::Null).await.0, DENIED);
    let setting = json!({ "scope": "default", "path": "oauth/consumer/enable_integration_as_bearer", "value": "1" });
    assert_eq!(api.text("PUT", "/rest/V1/config", "Bearer test-token", setting).await.0, OK);
    assert_eq!(api.text("GET", plain, &bearer, Value::Null).await.0, OK);

    // New keys end the old ones; so does turning it off.
    let (_, newer) = api.call("POST", &format!("{path}/activate"), boss, password.clone()).await;
    assert_eq!(send(get(plain)).await, DENIED);
    let newer = format!("Bearer {}", newer["access_token"].as_str().unwrap());
    assert_eq!(api.text("GET", plain, &newer, Value::Null).await.0, OK);
    assert_eq!(api.call("POST", &format!("{path}/deactivate"), boss, password.clone()).await.0, OK);
    assert_eq!(api.text("GET", plain, &newer, Value::Null).await.0, DENIED);
    assert_eq!(api.call("POST", &format!("{path}/keys"), boss, password.clone()).await.0, BAD);
    assert_eq!(api.call("DELETE", &path, boss, password.clone()).await.0, OK);

    // --- one that fetches its token itself ---
    let received: Arc<Mutex<String>> = Arc::default();
    let inbox = received.clone();
    let consumer = Router::new().route("/callback", larust_support::axum::routing::post(move |body: String| async move { *inbox.lock().unwrap() = body; }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { larust_support::axum::serve(listener, consumer).await.unwrap() });
    let (_, id) = api.call("POST", "integrations", boss, wanted("ERP", &format!("{endpoint}/none"), &["Magento_Catalog::products"])).await;
    let path = format!("integrations/{id}");
    assert_eq!(api.call("POST", &format!("{path}/activate"), boss, password.clone()).await.0, BAD, "it answers 404");
    assert_eq!(api.call("GET", "integrations", boss, Value::Null).await.1[0]["status"], "inactive");
    assert_eq!(api.call("PUT", &path, boss, wanted("ERP", &format!("{endpoint}/callback"), &["Magento_Catalog::products"])).await.0, OK);
    let (status, answer) = api.call("POST", &format!("{path}/activate"), boss, password.clone()).await;
    assert!(status == OK && answer["consumer_secret"].is_null(), "{answer}");
    let form = received.lock().unwrap().clone();
    let field = |text: &str, name: &str| text.split('&').find_map(|p| p.strip_prefix(&format!("{name}="))).unwrap_or_else(|| panic!("{name}: {text}")).to_string();
    let (key, secret, verifier) = (field(&form, "oauth_consumer_key"), field(&form, "oauth_consumer_secret"), field(&form, "oauth_verifier"));

    let url = "http://shop.test/oauth/token/request";
    let ask = signed("POST", url, &[], &key, &secret, "");
    let (status, answer) = api.text("POST", "/oauth/token/request", &ask, Value::Null).await;
    assert_eq!(status, OK, "{answer}");
    let (request, request_secret) = (field(&answer, "oauth_token"), field(&answer, "oauth_token_secret"));
    assert_eq!(api.text("POST", "/oauth/token/request", &signed("POST", url, &[], &key, &secret, ""), Value::Null).await.0, DENIED, "once only");
    let early = signed("GET", &format!("http://shop.test{plain}"), &[("oauth_token", &request)], &key, &secret, &request_secret);
    assert_eq!(api.text("GET", plain, &early, Value::Null).await.0, DENIED, "a request token opens nothing");

    let url = "http://shop.test/oauth/token/access";
    let access = |verifier: &str| signed("POST", url, &[("oauth_token", &request), ("oauth_verifier", verifier)], &key, &secret, &request_secret);
    let (status, why) = api.text("POST", "/oauth/token/access", &access("wrong"), Value::Null).await;
    assert!(status == DENIED && why.starts_with("oauth_problem="), "{why}");
    let (status, answer) = api.text("POST", "/oauth/token/access", &access(&verifier), Value::Null).await;
    assert_eq!(status, OK, "{answer}");
    let (token, token_secret) = (field(&answer, "oauth_token"), field(&answer, "oauth_token_secret"));
    let header = signed("GET", &format!("http://shop.test{plain}"), &[("oauth_token", &token)], &key, &secret, &token_secret);
    assert_eq!(api.text("GET", plain, &header, Value::Null).await.0, OK);
    assert_eq!(api.call("GET", "integrations", boss, Value::Null).await.1[0]["status"], "active");

    // Too late to begin.
    api.call("POST", &format!("{path}/activate"), boss, password.clone()).await;
    sql("UPDATE integrations SET exchange_started_at = exchange_started_at - 301").await;
    let form = received.lock().unwrap().clone();
    let late = signed("POST", "http://shop.test/oauth/token/request", &[], &field(&form, "oauth_consumer_key"), &field(&form, "oauth_consumer_secret"), "");
    assert_eq!(api.text("POST", "/oauth/token/request", &late, Value::Null).await.0, DENIED);
}
