use erust::services::{opensearch, search};
use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::Request;
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

#[tokio::test]
async fn indexes_and_searches_opensearch() {
    let Ok(url) = std::env::var("ERUST_OPENSEARCH_TEST_URL") else {
        eprintln!("skipped: ERUST_OPENSEARCH_TEST_URL is not set");
        return;
    };
    let db = std::env::temp_dir().join(format!("erust-os-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&db);
    std::env::set_var("DB_CONNECTION", "sqlite");
    std::env::set_var("DB_DATABASE", &db);
    std::env::set_var("OPENSEARCH_URL", &url);
    std::env::set_var("OPENSEARCH_INDEX", "erust_test");
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();

    assert_eq!(opensearch::reindex().await.unwrap(), 2);
    let (ids, total) = opensearch::search("duff", 10, 0).await.unwrap();
    assert_eq!((ids, total), (vec![1], 1));
    assert_eq!(opensearch::search("duffle shoulder", 10, 0).await.unwrap().1, 0);
    assert_eq!(opensearch::search("\" OR * (", 10, 0).await.unwrap().1, 0);
    assert_eq!(search::products("strive", 10, 0).await.unwrap().0[0].sku, "24-MB04");

    // Every store view has its own documents, kept up to date on save.
    let app = erust::services::store::wrap(
        larust_http::Router::new().merge("/rest", erust::routes::api::v1()).into_axum_router(), "/rest");
    std::env::set_var("ADMIN_TOKEN", "test-token");
    let call = |method: &'static str, path: &'static str, body: Value| {
        let app = app.clone();
        async move {
            let request = Request::builder().method(method).uri(path)
                .header("content-type", "application/json").header("authorization", "Bearer test-token")
                .body(Body::from(body.to_string())).unwrap();
            let response = app.oneshot(request).await.unwrap();
            assert_eq!(response.status(), 200, "{method} {path}");
            let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };
    call("POST", "/rest/V1/store/storeViews", json!({ "store": { "group_id": 1, "code": "fr", "name": "F" } })).await;
    call("POST", "/rest/fr/V1/products", json!({ "product": { "sku": "24-MB01", "name": "Sac" } })).await;
    const SAC: &str = "/V1/search?searchCriteria%5BfilterGroups%5D%5B0%5D%5Bfilters%5D%5B0%5D%5Bvalue%5D=sac";
    let (french, default) = (format!("/rest/fr{SAC}").leak(), format!("/rest{SAC}").leak());
    assert_eq!(call("GET", french, json!({})).await["total_count"], 1);
    assert_eq!(call("GET", default, json!({})).await["total_count"], 0);
    call("DELETE", "/rest/V1/products/24-MB01/websites/1", json!({})).await;
    assert_eq!(call("GET", french, json!({})).await["total_count"], 0);

    // An unreachable engine falls back to the SQLite index.
    std::env::set_var("OPENSEARCH_URL", "http://127.0.0.1:1");
    assert_eq!(search::products("strive", 10, 0).await.unwrap().1, 1);
    let _ = std::fs::remove_file(&db);
}
