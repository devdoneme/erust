//! Point of sale in several shops: stock, discounts, customers, parked sales
//! and reports.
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

struct Api(Router);

impl Api {
    async fn call(&self, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder().method(method).uri(format!("/V1/{path}")).header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}")).body(Body::from(body.to_string())).unwrap();
        let response = self.0.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, value) = self.call(method, path, ADMIN, body).await;
        assert_eq!(status, OK, "{method} {path}: {value}");
        value
    }
    async fn get(&self, path: &str) -> Value {
        self.ok("GET", path, json!({})).await
    }
    async fn bad(&self, path: &str, body: Value) {
        let (status, value) = self.call("POST", path, ADMIN, body.clone()).await;
        assert!(status.is_client_error(), "{path} {body}: {status} {value}");
    }
    /// (web, hanoi, saigon)
    async fn stock(&self, sku: &str) -> (i64, i64, i64) {
        let q = &self.get(&format!("pos/stock?q={sku}")).await[0]["qty"];
        let n = |code: &str| q[code].as_i64().unwrap();
        (n("web"), n("hanoi"), n("saigon"))
    }
    async fn till(&self, code: &str) -> (Value, Value) {
        let register = json!({ "register": { "code": code, "name": code, "store_code": "default", "country_id": "VN",
            "stock_location": code, "utc_offset_minutes": 420 } });
        let id = self.ok("POST", "pos/registers", register).await;
        let session = self.ok("POST", &format!("pos/registers/{id}/open"), json!({ "opening_amount": 1000 })).await;
        (id, session)
    }
}

#[tokio::test]
async fn shops_discounts_customers_and_reports() {
    support::database("pos_shop").await;
    std::env::set_var("ADMIN_TOKEN", ADMIN);
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let api = Api(erust::routes::api::v1().into_axum_router());
    let cash = |amount: f64| json!([{ "method": "cash", "amount": amount }]);

    // --- stock moves between places; the web shop's stock is products.qty ---
    for code in ["hanoi", "saigon"] {
        api.ok("POST", "pos/locations", json!({ "code": code, "name": code })).await;
    }
    let bag = |qty: i64| json!([{ "sku": "24-MB01", "qty": qty }]);
    let moved = |from: Value, to: Value, items: Value| json!({ "from": from, "to": to, "items": items, "reason": "Restock" });
    api.ok("POST", "pos/stock/moves", moved(json!("web"), json!("hanoi"), bag(10))).await;
    api.ok("POST", "pos/stock/moves", moved(json!(null), json!("saigon"), bag(5))).await;
    assert_eq!(api.stock("24-MB01").await, (90, 10, 5));
    let both = json!([{ "sku": "24-MB01", "qty": 1 }, { "sku": "24-MB04", "qty": 1 }]);
    api.bad("pos/stock/moves", moved(json!("hanoi"), json!("web"), both)).await;
    assert_eq!(api.stock("24-MB01").await, (90, 10, 5), "all or nothing");
    for bad in [moved(json!("hanoi"), json!("hanoi"), bag(1)), moved(json!(null), json!(null), bag(1)),
        moved(json!(null), json!("nowhere"), bag(1)), moved(json!(null), json!("hanoi"), bag(-1))] {
        api.bad("pos/stock/moves", bad).await;
    }
    api.ok("POST", "pos/stock/counts", json!({ "location": "saigon", "items": bag(3), "reason": "Count" })).await;
    assert_eq!(api.stock("24-MB01").await, (90, 10, 3));
    let log = api.get("pos/stock/moves").await;
    assert_eq!((&log[0]["from"], &log[0]["to"], &log[0]["qty"]), (&json!("saigon"), &json!(null), &json!(2)));

    // --- a shop sells its own stock only ---
    let (hanoi, session) = api.till("hanoi").await;
    let (_, saigon) = api.till("saigon").await;
    let at = |action: &str| format!("pos/sessions/{session}/{action}");
    let found = api.get(&format!("pos/products?register_id={hanoi}&q=24-MB01")).await;
    assert_eq!(found["items"][0]["qty"], 10);
    api.bad(&at("sales"), json!({ "request_id": "too-many-1", "items": bag(11), "payments": cash(400.0) })).await;
    api.bad(&at("sales"), json!({ "request_id": "none-here", "items": [{ "sku": "24-MB04", "qty": 1 }], "payments": cash(40.0) })).await;

    // --- customers by phone number, without an email address ---
    let customer = api.ok("POST", "pos/customers", json!({ "firstname": "Lan", "telephone": "0912 345 678" })).await;
    api.bad("pos/customers", json!({ "firstname": "Other", "telephone": "0912345678" })).await;
    for bad in [json!({ "firstname": "X" }), json!({ "firstname": "X", "telephone": "12" }), json!({ "firstname": "", "telephone": "0999999999" })] {
        api.bad("pos/customers", bad).await;
    }
    let lan = &api.get("pos/customers?q=345678").await[0];
    assert_eq!((&lan["id"], &lan["email"], &lan["telephone"]), (&customer, &json!(""), &json!("0912345678")));

    // --- discounts by hand, and who may give them ---
    let with = |id: &str, qty: i64, discount: Value, paid: f64| json!({ "request_id": id, "items": bag(qty), "customer_id": customer,
        "discount": discount, "note": "Gift wrap", "payments": cash(paid) });
    let ten = json!({ "kind": "percent", "value": 10 });
    erust::services::admin::save("mai", "password-123".into(), "Erust_Pos::sell").await.unwrap();
    let mai = api.call("POST", "integration/admin/token", "", json!({ "username": "mai", "password": "password-123" })).await.1;
    let mai = mai.as_str().unwrap();
    assert_eq!(api.call("POST", &at("preview"), mai, with("preview-1", 1, ten.clone(), 0.0)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(api.call("POST", &at("sales"), mai, with("refused-1", 1, ten.clone(), 34.0)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(api.call("GET", "pos/me", mai, json!({})).await.1, json!({ "username": "mai", "can": [] }));
    for (method, path) in [("GET", "pos/report?from=2026-01-01&to=2026-01-01"), ("GET", "pos/stock"), ("GET", "pos/sessions"), ("GET", "pos/locations")] {
        assert_eq!(api.call(method, path, mai, json!({})).await.0, StatusCode::FORBIDDEN, "{path}");
    }
    for bad in [json!({ "kind": "percent", "value": 101 }), json!({ "kind": "percent", "value": -1 }), json!({ "kind": "x", "value": 1 })] {
        api.bad(&at("preview"), with("preview-2", 1, bad, 0.0)).await;
    }
    let free = api.ok("POST", &at("preview"), with("preview-3", 1, json!({ "kind": "fixed", "value": 999 }), 0.0)).await;
    assert_eq!(free["grand_total"], 0.0, "never below zero");
    // The queue makes its table with the first mail.
    let mails = || async { sqlx::query_as::<_, (i64,)>("SELECT COUNT(*) FROM jobs").fetch_one(pool().unwrap()).await.map_or(0, |r| r.0) };
    let before = mails().await;
    let first = api.ok("POST", &at("sales"), with("sale-0001", 2, ten.clone(), 61.2)).await;
    assert_eq!((&first["grand_total"], &first["manual_discount_amount"], &first["customer_name"], &first["note"]),
        (&json!(61.2), &json!(-6.8), &json!("Lan"), &json!("Gift wrap")));
    assert_eq!((mails().await, api.stock("24-MB01").await), (before, (90, 8, 3)));
    // The same id for another sale is refused, and says which one went through.
    let (status, error) = api.call("POST", &at("sales"), ADMIN, with("sale-0001", 1, ten, 40.0)).await;
    assert_eq!(status, BAD);
    assert!(error["message"].as_str().unwrap().contains(&first["order_id"].to_string()), "{error}");

    // --- given back in the other shop, where the goods then are ---
    let item = &first["items"][0]["item_id"];
    let back = json!({ "request_id": "back-0001", "order_id": first["order_id"], "method": "cash",
        "items": [{ "order_item_id": item, "qty": 1 }] });
    let returned = api.ok("POST", &format!("pos/sessions/{saigon}/refunds"), back).await;
    assert_eq!(returned["refunds"][0]["amount"], 30.6);
    assert_eq!(api.stock("24-MB01").await, (90, 8, 4));
    // Refunded in the office: back to where it was sold.
    let rest = json!({ "arguments": { "extension_attributes": { "return_to_stock_items": [item] } } });
    api.ok("POST", &format!("order/{}/refund", first["order_id"]), rest).await;
    assert_eq!(api.stock("24-MB01").await, (90, 9, 4));

    // --- parked sales are taken once ---
    let parked = format!("pos/registers/{hanoi}/parked");
    let id = api.ok("POST", &parked, json!({ "label": "Lan", "content": { "cart": [1] } })).await;
    assert_eq!(api.get(&parked).await[0]["label"], "Lan");
    let take = format!("pos/parked/{id}/take");
    assert_eq!(api.ok("POST", &take, json!({})).await, json!({ "cart": [1] }));
    api.bad(&take, json!({})).await;
    // A parked sale nobody wants is thrown away, once.
    let spare = api.ok("POST", &parked, json!({ "label": "Bo", "content": { "cart": [2] } })).await;
    let discard = format!("pos/parked/{spare}/discard");
    assert_eq!(api.ok("POST", &discard, json!({})).await, json!(true));
    assert_eq!(api.get(&parked).await, json!([]));
    api.bad(&discard, json!({})).await;

    // --- history and reports, by the shops' own days ---
    let transfer = json!([{ "method": "transfer", "amount": 34 }]);
    let second = api.ok("POST", &at("sales"), json!({ "request_id": "sale-0002", "items": bag(1), "payments": transfer,
        "customer_email": "c@example.com" })).await;
    assert!(mails().await > before, "a real address does get mail");
    assert_eq!(api.get("pos/sales?q=0912345678").await.as_array().unwrap().len(), 1);
    assert_eq!(api.get(&format!("pos/sales?register_id={hanoi}&q=")).await[0]["order_id"], second["order_id"]);
    // 20:00 UTC on the 1st is 03:00 on the 2nd in Vietnam.
    sqlx::query("UPDATE sales_orders SET created_at = unixepoch('2026-03-01') + 20 * 3600 WHERE entity_id = $1")
        .bind(second["order_id"].as_i64()).execute(pool().unwrap()).await.unwrap();
    assert_eq!(api.get("pos/report?from=2026-03-01&to=2026-03-01").await["by_day"], json!([]));
    let day = api.get("pos/report?from=2026-03-02&to=2026-03-02").await;
    assert_eq!((&day["by_day"][0]["name"], &day["by_method"][0]["name"], &day["by_method"][0]["paid"]),
        (&json!("2026-03-02"), &json!("transfer"), &json!(34.0)));
    let all = api.get("pos/report?from=2026-01-01&to=2100-01-01").await;
    let shop = |name: &str| all["by_register"].as_array().unwrap().iter().find(|r| r["name"] == name).unwrap().clone();
    assert_eq!((&shop("hanoi")["sales_total"], &shop("hanoi")["sales_count"], &shop("saigon")["net_total"]), (&json!(95.2), &json!(2), &json!(-30.6)));
    assert_eq!(all["top_products"], json!([{ "sku": "24-MB01", "name": "Joust Duffle Bag", "qty": 3 }]));
    assert_eq!(api.call("GET", "pos/report?from=x&to=y", ADMIN, json!({})).await.0, BAD);
    assert_eq!(api.get("pos/sessions").await.as_array().unwrap().len(), 2);

    let (orphans,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM pg_constraint WHERE NOT convalidated").fetch_one(pool().unwrap()).await.unwrap();
    assert_eq!(orphans, 0);
}
