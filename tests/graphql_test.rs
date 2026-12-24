use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::Request;
use larust_support::axum::Router;
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

async fn run(app: &Router, query: &str) -> Value {
    let request = Request::builder()
        .method("POST")
        .uri("/graphql")
        .header("content-type", "application/json")
        .body(Body::from(json!({ "query": query }).to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

#[tokio::test]
async fn storefront_queries_and_cart() {
    let db = std::env::temp_dir().join(format!("erust-gql-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&db);
    std::env::set_var("DB_CONNECTION", "sqlite");
    std::env::set_var("DB_DATABASE", &db);
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let app = larust_http::Route::post("/graphql", erust::controllers::graphql_controller::handle)
        .into_axum_router();

    let found = run(&app, r#"{ products(search: "duffle") { total_count items { sku price { value } } }
        categoryList { name children { name } } }"#).await;
    assert_eq!(found["data"]["products"]["total_count"], 1, "{found}");
    assert_eq!(found["data"]["products"]["items"][0]["price"]["value"], 34.0);
    assert_eq!(found["data"]["categoryList"][0]["children"][0]["name"], "Default Category");

    let created = run(&app, "mutation { createEmptyCart }").await;
    let id = created["data"]["createEmptyCart"].as_str().expect("cart id");
    let added = run(&app, &format!(
        r#"mutation {{ addSimpleProductsToCart(input: {{ cart_id: "{id}",
            cart_items: [{{ data: {{ sku: "24-MB01", quantity: 2 }} }}] }})
            {{ cart {{ items {{ sku quantity }} prices {{ grand_total {{ value currency }} }} }} }} }}"#
    )).await;
    let cart = &added["data"]["addSimpleProductsToCart"]["cart"];
    assert_eq!(cart["items"][0]["quantity"], 2, "{added}");
    assert_eq!(cart["prices"]["grand_total"]["value"], 78.0); // 2 x 34 + 2 x 5

    let missing = run(&app, r#"{ cart(cart_id: "nope") { id } }"#).await;
    assert_eq!(missing["errors"][0]["message"], "No such active cart.");

    let flood: String = (0..200).map(|i| format!("c{i}: createEmptyCart ")).collect();
    let refused = run(&app, &format!("mutation {{ {flood} }}")).await;
    assert!(refused["errors"].is_array(), "{refused}");

    let _ = std::fs::remove_file(&db);
}
