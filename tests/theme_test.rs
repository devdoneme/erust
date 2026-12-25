//! Themes: what shoppers see, and changing, previewing and publishing it.
mod support;

use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{header, HeaderMap, Request, StatusCode};
use larust_support::axum::Router;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

struct Browser {
    app: Router,
    cookie: String,
    csrf: String,
}

impl Browser {
    fn new(app: &Router) -> Self {
        Self { app: app.clone(), cookie: String::new(), csrf: String::new() }
    }

    async fn send(&mut self, method: &str, path: &str, kind: &str, body: String) -> (StatusCode, HeaderMap, String) {
        let mut request = Request::builder().method(method).uri(path).header("content-type", kind).header("cookie", &self.cookie);
        if !self.csrf.is_empty() {
            request = request.header("X-CSRF-TOKEN", &self.csrf);
        }
        let response = self.app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
        if let Some(set) = response.headers().get(header::SET_COOKIE) {
            self.cookie = set.to_str().unwrap().split(';').next().unwrap().to_string();
        }
        let (status, headers) = (response.status(), response.headers().clone());
        let bytes = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        (status, headers, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn page(&mut self, path: &str) -> String {
        let (status, _, html) = self.send("GET", path, "text/html", String::new()).await;
        assert_eq!(status, StatusCode::OK, "{path}: {html}");
        html
    }

    async fn api(&mut self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let (status, _, text) = self.send(method, &format!("/admin/api/v1/admin/{path}"), "application/json", body.to_string()).await;
        (status, serde_json::from_str(&text).unwrap_or(json!(text)))
    }

    async fn sign_in(app: &Router, name: &str, resources: &str) -> Self {
        erust::services::admin::save(name, "password-123".into(), resources).await.unwrap();
        let mut admin = Self::new(app);
        let page = admin.page("/admin/login").await;
        let token = page.split("name=\"_csrf_token\" value=\"").nth(1).unwrap().split('"').next().unwrap();
        let form = format!("_csrf_token={token}&username={name}&password=password-123");
        assert_eq!(admin.send("POST", "/admin/login", "application/x-www-form-urlencoded", form).await.0, StatusCode::SEE_OTHER);
        let (_, _, session) = admin.send("GET", "/admin/api/session", "text/html", String::new()).await;
        admin.csrf = serde_json::from_str::<Value>(&session).unwrap()["csrf"].as_str().unwrap().into();
        admin
    }
}

/// A theme that is gone again after the test, however it ends.
struct Temporary(std::path::PathBuf);

impl Temporary {
    fn write(&self, file: &str, text: &str) {
        let path = self.0.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn sql(text: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(text.to_string())).execute(pool().unwrap()).await.unwrap();
}

#[tokio::test]
async fn themes() {
    support::database("theme").await;
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let _app = erust::application().unwrap();
    let app = erust::routes::web::routes().with_sessions(pool().unwrap(), false).await.unwrap().into_axum_router();
    let mut shopper = Browser::new(&app);

    // --- lists ---
    // Shoes (10) hold trainers (11): one shoe in two sizes, one plain, and a
    // hidden category next to them.
    sql(r#"INSERT INTO categories (id, parent_id, name, position, is_active, attribute_schema)
            SELECT 10, id, 'Giày', 1, 1, '{}' FROM categories WHERE parent_id IS NULL ORDER BY id DESC LIMIT 1;
        UPDATE categories SET parent_id = (SELECT root_category_id FROM store_groups WHERE id <> 0 ORDER BY id LIMIT 1) WHERE id = 10;
        INSERT INTO categories (id, parent_id, name, position, is_active, attribute_schema) VALUES
            (11, 10, 'Giày chạy', 1, 1, '{"type":"object","properties":{"size":{"type":"string","title":"Cỡ","enum":["S","M"],"x-variant":true},"water":{"type":"boolean","title":"Chống nước"}}}'),
            (12, 10, 'Ẩn', 2, 0, '{}');"#).await;
    sql(r#"INSERT INTO products (id, sku, name, price_cents, status, type_id, category_id, specs, variant_options) VALUES
            (100, 'RUN', 'Runner', 5000, 1, 'configurable', 11, '{"water":true}', '{}'),
            (101, 'RUN-M', 'Runner M', 5000, 1, 'simple', 11, '{"water":true}', '{"size":"M"}'),
            (102, 'RUN-S', 'Runner S', 5000, 1, 'simple', 11, '{"water":true}', '{"size":"S"}'),
            (103, 'WALK', 'Walker', 9000, 1, 'simple', 11, '{"water":false}', '{}');
        INSERT INTO product_relations (parent_id, child_id) VALUES (100, 101), (100, 102);
        INSERT INTO category_products (category_id, product_id) VALUES (11, 100), (11, 103);"#).await;
    let shows = |html: &str| (html.contains("/product/100\""), html.contains("/product/103\""));
    let shoes = shopper.page("/category/10").await;
    assert_eq!(shows(&shoes), (true, true), "below it too: {shoes}");
    assert!(!shoes.contains("/product/101\"") && !shoes.contains("Ẩn"), "neither variants nor hidden categories: {shoes}");
    let trainers = shopper.page("/category/11").await;
    let at = |text: &str| trainers.find(text).unwrap_or_else(|| panic!("{text}: {trainers}"));
    assert!(at("name=\"a_size\" value=\"S\"") < at("name=\"a_size\" value=\"M\""), "in the schema's order");
    assert!(trainers.contains("Chống nước") && trainers.contains("<html lang=\"vi\">"));
    for (query, expected) in [
        ("a_size=M", (true, false)), ("a_size=M&a_size=S", (true, false)), ("a_size=XL", (false, false)),
        ("a_water=false", (false, true)), ("a_size=M&a_water=false", (false, false)), ("a_water=true&a_water=false", (true, true)),
        ("min=60", (false, true)), ("max=60", (true, false)), ("min=x&page=-3&sort=drop", (true, true)), ("page=2", (false, false)),
        ("a_size=%27%22%7D%5D--", (false, false)),
    ] {
        assert_eq!(shows(&shopper.page(&format!("/category/11?{query}")).await), expected, "{query}");
    }
    let sorted = shopper.page("/category/11?sort=price_desc").await;
    assert!(sorted.find("/product/103\"") < sorted.find("/product/100\""));
    for gone in ["/category/12", "/category/999", "/product/999", "/page/none"] {
        let (status, _, html) = shopper.send("GET", gone, "text/html", String::new()).await;
        assert!(status == StatusCode::NOT_FOUND && html.contains("Không tìm thấy trang"), "{gone}: {status} {html}");
    }
    sql("UPDATE products SET name = '</script><b>' || chr(39) || '\"' WHERE id = 101").await;
    let page = shopper.page("/product/100").await;
    assert!(page.contains("name=\"sku\"") && page.contains("RUN-M") && !page.contains("</script><b>"), "{page}");

    // --- files ---
    let (status, headers, css) = shopper.send("GET", "/theme/dark/theme.css?v=1", "text/html", String::new()).await;
    assert!(status == StatusCode::OK && css.contains(".button"), "a child has its parent's files");
    assert!(headers["content-type"].to_str().unwrap().starts_with("text/css"));
    assert!(headers["cache-control"].to_str().unwrap().contains("immutable"));
    for bad in ["/theme/default/../theme.json", "/theme/default/%2e%2e/theme.json", "/theme/default/%2Fetc%2Fpasswd",
        "/theme/..%2F..%2Fconfig/x", "/theme/none/theme.css", "/theme/default/theme.json"] {
        assert_eq!(shopper.send("GET", bad, "text/html", String::new()).await.0, StatusCode::NOT_FOUND, "{bad}");
    }

    // --- changing it ---
    let mut clerk = Browser::sign_in(&app, "clerk", "Magento_Sales::actions_view").await;
    assert_eq!(clerk.api("GET", "themes", Value::Null).await.0, StatusCode::FORBIDDEN);
    assert_eq!(clerk.send("GET", "/admin/preview/dark", "text/html", String::new()).await.0, StatusCode::FORBIDDEN);
    let mut admin = Browser::sign_in(&app, "designer", "Magento_Theme::theme").await;
    let (_, list) = admin.api("GET", "themes", Value::Null).await;
    let active: Vec<&str> = list.as_array().unwrap().iter().filter(|t| t["active"] == true).map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(active, ["default"], "{list}");
    let (_, dark) = admin.api("GET", "themes/dark", Value::Null).await;
    assert_eq!(dark["values"]["settings"]["paper"], "#15171c", "the child's own default");
    let mut values = dark["values"].clone();
    for (field, bad) in [("brand", json!("red;}</style><script>")), ("brand", json!("#12345")), ("corners", json!("star")),
        ("logo", json!("javascript:alert(1)")), ("logo", json!("//evil.test/x.png")), ("notice", json!(5))] {
        let mut wrong = values.clone();
        wrong["settings"][field] = bad.clone();
        assert_eq!(admin.api("PUT", "themes/dark/draft", wrong).await.0, StatusCode::BAD_REQUEST, "{field} {bad}");
    }
    let mut wrong = values.clone();
    wrong["pages"]["home"] = json!([{ "type": "../layout" }]);
    assert_eq!(admin.api("PUT", "themes/dark/draft", wrong).await.0, StatusCode::BAD_REQUEST);

    values["settings"]["notice"] = json!("<b>Tết</b>");
    values["settings"]["brand"] = json!("#00ff88");
    values["pages"]["home"] = json!([
        { "type": "text", "settings": { "heading": "Xin chào" } },
        { "type": "banner", "enabled": false, "settings": { "heading": "Tắt đi" } },
        { "type": "products", "settings": { "heading": "Giày thôi", "category": 11, "count": 2 } },
    ]);
    let (status, saved) = admin.api("PUT", "themes/dark/draft", values).await;
    assert!(status == StatusCode::OK && saved["has_draft"] == true, "{saved}");
    assert!(!shopper.page("/").await.contains("Xin chào"), "a draft is not public");

    // --- preview: this browser only ---
    assert_eq!(admin.send("GET", "/admin/preview/dark", "text/html", String::new()).await.0, StatusCode::SEE_OTHER);
    let (_, headers, seen) = admin.send("GET", "/", "text/html", String::new()).await;
    assert_eq!(headers["x-frame-options"], "SAMEORIGIN");
    for text in ["Xin chào", "Giày thôi", "#00ff88", "&lt;b&gt;Tết", "/admin/preview\"", "/product/103\""] {
        assert!(seen.contains(text), "{text}: {seen}");
    }
    assert!(!seen.contains("Tắt đi") && !seen.contains("<b>Tết") && seen.find("Xin chào") < seen.find("Giày thôi"));
    let public = shopper.page("/").await;
    assert!(!public.contains("Xin chào") && !public.contains("/admin/preview"));
    // Signing out ends it, even for a session that still has the wish.
    sql("DELETE FROM admin_tokens").await;
    assert!(!admin.page("/").await.contains("Xin chào"));

    // --- publish ---
    let mut admin = Browser::sign_in(&app, "designer", "Magento_Theme::theme").await;
    let (status, live) = admin.api("POST", "themes/dark/publish", json!({})).await;
    assert!(status == StatusCode::OK && live["active"] == true && live["has_draft"] == false, "{live}");
    assert!(shopper.page("/").await.contains("Xin chào"));

    // --- a theme of one's own ---
    let own = Temporary(erust::paths().join("themes").join(format!("test-{}", std::process::id())));
    let name = own.0.file_name().unwrap().to_str().unwrap().to_string();
    own.write("theme.json", r#"{ "title": "Riêng", "parent": "default", "pages": { "home": { "label": "Home", "sections": [{ "type": "hello" }, { "type": "text" }] } } }"#);
    own.write("sections/hello.json", r#"{ "label": "Hello", "settings": [{ "id": "who", "type": "text", "default": "Lan" }] }"#);
    own.write("sections/hello.html", "<p>Chào {{ section.settings.who }}</p>");
    own.write("partials/footer.html", "<footer>Chân trang riêng</footer>");
    let (status, live) = admin.api("POST", &format!("themes/{name}/publish"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{live}");
    let home = shopper.page("/").await;
    assert!(home.contains("Chào Lan") && home.contains("Chân trang riêng") && home.contains("Về chúng tôi"), "{home}");

    let wait = || tokio::time::sleep(std::time::Duration::from_millis(1100));
    // A mistake in a section costs that section, one in theme.json nothing.
    own.write("sections/hello.html", "<p>{% if %}</p>");
    wait().await;
    let home = shopper.page("/").await;
    assert!(!home.contains("Chào") && home.contains("Về chúng tôi") && !home.contains("syntax"), "{home}");
    own.write("sections/hello.html", "<p>Hi {{ section.settings.who }}</p>");
    own.write("theme.json", "{ oops");
    wait().await;
    assert!(shopper.page("/").await.contains("Chân trang riêng"), "the last good version stays");
    drop(own);
    wait().await;
    assert!(shopper.page("/").await.contains("<footer class"), "a theme that is gone gives way to the default one");
}
