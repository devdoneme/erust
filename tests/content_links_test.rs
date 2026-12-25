//! Blocks, variables, URL rewrites, feeds, product links and grouped products,
//! on the application as `serve` builds it.
mod support;

use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{Request, StatusCode};
use larust_support::axum::Router;
use larust_support::orm::sqlx;
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

const ADMIN: &str = "test-token";
const OK: StatusCode = StatusCode::OK;
const BAD: StatusCode = StatusCode::BAD_REQUEST;

struct Api(Router);

impl Api {
    /// (status, Location, body)
    async fn send(&self, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, String, String) {
        let request = Request::builder().method(method).uri(path).header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}")).body(Body::from(body.to_string())).unwrap();
        let response = self.0.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let location = response.headers().get("location").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, location, String::from_utf8_lossy(&bytes).into_owned())
    }
    async fn call(&self, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        let (status, _, body) = self.send(method, &format!("/rest{path}"), token, body).await;
        (status, serde_json::from_str(&body).unwrap_or(Value::Null))
    }
    async fn admin(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, value) = self.call(method, path, ADMIN, body).await;
        assert_eq!(status, OK, "{method} {path}: {value}");
        value
    }
}

#[tokio::test]
async fn content_rewrites_feeds_and_links() {
    support::database("content_links").await;
    std::env::set_var("ADMIN_TOKEN", ADMIN);
    std::env::set_var("API_PREFIX", "/rest");
    std::env::set_var("APP_URL", "http://shop.test/");
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let app = erust::application().unwrap();
    let api = Api(erust::http(&app).await.unwrap());

    // --- blocks and variables; a store view's own value wins ---
    api.admin("POST", "/V1/store/storeViews", json!({ "store": { "group_id": 1, "code": "fr", "name": "FR" } })).await;
    let variable = |v: &str| json!({ "variable": { "code": "phone", "name": "Phone", "value": v } });
    assert_eq!(api.call("POST", "/V1/variables", "", variable("1")).await.0, StatusCode::UNAUTHORIZED);
    api.admin("POST", "/V1/variables", variable("111 {{customVar code=phone}}")).await;
    api.admin("POST", "/fr/V1/variables", variable("222")).await;
    let block = json!({ "block": { "identifier": "footer", "title": "F", "content": "Call {{customVar code=phone}}{{customVar code=no}}!" } });
    let id = api.admin("POST", "/V1/cmsBlock", block).await["id"].clone();
    let shown = api.call("GET", "/V1/cmsBlock/footer", "", json!({})).await.1;
    assert_eq!(shown["content"], "Call 111 {{customVar code=phone}}!", "replaced once, not again");
    assert_eq!(api.call("GET", "/fr/V1/cmsBlock/footer", "", json!({})).await.1["content"], "Call 222!");
    api.admin("DELETE", &format!("/V1/cmsBlock/{id}"), json!({})).await;
    assert_eq!(api.call("GET", "/V1/cmsBlock/footer", "", json!({})).await.0, StatusCode::NOT_FOUND);

    // --- rewrites ---
    let rewrite = |from: &str, to: &str, kind: i64| json!({ "urlRewrite": { "request_path": from, "target_path": to, "redirect_type": kind } });
    api.admin("POST", "/V1/urlRewrites", rewrite("joust-bag.html", "product/1", 0)).await;
    api.admin("POST", "/V1/urlRewrites", rewrite("old.html", "joust-bag.html", 301)).await;
    for bad in [rewrite("x", "https://evil.test", 301), rewrite("x", "//evil.test", 301), rewrite("/x", "y", 0),
        rewrite("x", "x", 301), rewrite("joust-bag.html", "old.html", 301), rewrite("x", "y", 307)] {
        assert_eq!(api.call("POST", "/V1/urlRewrites", ADMIN, bad.clone()).await.0, BAD, "{bad}");
    }
    let (status, _, html) = api.send("GET", "/joust-bag.html", "", json!({})).await;
    assert!(status == OK && html.contains("Joust Duffle Bag"), "{status} {html}");
    let (status, location, _) = api.send("GET", "/old.html", "", json!({})).await;
    assert_eq!((status.is_redirection(), location.as_str()), (true, "/joust-bag.html"));

    // --- feeds ---
    api.admin("POST", "/V1/products", json!({ "product": { "sku": "AMP", "name": "Salt & <Pepper>", "price": 5 } })).await;
    let sitemap = api.send("GET", "/sitemap.xml", "", json!({})).await.2;
    assert!(sitemap.contains("<loc>http://shop.test/joust-bag.html</loc>") && !sitemap.contains("product/1<"), "{sitemap}");
    assert!(sitemap.contains("<loc>http://shop.test/product/2</loc>"));
    assert!(api.send("GET", "/robots.txt", "", json!({})).await.2.contains("Sitemap: http://shop.test/sitemap.xml"));
    let rss = api.send("GET", "/rss/new", "", json!({})).await.2;
    assert!(rss.contains("Salt &amp; &lt;Pepper&gt;") && rss.contains("$5.00"), "{rss}");
    assert_eq!(api.call("GET", "/V1/directory/countries/vn", "", json!({})).await.1["full_name_english"], "Vietnam");
    assert_eq!(api.call("GET", "/V1/directory/countries/xx", "", json!({})).await.0, StatusCode::NOT_FOUND);

    // --- links and grouped products ---
    api.admin("POST", "/V1/products", json!({ "product": { "sku": "SET", "name": "Set", "price": 0, "type_id": "grouped" } })).await;
    let link = |kind: &str, sku: &str, qty: i64| json!({ "items": [{ "link_type": kind, "linked_product_sku": sku, "qty": qty }] });
    api.admin("POST", "/V1/products/24-MB01/links", link("related", "24-MB04", 1)).await;
    assert_eq!(api.call("POST", "/V1/products/24-MB01/links", ADMIN, link("associated", "24-MB04", 1)).await.0, BAD);
    assert_eq!(api.call("POST", "/V1/products/24-MB01/links", ADMIN, link("related", "24-MB01", 1)).await.0, BAD);
    api.admin("POST", "/V1/products/SET/links", link("associated", "24-MB01", 2)).await;
    api.admin("POST", "/V1/products/SET/links", link("associated", "24-MB04", 1)).await;
    let related = api.call("GET", "/V1/products/24-MB01/links/related", "", json!({})).await.1;
    assert_eq!(related[0]["linked_product_sku"], "24-MB04");
    assert!(api.send("GET", "/product/4", "", json!({})).await.2.contains("Strive Shoulder Pack"), "members on the page");

    let cart = api.call("POST", "/V1/guest-carts", "", json!({})).await.1;
    let cart = format!("/V1/guest-carts/{}", cart.as_str().unwrap());
    let add = format!("{cart}/grouped-items");
    api.call("POST", &format!("{cart}/items"), "", json!({ "cartItem": { "sku": "24-MB01", "qty": 1 } })).await;
    // The second member is out of reach, so the first goes back to what it was.
    let too_many = json!({ "sku": "SET", "qty": { "24-MB04": 51 } });
    assert_eq!(api.call("POST", &add, "", too_many).await.0, BAD);
    let items = api.call("GET", &format!("{cart}/items"), "", json!({})).await.1;
    assert_eq!((items.as_array().unwrap().len(), items[0]["qty"].as_i64()), (1, Some(1)), "{items}");
    assert_eq!(api.call("POST", &add, "", json!({ "sku": "SET", "qty": { "AMP": 1 } })).await.0, BAD);
    let (status, body) = api.call("POST", &add, "", json!({ "sku": "SET" })).await;
    assert_eq!(status, OK, "{body}");
    let items = api.call("GET", &format!("{cart}/items"), "", json!({})).await.1;
    assert_eq!((items[0]["qty"].as_i64(), items[1]["qty"].as_i64()), (Some(3), Some(1)));

    // --- contact ---
    let message = json!({ "name": "A", "email": "a@example.com", "comment": "Hi" });
    assert_eq!(api.call("POST", "/V1/contact", "", message).await.0, OK);
    assert_eq!(api.call("GET", "/V1/contact/messages", "", json!({})).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(api.admin("GET", "/V1/contact/messages", json!({})).await[0]["comment"], "Hi");

    let (orphans,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM pg_constraint WHERE NOT convalidated")
        .fetch_one(larust_support::orm::pool().unwrap()).await.unwrap();
    assert_eq!(orphans, 0);
}
