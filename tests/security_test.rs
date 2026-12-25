//! Captcha, two-factor sign-in and forgotten admin passwords.
mod support;

use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{header, Request, StatusCode};
use larust_support::axum::Router;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

use erust::services::{admin, token, totp};

const SEEN: StatusCode = StatusCode::OK;
const MOVED: StatusCode = StatusCode::SEE_OTHER;

struct Browser {
    app: Router,
    cookie: String,
    csrf: String,
}

impl Browser {
    fn new(app: &Router) -> Self {
        Self { app: app.clone(), cookie: String::new(), csrf: String::new() }
    }
    /// (status, where it sends to, page)
    async fn send(&mut self, method: &str, path: &str, form: &str) -> (StatusCode, String, String) {
        let request = Request::builder().method(method).uri(path).header("host", "shop.test")
            .header("content-type", "application/x-www-form-urlencoded").header("cookie", &self.cookie)
            .body(Body::from(form.to_string())).unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        for set in response.headers().get_all(header::SET_COOKIE) {
            self.cookie = set.to_str().unwrap().split(';').next().unwrap().to_string();
        }
        let to = response.headers().get("location").map(|l| l.to_str().unwrap().to_string()).unwrap_or_default();
        let status = response.status();
        let page = String::from_utf8_lossy(&to_bytes(response.into_body(), 1 << 21).await.unwrap()).into_owned();
        if let Some((_, rest)) = page.split_once("name=\"_csrf_token\" value=\"") {
            self.csrf = rest.split('"').next().unwrap().to_string();
        }
        (status, to, page)
    }
    async fn get(&mut self, path: &str) -> String {
        let (status, to, page) = self.send("GET", path, "").await;
        assert_eq!(status, SEEN, "{path} -> {to}: {page}");
        page
    }
    async fn post(&mut self, path: &str, form: &str) -> (StatusCode, String, String) {
        let form = format!("_csrf_token={}&{form}", self.csrf);
        self.send("POST", path, &form).await
    }
    /// Posts, and expects to be sent to `next`.
    async fn done(&mut self, path: &str, form: &str, next: &str) {
        let (status, to, page) = self.post(path, form).await;
        assert_eq!((status, to.as_str()), (MOVED, next), "{path}: {page}");
    }
}

async fn number(query: &'static str) -> i64 {
    sqlx::query_as::<_, (i64,)>(query).fetch_one(pool().unwrap()).await.unwrap().0
}

async fn run(query: &'static str) {
    sqlx::raw_sql(query).execute(pool().unwrap()).await.unwrap();
}


/// The code of a form's picture, from the browser's session on the server.
fn letters(web: &Browser, form: &str) -> String {
    let id = web.cookie.split_once('=').unwrap().1;
    let session = std::fs::read_to_string(erust::paths().storage().join("sessions").join(id)).unwrap();
    let kept: Value = serde_json::from_str(&session).unwrap();
    let kept = if kept["data"].is_object() { &kept["data"] } else { &kept };
    kept[format!("captcha_{form}")]["code"].as_str().unwrap().to_string()
}

/// A call of the REST API. (status, body)
async fn call(app: &Router, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder().method(method).uri(format!("/rest{path}")).header("host", "shop.test")
        .header("content-type", "application/json").header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string())).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 21).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

/// The code an app shows `ahead` steps from now.
fn code(secret: &str, ahead: i64) -> String {
    totp::code(secret, token::now() / 30 + ahead).unwrap()
}

/// Everybody's last code is long ago, so that the test need not wait.
async fn later() {
    run("UPDATE admin_users SET tfa_last_step = 0, failures = 0, locked_until = 0").await;
}

const OWN: &str = "password-123";
const LOGIN: &str = "username=boss&password=password-123";
const WRONG: &str = "username=boss&password=not-it-1";

#[tokio::test]
async fn signing_in_safely() {
    support::database("security").await;
    std::env::set_var("ADMIN_TOKEN", "test-token");
    std::env::set_var("API_PREFIX", "/rest");
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    support::english().await;
    admin::save("boss", OWN.into(), admin::ALL).await.unwrap();
    admin::save("clerk", OWN.into(), admin::ALL).await.unwrap();
    run("UPDATE admin_users SET email = username || '@example.com'").await;
    let app = erust::application().unwrap();
    let app = erust::http(&app).await.unwrap();
    let mut web = Browser::new(&app);

    // --- captcha in the shop: always on a forgotten password ---
    assert_eq!(web.send("GET", "/captcha/user_login", "").await.0, StatusCode::NOT_FOUND);
    assert_eq!(web.send("GET", "/captcha/nothing", "").await.0, StatusCode::NOT_FOUND);
    assert!(web.get("/account/forgot").await.contains("/captcha/user_forgotpassword"));
    let (status, _, picture) = web.send("GET", "/captcha/user_forgotpassword", "").await;
    assert!(status == SEEN && picture.contains("PNG"));
    let first = letters(&web, "user_forgotpassword");
    let (_, _, page) = web.post("/account/forgot", "email=an%40example.com&captcha=nope").await;
    assert!(page.contains("Incorrect CAPTCHA") && page.contains("value=\"an@example.com\""), "{page}");
    let (_, _, page) = web.post("/account/forgot", &format!("email=an%40example.com&captcha={first}")).await;
    assert!(page.contains("Incorrect CAPTCHA"), "each picture is good for one try");
    let now = letters(&web, "user_forgotpassword");
    web.done("/account/forgot", &format!("email=an%40example.com&captcha={}", now.to_lowercase()), "/account").await;

    // Signing in asks after three failures for a name, known or not.
    let page = web.get("/account").await;
    assert!(!page.contains("/captcha/"));
    for time in 1..=3 {
        let (_, _, page) = web.post("/account/login", "email=An%40example.com&password=wrong-one").await;
        assert_eq!(page.contains("/captcha/user_login"), time == 3, "{time}: {page}");
    }
    let (_, _, page) = web.post("/account/login", "email=an%40example.com&password=wrong-one").await;
    assert!(page.contains("Incorrect CAPTCHA"), "{page}");
    // Other forms when chosen.
    let set = |path: &'static str, value: &'static str| {
        let app = app.clone();
        async move { call(&app, "PUT", "/V1/config", "test-token", json!({ "scope": "default", "scope_id": 0, "path": path, "value": value })).await.0 }
    };
    assert_eq!(set("customer/captcha/forms", "user_create,contact_us,other").await, StatusCode::BAD_REQUEST);
    assert_eq!(set("customer/captcha/forms", "user_create,contact_us").await, SEEN);
    assert!(web.get("/account").await.contains("/captcha/user_create"));
    let person = "firstname=An&lastname=Le&email=an%40example.com&password=first-password";
    let (_, _, page) = web.post("/account/register", person).await;
    assert!(page.contains("Incorrect CAPTCHA") && page.contains("value=\"Le\""), "{page}");
    let now = letters(&web, "user_create");
    web.done("/account/register", &format!("{person}&captcha={now}"), "/account").await;
    assert!(web.get("/contact").await.contains("/captcha/contact_us"));
    let (_, _, page) = web.post("/contact", "name=Bo&email=bo%40example.com&comment=Hello").await;
    assert!(page.contains("Incorrect CAPTCHA") && page.contains("Hello"), "{page}");

    // --- captcha in the admin ---
    let mut boss = Browser::new(&app);
    assert!(!boss.get("/admin/login").await.contains("/captcha/"));
    for _ in 0..3 {
        boss.post("/admin/login", WRONG).await;
    }
    let (_, _, page) = boss.post("/admin/login", LOGIN).await;
    assert!(page.contains("/captcha/backend_login") && page.contains("value=\"boss\""), "{page}");
    let now = letters(&boss, "backend_login");
    boss.done("/admin/login", &format!("{LOGIN}&captcha={now}"), "/admin").await;
    boss.get("/admin/login").await;
    boss.done("/admin/login", LOGIN, "/admin").await;

    // --- two-factor authentication, set up by oneself ---
    let sign_in = |otp: Option<String>| {
        let app = app.clone();
        async move { call(&app, "POST", "/V1/integration/admin/token", "", json!({ "username": "boss", "password": OWN, "otp": otp })).await }
    };
    let other = sign_in(None).await.1.as_str().unwrap().to_string();
    let mine = sign_in(None).await.1.as_str().unwrap().to_string();
    let own = "/admin/account/two-factor";
    let api = |method: &'static str, path: String, token: String, body: Value| {
        let app = app.clone();
        async move {
            let request = Request::builder().method(method).uri(format!("/api/v1{path}")).header("host", "shop.test")
                .header("content-type", "application/json").header("authorization", format!("Bearer {token}"))
                .body(Body::from(body.to_string())).unwrap();
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 1 << 21).await.unwrap();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap_or_default())
        }
    };
    assert_eq!(api("POST", own.into(), mine.clone(), json!({ "current_password": "wrong-1" })).await.0, StatusCode::BAD_REQUEST);
    let (status, made) = api("POST", own.into(), mine.clone(), json!({ "current_password": OWN })).await;
    assert_eq!(status, SEEN, "{made}");
    let secret = made["secret"].as_str().unwrap().to_string();
    assert!(made["picture"].as_str().unwrap().starts_with("data:image/svg+xml;base64,"));
    assert_eq!(sign_in(None).await.0, SEEN, "not on before a code was shown");
    assert_eq!(api("PUT", own.into(), mine.clone(), json!({ "code": "000" })).await.0, StatusCode::BAD_REQUEST);
    let used = code(&secret, 0);
    assert_eq!(api("PUT", own.into(), mine.clone(), json!({ "code": used })).await.0, SEEN);
    let (_, me) = api("GET", "/admin/account".into(), mine.clone(), Value::Null).await;
    assert_eq!(me["two_factor"], true);
    assert_eq!(api("GET", "/admin/account".into(), other, Value::Null).await.0, StatusCode::UNAUTHORIZED, "signed out elsewhere");
    // The password alone opens nothing any more, on either way in.
    let (status, said) = sign_in(None).await;
    assert!(status == StatusCode::UNAUTHORIZED && said["message"].as_str().unwrap().contains("otp"), "{said}");
    assert_eq!(sign_in(Some(used.clone())).await.0, StatusCode::UNAUTHORIZED, "a code is good once");
    assert_eq!(sign_in(Some(code(&secret, 1))).await.0, SEEN);
    let path = "/V1/tfa/provider/google/authenticate";
    later().await;
    assert_eq!(call(&app, "POST", path, "", json!({ "username": "boss", "password": OWN, "otp": code(&secret, 0) })).await.0, SEEN);

    let mut boss = Browser::new(&app);
    assert_eq!(boss.send("GET", "/admin/two-factor", "").await.1, "/admin/login");
    boss.get("/admin/login").await;
    boss.done("/admin/login", LOGIN, "/admin/two-factor").await;
    assert_eq!(boss.send("GET", "/admin", "").await.1, "/admin/login", "half signed in is not in");
    assert!(!boss.get("/admin/two-factor").await.contains(&secret));
    assert!(boss.post("/admin/two-factor", "code=12").await.2.contains("Mã chưa đúng"));
    later().await;
    boss.done("/admin/two-factor", &format!("code={}", code(&secret, 0)), "/admin").await;
    assert_eq!(boss.send("GET", "/admin/two-factor", "").await.1, "/admin/login", "done with");

    // Guessing codes locks the account, although the password is right.
    later().await;
    for _ in 0..6 {
        assert_eq!(sign_in(Some("1".into())).await.0, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(sign_in(Some(code(&secret, 0))).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(number("SELECT COUNT(*) FROM admin_users WHERE username = 'boss' AND locked_until > unixepoch()").await, 1);
    later().await;

    // --- required for everybody ---
    assert_eq!(set("twofactorauth/general/force", "1").await, SEEN);
    let clerk = json!({ "username": "clerk", "password": OWN });
    assert_eq!(call(&app, "POST", "/V1/integration/admin/token", "", clerk.clone()).await.0, StatusCode::UNAUTHORIZED);
    let mut two = Browser::new(&app);
    two.get("/admin/login").await;
    two.done("/admin/login", "username=clerk&password=password-123", "/admin/two-factor").await;
    let page = two.get("/admin/two-factor").await;
    let theirs = page.split_once("<code>").unwrap().1.split('<').next().unwrap().to_string();
    assert_eq!(two.get("/admin/two-factor").await.matches(&theirs).count(), 1, "the same key on reload");
    two.done("/admin/two-factor", &format!("code={}", code(&theirs, 0)), "/admin").await;
    later().await;
    let body = json!({ "current_password": OWN, "code": code(&secret, 0) });
    assert_eq!(api("DELETE", own.into(), mine.clone(), body.clone()).await.0, StatusCode::BAD_REQUEST, "required");
    assert_eq!(set("twofactorauth/general/force", "0").await, SEEN);

    // --- a lost phone: another admin helps, or the command line ---
    let (_, users) = api("GET", "/admin/users".into(), mine.clone(), Value::Null).await;
    let id = users.as_array().unwrap().iter().find(|u| u["username"] == "clerk" && u["two_factor"] == true).unwrap()["id"].as_i64().unwrap();
    let reset = format!("/admin/users/{id}/reset-two-factor");
    assert_eq!(api("POST", reset.clone(), mine.clone(), json!({ "current_password": "wrong-1" })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(api("POST", reset, mine.clone(), json!({ "current_password": OWN })).await.0, SEEN);
    assert_eq!(call(&app, "POST", "/V1/integration/admin/token", "", clerk.clone()).await.0, SEEN);
    let wrong = json!({ "current_password": OWN, "code": "1" });
    assert_eq!(api("DELETE", own.into(), mine.clone(), wrong).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(api("DELETE", own.into(), mine.clone(), body).await.0, SEEN);
    assert_eq!(sign_in(None).await.0, SEEN);
    assert!(!admin::reset_two_factor("nobody").await.unwrap());

    // --- a forgotten admin password ---
    let mut lost = Browser::new(&app);
    lost.get("/admin/forgot").await;
    assert!(lost.post("/admin/forgot", "email=clerk%40example.com").await.2.contains("Chữ trong hình"));
    for (email, expected) in [("nobody", 0), ("clerk", 1)] {
        lost.get("/admin/forgot").await;
        let form = format!("email={email}%40example.com&captcha={}", letters(&lost, "backend_forgotpassword"));
        assert!(lost.post("/admin/forgot", &form).await.2.contains("Nếu email này có tài khoản"));
        assert_eq!(number("SELECT COUNT(*) FROM admin_password_resets").await, expected);
    }
    let key = "SELECT COUNT(*) FROM admin_password_resets WHERE token_hash = encode(sha256('the-key'), 'hex')";
    run("UPDATE admin_password_resets SET token_hash = encode(sha256('the-key'), 'hex')").await;
    admin::forgot_password("clerk@example.com").await.unwrap();
    assert_eq!(number(key).await, 1, "one mail a minute");
    assert!(lost.get("/admin/reset?token=the-key").await.contains("value=\"the-key\""));
    for (form, said) in [
        ("token=wrong&password=second-password-2", "Liên kết đã hết hạn"), ("token=the-key&password=short", "từ 8 ký tự"),
        ("token=the-key&password=password-123", "đã dùng trước đây"), ("token=the-key&password=second-password-2", "Đã đổi mật khẩu"),
        ("token=the-key&password=third-password-3", "Liên kết đã hết hạn"),
    ] {
        let (_, _, page) = lost.post("/admin/reset", form).await;
        assert!(page.contains(said), "{form}: {page}");
    }
    assert_eq!(number("SELECT COUNT(*) FROM admin_tokens t JOIN admin_users u ON u.id = t.admin_id WHERE u.username = 'clerk'").await, 0);
    lost.done("/admin/login", "username=clerk&password=second-password-2", "/admin").await;
    assert_eq!(number("SELECT COUNT(*) FROM admin_log WHERE username = 'clerk' AND resource = 'password-reset'").await, 1);
}
