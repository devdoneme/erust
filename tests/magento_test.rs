use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{Request, StatusCode};
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

#[tokio::test]
async fn reads_eav_catalog() {
    let Ok(url) = std::env::var("ERUST_MAGENTO_TEST_URL") else {
        eprintln!("skipped: ERUST_MAGENTO_TEST_URL is not set");
        return;
    };
    std::env::set_var("MAGENTO_DATABASE_URL", url);
    std::env::set_var("ADMIN_TOKEN", "test-token");
    let app = erust::routes::api::v1().into_axum_router();
    let get = |path: &'static str, token: &'static str| {
        let app = app.clone();
        async move {
            let request = Request::builder()
                .uri(path)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap();
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
        }
    };

    assert_eq!(get("/V1/magento/products/FX-1", "no").await.0, StatusCode::UNAUTHORIZED);

    let (status, bag) = get("/V1/magento/products/FX-1", "test-token").await;
    assert_eq!(status, StatusCode::OK, "{bag}");
    assert_eq!(bag["name"], "Fixture Bag");
    assert_eq!(bag["price"], 34.5);
    assert_eq!(bag["visibility"], 4);
    assert_eq!(bag["extension_attributes"]["stock_item"]["qty"], 7.0);

    // The store's own name wins; other attributes fall back to store 0.
    let (_, french) = get("/V1/magento/products/FX-1?store_id=1", "test-token").await;
    assert_eq!(french["name"], "Sac");
    assert_eq!(french["price"], 34.5);

    let (_, list) = get("/V1/magento/products?searchCriteria%5BpageSize%5D=1&searchCriteria%5BcurrentPage%5D=2", "test-token").await;
    assert_eq!(list["total_count"], 2);
    assert_eq!(list["items"][0]["sku"], "FX-2");
    assert!(list["items"][0]["price"].is_null());

    let (status, root) = get("/V1/magento/categories?store_id=1", "test-token").await;
    assert_eq!(status, StatusCode::OK, "{root}");
    let gear = &root["children_data"][0]["children_data"][0];
    assert_eq!(gear["name"], "Equipement");
    assert_eq!(gear["is_active"], false);

    assert_eq!(get("/V1/magento/products/missing", "test-token").await.0, StatusCode::NOT_FOUND);

    // Writes are off until enabled, and follow each attribute's scope.
    let put = |path: &'static str, body: Value| {
        let app = app.clone();
        async move {
            let request = Request::builder()
                .method("PUT")
                .uri(path)
                .header("authorization", "Bearer test-token")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
        }
    };
    let price = json!({ "product": { "price": 40.25, "status": 2 } });
    std::env::remove_var("MAGENTO_ALLOW_WRITES");
    assert_eq!(put("/V1/magento/products/FX-1", price.clone()).await.0, StatusCode::FORBIDDEN);
    std::env::set_var("MAGENTO_ALLOW_WRITES", "1");
    let (status, saved) = put("/V1/magento/products/FX-1", price.clone()).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!((&saved["price"], &saved["status"], &saved["name"]), (&json!(40.25), &json!(2), &json!("Fixture Bag")));
    // Price is global: a store value is refused, and the name sent with it is not kept.
    let mixed = json!({ "product": { "name": "Lost", "price": 1 } });
    assert_eq!(put("/V1/magento/products/FX-1?store_id=1", mixed).await.0, StatusCode::BAD_REQUEST);
    let name = json!({ "product": { "name": "Sacoche" } });
    assert_eq!(put("/V1/magento/products/FX-1?store_id=1", name.clone()).await.1["name"], "Sacoche");
    assert_eq!(get("/V1/magento/products/FX-1", "test-token").await.1["name"], "Fixture Bag");
    // FX-2 had no price row: it is inserted.
    assert_eq!(put("/V1/magento/products/FX-2", price).await.1["price"], 40.25);
    assert_eq!(put("/V1/magento/products/FX-1?store_id=9", name.clone()).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(put("/V1/magento/products/FX-1?store_id=x", name.clone()).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(put("/V1/magento/products/missing", name).await.0, StatusCode::NOT_FOUND);
    let qty = json!({ "product": { "qty": 5 } });
    assert_eq!(put("/V1/magento/products/FX-1", qty).await.0, StatusCode::UNPROCESSABLE_ENTITY);
}
