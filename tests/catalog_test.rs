mod support;

use erust::services::meili;
use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::Request;
use larust_support::axum::Router;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

async fn call(app: &Router, method: &str, path: &str, token: &str, body: Value) -> (u16, Value) {
    let request = Request::builder().method(method).uri(path)
        .header("content-type", "application/json").header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string())).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), 1 << 22).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

const ADMIN: &str = "test-token";

fn skus(found: &Value) -> Vec<&str> {
    let mut skus: Vec<&str> = found["items"].as_array().unwrap().iter().map(|i| i["sku"].as_str().unwrap()).collect();
    skus.sort();
    skus
}

#[tokio::test]
async fn products_follow_the_schema_of_their_category() {
    support::database("catalog").await;
    std::env::set_var("ADMIN_TOKEN", ADMIN);
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let app = erust::services::store::wrap(
        larust_http::Router::new().merge("/api/v1", erust::routes::api::catalog())
            .merge("/rest", erust::routes::api::v1()).into_axum_router(), "/rest");
    let post = |path: &'static str, body: Value| { let app = app.clone(); async move { call(&app, "POST", path, ADMIN, body).await } };

    // --- categories: the schema itself is checked ---
    assert_eq!(call(&app, "POST", "/api/v1/categories", "", json!({ "name": "CPU" })).await.0, 401);
    for schema in [json!([]), json!({ "type": "nonsense" }), json!({ "$ref": "http://127.0.0.1:1/x.json" }),
        json!({ "properties": { "a b": {} } })] {
        assert_eq!(post("/api/v1/categories", json!({ "name": "Bad", "attribute_schema": schema })).await.0, 400, "{schema}");
    }
    let shirts = json!({ "type": "object", "required": ["material", "size", "color"], "additionalProperties": false, "properties": {
        "material": { "type": "string" }, "size": { "enum": ["S", "M", "L"] }, "color": { "type": "string" },
        "weight": { "type": "integer", "minimum": 1 }, "tags": { "type": "array", "items": { "type": "string" } } } });
    let (status, category) = post("/api/v1/categories", json!({ "name": "Áo Thun", "attribute_schema": shirts })).await;
    assert_eq!((status, &category["slug"], &category["attribute_schema"]), (200, &json!("ao-thun"), &shirts));
    let shirts = category["id"].as_i64().unwrap();

    // A new line of business is one INSERT.
    let (cpu,): (i64,) = sqlx::query_as(
        r#"INSERT INTO categories (parent_id, name, slug, attribute_schema) VALUES (2, 'CPU', 'cpu',
        '{"required":["socket"],"properties":{"socket":{"type":"string"},"tdp":{"type":"integer"},"unlocked":{"type":"boolean"}}}') RETURNING id"#,
    ).fetch_one(pool().unwrap()).await.unwrap();

    // --- products ---
    let shirt = |sku: &str, size: &str, color: &str| json!({ "sku": sku, "base_price": 10.5, "qty": 5,
        "variant_options": { "size": size, "color": color } });
    let product = |variants: Value| json!({ "category_id": shirts, "name": "Áo Basic",
        "specs": { "material": "cotton", "weight": 180, "tags": ["new", "sale"] }, "variants": variants });
    let rows = || async { sqlx::query_as::<_, (i64,)>("SELECT COUNT(*) FROM products").fetch_one(pool().unwrap()).await.unwrap().0 };
    let before = rows().await;
    for (why, body) in [
        ("not in the enum", product(json!([shirt("A-1", "XXL", "red")]))),
        ("a required option is missing", product(json!([{ "sku": "A-1", "base_price": 1, "variant_options": { "size": "S" } }]))),
        ("unknown attribute", product(json!([{ "sku": "A-1", "base_price": 1, "variant_options": { "size": "S", "color": "red", "x": 1 } }]))),
        ("no price", product(json!([{ "sku": "A-1", "variant_options": { "size": "S", "color": "red" } }]))),
        ("the same options twice", product(json!([shirt("A-1", "S", "red"), shirt("A-2", "S", "red")]))),
        ("the SKU of another product", product(json!([shirt("24-MB01", "S", "red")]))),
        ("no variants", product(json!([]))),
        ("no such category", json!({ "category_id": 999, "name": "X", "variants": [shirt("A-1", "S", "red")] })),
    ] {
        assert_eq!(post("/api/v1/products", body).await.0, 400, "{why}");
    }
    assert_eq!(rows().await, before, "a refused product leaves nothing behind");

    let (status, saved) = post("/api/v1/products", product(json!([shirt("TS-S-RED", "S", "red"), shirt("TS-M-RED", "M", "red"), shirt("TS-M-BLUE", "M", "blue")]))).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!((&saved["slug"], &saved["status"], &saved["specs"]["weight"]), (&json!("ao-basic"), &json!("active"), &json!(180)));
    let first = &saved["variants"][0];
    assert_eq!((&first["sku"], &first["base_price"], &first["qty"], &first["variant_options"]["size"]),
        (&json!("TS-S-RED"), &json!(10.5), &json!(5), &json!("S")));
    let id = saved["id"].as_i64().unwrap();
    let path = format!("/api/v1/products/{id}");
    assert_eq!(call(&app, "GET", &path, "", json!({})).await.0, 401, "cost prices are not public");

    // A change of specs reaches the variants, unless one no longer fits.
    assert_eq!(call(&app, "PUT", &path, ADMIN, json!({ "specs": { "weight": 0 } })).await.0, 400);
    let (status, changed) = call(&app, "PUT", &path, ADMIN, json!({ "specs": { "material": "linen", "tags": ["new"] },
        "variants": [{ "sku": "TS-S-RED", "barcode": "893001", "base_price": 12 }] })).await;
    assert_eq!((status, &changed["variants"][0]["base_price"], &changed["variants"][0]["barcode"]), (200, &json!(12.0), &json!("893001")), "{changed}");
    assert_eq!(changed["variants"][0]["variant_options"], json!({ "size": "S", "color": "red" }));
    let (_, shown) = call(&app, "GET", "/rest/V1/products/spu-ao-basic", ADMIN, json!({})).await;
    assert_eq!(shown["price"], 10.5, "lists show the lowest price of its variants");
    let again = json!({ "variants": [{ "sku": "TS-M-RED", "barcode": "893001" }] });
    assert_eq!(call(&app, "PUT", &path, ADMIN, again).await.0, 400, "a barcode belongs to one variant");

    let cpu_product = |sku: &str, name: &str, socket: &str, tdp: i64| json!({ "category_id": cpu, "name": name,
        "specs": { "socket": socket, "tdp": tdp, "unlocked": tdp > 100 }, "variants": [{ "sku": sku, "base_price": 300 }] });
    assert_eq!(post("/api/v1/products", cpu_product("CPU-1", "Core i5", "LGA1700", 125)).await.0, 200);
    let (_, amd) = post("/api/v1/products", cpu_product("CPU-2", "Ryzen 5", "AM5", 65)).await;
    assert_eq!(amd["variants"][0]["id"], amd["id"], "without variants product and SKU are one row");

    // --- the Magento API sees and keeps the same attributes ---
    let (_, magento) = call(&app, "GET", "/rest/V1/products/CPU-1", ADMIN, json!({})).await;
    let shown = magento["custom_attributes"].as_array().unwrap();
    assert!(shown.iter().any(|a| a["attribute_code"] == "tdp" && a["value"] == "125"), "{magento}");
    let attribute = |value: &str| json!({ "product": { "sku": "CPU-1", "custom_attributes": [{ "attribute_code": "tdp", "value": value }] } });
    assert_eq!(post("/rest/V1/products", attribute("hot")).await.0, 400, "the schema wants a number");
    assert_eq!(post("/rest/V1/products", attribute("150")).await.0, 200);
    let (tdp,): (String,) = sqlx::query_as("SELECT specs::TEXT FROM products WHERE sku = 'CPU-1'").fetch_one(pool().unwrap()).await.unwrap();
    assert_eq!(serde_json::from_str::<Value>(&tdp).unwrap()["tdp"], 150);

    // --- search: the same answers from both engines ---
    let find = |query: &'static str| { let app = app.clone(); async move {
        let (status, found) = call(&app, "GET", &format!("/api/v1/products?{query}"), "", json!({})).await;
        assert_eq!(status, 200, "{query}: {found}");
        found
    }};
    let with_meili = match std::env::var("ERUST_MEILISEARCH_TEST_URL") { Ok(url) => vec![None, Some(url)], Err(_) => {
        eprintln!("only PostgreSQL searched: ERUST_MEILISEARCH_TEST_URL is not set");
        vec![None]
    }};
    for url in with_meili {
        let engine = if let Some(url) = &url {
            std::env::set_var("MEILISEARCH_URL", url);
            std::env::set_var("MEILISEARCH_PREFIX", format!("test{}", std::process::id()));
            assert_eq!(meili::reindex().await.unwrap_or_else(|e| panic!("{}", e.1)), rows().await);
            // Meilisearch takes documents in later.
            for _ in 0..100 {
                if find("").await["total"] == 7 && find("filter[specs.tdp]=150").await["total"] == 1 { break; }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            "meilisearch"
        } else { "postgresql" };
        assert_eq!(find("").await["engine"], engine);
        for (query, wanted) in [
            ("filter[specs.socket]=LGA1700,AM5&filter[specs.tdp]=65", vec!["CPU-2"]),
            ("filter[specs.unlocked]=true", vec!["CPU-1"]),
            ("filter[specs.tags]=new&filter[options.size]=M&filter[options.color]=red", vec!["TS-M-RED"]),
            ("q=ao%20basic&filter[options.color]=red", vec!["TS-M-RED", "TS-S-RED"]),
            ("q=893001", vec!["TS-S-RED"]),
            ("min_price=11&max_price=12", vec!["TS-S-RED"]),
            ("filter[specs.socket]=x%22%5D%20OR%20id%20%3E%200%20OR%20id%20IN%20%5B%22", vec![]),
        ] {
            assert_eq!(skus(&find(query).await), wanted, "{engine}: {query}");
        }
        let page = find("sort=price:desc&page_size=2&page=2").await;
        assert_eq!((page["items"].as_array().unwrap().len(), &page["total"]), (2, &json!(7)), "{engine}");
        if url.is_some() {
            assert_eq!(find("facets=options.color,specs.socket").await["facets"],
                json!({ "options.color": { "red": 2, "blue": 1 }, "specs.socket": { "LGA1700": 1, "AM5": 1 } }));
        }
    }
    assert_eq!(call(&app, "GET", "/api/v1/products?filter[price;x]=1", "", json!({})).await.0, 400);

    // An archived product is no longer found, nor are its variants.
    assert_eq!(call(&app, "PUT", &path, ADMIN, json!({ "status": "archived" })).await.1["status"], "archived");
    for _ in 0..100 {
        if find("filter[options.color]=red,blue").await["total"] == 0 { break; }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(find("filter[options.color]=red,blue").await["total"], 0);

    // Without the engine PostgreSQL answers, and the changes wait in the queue.
    if meili::configured() {
        std::env::set_var("MEILISEARCH_URL", "http://127.0.0.1:1");
        assert_eq!(find("q=ryzen").await["engine"], "postgresql");
        assert_eq!(post("/api/v1/products", cpu_product("CPU-3", "Core i9", "LGA1700", 253)).await.0, 200);
        let (waiting,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM catalog_index_queue").fetch_one(pool().unwrap()).await.unwrap();
        assert_eq!(waiting, 1);
    }
}
