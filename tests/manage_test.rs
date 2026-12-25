//! What the admin app needs to edit reviews, pages, blocks, rewrites, rates
//! and websites, on the application as `serve` builds it.
mod support;

use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{Request, StatusCode};
use larust_support::axum::Router;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

const OK: StatusCode = StatusCode::OK;
const BAD: StatusCode = StatusCode::BAD_REQUEST;
const MISSING: StatusCode = StatusCode::NOT_FOUND;

struct Api(Router);

impl Api {
    async fn send(&self, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, String) {
        let request = Request::builder().method(method).uri(path).header("host", "shop.test").header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}")).body(Body::from(body.to_string())).unwrap();
        let response = self.0.clone().oneshot(request).await.unwrap();
        let status = response.status();
        (status, String::from_utf8_lossy(&to_bytes(response.into_body(), 1 << 22).await.unwrap()).into_owned())
    }
    async fn call(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let (status, text) = self.send(method, path, "test-token", body).await;
        (status, serde_json::from_str(&text).unwrap_or(json!(text)))
    }
    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, value) = self.call(method, path, body).await;
        assert_eq!(status, OK, "{method} {path}: {value}");
        value
    }
    async fn status(&self, method: &str, path: &str, body: Value) -> StatusCode {
        self.call(method, path, body).await.0
    }
}

async fn sql(text: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(text.to_string())).execute(pool().unwrap()).await.unwrap();
}

#[tokio::test]
async fn content_reviews_rates_and_websites() {
    support::database("manage").await;
    std::env::set_var("ADMIN_TOKEN", "test-token");
    std::env::set_var("API_PREFIX", "/rest");
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let app = erust::application().unwrap();
    let api = Api(erust::http(&app).await.unwrap());
    let null = Value::Null;

    // --- reviews ---
    sql("INSERT INTO customers (id, email, firstname, lastname, password_hash) VALUES (901, 'r@example.com', 'R', 'V', 'x')").await;
    sql("INSERT INTO reviews (id, product_id, customer_id, nickname, title, detail, rating) SELECT 901, id, 901, 'Rin', 'Good bag', 'Holds 100%', 4 FROM products WHERE sku = '24-MB01'").await;
    let reviews = "/api/v1/admin/reviews";
    assert_eq!(api.send("GET", reviews, "", null.clone()).await.0, StatusCode::UNAUTHORIZED);
    let found = api.ok("GET", &format!("{reviews}?status=pending&q=joust"), null.clone()).await;
    assert_eq!((&found["total"], &found["items"][0]["nickname"]), (&json!(1), &json!("Rin")), "{found}");
    let public = "/rest/V1/products/24-MB01/reviews";
    let one = format!("{reviews}/901");
    assert_eq!(api.status("PUT", &one, json!({ "status": "great" })).await, BAD);
    api.ok("PUT", &one, json!({ "status": "approved" })).await;
    assert_eq!(api.ok("GET", public, null.clone()).await[0]["title"], "Good bag");
    api.ok("PUT", &one, json!({ "status": "rejected" })).await;
    assert_eq!(api.ok("GET", public, null.clone()).await, json!([]));
    api.ok("DELETE", &one, null.clone()).await;
    assert_eq!(api.status("DELETE", &one, null.clone()).await, MISSING);

    // --- websites ---
    let stores = "/rest/V1/store";
    let site = api.ok("POST", &format!("{stores}/websites"), json!({ "website": { "code": "japan", "name": "Japan" } })).await;
    let site_url = format!("{stores}/websites/{site}");
    let default = json!({ "website": { "is_default": true } });
    assert_eq!(api.status("PUT", &site_url, default.clone()).await, BAD, "nothing to show yet");
    let group = api.ok("POST", &format!("{stores}/storeGroups"), json!({ "group": { "website_id": site, "code": "jp", "name": "JP", "root_category_id": 1 } })).await;
    assert_eq!(api.status("PUT", &site_url, default.clone()).await, BAD, "no store view");
    let view = |code: &str| json!({ "store": { "group_id": group, "code": code, "name": code } });
    let ja = api.ok("POST", &format!("{stores}/storeViews"), view("ja")).await;
    let en = api.ok("POST", &format!("{stores}/storeViews"), view("jp_en")).await;
    api.ok("PUT", &site_url, json!({ "website": { "name": "Nippon", "sort_order": 5 } })).await;
    assert_eq!(api.status("PUT", &site_url, json!({ "website": { "default_group_id": 1 } })).await, BAD, "a group of another website");
    assert_eq!(api.status("PUT", &format!("{stores}/websites/0"), json!({ "website": { "name": "x" } })).await, MISSING);
    api.ok("PUT", &site_url, default).await;
    let sites = api.ok("GET", &format!("{stores}/websites"), null.clone()).await;
    let defaults: Vec<&Value> = sites.as_array().unwrap().iter().filter(|w| w["is_default"] == true).map(|w| &w["name"]).collect();
    assert_eq!(defaults, ["Nippon"]);
    api.ok("PUT", &format!("{stores}/websites/1"), json!({ "website": { "is_default": true } })).await;

    // --- pages and blocks ---
    let page = |store: &Value, title: &str| json!({ "identifier": "about", "title": title, "content": "Call {{customVar code=x}}", "is_active": true, "store_id": store });
    let pages = "/api/v1/admin/cms/pages";
    let id = api.ok("POST", pages, page(&json!(0), "About")).await;
    assert_eq!(api.status("POST", pages, page(&json!(0), "Again")).await, BAD, "the identifier is taken");
    assert_eq!(api.status("POST", pages, page(&json!(999), "Nowhere")).await, BAD);
    api.ok("POST", pages, page(&ja, "Japanese")).await;
    let found = api.ok("GET", &format!("{pages}?q=about"), null.clone()).await;
    assert_eq!((&found["total"], &found["items"][0]["content"]), (&json!(2), &json!("Call {{customVar code=x}}")), "as typed: {found}");
    assert_eq!(found["stores"].as_array().unwrap().len(), 3);
    let mut hidden = page(&json!(0), "About us");
    hidden["is_active"] = json!(false);
    hidden["identifier"] = json!("about-us");
    api.ok("PUT", &format!("{pages}/{id}"), hidden).await;
    assert_eq!(api.status("GET", "/rest/V1/cmsPage/about-us", null.clone()).await, MISSING, "hidden");
    assert_eq!(api.ok("GET", "/rest/ja/V1/cmsPage/about", null.clone()).await["title"], "Japanese");
    api.ok("DELETE", &format!("{pages}/{id}"), null.clone()).await;
    assert_eq!(api.status("GET", "/api/v1/admin/cms/users", null.clone()).await, MISSING);
    let block = json!({ "identifier": "footer", "title": "Footer", "content": "Hi", "is_active": true });
    api.ok("POST", "/api/v1/admin/cms/blocks", block).await;
    assert_eq!(api.ok("GET", "/rest/V1/cmsBlock/footer", null.clone()).await["content"], "Hi");

    // --- rewrites ---
    let rewrites = "/api/v1/admin/rewrites";
    let to = |from: &str, to: &str| json!({ "request_path": from, "target_path": to, "redirect_type": 301 });
    let id = api.ok("POST", rewrites, to("a.html", "b.html")).await;
    assert_eq!(api.status("POST", rewrites, to("b.html", "a.html")).await, BAD, "a circle");
    assert_eq!(api.status("POST", rewrites, to("c.html", "https://evil.example")).await, BAD);
    api.ok("PUT", &format!("{rewrites}/{id}"), to("b.html", "a.html")).await;
    assert_eq!(api.ok("GET", &format!("{rewrites}?q=B.HTML"), null.clone()).await["items"][0]["target_path"], "a.html");
    api.ok("DELETE", &format!("{rewrites}/{id}"), null.clone()).await;

    // --- agreements ---
    let terms = "/api/v1/admin/agreements";
    let term = |active: bool, text: &str| json!({ "store_id": 0, "name": "Terms", "content": text, "checkbox_text": "I agree", "mode": "manual", "is_active": active });
    let id = api.ok("POST", terms, term(true, "Be nice")).await;
    assert_eq!(api.status("POST", terms, term(true, " ")).await, BAD);
    let setting = json!({ "scope": "default", "path": "checkout/options/enable_agreements", "value": "1" });
    assert_eq!(api.ok("GET", terms, null.clone()).await["asked"], false);
    api.ok("PUT", "/rest/V1/config", setting).await;
    assert_eq!(api.ok("GET", "/rest/V1/carts/licence", null.clone()).await[0]["content"], "Be nice");
    api.ok("PUT", &format!("{terms}/{id}"), term(false, "Be kind")).await;
    assert_eq!(api.ok("GET", "/rest/V1/carts/licence", null.clone()).await, json!([]));
    let found = api.ok("GET", terms, null.clone()).await;
    assert_eq!((&found["asked"], &found["items"][0]["content"]), (&json!(true), &json!("Be kind")));
    api.ok("DELETE", &format!("{terms}/{id}"), null.clone()).await;

    // --- newsletter ---
    let news = "/api/v1/admin/subscribers";
    for email in ["r@example.com", "=cmd@example.com", "gone@example.com"] {
        api.ok("POST", "/rest/V1/newsletter/subscribe", json!({ "email": email })).await;
    }
    let found = api.ok("GET", &format!("{news}?q=GONE"), null.clone()).await;
    let gone = found["items"][0]["id"].clone();
    assert!(found["total"] == 1 && found["items"][0]["created_at"].is_i64(), "{found}");
    api.ok("PUT", &format!("{news}/{gone}"), json!({ "status": "unsubscribed" })).await;
    let (status, file) = api.send("GET", &format!("{news}/export"), "test-token", null.clone()).await;
    assert_eq!((status, file.as_str()), (OK, "email,name\r\nr@example.com,R V\r\n'=cmd@example.com,\r\n"));
    api.ok("POST", "/rest/V1/newsletter/subscribe", json!({ "email": "Gone@example.com" })).await;
    assert_eq!(api.ok("GET", &format!("{news}?status=subscribed"), null.clone()).await["total"], 3, "back again");
    api.ok("DELETE", &format!("{news}/{gone}"), null.clone()).await;
    assert_eq!(api.send("GET", &format!("{news}/export"), "", null.clone()).await.0, StatusCode::UNAUTHORIZED);

    // --- contact messages ---
    let inbox = "/api/v1/admin/messages";
    api.ok("POST", "/rest/V1/contact", json!({ "name": "An", "email": "an@example.com", "comment": "Còn hàng không?" })).await;
    let id = api.ok("GET", &format!("{inbox}?status=new&q=hàng"), null.clone()).await["items"][0]["id"].clone();
    api.ok("PUT", &format!("{inbox}/{id}"), json!({ "handled": true })).await;
    assert_eq!(api.ok("GET", &format!("{inbox}?status=new"), null.clone()).await["total"], 0);
    assert_eq!(api.ok("GET", &format!("{inbox}?status=handled"), null.clone()).await["total"], 1);
    api.ok("DELETE", &format!("{inbox}/{id}"), null.clone()).await;

    // --- currency rates ---
    let rates = "/rest/V1/directory/currency/rates";
    assert_eq!(api.send("GET", rates, "", null.clone()).await.0, StatusCode::UNAUTHORIZED);
    api.ok("PUT", rates, json!({ "rates": [{ "currency_to": "JPY", "rate": 150.25 }] })).await;
    let found = api.ok("GET", rates, null.clone()).await;
    assert!(found["rates"].as_array().unwrap().iter().any(|r| r["currency_to"] == "JPY" && r["rate"] == 150.25), "{found}");

    // --- and away again ---
    let view_url = |id: &Value| format!("{stores}/storeViews/{id}");
    let group_url = format!("{stores}/storeGroups/{group}");
    assert_eq!(api.status("DELETE", &view_url(&ja), null.clone()).await, BAD, "the group's default");
    assert_eq!(api.status("DELETE", &view_url(&json!(1)), null.clone()).await, BAD, "the shop's default");
    assert_eq!(api.status("DELETE", &view_url(&json!(0)), null.clone()).await, MISSING);
    assert_eq!(api.status("DELETE", &group_url, null.clone()).await, BAD, "it has store views");
    assert_eq!(api.status("DELETE", &format!("{stores}/websites/1"), null.clone()).await, BAD);
    sql(&format!("UPDATE customers SET store_id = {en} WHERE id = 901")).await;
    assert_eq!(api.status("DELETE", &view_url(&en), null.clone()).await, BAD, "a customer signed up there");
    sql("UPDATE customers SET store_id = 1 WHERE id = 901").await;
    api.ok("DELETE", &view_url(&en), null.clone()).await;
    api.ok("DELETE", &view_url(&ja), null.clone()).await;
    assert_eq!(api.status("DELETE", &site_url, null.clone()).await, BAD, "it has a group");
    api.ok("DELETE", &group_url, null.clone()).await;
    api.ok("DELETE", &site_url, null.clone()).await;
    assert_eq!(api.ok("GET", pages, null.clone()).await["total"], 0, "its own page went with it");
    assert_eq!(api.send("GET", "/", "", null).await.0, OK, "the shop is still there");
}
