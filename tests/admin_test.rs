//! The admin app's own routes: the session behind it, what it passes on to
//! the APIs, and the lists made for it.
mod support;

use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{header, Request, StatusCode};
use larust_support::axum::Router;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

struct Admin {
    app: Router,
    cookie: String,
    csrf: String,
}

impl Admin {
    async fn raw(&mut self, method: &str, path: &str, kind: &str, csrf: Option<&str>, body: String) -> (StatusCode, String) {
        let mut request = Request::builder().method(method).uri(path).header("content-type", kind).header("cookie", &self.cookie);
        if let Some(csrf) = csrf {
            request = request.header("X-CSRF-TOKEN", csrf);
        }
        let response = self.app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
        if let Some(set) = response.headers().get(header::SET_COOKIE) {
            self.cookie = set.to_str().unwrap().split(';').next().unwrap().to_string();
        }
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn call(&mut self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let csrf = self.csrf.clone();
        let body = if body.is_null() { String::new() } else { body.to_string() };
        let (status, text) = self.raw(method, &format!("/admin/api/{path}"), "application/json", Some(&csrf), body).await;
        (status, serde_json::from_str(&text).unwrap_or(json!(text)))
    }

    async fn ok(&mut self, method: &str, path: &str, body: Value) -> Value {
        let (status, found) = self.call(method, path, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {found}");
        found
    }

    /// Creates the account and signs in with it.
    async fn sign_in(app: &Router, name: &str, resources: &str) -> Self {
        erust::services::admin::save(name, "password-123".into(), resources).await.unwrap();
        let mut admin = Self { app: app.clone(), cookie: String::new(), csrf: String::new() };
        let (_, page) = admin.raw("GET", "/admin/login", "text/html", None, String::new()).await;
        let at = page.find("name=\"_csrf_token\"").unwrap();
        let start = at + page[at..].find("value=\"").unwrap() + 7;
        let token = &page[start..start + page[start..].find('"').unwrap()];
        let form = format!("_csrf_token={token}&username={name}&password=password-123");
        let (status, _) = admin.raw("POST", "/admin/login", "application/x-www-form-urlencoded", None, form).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let session = admin.ok("GET", "session", Value::Null).await;
        assert_eq!(session["username"], name);
        admin.csrf = session["csrf"].as_str().unwrap().into();
        admin
    }
}

#[tokio::test]
async fn admin_app() {
    support::database("admin").await;
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let app = erust::application().unwrap();
    let app = erust::http(&app).await.unwrap();

    let mut nobody = Admin { app: app.clone(), cookie: String::new(), csrf: String::new() };
    for path in ["session", "rest/orders", "v1/admin/products"] {
        assert_eq!(nobody.call("GET", path, Value::Null).await.0, StatusCode::UNAUTHORIZED, "{path}");
    }
    assert_eq!(nobody.raw("GET", "/admin/products/3", "text/html", None, String::new()).await.0, StatusCode::SEE_OTHER);
    // The same lists are part of the token API, and closed without a token.
    assert_eq!(nobody.raw("GET", "/api/v1/admin/customers", "", None, String::new()).await.0, StatusCode::UNAUTHORIZED);

    let mut boss = Admin::sign_in(&app, "boss", "Magento_Backend::all").await;
    // A page of another site has no CSRF token.
    let text = json!({ "name": "X" }).to_string();
    let (status, _) = boss.raw("POST", "/admin/api/v1/categories", "application/json", None, text).await;
    assert_eq!(status.as_u16(), 419);

    // A category, and a product with variants made from its schema.
    let schema = json!({ "type": "object", "required": ["size"], "properties": {
        "size": { "enum": ["M", "L"], "title": "Kích cỡ", "x-variant": true }, "material": { "type": "string" } } });
    let category = boss.ok("POST", "v1/categories", json!({ "name": "Áo", "attribute_schema": schema, "is_active": false })).await;
    let id = category["id"].as_i64().unwrap();
    assert_eq!((&category["is_active"], &category["attribute_schema"]), (&json!(false), &schema));
    let category = boss.ok("PUT", &format!("v1/categories/{id}"), json!({ "is_active": true })).await;
    assert_eq!((&category["is_active"], &category["name"]), (&json!(true), &json!("Áo")));
    let variant = |sku: &str, size: &str, price: f64, qty: i64| json!({
        "sku": sku, "base_price": price, "qty": qty, "variant_options": { "size": size } });
    let shirt = boss.ok("POST", "v1/products", json!({ "category_id": id, "name": "Áo thun Đen", "status": "draft",
        "specs": { "material": "cotton" }, "variants": [variant("AO/M", "M", 20.0, 5), variant("AO-L", "L", 15.0, 7)] })).await;

    // One row for the product, found by a variant's SKU, drafts included.
    let found = boss.ok("GET", "v1/admin/products?q=ao/m&status=draft", Value::Null).await;
    assert_eq!(found["total"], 1, "{found}");
    let row = &found["items"][0];
    assert_eq!((&row["id"], &row["variants"], &row["qty"], &row["price"]), (&shirt["id"], &json!(2), &json!(12), &json!(15.0)));
    assert_eq!(row["category"], "Áo");
    assert_eq!(boss.ok("GET", "v1/admin/products?q=ao/m&status=active", Value::Null).await["total"], 0);
    assert_eq!(boss.ok("GET", &format!("v1/admin/products?category_id={id}"), Value::Null).await["total"], 1);
    assert_eq!(boss.call("GET", "v1/admin/products?status=x", Value::Null).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(boss.call("GET", "v1/admin/products?colour=x", Value::Null).await.0, StatusCode::BAD_REQUEST);
    let all = boss.ok("GET", "v1/admin/products?size=1&page=2", Value::Null).await;
    assert!(all["total"].as_i64().unwrap() > 1 && all["items"].as_array().unwrap().len() == 1, "{all}");
    let tree = boss.ok("GET", "v1/admin/categories", Value::Null).await;
    let own = tree.as_array().unwrap().iter().find(|c| c["id"] == id).unwrap();
    assert_eq!((&own["attributes"], &own["products"]), (&json!(2), &json!(1)));

    // An SKU with a slash stays one part of the address.
    let levels = boss.ok("PUT", "v1/inventory/levels/AO%2FM/safety-stock", json!({ "qty": 2 })).await;
    assert_eq!((&levels[0]["safety_stock"], &levels[0]["available_online"]), (&json!(2), &json!(3)));

    // Rules made through the REST API are in the lists.
    let rule = |code: Option<&str>| json!({ "rule": { "name": "Tết", "simple_action": "by_percent", "discount_amount": 10, "coupon_code": code } });
    boss.ok("POST", "rest/salesRules", rule(Some("TET"))).await;
    boss.ok("POST", "rest/catalogRules", rule(None)).await;
    let sales = boss.ok("GET", "v1/admin/rules/sales", Value::Null).await;
    assert!(sales.as_array().unwrap().iter().any(|r| r["coupon_code"] == "TET" && r["discount_amount"] == 10.0), "{sales}");
    assert_eq!(boss.ok("GET", "v1/admin/rules/catalog", Value::Null).await.as_array().unwrap().len(), 1);
    assert_eq!(boss.call("GET", "v1/admin/rules/other", Value::Null).await.0, StatusCode::NOT_FOUND);

    // A customer with an order, and its documents.
    boss.ok("POST", "rest/customers", json!({ "password": "Password-123",
        "customer": { "email": "Lan@example.com", "firstname": "Lan", "lastname": "Nguyễn" } })).await;
    let cart = boss.ok("POST", "rest/guest-carts", Value::Null).await;
    let cart = cart.as_str().unwrap().to_string();
    boss.ok("POST", &format!("rest/guest-carts/{cart}/items"), json!({ "cartItem": { "sku": "24-MB01", "qty": 2 } })).await;
    let address = json!({ "firstname": "Lan", "lastname": "N", "street": ["1"], "city": "HN", "postcode": "1", "country_id": "VN",
        "telephone": "1", "email": "lan@example.com" });
    boss.ok("POST", &format!("rest/guest-carts/{cart}/shipping-information"), json!({ "addressInformation": {
        "shipping_address": address, "shipping_method_code": "flatrate", "shipping_carrier_code": "flatrate" } })).await;
    let order = boss.ok("PUT", &format!("rest/guest-carts/{cart}/order"), json!({ "paymentMethod": { "method": "checkmo" } })).await;
    let order = order.as_i64().or_else(|| order.as_str().and_then(|o| o.parse().ok())).unwrap();
    sqlx::query("UPDATE sales_orders SET customer_id = (SELECT id FROM customers WHERE email = 'lan@example.com')")
        .execute(pool().unwrap()).await.unwrap();
    let summary = boss.ok("GET", "v1/admin/summary", Value::Null).await;
    assert_eq!(summary, json!({ "orders": { "pending": 1, "to_ship": 1, "held": 0 }, "oversold": 0, "sync_errors": 0 }));
    boss.ok("POST", &format!("rest/order/{order}/invoice"), json!({ "items": [] })).await;
    let track = json!([{ "track_number": "GHN1", "title": "GHN", "carrier_code": "custom" }]);
    boss.ok("POST", &format!("rest/order/{order}/ship"), json!({ "tracks": track })).await;
    let documents = boss.ok("GET", &format!("v1/admin/orders/{order}/documents"), Value::Null).await;
    let kinds: Vec<&str> = documents.as_array().unwrap().iter().map(|d| d["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds.len(), 2);
    assert!(kinds.contains(&"invoice") && kinds.contains(&"shipment"), "{documents}");
    assert_eq!(documents.as_array().unwrap().iter().find(|d| d["kind"] == "shipment").unwrap()["tracks"], track);
    let lan = boss.ok("GET", "v1/admin/customers?q=nguy%E1%BB%85n", Value::Null).await;
    assert_eq!((&lan["total"], &lan["items"][0]["orders"]), (&json!(1), &json!(1)), "{lan}");
    assert!(lan["items"][0]["spent"].as_f64().unwrap() > 0.0);

    // Others get only what their account allows.
    let mut clerk = Admin::sign_in(&app, "clerk", "Magento_Sales::actions_view,Magento_Sales::invoice").await;
    assert_eq!(clerk.ok("GET", "v1/admin/summary", Value::Null).await.as_object().unwrap().len(), 1);
    assert_eq!(clerk.ok("GET", "rest/orders", Value::Null).await["total_count"], 1);
    for path in ["v1/admin/products", "v1/admin/categories", "v1/admin/customers", "v1/admin/rules/sales", "rest/config"] {
        assert_eq!(clerk.call("GET", path, Value::Null).await.0, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(clerk.call("POST", &format!("rest/order/{order}/refund"), json!({})).await.0, StatusCode::FORBIDDEN);

    // Signing out ends the token too, not only the session's copy of it.
    clerk.ok("POST", "logout", json!({})).await;
    assert_eq!(clerk.call("GET", "rest/orders", Value::Null).await.0, StatusCode::UNAUTHORIZED);
    let (left,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM admin_tokens t JOIN admin_users u ON u.id = t.admin_id WHERE u.username = 'clerk'")
        .fetch_one(pool().unwrap()).await.unwrap();
    assert_eq!(left, 0);
}
