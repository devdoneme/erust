//! The admin's lists of invoices, shipments and refunds, and its reports, on
//! the application as `serve` builds it.
mod support;

use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{Request, StatusCode};
use larust_support::axum::Router;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

const OK: StatusCode = StatusCode::OK;
const BAD: StatusCode = StatusCode::BAD_REQUEST;

struct Api(Router);

impl Api {
    async fn send(&self, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, String) {
        let request = Request::builder().method(method).uri(path).header("host", "shop.test").header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}")).body(Body::from(body.to_string())).unwrap();
        let response = self.0.clone().oneshot(request).await.unwrap();
        let status = response.status();
        (status, String::from_utf8_lossy(&to_bytes(response.into_body(), 1 << 22).await.unwrap()).into_owned())
    }
    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, text) = self.send(method, path, "test-token", body).await;
        assert_eq!(status, OK, "{method} {path}: {text}");
        serde_json::from_str(&text).unwrap()
    }
    /// A guest's cart with two bags of 34.00, on its way to Hanoi.
    async fn cart(&self) -> String {
        let id = self.ok("POST", "/rest/V1/guest-carts", json!({})).await;
        let base = format!("/rest/V1/guest-carts/{}", id.as_str().unwrap());
        self.ok("POST", &format!("{base}/items"), json!({ "cartItem": { "sku": "24-MB01", "qty": 2 } })).await;
        self.ok("POST", &format!("{base}/shipping-information"), json!({ "addressInformation": {
            "shipping_address": { "email": "An@example.com", "firstname": "=An", "lastname": "Le", "street": ["1 Main"],
                "city": "Hanoi", "postcode": "100000", "country_id": "VN", "telephone": "0900000000" },
            "shipping_carrier_code": "flatrate", "shipping_method_code": "flatrate" }})).await;
        base
    }
}

#[tokio::test]
async fn documents_and_reports() {
    support::database("reports").await;
    std::env::set_var("ADMIN_TOKEN", "test-token");
    std::env::set_var("API_PREFIX", "/rest");
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let app = erust::application().unwrap();
    let api = Api(erust::http(&app).await.unwrap());
    let null = Value::Null;

    // One order is invoiced, shipped in part and refunded in part, one is
    // canceled, and one cart is left behind.
    let pay = json!({ "paymentMethod": { "method": "checkmo" } });
    api.ok("POST", "/rest/V1/salesRules", json!({ "rule": { "name": "Ten", "simple_action": "by_percent", "discount_amount": 10, "coupon_code": "Ten" } })).await;
    let cart = api.cart().await;
    api.ok("PUT", &format!("{cart}/coupons/ten"), json!({})).await;
    let order = api.ok("PUT", &format!("{cart}/order"), pay.clone()).await;
    let canceled = api.cart().await;
    let canceled = api.ok("PUT", &format!("{canceled}/order"), pay).await;
    api.ok("POST", &format!("/rest/V1/orders/{canceled}/cancel"), json!({})).await;
    api.cart().await;
    let item = api.ok("GET", &format!("/rest/V1/orders/{order}"), null.clone()).await["items"][0]["item_id"].clone();
    let one = json!([{ "order_item_id": item, "qty": 1 }]);
    let invoice = api.ok("POST", &format!("/rest/V1/order/{order}/invoice"), json!({})).await;
    api.ok("POST", &format!("/rest/V1/order/{order}/ship"), json!({ "items": one, "tracks": [{ "track_number": "GHN123", "title": "GHN", "carrier_code": "custom" }] })).await;
    api.ok("POST", &format!("/rest/V1/order/{order}/refund"), json!({ "items": one, "arguments": { "shipping_amount": 0, "adjustment_negative": 5 } })).await;

    // --- documents ---
    let documents = "/api/v1/admin/documents";
    let found = api.ok("GET", &format!("{documents}/invoices?q=%23{order}"), null.clone()).await;
    let row = &found["items"][0];
    // 68.00 less 10 % and 2 x 5.00 for shipping.
    assert_eq!((&found["total"], &row["id"], &row["grand_total"], &row["qty"], &row["customer"]), (&json!(1), &invoice, &json!(71.2), &json!(2), &json!("=An Le")), "{found}");
    let found = api.ok("GET", &format!("{documents}/shipments?q=ghn123"), null.clone()).await;
    assert_eq!((&found["items"][0]["tracks"][0]["title"], &found["items"][0]["qty"], &found["items"][0]["grand_total"]), (&json!("GHN"), &json!(1), &null));
    // 34.00 less 10 % and 5.00 kept.
    assert_eq!(api.ok("GET", &format!("{documents}/creditmemos?q=an@ex"), null.clone()).await["items"][0]["grand_total"], 25.6);
    assert_eq!(api.ok("GET", &format!("{documents}/invoices?to=2020-01-01"), null.clone()).await["total"], 0);
    assert_eq!(api.ok("GET", &format!("{documents}/invoices?from=2020-01-01"), null.clone()).await["total"], 1);
    assert_eq!(api.send("GET", &format!("{documents}/invoices?from=soon"), "test-token", null.clone()).await.0, BAD);
    assert_eq!(api.send("GET", &format!("{documents}/orders"), "test-token", null.clone()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(api.send("GET", &format!("{documents}/invoices"), "", null.clone()).await.0, StatusCode::UNAUTHORIZED);

    // --- reports ---
    let (from, today): (String, String) =
        sqlx::query_as("SELECT day_of(unixepoch() - 86400), today()").fetch_one(pool().unwrap()).await.unwrap();
    let path = |name: &str| format!("/api/v1/admin/reports/{name}?from={from}&to={today}");
    let first = |name: &'static str| {
        let path = path(name);
        let api = &api;
        async move {
            let found = api.ok("GET", &path, Value::Null).await;
            assert_eq!(found["items"].as_array().unwrap().len(), 1, "{name}: {found}");
            found["items"][0].clone()
        }
    };
    let orders = first("orders").await;
    let amounts = ["orders", "qty", "subtotal", "discount", "tax", "shipping", "total", "refunded"].map(|k| orders[k].as_f64().unwrap());
    assert_eq!(amounts, [1.0, 2.0, 68.0, -6.8, 0.0, 10.0, 71.2, 25.6], "{orders}");
    assert_eq!(orders["currency"], "USD");
    let month = api.ok("GET", &format!("{}&by=month", path("orders")), null.clone()).await;
    assert!(month["items"].as_array().unwrap().iter().all(|r| r["period"].as_str().unwrap().len() == 7), "{month}");
    assert_eq!(first("invoiced").await["total"], 71.2);
    let refunds = first("refunds").await;
    assert_eq!((&refunds["refunds"], &refunds["adjustment"], &refunds["total"]), (&json!(1), &json!(-5.0), &json!(25.6)));
    let shipping = first("shipping").await;
    assert_eq!((&shipping["method"], &shipping["shipping"]), (&json!("flatrate_flatrate"), &json!(10.0)));
    let coupon = first("coupons").await;
    assert_eq!((&coupon["coupon"], &coupon["discount"]), (&json!("TEN"), &json!(-6.8)));
    let best = first("bestsellers").await;
    assert_eq!((&best["sku"], &best["qty"], &best["refunded"], &best["total"]), (&json!("24-MB01"), &json!(2), &json!(1), &json!(68.0)));
    let customer = first("customers").await;
    assert_eq!((&customer["email"], &customer["name"], &customer["registered"], &customer["orders"]), (&json!("an@example.com"), &json!("=An Le"), &json!(0), &json!(1)));
    let left = first("abandoned-carts").await;
    assert_eq!((&left["products"], &left["qty"], &left["subtotal"]), (&json!(1), &json!(2), &json!(68.0)));
    assert_eq!(first("cart-products").await["carts"], 1);

    sqlx::raw_sql("INSERT INTO customers (id, email, firstname, lastname, password_hash) VALUES (901, 'r@example.com', 'R', 'V', 'x'); \
        INSERT INTO reviews (product_id, customer_id, nickname, title, detail, rating, status) \
            SELECT id, 901, 'R', 't', 'd', CASE sku WHEN '24-MB01' THEN 4 ELSE 5 END, 'approved' FROM products WHERE sku IN ('24-MB01', '24-MB04'); \
        INSERT INTO newsletter_subscribers (email) VALUES ('r@example.com'); INSERT INTO tax_rates (country_id, rate_ppm) VALUES ('VN', 100000)")
        .execute(pool().unwrap()).await.unwrap();
    assert_eq!(first("new-customers").await["customers"], 1);
    assert_eq!(first("subscribers").await["subscribers"], 1);
    assert_eq!(first("reviews-customers").await["rating"], 4.5);
    assert_eq!(api.ok("GET", &path("reviews-products"), null.clone()).await["items"][0]["approved"], 1);
    let taxed = api.cart().await;
    api.ok("PUT", &format!("{taxed}/order"), json!({ "paymentMethod": { "method": "checkmo" } })).await;
    let tax = first("tax").await;
    assert_eq!((&tax["orders"], &tax["goods"], &tax["tax"]), (&json!(1), &json!(68.0), &json!(6.8)));
    assert_eq!(api.ok("GET", &path("downloads"), null.clone()).await["items"], json!([]));
    assert_eq!(api.ok("GET", &path("low-stock"), null.clone()).await["items"], json!([]));
    let low = api.ok("GET", &format!("{}&qty=50", path("low-stock")), null.clone()).await;
    assert_eq!(low["items"][0]["sku"], "24-MB04");

    // --- files ---
    let (status, file) = api.send("GET", &path("customers").replace('?', "/export?"), "test-token", null.clone()).await;
    assert_eq!(status, OK);
    assert!(file.starts_with("email,name,registered,currency,orders,average,total\r\nan@example.com,'=An Le,0,USD,2,"), "not a formula: {file}");
    for (path, wanted) in [
        (path("nothing"), StatusCode::NOT_FOUND),
        (format!("{}&by=week", path("orders")), BAD),
        ("/api/v1/admin/reports/orders?from=2026-02-30&to=2026-03-01".into(), BAD),
    ] {
        assert_eq!(api.send("GET", &path, "test-token", null.clone()).await.0, wanted, "{path}");
    }
    assert_eq!(api.send("GET", &path("orders"), "", null).await.0, StatusCode::UNAUTHORIZED);
}
