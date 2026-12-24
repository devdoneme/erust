use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{Request, StatusCode};
use larust_support::axum::Router;
use larust_support::serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &Router, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, String) {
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
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn cms_reviews_wishlist_and_newsletter() {
    let db = std::env::temp_dir().join(format!("erust-content-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&db);
    std::env::set_var("DB_CONNECTION", "sqlite");
    std::env::set_var("DB_DATABASE", &db);
    std::env::set_var("ADMIN_TOKEN", "test-token");
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let _app = erust::application().unwrap();
    let api = erust::routes::api::v1().into_axum_router();
    let web = larust_http::Route::get("/page/{identifier}", erust::controllers::cms_controller::page)
        .into_axum_router();

    let page = json!({ "page": { "identifier": "about-us", "title": "About", "content": "<script>x</script>" } });
    assert_eq!(call(&api, "POST", "/V1/cmsPage", "no", page.clone()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&api, "POST", "/V1/cmsPage", "test-token", page).await.0, StatusCode::OK);
    let (status, html) = call(&web, "GET", "/page/about-us", "", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("About") && !html.contains("<script>"), "{html}");

    call(&api, "POST", "/V1/customers", "", json!({ "password": "password-123",
        "customer": { "email": "r@example.com", "firstname": "R", "lastname": "S" } })).await;
    let (_, token) = call(&api, "POST", "/V1/integration/customer/token", "",
        json!({ "username": "r@example.com", "password": "password-123" })).await;
    let token = token.trim_matches('"').to_string();

    let review = json!({ "sku": "24-MB01", "nickname": "R", "title": "Good", "detail": "Sturdy", "rating": 5 });
    let (status, id) = call(&api, "POST", "/V1/reviews", &token, review.clone()).await;
    assert_eq!(status, StatusCode::OK, "{id}");
    assert_eq!(call(&api, "POST", "/V1/reviews", &token, review).await.0, StatusCode::BAD_REQUEST);
    let listed = "/V1/products/24-MB01/reviews";
    assert_eq!(call(&api, "GET", listed, "", json!({})).await.1, "[]", "pending is hidden");
    let approve = format!("/V1/reviews/{id}/approve");
    assert_eq!(call(&api, "POST", &approve, &token, json!({})).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&api, "POST", &approve, "test-token", json!({})).await.0, StatusCode::OK);
    assert!(call(&api, "GET", listed, "", json!({})).await.1.contains("Sturdy"));

    call(&api, "PUT", "/V1/wishlist/mine/24-MB04", &token, json!({})).await;
    assert!(call(&api, "GET", "/V1/wishlist/mine", &token, json!({})).await.1.contains("24-MB04"));
    call(&api, "DELETE", "/V1/wishlist/mine/24-MB04", &token, json!({})).await;
    assert_eq!(call(&api, "GET", "/V1/wishlist/mine", &token, json!({})).await.1, "[]");

    for _ in 0..2 {
        let email = json!({ "email": "n@example.com" });
        assert_eq!(call(&api, "POST", "/V1/newsletter/subscribe", "", email).await.0, StatusCode::OK);
    }
    let _ = std::fs::remove_file(&db);
}
