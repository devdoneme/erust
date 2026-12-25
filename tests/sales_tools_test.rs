//! Agreements, gift messages, holds, comments, order search and reports.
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

async fn call(app: &Router, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder().method(method).uri(path).header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}")).body(Body::from(body.to_string())).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn cart(app: &Router) -> String {
    let id = call(app, "POST", "/V1/guest-carts", "", json!({})).await.1;
    let base = format!("/V1/guest-carts/{}", id.as_str().unwrap());
    call(app, "POST", &format!("{base}/items"), "", json!({ "cartItem": { "sku": "24-MB01", "qty": 2 } })).await;
    let (status, body) = call(app, "POST", &format!("{base}/shipping-information"), "", json!({ "addressInformation": {
        "shipping_address": { "email": "a@example.com", "firstname": "A", "lastname": "B", "street": ["1 Main"],
            "city": "Hanoi", "postcode": "100000", "country_id": "VN", "telephone": "0900000000" },
        "shipping_carrier_code": "flatrate", "shipping_method_code": "flatrate" }})).await;
    assert_eq!(status, OK, "{body}");
    base
}

#[tokio::test]
async fn agreements_gifts_holds_and_reports() {
    support::database("sales_tools").await;
    std::env::set_var("ADMIN_TOKEN", ADMIN);
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let app = erust::routes::api::v1().into_axum_router();
    let pay = json!({ "paymentMethod": { "method": "checkmo" } });

    // --- agreements only bind once enabled ---
    let terms = json!({ "agreement": { "name": "Terms", "content": "Be nice", "checkbox_text": "I agree" } });
    let terms = call(&app, "POST", "/V1/agreements", ADMIN, terms).await.1;
    let first = cart(&app).await;
    let order = format!("{first}/order");
    let setting = json!({ "scope": "default", "path": "checkout/options/enable_agreements", "value": "1" });
    assert_eq!(call(&app, "GET", "/V1/carts/licence", "", json!({})).await.1, json!([]));
    assert_eq!(call(&app, "PUT", "/V1/config", ADMIN, setting).await.0, OK);
    assert_eq!(call(&app, "GET", "/V1/carts/licence", "", json!({})).await.1[0]["name"], "Terms");
    assert_eq!(call(&app, "PUT", &order, "", pay.clone()).await.0, BAD);

    // --- gift messages ---
    let gift = json!({ "giftMessage": { "sender": "A", "recipient": "B", "message": "Enjoy" } });
    assert_eq!(call(&app, "POST", &format!("{first}/gift-message"), "", gift.clone()).await.0, OK);
    assert_eq!(call(&app, "POST", &format!("{first}/gift-message/999"), "", gift.clone()).await.0, StatusCode::NOT_FOUND);

    let agreed = json!({ "paymentMethod": { "method": "checkmo", "extension_attributes": { "agreement_ids": [terms] } } });
    let (status, id) = call(&app, "PUT", &order, "", agreed.clone()).await;
    assert_eq!(status, OK, "{id}");
    assert_ne!(call(&app, "POST", &format!("{first}/gift-message"), "", gift).await.0, OK, "ordered");
    assert_eq!(call(&app, "GET", &format!("/V1/orders/{id}/gift-messages"), ADMIN, json!({})).await.1[0]["message"], "Enjoy");

    // --- hold stops everything and unhold restores the status ---
    let act = |action: &str| format!("/V1/orders/{id}/{action}");
    assert_eq!(call(&app, "POST", &act("hold"), "", json!({})).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&app, "POST", &act("hold"), ADMIN, json!({})).await.0, OK);
    assert_eq!(call(&app, "POST", &act("hold"), ADMIN, json!({})).await.0, BAD);
    assert_eq!(call(&app, "POST", &act("cancel"), ADMIN, json!({})).await.0, BAD);
    assert_eq!(call(&app, "POST", &format!("/V1/order/{id}/invoice"), ADMIN, json!({})).await.0, BAD);
    let note = json!({ "statusHistory": { "comment": "Address checked", "is_visible_on_front": 1 } });
    assert_eq!(call(&app, "POST", &act("comments"), ADMIN, note).await.0, OK);
    assert_eq!(call(&app, "POST", &act("unhold"), ADMIN, json!({})).await.0, OK);
    assert_eq!(call(&app, "POST", &act("unhold"), ADMIN, json!({})).await.0, BAD);
    assert_eq!(call(&app, "GET", &act("statuses"), ADMIN, json!({})).await.1, "pending");
    let history = call(&app, "GET", &act("comments"), ADMIN, json!({})).await.1;
    assert_eq!((&history["total_count"], &history["items"][0]["status"]), (&json!(1), &json!("holded")));

    // --- search and reports ---
    let second = cart(&app).await;
    let other = call(&app, "PUT", &format!("{second}/order"), "", agreed).await.1;
    assert_eq!(call(&app, "POST", &format!("/V1/orders/{other}/cancel"), ADMIN, json!({})).await.0, OK);
    let (today, yesterday): (String, String) = sqlx::query_as("SELECT today(), day_of(unixepoch() - 86400)")
        .fetch_one(pool().unwrap()).await.unwrap();
    let list = |query: String| { let app = app.clone(); async move {
        call(&app, "GET", &format!("/V1/orders?{query}"), ADMIN, json!({})).await
    }};
    assert_eq!(list(String::new()).await.1["total_count"], 2);
    assert_eq!(list("status=pending&customer_email=A@EXAMPLE.com".into()).await.1["items"][0]["entity_id"], id);
    assert_eq!(list(format!("from={yesterday}&to={today}")).await.1["total_count"], 2);
    assert_eq!(list(format!("to={yesterday}&from=2020-01-01")).await.1["total_count"], 0);
    assert_eq!(list("from=yesterday".into()).await.0, BAD);
    assert_eq!(list("color=red".into()).await.0, BAD);

    let report = |name: &str| format!("/V1/reports/{name}?from={yesterday}&to={today}");
    let sales = call(&app, "GET", &report("sales"), ADMIN, json!({})).await.1;
    // 2 x 34.00 + 2 x 5.00 shipping; the canceled order does not count.
    assert_eq!((&sales["items"][0]["orders_count"], &sales["items"][0]["total_income_amount"]), (&json!(1), &json!(78.0)));
    assert_eq!(call(&app, "GET", &report("bestsellers"), ADMIN, json!({})).await.1["items"][0]["qty_ordered"], 2);
    assert_eq!(call(&app, "GET", &report("nope"), ADMIN, json!({})).await.0, StatusCode::NOT_FOUND);
    let low = call(&app, "GET", "/V1/stockItems/lowStock?qty=50", ADMIN, json!({})).await.1;
    assert_eq!((low.as_array().unwrap().len(), &low[0]["sku"]), (1, &json!("24-MB04")));

    // --- idle carts with gift messages can still be cleaned up ---
    let idle = cart(&app).await;
    let gift = json!({ "giftMessage": { "sender": "A", "recipient": "B", "message": "Bye" } });
    call(&app, "POST", &format!("{idle}/gift-message"), "", gift).await;
    sqlx::query("UPDATE quotes SET updated_at = 1 WHERE is_active = 1").execute(pool().unwrap()).await.unwrap();
    erust::services::cron::clean().await.unwrap();
    let (left,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM gift_messages").fetch_one(pool().unwrap()).await.unwrap();
    assert_eq!(left, 1, "only the ordered cart's message stays");
}
