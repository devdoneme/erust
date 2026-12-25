//! Comparison, product alerts, CSV export and import.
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

async fn text(app: &Router, method: &str, path: &str, token: &str, body: String) -> (StatusCode, String) {
    let request = Request::builder().method(method).uri(path).header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}")).body(Body::from(body)).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

async fn call(app: &Router, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
    let (status, body) = text(app, method, path, token, body.to_string()).await;
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

#[test]
fn csv_round_trip() {
    use erust::services::csv::{line, parse};
    let fields = ["a,b", "say \"hi\"", "two\nlines", "", " x "];
    let parsed = parse(&format!("{}\r\n{}", line(&fields), line(&["1"]))).unwrap();
    assert_eq!(parsed[0], (1, fields.map(String::from).to_vec()));
    assert_eq!(parsed[1], (4, vec!["1".to_string()]), "blank lines are skipped but counted");
    assert_eq!(parse("a,b").unwrap()[0].1, ["a", "b"]);
    assert_eq!(parse("a,").unwrap()[0].1, ["a", ""]);
    for bad in ["\"open", "\"a\"b", "a\"b"] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn compare_alerts_and_import() {
    support::database("compare_import").await;
    std::env::set_var("ADMIN_TOKEN", ADMIN);
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let app = erust::routes::api::v1().into_axum_router();
    call(&app, "POST", "/V1/customers", "", json!({ "password": "password-123",
        "customer": { "email": "c@example.com", "firstname": "C", "lastname": "D" } })).await;
    let token = call(&app, "POST", "/V1/integration/customer/token", "",
        json!({ "username": "c@example.com", "password": "password-123" })).await.1;
    let token = token.as_str().unwrap();

    // --- compare ---
    let guest = call(&app, "POST", "/V1/compareLists", "", json!({})).await.1;
    let guest = format!("/V1/compareLists/{}", guest.as_str().unwrap());
    assert_eq!(call(&app, "PUT", &format!("{guest}/24-MB01"), "", json!({})).await.0, OK);
    assert_eq!(call(&app, "PUT", &format!("{guest}/nope"), "", json!({})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, "GET", &guest, "", json!({})).await.1["item_count"], 1);
    assert_eq!(call(&app, "PUT", "/V1/compareLists/mine/24-MB04", token, json!({})).await.0, OK);
    assert_eq!(call(&app, "GET", "/V1/compareLists/mine", "", json!({})).await.0, StatusCode::UNAUTHORIZED);
    let (own,): (String,) = sqlx::query_as("SELECT id FROM compare_lists WHERE customer_id IS NOT NULL")
        .fetch_one(pool().unwrap()).await.unwrap();
    assert_eq!(call(&app, "GET", &format!("/V1/compareLists/{own}"), "", json!({})).await.0, StatusCode::NOT_FOUND);

    // --- alerts ---
    let alert = "/V1/products/24-MB01/alerts";
    assert_eq!(call(&app, "PUT", &format!("{alert}/stock"), token, json!({})).await.0, BAD, "in stock");
    assert_eq!(call(&app, "PUT", &format!("{alert}/price"), token, json!({})).await.0, OK);
    let waiting = || async {
        sqlx::query_as::<_, (i64,)>("SELECT COUNT(*) FROM product_alerts").fetch_one(pool().unwrap()).await.unwrap().0
    };
    erust::services::cron::alerts().await.unwrap();
    assert_eq!(waiting().await, 1, "the price did not drop");

    // --- export and import ---
    let export = || text(&app, "GET", "/V1/export/products", ADMIN, String::new());
    let before = export().await.1;
    assert!(before.contains("24-MB01,simple,Joust Duffle Bag,34.00,100,1,,\r\n"), "{before}");
    let import = |csv: &str| text(&app, "POST", "/V1/import/products", ADMIN, csv.to_string());
    let (status, message) = import("sku,name,price\nN-1,New,5\nN-2,No price,\n24-MB01,,abc\n").await;
    assert_eq!(status, BAD);
    assert!(message.contains("Line 3") && message.contains("Line 4"), "{message}");
    assert_eq!(export().await.1, before, "all or nothing");
    assert_eq!(import("sku,colour\nN-1,red\n").await.0, BAD);
    assert_eq!(text(&app, "POST", "/V1/import/products", "", "sku\n".into()).await.0, StatusCode::UNAUTHORIZED);
    let (status, done) = import("sku,name,price,qty\nN-1,\"Hat, red\",5.5,3\n24-MB01,,20,\n").await;
    assert_eq!((status, done.as_str()), (OK, r#"{"created":1,"updated":1}"#));
    let after = export().await.1;
    assert!(after.contains("24-MB01,simple,Joust Duffle Bag,20.00,100,1") && after.contains("\"Hat, red\",5.50,3,1"), "{after}");
    assert_eq!(import(&after).await.0, OK, "an export can be imported");
    assert_eq!(export().await.1, after);

    erust::services::cron::alerts().await.unwrap();
    assert_eq!(waiting().await, 0, "mailed once and removed");

    // --- recommendations are off by default ---
    let friend = json!({ "recipients": ["f@example.com"] });
    assert_eq!(call(&app, "POST", "/V1/products/24-MB01/send-friend", token, friend.clone()).await.0, StatusCode::NOT_FOUND);
    call(&app, "PUT", "/V1/config", ADMIN, json!({ "scope": "default", "path": "sendfriend/email/enabled", "value": "1" })).await;
    assert_eq!(call(&app, "POST", "/V1/products/24-MB01/send-friend", token, friend.clone()).await.0, OK);
    assert_eq!(call(&app, "POST", "/V1/products/24-MB01/send-friend", "", friend).await.0, StatusCode::UNAUTHORIZED);
}
