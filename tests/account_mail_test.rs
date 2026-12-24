use erust::services::emails::{OrderConfirmation, PasswordReset};
use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{Request, StatusCode};
use larust_support::axum::Router;
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

async fn call(app: &Router, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn register(app: &Router, email: &str) -> String {
    call(app, "POST", "/V1/customers", "", json!({ "password": "password-123",
        "customer": { "email": email, "firstname": "A", "lastname": "B" } })).await;
    let (_, token) = call(app, "POST", "/V1/integration/customer/token", "",
        json!({ "username": email, "password": "password-123" })).await;
    token.as_str().unwrap().to_string()
}

#[tokio::test]
async fn addresses_password_reset_and_order_mail() {
    let db = std::env::temp_dir().join(format!("erust-mail-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&db);
    std::env::set_var("DB_CONNECTION", "sqlite");
    std::env::set_var("DB_DATABASE", &db);
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let _app = erust::application().unwrap();
    larust_testing::fake();
    let app = erust::routes::api::v1().into_axum_router();

    let owner = register(&app, "o@example.com").await;
    let other = register(&app, "x@example.com").await;
    let address = json!({ "address": { "firstname": "A", "lastname": "B", "street": ["1", "2"],
        "city": "C", "postcode": "1", "country_id": "VN", "telephone": "1" } });
    let (status, id) = call(&app, "POST", "/V1/customers/me/addresses", &owner, address).await;
    assert_eq!(status, StatusCode::OK, "{id}");
    let one = format!("/V1/customers/me/addresses/{id}");
    assert_eq!(call(&app, "DELETE", &one, &other, json!({})).await.0, StatusCode::NOT_FOUND);
    let (_, list) = call(&app, "GET", "/V1/customers/me/addresses", &owner, json!({})).await;
    assert_eq!(list[0]["street"], json!(["1", "2"]));
    assert_eq!(call(&app, "DELETE", &one, &owner, json!({})).await.0, StatusCode::OK);

    // Unknown addresses get the same answer and no mail.
    let forgot = |email: &str| json!({ "email": email });
    let unknown = call(&app, "PUT", "/V1/customers/password", "", forgot("no@example.com")).await;
    let known = call(&app, "PUT", "/V1/customers/password", "", forgot("o@example.com")).await;
    assert_eq!(unknown, known);
    let token = std::cell::RefCell::new(String::new());
    larust_testing::assert_sent::<PasswordReset>(|sent| {
        let found = sent.html_body.split("<code>").nth(1).and_then(|r| r.split("</code>").next());
        *token.borrow_mut() = found.unwrap_or_default().to_string();
        sent.to.contains(&"o@example.com".to_string())
    });
    let reset = json!({ "email": "o@example.com", "resetToken": token.into_inner(),
        "newPassword": "brand-new-pass" });
    assert_eq!(call(&app, "POST", "/V1/customers/resetPassword", "", reset.clone()).await.0, StatusCode::OK);
    assert_eq!(call(&app, "POST", "/V1/customers/resetPassword", "", reset).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "GET", "/V1/customers/me", &owner, json!({})).await.0, StatusCode::UNAUTHORIZED);
    let (status, _) = call(&app, "POST", "/V1/integration/customer/token", "",
        json!({ "username": "o@example.com", "password": "brand-new-pass" })).await;
    assert_eq!(status, StatusCode::OK);

    let (_, cart) = call(&app, "POST", "/V1/guest-carts", "", json!({})).await;
    let base = format!("/V1/guest-carts/{}", cart.as_str().unwrap());
    call(&app, "POST", &format!("{base}/items"), "", json!({ "cartItem": { "sku": "24-MB01", "qty": 1 } })).await;
    call(&app, "POST", &format!("{base}/shipping-information"), "", json!({ "addressInformation": {
        "shipping_address": { "email": "buyer@example.com", "firstname": "A", "lastname": "B",
            "street": ["1"], "city": "C", "postcode": "1", "country_id": "VN", "telephone": "1" },
        "shipping_carrier_code": "flatrate", "shipping_method_code": "flatrate" } })).await;
    let (status, _) = call(&app, "PUT", &format!("{base}/order"), "",
        json!({ "paymentMethod": { "method": "checkmo" } })).await;
    assert_eq!(status, StatusCode::OK);
    larust_testing::assert_sent::<OrderConfirmation>(|sent| {
        sent.to.contains(&"buyer@example.com".to_string()) && sent.html_body.contains("$39.00")
    });
    let _ = std::fs::remove_file(&db);
}
