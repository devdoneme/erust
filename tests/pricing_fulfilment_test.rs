use erust::services::fulfilment::slice;
use erust::services::price_rules::catalog_price;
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
    async fn raw(&self, method: &str, path: &str, token: &str, body: String) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body))
            .unwrap();
        let response = self.0.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.raw(method, path, "test-token", body.to_string()).await
    }

    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, value) = self.call(method, path, body).await;
        assert_eq!(status, OK, "{method} {path}: {value}");
        value
    }

    async fn product(&self, sku: &str, price: f64, qty: i64, attributes: Value) {
        self.ok("POST", "/V1/products", json!({ "product": { "sku": sku, "name": sku, "price": price,
            "extension_attributes": { "stock_item": { "qty": qty } }, "custom_attributes": attributes } })).await;
    }

    async fn final_price(&self, sku: &str) -> Value {
        self.ok("GET", &format!("/V1/products/{sku}"), json!({})).await["price_info"]["final_price"].clone()
    }

    async fn stock(&self, sku: &str) -> Value {
        self.ok("GET", &format!("/V1/products/{sku}"), json!({})).await["extension_attributes"]["stock_item"]["qty"].clone()
    }

    async fn cart(&self, items: &[(&str, i64)]) -> String {
        let id = self.ok("POST", "/V1/guest-carts", json!({})).await;
        let base = format!("/V1/guest-carts/{}", id.as_str().unwrap());
        for (sku, qty) in items {
            self.ok("POST", &format!("{base}/items"), json!({ "cartItem": { "sku": sku, "qty": qty } })).await;
        }
        self.ok("POST", &format!("{base}/shipping-information"), json!({ "addressInformation": {
            "shipping_address": { "email": "a@example.com", "firstname": "A", "lastname": "B", "street": ["1"],
                "city": "Hanoi", "postcode": "1", "country_id": "VN", "telephone": "1" },
            "shipping_carrier_code": "flatrate", "shipping_method_code": "flatrate" } })).await;
        base
    }

    async fn discount(&self, base: &str) -> Value {
        self.ok("GET", &format!("{base}/totals"), json!({})).await["discount_amount"].clone()
    }

    async fn place(&self, base: &str) -> (StatusCode, Value) {
        self.call("PUT", &format!("{base}/order"), json!({ "paymentMethod": { "method": "checkmo" } })).await
    }

    async fn order(&self, id: &Value) -> Value {
        self.ok("GET", &format!("/V1/orders/{id}"), json!({})).await
    }
}

fn cents(v: &Value) -> i64 {
    (v.as_f64().unwrap() * 100.0).round() as i64
}

#[test]
fn arithmetic() {
    assert_eq!(catalog_price(999, "by_percent", 3333), 666);
    assert_eq!(catalog_price(999, "to_percent", 5000), 500);
    assert_eq!(catalog_price(999, "by_fixed", 2000), 0);
    assert_eq!(catalog_price(999, "to_fixed", 2000), 999, "never raises a price");
    // Thirds of 10.00 add up exactly, whatever the split.
    let parts: Vec<i64> = (0..3).map(|n| slice(1000, n, n + 1, 3, 1)).collect();
    assert_eq!(parts.iter().sum::<i64>(), 1000);
    assert_eq!(slice(1000, 0, 0, 0, 1), 0);
}

// One test function: the database pool and env vars are process-wide.
#[tokio::test]
async fn price_rules_and_partial_fulfilment() {
    let db = std::env::temp_dir().join(format!("erust-pricing-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&db);
    std::env::set_var("DB_CONNECTION", "sqlite");
    std::env::set_var("DB_DATABASE", &db);
    std::env::set_var("ADMIN_TOKEN", "test-token");
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let api = Api(erust::routes::api::v1().into_axum_router());
    let run = |sql: &'static str| async move { sqlx::query(sql).execute(pool().unwrap()).await.unwrap() };

    // --- special price ---
    api.product("P-1", 100.0, 50, json!([{ "attribute_code": "special_price", "value": "80" }])).await;
    assert_eq!(api.final_price("P-1").await, 80.0);
    api.product("P-1", 100.0, 50, json!([{ "attribute_code": "special_to_date", "value": "2020-01-01" }])).await;
    assert_eq!(api.final_price("P-1").await, 100.0, "expired");
    let (status, _) = api.call("POST", "/V1/products", json!({ "product": { "sku": "P-1", "name": "P", "price": 100,
        "custom_attributes": [{ "attribute_code": "special_to_date", "value": "2026-02-31" }] } })).await;
    assert_eq!(status, BAD, "not a real date");

    // --- catalog rules: a rule on a parent category covers its children ---
    api.product("P-2", 50.0, 50, json!([])).await;
    let shoes = api.ok("POST", "/V1/categories", json!({ "category": { "name": "Shoes", "parent_id": 3 } })).await;
    let link = format!("/V1/categories/{}/products", shoes["id"]);
    api.ok("POST", &link, json!({ "productLink": { "sku": "P-1", "position": 1 } })).await;
    assert_eq!(api.ok("GET", &link, json!({})).await[0]["sku"], "P-1");
    let rule = |extra: Value| {
        let mut rule = json!({ "name": "R", "simple_action": "by_percent", "discount_amount": 10 });
        rule.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        json!({ "rule": rule })
    };
    let first = api.ok("POST", "/V1/catalogRules", rule(json!({ "category_ids": [3], "sort_order": 1 }))).await;
    assert_eq!(api.final_price("P-1").await, 90.0);
    assert_eq!(api.final_price("P-2").await, 50.0);
    // Rules stack in order until one stops the rest.
    let second = api.ok("POST", "/V1/catalogRules",
        rule(json!({ "simple_action": "by_fixed", "discount_amount": 5, "sort_order": 2 }))).await;
    assert_eq!(api.final_price("P-1").await, 85.0);
    assert_eq!(api.final_price("P-2").await, 45.0);
    let first_path = format!("/V1/catalogRules/{}", first["rule_id"]);
    api.ok("PUT", &first_path,
        rule(json!({ "category_ids": [3], "sort_order": 1, "stop_rules_processing": true }))).await;
    assert_eq!(api.final_price("P-1").await, 90.0);
    // A changed price and a removed category link are picked up at once.
    api.product("P-1", 200.0, 50, json!([])).await;
    assert_eq!(api.final_price("P-1").await, 180.0);
    api.ok("DELETE", &format!("{link}/P-1"), json!({})).await;
    assert_eq!(api.final_price("P-1").await, 195.0);
    // The cart charges the final price, also inside a bundle.
    let cart = api.cart(&[("P-1", 1)]).await;
    assert_eq!(api.ok("GET", &format!("{cart}/totals"), json!({})).await["subtotal"], 195.0);
    api.ok("POST", "/V1/products", json!({ "product": { "sku": "KIT", "name": "Kit", "price": 0, "type_id": "bundle" } })).await;
    api.ok("POST", "/V1/bundle-products/KIT/components", json!({ "childSku": "P-2", "qty": 2 })).await;
    let kit = api.cart(&[("KIT", 1)]).await;
    assert_eq!(api.ok("GET", &format!("{kit}/totals"), json!({})).await["subtotal"], 90.0);
    // Future rules do nothing yet; bad input and strangers are refused.
    api.ok("POST", "/V1/catalogRules", rule(json!({ "from_date": "2999-01-01", "discount_amount": 90 }))).await;
    assert_eq!(api.final_price("P-2").await, 45.0);
    assert_eq!(api.call("POST", "/V1/catalogRules", rule(json!({ "discount_amount": 101 }))).await.0, BAD);
    assert_eq!(api.call("POST", "/V1/catalogRules", rule(json!({ "coupon_code": "X" }))).await.0, BAD);
    assert!(api.call("POST", "/V1/catalogRules", rule(json!({ "sku": ["P-1"] }))).await.0.is_client_error());
    assert_eq!(api.raw("POST", "/V1/catalogRules", "no", rule(json!({})).to_string()).await.0, StatusCode::UNAUTHORIZED);
    api.ok("DELETE", &first_path, json!({})).await;
    api.ok("DELETE", &format!("/V1/catalogRules/{}", second["rule_id"]), json!({})).await;
    assert_eq!(api.final_price("P-2").await, 50.0);
    api.product("P-1", 100.0, 50, json!([])).await;

    // --- cart rules ---
    let cart = api.cart(&[("P-1", 1), ("P-2", 3)]).await; // 100 + 150
    let auto = api.ok("POST", "/V1/salesRules", rule(json!({ "skus": ["P-2"], "discount_qty": 2 }))).await;
    assert_eq!(api.discount(&cart).await, -10.0, "10% of two of the three P-2");
    let path = format!("/V1/salesRules/{}", auto["rule_id"]);
    api.ok("PUT", &path, rule(json!({ "simple_action": "buy_x_get_y", "discount_step": 2, "discount_amount": 1 }))).await;
    assert_eq!(api.discount(&cart).await, -50.0, "buy 2 get 1");
    api.ok("PUT", &path, rule(json!({ "simple_action": "cart_fixed", "discount_amount": 120 }))).await;
    assert_eq!(api.discount(&cart).await, -120.0, "spread over both lines");
    api.ok("PUT", &path, rule(json!({ "simple_action": "by_fixed", "discount_amount": 70 }))).await;
    assert_eq!(api.discount(&cart).await, -220.0, "a line never goes below zero: 70 + 150");
    api.ok("PUT", &path, rule(json!({ "min_subtotal": 250.01 }))).await;
    assert_eq!(api.discount(&cart).await, 0.0);
    api.ok("DELETE", &path, json!({})).await;

    // A single-use coupon: only one of two concurrent orders gets it.
    let once = api.ok("POST", "/V1/salesRules", rule(json!({ "coupon_code": "ONCE", "uses_per_coupon": 1 }))).await;
    let once = format!("/V1/salesRules/{}", once["rule_id"]);
    assert_eq!(api.call("POST", "/V1/salesRules", rule(json!({ "coupon_code": "once" }))).await.0, BAD);
    let (a, b) = (api.cart(&[("P-1", 1)]).await, api.cart(&[("P-1", 1)]).await);
    for base in [&a, &b] {
        api.ok("PUT", &format!("{base}/coupons/ONCE"), json!({})).await;
    }
    let (x, y) = tokio::join!(api.place(&a), api.place(&b));
    let (won, lost) = if x.0 == OK { (x, y) } else { (y, x) };
    assert_eq!((won.0, lost.0), (OK, BAD), "{} {}", won.1, lost.1);
    assert_eq!(api.order(&won.1).await["discount_amount"], -10.0);
    assert_eq!(api.call("PUT", &format!("{cart}/coupons/ONCE"), json!({})).await.0, StatusCode::NOT_FOUND);
    // The refused code was not left on the cart, and canceling frees the use.
    assert_eq!(api.place(&cart).await.0, OK);
    api.ok("POST", &format!("/V1/orders/{}/cancel", won.1), json!({})).await;
    assert_eq!(api.ok("GET", &once, json!({})).await["times_used"], 0);
    api.ok("DELETE", &once, json!({})).await;

    // --- partial fulfilment: 3 x 33.33 + a kit pair, 10% off, 7% tax ---
    run("INSERT INTO tax_rates (country_id, rate_bp) VALUES ('VN', 700)").await;
    api.ok("POST", "/V1/salesRules", rule(json!({ "coupon_code": "TEN" }))).await;
    api.product("P-3", 33.33, 10, json!([])).await;
    let cart = api.cart(&[("P-3", 3), ("KIT", 2)]).await;
    api.ok("PUT", &format!("{cart}/coupons/TEN"), json!({})).await;
    let p2 = api.stock("P-2").await.as_i64().unwrap();
    let (status, id) = api.place(&cart).await;
    assert_eq!(status, OK, "{id}");
    assert_eq!(api.stock("P-2").await, p2 - 4);
    let order = api.order(&id).await;
    let (tee, kit) = (order["items"][0]["item_id"].clone(), order["items"][1]["item_id"].clone());
    let post = |what: &str| format!("/V1/order/{id}/{what}");
    let some = |item: &Value, qty: i64| json!({ "items": [{ "order_item_id": item, "qty": qty }] });

    // Broken or impossible requests must not act on the whole order.
    assert_eq!(api.raw("POST", &post("invoice"), "test-token", "{\"items\": [".into()).await.0, BAD);
    assert_eq!(api.call("POST", &post("invoice"), some(&tee, 4)).await.0, BAD);
    assert_eq!(api.call("POST", &post("invoice"), some(&json!(1), 1)).await.0, BAD, "another order's item");
    assert_eq!(api.call("POST", &post("refund"), json!({})).await.0, BAD, "nothing invoiced");
    assert_eq!(api.order(&id).await["status"], "pending");

    // Three invoices add up to the order exactly.
    let mut invoiced = [0; 4];
    for body in [some(&tee, 1), some(&tee, 1), json!({})] {
        let number = api.ok("POST", &post("invoice"), body).await;
        let doc = api.ok("GET", &format!("/V1/invoices/{number}"), json!({})).await;
        for (sum, key) in invoiced.iter_mut().zip(["grand_total", "discount_amount", "tax_amount", "shipping_amount"]) {
            *sum += cents(&doc[key]);
        }
    }
    for (sum, key) in invoiced.iter().zip(["grand_total", "discount_amount", "tax_amount", "shipping_amount"]) {
        assert_eq!(*sum, cents(&order[key]), "{key}");
    }
    assert_eq!(api.order(&id).await["status"], "processing");
    assert_eq!(api.call("POST", &post("invoice"), json!({})).await.0, BAD);
    assert_eq!(api.call("POST", &format!("/V1/orders/{id}/cancel"), json!({})).await.0, BAD);

    // Ship one tee; refund two: one was unshipped and returns to stock.
    let mut body = some(&tee, 1);
    body["tracks"] = json!([{ "track_number": "T1", "title": "Post", "carrier_code": "custom" }]);
    let shipment = api.ok("POST", &post("ship"), body).await;
    let shipment = api.ok("GET", &format!("/V1/shipment/{shipment}"), json!({})).await;
    assert_eq!((&shipment["tracks"][0]["track_number"], &shipment["items"][0]["qty"]), (&json!("T1"), &json!(1)));
    api.ok("POST", &post("ship"), some(&tee, 1)).await;
    assert_eq!(api.stock("P-3").await, 7);
    let mut body = some(&tee, 2);
    body["arguments"] = json!({ "shipping_amount": 5 });
    let mut refunded = 0;
    let memo = api.ok("POST", &post("refund"), body.clone()).await;
    refunded += cents(&api.ok("GET", &format!("/V1/creditmemo/{memo}"), json!({})).await["grand_total"]);
    assert_eq!(api.stock("P-3").await, 8);
    assert_eq!(api.call("POST", &post("ship"), some(&tee, 1)).await.0, BAD, "nothing left to ship");
    // One kit goes back: its two components return.
    let mut body = some(&kit, 1);
    body["arguments"] = json!({ "shipping_amount": 99 });
    assert_eq!(api.call("POST", &post("refund"), body.clone()).await.0, BAD, "more shipping than paid");
    body["arguments"] = json!({ "adjustment_negative": 1 });
    assert_eq!(api.call("POST", &post("refund"), body.clone()).await.0, BAD);
    body["arguments"] = json!({ "shipping_amount": 0 });
    let memo = api.ok("POST", &post("refund"), body).await;
    refunded += cents(&api.ok("GET", &format!("/V1/creditmemo/{memo}"), json!({})).await["grand_total"]);
    assert_eq!(api.stock("P-2").await, p2 - 2);
    api.ok("POST", &post("ship"), json!({})).await;
    assert_eq!(api.order(&id).await["status"], "complete");
    // The rest: the shipped kit stays out unless returned to stock.
    let memo = api.ok("POST", &post("refund"),
        json!({ "arguments": { "extension_attributes": { "return_to_stock_items": [kit] } } })).await;
    refunded += cents(&api.ok("GET", &format!("/V1/creditmemo/{memo}"), json!({})).await["grand_total"]);
    assert_eq!(api.stock("P-2").await, p2);
    assert_eq!(api.stock("P-3").await, 8);
    assert_eq!(refunded, cents(&order["grand_total"]));
    assert_eq!(api.order(&id).await["status"], "closed");

    let _ = std::fs::remove_file(&db);
}
