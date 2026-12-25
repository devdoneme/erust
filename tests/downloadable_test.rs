//! Downloadable and virtual products, refund adjustments and document mails.
mod support;

use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{Request, StatusCode};
use larust_support::axum::Router;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

const ADMIN: &str = "test-token";
const OK: StatusCode = StatusCode::OK;
const BAD: StatusCode = StatusCode::BAD_REQUEST;
const MISSING: StatusCode = StatusCode::NOT_FOUND;

struct Api(Router);

impl Api {
    async fn send(&self, method: &str, path: &str, token: &str, body: String) -> (StatusCode, String) {
        let request = Request::builder().method(method).uri(path).header("content-type", "application/json")
            .header("range", "bytes=0-1")
            .header("authorization", format!("Bearer {token}")).body(Body::from(body)).unwrap();
        let response = self.0.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }
    async fn call(&self, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        let (status, body) = self.send(method, &format!("/rest{path}"), token, body.to_string()).await;
        (status, serde_json::from_str(&body).unwrap_or(Value::Null))
    }
    async fn ok(&self, method: &str, path: &str, token: &str, body: Value) -> Value {
        let (status, value) = self.call(method, path, token, body).await;
        assert_eq!(status, OK, "{method} {path}: {value}");
        value
    }
    async fn address(&self, cart: &str, method: Value) -> (StatusCode, Value) {
        let mut info = json!({ "shipping_address": { "email": "a@example.com", "firstname": "A", "lastname": "B",
            "street": ["1 Main"], "city": "Hanoi", "postcode": "100000", "country_id": "VN", "telephone": "09" } });
        info["shipping_carrier_code"] = method.clone();
        info["shipping_method_code"] = method;
        self.call("POST", &format!("{cart}/shipping-information"), "", json!({ "addressInformation": info })).await
    }
    async fn cart(&self, items: &[(&str, i64)]) -> String {
        let id = self.ok("POST", "/V1/guest-carts", "", json!({})).await;
        let cart = format!("/V1/guest-carts/{}", id.as_str().unwrap());
        for (sku, qty) in items {
            self.ok("POST", &format!("{cart}/items"), "", json!({ "cartItem": { "sku": sku, "qty": qty } })).await;
        }
        cart
    }
    async fn order(&self, cart: &str) -> (StatusCode, Value) {
        self.call("PUT", &format!("{cart}/order"), "", json!({ "paymentMethod": { "method": "checkmo" } })).await
    }
}

async fn mails() -> Vec<String> {
    sqlx::query_as::<_, (String,)>("SELECT payload FROM jobs ORDER BY id").fetch_all(pool().unwrap()).await.unwrap()
        .into_iter().map(|(p,)| p).collect()
}

#[tokio::test]
async fn downloads_adjustments_and_mail() {
    let tmp = std::env::temp_dir().join(format!("erust-downloads-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    support::database("downloadable").await;
    std::env::set_var("DOWNLOADABLE_DIR", tmp.join("files"));
    std::env::set_var("ADMIN_TOKEN", ADMIN);
    std::env::set_var("API_PREFIX", "/rest");
    std::env::set_var("APP_URL", "http://shop.test");
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let app = erust::application().unwrap();
    let api = Api(erust::http(&app).await.unwrap());
    let empty = || json!({});

    for (sku, kind) in [("BOOK", "downloadable"), ("CARE", "virtual")] {
        api.ok("POST", "/V1/products", ADMIN, json!({ "product": { "sku": sku, "name": sku, "price": 10, "type_id": kind,
            "extension_attributes": { "stock_item": { "qty": 20 } } } })).await;
    }
    // --- files ---
    let file = |name: &str| format!("/rest/V1/downloadable-files/{name}");
    assert_eq!(api.send("PUT", &file("book.pdf"), "", "x".into()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(api.send("PUT", &file("book.pdf"), ADMIN, "CONTENT".into()).await.0, OK);
    assert_eq!(api.send("PUT", &file("book.pdf"), ADMIN, "other".into()).await.0, BAD, "never replaced");
    for bad in ["..%2Fx", ".env", "a%2Fb"] {
        assert_eq!(api.send("PUT", &file(bad), ADMIN, "x".into()).await.0, BAD, "{bad}");
    }
    // Without a file there is nothing to sell yet.
    let cart = api.cart(&[("BOOK", 1)]).await;
    assert_eq!(api.address(&cart, json!("")).await.0, OK);
    assert_eq!(api.order(&cart).await.0, BAD);
    let links = "/V1/products/BOOK/downloadable-links";
    let link = |extra: Value| { let mut l = json!({ "title": "PDF", "number_of_downloads": 1 });
        l.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone()); json!({ "link": l }) };
    for bad in [link(empty()), link(json!({ "link_file": "no.pdf" })), link(json!({ "link_file": "../db.sqlite" })),
        link(json!({ "link_url": "javascript:x" }))] {
        assert_eq!(api.call("POST", links, ADMIN, bad.clone()).await.0, BAD, "{bad}");
    }
    api.ok("POST", links, ADMIN, link(json!({ "link_file": "book.pdf" }))).await;
    assert!(!api.ok("GET", links, "", empty()).await.to_string().contains("book.pdf"), "the file is not disclosed");

    // --- a cart with nothing to ship ---
    let cart = api.cart(&[("BOOK", 2), ("CARE", 1)]).await;
    assert_eq!(api.ok("POST", &format!("{cart}/estimate-shipping-methods"), "", json!({ "address": { "country_id": "VN" } })).await, json!([]));
    assert_eq!(api.address(&cart, json!("")).await.0, OK);
    assert_eq!(api.ok("GET", &format!("{cart}/totals"), "", empty()).await["grand_total"], 30.0);
    let id = api.order(&cart).await.1;
    let order = api.ok("GET", &format!("/V1/orders/{id}"), ADMIN, empty()).await;
    assert_eq!((&order["shipping_method"], &order["shipping_amount"]), (&json!(""), &json!(0.0)));
    let (hash,): (String,) = sqlx::query_as("SELECT hash FROM downloadable_purchases").fetch_one(pool().unwrap()).await.unwrap();
    let download = format!("/download/{hash}");
    assert_eq!(api.send("GET", &download, "", String::new()).await.0, MISSING, "not paid");
    assert_eq!(api.call("POST", &format!("/V1/order/{id}/ship"), ADMIN, empty()).await.0, BAD);

    // --- paid: mailed, and complete without a shipment ---
    let sent = mails().await.len();
    let invoice = api.ok("POST", &format!("/V1/order/{id}/invoice"), ADMIN, json!({ "notify": true })).await;
    let all = mails().await;
    assert_eq!(all.len(), sent + 1);
    assert!(all[sent].contains(&format!("http://shop.test{download}")), "{}", all[sent]);
    assert_eq!(api.ok("GET", &format!("/V1/orders/{id}/statuses"), ADMIN, empty()).await, "complete");
    assert_eq!(api.send("HEAD", &download, "", String::new()).await.0, OK, "does not count");
    for _ in 0..2 {
        assert_eq!(api.send("GET", &download, "", String::new()).await, (OK, "CONTENT".into()), "one each for two units");
    }
    assert_eq!(api.send("GET", &download, "", String::new()).await.0, MISSING, "used up");
    let off = json!({ "scope": "default", "path": "sales_email/invoice/enabled", "value": "0" });
    api.ok("PUT", "/V1/config", ADMIN, off).await;
    assert_eq!(api.ok("POST", &format!("/V1/invoices/{invoice}/emails"), ADMIN, empty()).await, false);

    // --- adding goods makes shipping necessary again ---
    let cart = api.cart(&[("CARE", 1)]).await;
    api.address(&cart, json!("")).await;
    api.ok("POST", &format!("{cart}/items"), "", json!({ "cartItem": { "sku": "24-MB01", "qty": 1 } })).await;
    assert_eq!(api.order(&cart).await.0, BAD);
    assert_eq!(api.address(&cart, json!("flatrate")).await.0, OK);
    let totals = api.ok("GET", &format!("{cart}/totals"), "", empty()).await;
    assert_eq!((&totals["shipping_amount"], &totals["grand_total"]), (&json!(5.0), &json!(49.0)), "one physical item");
    let id = api.order(&cart).await.1;
    api.ok("POST", &format!("/V1/order/{id}/invoice"), ADMIN, empty()).await;
    let ship = json!({ "notify": true, "tracks": [{ "track_number": "<T1>", "title": "Post", "carrier_code": "custom" }] });
    api.ok("POST", &format!("/V1/order/{id}/ship"), ADMIN, ship).await;
    assert!(mails().await.last().unwrap().contains("&lt;T1&gt;"));

    // --- adjustments: 49.00 paid ---
    let order = api.ok("GET", &format!("/V1/orders/{id}"), ADMIN, empty()).await;
    let item = |n: usize, qty: i64| json!({ "order_item_id": order["items"][n]["item_id"], "qty": qty });
    let refund = |items: Value, arguments: Value| {
        api.call("POST", Box::leak(format!("/V1/order/{id}/refund").into_boxed_str()), ADMIN, json!({ "items": items, "arguments": arguments }))
    };
    assert_eq!(refund(json!([item(0, 0)]), json!({ "shipping_amount": 0 })).await.0, BAD, "nothing");
    assert_eq!(refund(json!([item(0, 0)]), json!({ "shipping_amount": 0, "adjustment_positive": 49.01 })).await.0, BAD);
    // Goodwill only: no goods, 4.00.
    let memo = refund(json!([item(0, 0)]), json!({ "shipping_amount": 0, "adjustment_positive": 4 })).await.1;
    let memo = api.ok("GET", &format!("/V1/creditmemo/{memo}"), ADMIN, empty()).await;
    assert_eq!((&memo["grand_total"], &memo["adjustment_positive"], &memo["items"]), (&json!(4.0), &json!(4.0), &json!([])));
    // 45.00 is left, so everything again is too much unless the 4.00 are kept.
    assert_eq!(refund(json!([]), empty()).await.0, BAD);
    let memo = refund(json!([]), json!({ "adjustment_negative": 4 })).await.1;
    assert_eq!(api.ok("GET", &format!("/V1/creditmemo/{memo}"), ADMIN, empty()).await["grand_total"], 45.0);
    assert_eq!(api.ok("GET", &format!("/V1/orders/{id}/statuses"), ADMIN, empty()).await, "closed");
    let _ = std::fs::remove_dir_all(&tmp);
}
