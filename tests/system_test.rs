//! Magento's System menu: files in and out, background work, the action log,
//! notices, events and synonyms.
mod support;

use erust::services::{admin, audit, cron, exchange, operations, media, search, tax};
use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{Request, StatusCode};
use larust_support::axum::Router;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

const OK: StatusCode = StatusCode::OK;
const BAD: StatusCode = StatusCode::BAD_REQUEST;
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;

struct Api(Router);

impl Api {
    async fn text(&self, method: &str, path: &str, token: &str, body: String) -> (StatusCode, String) {
        let request = Request::builder().method(method).uri(path).header("host", "shop.test")
            .header("content-type", "application/json").header("authorization", format!("Bearer {token}"));
        let response = self.0.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
        let status = response.status();
        (status, String::from_utf8_lossy(&to_bytes(response.into_body(), 1 << 24).await.unwrap()).into_owned())
    }

    async fn call(&self, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        let (status, text) = self.text(method, &format!("/api/v1/admin/system/{path}"), token, body.to_string()).await;
        (status, serde_json::from_str(&text).unwrap_or(json!(text)))
    }

    async fn sign_in(&self, name: &str, password: &str) -> Option<String> {
        let body = json!({ "username": name, "password": password }).to_string();
        let (status, text) = self.text("POST", "/rest/V1/integration/admin/token", "", body).await;
        (status == OK).then(|| serde_json::from_str(&text).unwrap())
    }

    /// Waits for the operation this started.
    async fn done(&self, token: &str, (status, id): (StatusCode, Value)) -> Value {
        assert_eq!(status, OK, "{id}");
        for _ in 0..200 {
            let (_, found) = self.call("GET", &format!("operations/{id}"), token, Value::Null).await;
            if found["status"] != "running" {
                return found;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("operation {id} does not end");
    }

    async fn import(&self, token: &str, entity: &str, more: &str, csv: &str) -> Value {
        let (status, text) = self.text("POST", &format!("/api/v1/admin/system/import?entity={entity}&file=a.csv{more}"), token, csv.into()).await;
        self.done(token, (status, serde_json::from_str(&text).unwrap_or(json!(text)))).await
    }
}

async fn number(query: &'static str) -> i64 {
    sqlx::query_as::<_, (i64,)>(query).fetch_one(pool().unwrap()).await.unwrap().0
}

async fn sql(text: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(text.to_string())).execute(pool().unwrap()).await.unwrap();
}

#[test]
fn file_names_stay_in_their_folder() {
    for good in ["a.csv", "ton-kho_2.csv"] {
        assert!(exchange::is_file_name(good), "{good}");
    }
    for bad in ["", ".csv", "../a.csv", "a/b.csv", "a.txt", "a.b.csv", "/etc/a.csv", "a\\b.csv"] {
        assert!(!exchange::is_file_name(bad), "{bad}");
    }
}

#[tokio::test]
async fn system() {
    support::database("system").await;
    std::env::set_var("ADMIN_TOKEN", "test-token");
    std::env::set_var("MEDIA_DIR", std::env::temp_dir().join(format!("erust-media-{}", std::process::id())));
    for engine in ["MEILISEARCH_URL", "OPENSEARCH_URL"] {
        std::env::set_var(engine, "");
    }
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let app = erust::application().unwrap();
    let api = Api(erust::http(&app).await.unwrap());
    admin::save("boss", "boss-pass-1".into(), admin::ALL).await.unwrap();
    admin::save("clerk", "clerk-pass-1".into(), "Magento_ImportExport::import,Magento_ImportExport::export").await.unwrap();
    let boss = api.sign_in("boss", "boss-pass-1").await.unwrap();
    let clerk = api.sign_in("clerk", "clerk-pass-1").await.unwrap();

    // --- files ---
    let csv = "sku,name,price,qty\nSYS-1,Áo thử,12.5,4\n";
    let checked = api.import(&boss, "products", "&check=1", csv).await;
    assert_eq!((&checked["status"], &checked["created"], &checked["check_only"]), (&json!("done"), &json!(1), &json!(true)), "{checked}");
    assert_eq!(number("SELECT COUNT(*) FROM products WHERE sku = 'SYS-1'").await, 0, "a check saves nothing");
    let done = api.import(&clerk, "products", "", csv).await;
    assert_eq!((&done["status"], &done["created"], &done["username"]), (&json!("done"), &json!(1), &json!("clerk")), "{done}");
    let failed = api.import(&boss, "products", "", "sku,name,price\nSYS-1,Đổi,1\nSYS-2,,\n").await;
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["errors"], json!(["Line 3: a new product needs a name and a price"]));
    assert_eq!(number("SELECT COUNT(*) FROM products WHERE sku = 'SYS-1' AND name = 'Áo thử'").await, 1, "all or nothing");

    // Pictures: put beside the file, named in it.
    let png = |n: u8| [&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n'][..], &[n; 40]].concat();
    let raw = |method: &'static str, path: String, token: String, body: Vec<u8>| {
        let app = api.0.clone();
        async move {
            let request = Request::builder().method(method).uri(path).header("host", "shop.test").header("authorization", format!("Bearer {token}"));
            let response = app.oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
            let status = response.status();
            (status, to_bytes(response.into_body(), 1 << 24).await.unwrap().to_vec())
        }
    };
    let unique = std::process::id();
    let (front, back) = (format!("M%E1%BA%B7t%20tr%C6%B0%E1%BB%9Bc-{unique}.png"), format!("back-{unique}.png"));
    let waiting = |name: &str| format!("/api/v1/admin/system/import-images/{name}");
    assert_eq!(raw("PUT", waiting(&front), clerk.clone(), b"<svg onload=x>".to_vec()).await.0, BAD);
    assert_eq!(raw("PUT", waiting("..%2Fx.png"), clerk.clone(), png(1)).await.0, BAD);
    assert_eq!(raw("PUT", waiting(&front), clerk.clone(), png(1)).await.0, OK);
    assert_eq!(raw("PUT", waiting(&back), clerk.clone(), png(2)).await.0, OK);
    let front = format!("Mặt trước-{unique}.png");
    let csv = format!("sku,base_image,additional_images\nSYS-1,{front},{back}\n");
    let found = api.import(&boss, "products", "&check=1", &csv).await;
    assert_eq!(found["status"], "done", "{found}");
    assert_eq!(number("SELECT COUNT(*) FROM product_images").await, 0);
    assert_eq!(api.import(&boss, "products", "", &csv).await["status"], "done");
    let found = api.import(&boss, "products", "", "sku,base_image\nSYS-1,none.png\nSYS-1b,../../.env\n").await;
    assert_eq!(found["errors"][0], "Line 2: there is no picture none.png", "{found}");
    assert_eq!(found["errors"][1], "Line 3: there is no picture ../../.env", "{found}");
    let (_, out) = api.text("GET", "/api/v1/admin/system/export/products", &boss, String::new()).await;
    let line = out.lines().find(|l| l.starts_with("SYS-1,")).unwrap().to_string();
    assert!(line.contains(&format!(",mat-truoc-{unique}-")) && line.contains(&format!(",back-{unique}-")), "{line}");
    let header = "sku,product_type,name,price,qty,product_online,base_image,additional_images";
    assert_eq!(api.import(&boss, "products", "", &format!("{header}\n{line}\n")).await["status"], "done", "{line}");
    assert_eq!(number("SELECT COUNT(*) FROM product_images").await, 2, "the same pictures are not added again");
    for name in [&front, &back] {
        std::fs::remove_file(media::waiting().join(name)).unwrap();
    }

    // As in Magento, one at a time.
    let gallery = "/rest/V1/products/SYS-1/media";
    let listed = || async { serde_json::from_str::<Value>(&api.text("GET", gallery, &boss, String::new()).await.1).unwrap() };
    let entry = |data: &[u8]| {
        use base64::Engine;
        json!({ "entry": { "media_type": "image", "label": "Bên", "types": ["image"], "content": {
            "base64_encoded_data": base64::engine::general_purpose::STANDARD.encode(data), "type": "image/png", "name": "side.png" } } }).to_string()
    };
    assert_eq!(api.text("POST", gallery, &boss, entry(b"not a picture")).await.0, BAD);
    let (status, id) = api.text("POST", gallery, &boss, entry(&png(3))).await;
    assert_eq!(status, OK, "{id}");
    let all = listed().await;
    assert_eq!((all[0]["id"].to_string(), &all[0]["label"], &all[0]["types"][0], all.as_array().unwrap().len()), (id.clone(), &json!("Bên"), &json!("image"), 3), "{all}");
    let url = all[0]["url"].as_str().unwrap().to_string();
    assert_eq!(raw("GET", url.clone(), String::new(), vec![]).await, (OK, png(3)));
    assert_eq!(raw("GET", "/media/catalog/product/..%2F..%2F.env".into(), String::new(), vec![]).await.0, StatusCode::NOT_FOUND);
    let product = number("SELECT id FROM products WHERE sku = 'SYS-1'").await;
    let page = String::from_utf8(raw("GET", format!("/product/{product}"), String::new(), vec![]).await.1).unwrap();
    assert!(page.contains(&url) && page.contains(&format!("back-{unique}-")), "{page}");
    // The same picture on another product keeps the file.
    let (_, other) = raw("POST", "/api/v1/products/1/images?name=side.png".into(), boss.clone(), png(3)).await;
    assert_eq!(api.text("DELETE", &format!("{gallery}/{id}"), &boss, String::new()).await.0, OK);
    assert_eq!(raw("GET", url.clone(), String::new(), vec![]).await.0, OK);
    let own = "/api/v1/products/1/images";
    let id = String::from_utf8(other).unwrap();
    assert_eq!(api.text("DELETE", &format!("/api/v1/products/{product}/images/{id}"), &boss, String::new()).await.0, StatusCode::NOT_FOUND);
    let arrange = |to: i64| json!({ "images": [{ "id": id.parse::<i64>().unwrap(), "product_id": to, "label": "Mới" }] }).to_string();
    assert_eq!(api.text("PUT", own, &boss, arrange(product)).await.0, BAD, "not a variant of it");
    assert_eq!(api.text("PUT", own, &boss, arrange(1)).await.0, OK);
    assert!(api.text("GET", own, &boss, String::new()).await.1.contains("Mới"));
    assert_eq!(api.text("GET", own, &clerk, String::new()).await.0, FORBIDDEN);
    assert_eq!(api.text("DELETE", &format!("{own}/{id}"), &boss, String::new()).await.0, OK);
    assert_eq!(raw("GET", url, String::new(), vec![]).await.0, StatusCode::NOT_FOUND, "nobody shows it any more");

    // Shipping prices, in Magento's file.
    let rates = "Country,Region/State,Zip/Postal Code,Order Subtotal (and above),Shipping Price\nVN,*,70*,0,20000\nvn,,,500000,0\n*,*,*,0,90.5\n";
    assert_eq!(api.import(&boss, "table_rates", "", rates).await["created"], 3);
    assert_eq!(api.import(&boss, "table_rates", "", rates).await["updated"], 3);
    let (_, out) = api.text("GET", "/api/v1/admin/system/export/table_rates", &boss, String::new()).await;
    assert!(out.contains("VN,*,70*,0.00,20000.00\r\n") && out.contains("VN,*,*,500000.00,0.00"), "{out}");
    for (wrong, why) in [("XX,,,,1", "unknown country"), ("VN,HN,,,1", "not by state"), ("VN,,7_,,1", "the postcode must be"), ("VN,,,,", "must be amounts")] {
        let found = api.import(&boss, "table_rates", "", &format!("{}\n{wrong}\n", rates.lines().next().unwrap())).await;
        assert!(found["errors"][0].as_str().unwrap().contains(why), "{wrong}: {found}");
    }
    let table = "/api/v1/admin/table-rates";
    let one = |id: Option<i64>, postcode: &str| json!({ "id": id, "country_id": "VN", "postcode": postcode, "min_subtotal": 0, "price": 15000 }).to_string();
    assert_eq!(api.text("PUT", table, &boss, one(None, "70*")).await.0, BAD, "there is one");
    assert_eq!(api.text("PUT", table, &boss, one(None, "10*")).await.0, OK);
    let found: Value = serde_json::from_str(&api.text("GET", table, &boss, String::new()).await.1).unwrap();
    let id = found["rates"].as_array().unwrap().iter().find(|r| r["postcode"] == "10*").unwrap()["id"].as_i64().unwrap();
    assert_eq!(found["offered"], false);
    assert_eq!(api.text("PUT", table, &boss, one(Some(id), "11*")).await.0, OK);
    assert_eq!(api.text("GET", table, &clerk, String::new()).await.0, FORBIDDEN);
    assert_eq!(api.text("DELETE", &format!("{table}/{id}"), &boss, String::new()).await.0, OK);
    assert_eq!(number("SELECT COUNT(*) FROM shipping_tablerates").await, 3);

    let customers = "email,firstname,lastname,telephone,group\nlan@example.com,Lan,Trần,0901 234 567,wholesale\n";
    let status = api.text("POST", "/api/v1/admin/system/import?entity=customers", &clerk, customers.into()).await.0;
    assert_eq!(status, FORBIDDEN, "customers need a right of their own");
    let done = api.import(&boss, "customers", "", customers).await;
    assert_eq!(done["created"], 1, "{done}");
    assert_eq!(api.import(&boss, "customers", "", "email,firstname\nLAN@example.com,Lan Anh\n").await["updated"], 1);
    for (wrong, why) in [("x,A,B,,", "invalid email"), ("b@example.com,A,B,0901234567,", "another customer has this telephone"), ("b@example.com,A,B,,none", "there is no such customer group"), ("b@example.com,A,,,", "a new customer needs a firstname and a lastname")] {
        let found = api.import(&boss, "customers", "", &format!("email,firstname,lastname,telephone,group\n{wrong}\n")).await;
        assert_eq!(found["errors"], json!([format!("Line 2: {why}")]));
    }
    let (_, out) = api.text("GET", "/api/v1/admin/system/export/customers", &boss, String::new()).await;
    assert!(out.to_lowercase().contains("lan@example.com,lan anh,trần,0901234567,wholesale"), "{out}");
    assert!(!out.contains("argon2"));

    let place: (String,) = sqlx::query_as("SELECT code::TEXT FROM locations ORDER BY id LIMIT 1").fetch_one(pool().unwrap()).await.unwrap();
    let done = api.import(&boss, "stock", "", &format!("sku,location,qty,safety_stock\nSYS-1,{},9,2\n", place.0)).await;
    assert_eq!(done["updated"], 1, "{done}");
    assert_eq!(number("SELECT v.on_hand * 100 + v.safety_stock FROM inventory_levels v JOIN products p ON p.id = v.variant_id WHERE p.sku = 'SYS-1' AND v.location_id = 0").await, 902);
    assert_eq!(api.import(&boss, "stock", "", "sku,location,qty\nSYS-1,nowhere,9\n").await["status"], "failed");

    // Magento's own columns, and every export can be read again.
    let rates = "Code,Country,State,Zip/Post Code,Rate,Zip/Post is Range,Range From,Range To\r\nVN,vn,*,*,8,,,\r\n";
    let done = api.import(&boss, "tax_rates", "", rates).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(number("SELECT rate_ppm FROM tax_rates WHERE country_id = 'VN'").await, 80000);
    let us = "Country,State,Zip/Post Code,Rate,Zip/Post is Range,Range From,Range To\nUS,*,*,1,,,\nUS,CA,*,8.25,,,\nUS,CA,902*,9.5,,,\nUS,ca,90210,9.75,,,\nUS,CA,90001-90099,9,1,90001,90099\nUS,*,90210,2,,,\nUS,NY,*,8.875,,,\n";
    assert_eq!(api.import(&boss, "tax_rates", "", us).await["created"], 7);
    let mut tx = pool().unwrap().begin().await.unwrap();
    for (region, postcode, ppm) in [
        ("", "", 10_000), ("TX", "73301", 10_000), ("CA", "94016", 82_500), ("CA", "90299", 95_000), ("CA", "90210", 97_500),
        ("CA", "90210-1234", 97_500), ("CA", "90050", 90_000), ("TX", "90210", 20_000), ("NY", "10001", 88_750),
    ] {
        assert_eq!(tax::rate(&mut tx, "US", region, postcode).await.unwrap(), ppm, "{region} {postcode}");
    }
    drop(tx);
    for (wrong, why) in [
        ("US,XX,*,1", "unknown state"), ("VN,HN,*,1", "the states of this country are not known, use postcodes"),
        ("US,*,9%,1", "the postcode must be like 90210, 902* or 90001-90099"), ("US,*,*,x", "the rate must be a number from 0 to 100"),
    ] {
        let found = api.import(&boss, "tax_rates", "", &format!("Country,State,Zip/Post Code,Rate\n{wrong}\n")).await;
        assert_eq!(found["errors"], json!([format!("Line 2: {why}")]));
    }
    assert!(tax::address_region("US", None, None).await.is_err(), "the tax depends on it");
    assert_eq!(tax::address_region("US", None, Some("california")).await.unwrap(), ("CA".into(), "California".into()));
    assert!(tax::address_region("US", Some("XX"), None).await.is_err());
    // The same in a cart: one for $100, and tax by where it goes.
    let (_, cart) = api.text("POST", "/rest/V1/guest-carts", "", String::new()).await;
    let cart = format!("/rest/V1/guest-carts/{}", cart.trim_matches('"'));
    sql("INSERT INTO products (sku, name, price_cents) VALUES ('SYS-TAX', 'Tax', 10000)").await;
    let done = api.import(&boss, "products", "", "sku,qty\nSYS-TAX,5\n").await;
    assert_eq!(done["status"], "done", "{done}");
    let (status, text) = api.text("POST", &format!("{cart}/items"), "", json!({ "cartItem": { "sku": "SYS-TAX", "qty": 1 } }).to_string()).await;
    assert_eq!(status, OK, "{text}");
    let ship = |region: Value| json!({ "addressInformation": { "shipping_address": {
        "email": "a@example.com", "firstname": "A", "lastname": "B", "street": ["1"], "city": "New York", "postcode": "10001",
        "country_id": "US", "region": region, "telephone": "1" }, "shipping_carrier_code": "flatrate", "shipping_method_code": "flatrate" } }).to_string();
    let (status, text) = api.text("POST", &format!("{cart}/shipping-information"), "", ship(Value::Null)).await;
    assert!(status == BAD && text.contains("Choose a state"), "{status} {text}");
    let (status, text) = api.text("POST", &format!("{cart}/shipping-information"), "", ship(json!("New York"))).await;
    assert_eq!(status, OK, "{text}");
    let shown: Value = larust_support::serde_json::from_str(&text).unwrap();
    assert_eq!(shown["totals"]["tax_amount"], 8.88, "{text}");
    assert_eq!(tax::address_region("VN", None, None).await.unwrap(), Default::default());
    for entity in exchange::ENTITIES {
        let (status, text) = api.text("GET", &format!("/api/v1/admin/system/export/{entity}"), &boss, String::new()).await;
        assert_eq!(status, OK, "{entity}");
        let again = api.import(&boss, entity, "", &text).await;
        assert_eq!((&again["status"], &again["created"]), (&json!("done"), &json!(0)), "{entity}: {again}");
    }
    let id = number("SELECT id FROM tax_rates WHERE country_id = 'VN'").await;
    assert_eq!(api.call("PUT", "tax-rates", &boss, json!({ "country": "VN", "rate": 10.5 })).await.0, BAD, "there is one already");
    assert_eq!(api.call("PUT", "tax-rates", &boss, json!({ "id": id, "country": "VN", "postcode": "70*", "rate": 10.5 })).await.0, OK);
    assert_eq!(api.call("PUT", "tax-rates", &boss, json!({ "country": "VN", "rate": 101 })).await.0, BAD);
    let (_, all) = api.call("GET", "tax-rates", &boss, Value::Null).await;
    let vn = all.as_array().unwrap().iter().find(|r| r["country"] == "VN").unwrap();
    assert_eq!((&vn["postcode"], &vn["rate"]), (&json!("70*"), &json!(10.5)), "{all}");
    assert_eq!(api.call("DELETE", &format!("tax-rates/{}", vn["id"]), &boss, Value::Null).await.0, OK);

    let (_, history) = api.call("GET", "operations?kind=import", &boss, Value::Null).await;
    assert!(history["items"].as_array().unwrap().iter().all(|o| o["kind"] == "import" && o["check_only"] == false), "{history}");

    // --- work in the background ---
    let task = |label| operations::Task { kind: "index", entity: "rule_prices", label, username: "x", check_only: false };
    let slow = async { tokio::time::sleep(std::time::Duration::from_millis(300)).await; Ok(operations::Outcome::default()) };
    let id = operations::start(task("one"), slow).await.unwrap();
    let second = operations::start(task("two"), async { Ok(operations::Outcome::default()) }).await;
    assert!(second.is_err(), "not twice at once");
    api.done(&boss, (OK, json!(id))).await;
    let id = operations::start(task("three"), async { panic!("on purpose") }).await.unwrap();
    assert_eq!(api.done(&boss, (OK, json!(id))).await["status"], "failed", "a panic does not leave it running");
    sql("INSERT INTO operations (kind, entity, username, alive_at) VALUES ('index', 'opensearch', 'x', unixepoch() - 500)").await;
    operations::sweep().await.unwrap();
    assert_eq!(number("SELECT COUNT(*) FROM operations WHERE status = 'running'").await, 0);

    sql("DELETE FROM product_search").await;
    let (_, indexes) = api.call("GET", "indexes", &boss, Value::Null).await;
    assert!(indexes[1]["waiting"].as_i64().unwrap() > 0, "{indexes}");
    let done = api.call("POST", "indexes/search_words", &boss, json!({})).await;
    assert_eq!(api.done(&boss, done).await["status"], "done");
    assert_eq!(number("SELECT COUNT(*) FROM products p WHERE NOT EXISTS (SELECT 1 FROM product_search s WHERE s.product_id = p.id)").await, 0);
    assert_eq!(api.call("POST", "indexes/meilisearch", &boss, json!({})).await.0, BAD, "not configured");
    assert_eq!(api.call("POST", "indexes/nothing", &boss, json!({})).await.0, StatusCode::NOT_FOUND);

    let id = number("SELECT id FROM products WHERE sku = 'SYS-1'").await;
    let done = api.call("POST", "products", &boss, json!({ "ids": [id], "status": "archived" })).await;
    assert_eq!(api.done(&boss, done).await["updated"], 1);
    assert_eq!(number("SELECT COUNT(*) FROM products WHERE sku = 'SYS-1' AND status = 2 AND disabled_as = 'archived'").await, 1);
    assert_eq!(api.call("POST", "products", &clerk, json!({ "ids": [id], "status": "active" })).await.0, FORBIDDEN);
    let done = api.call("POST", "products", &boss, json!({ "ids": [id], "status": "active" })).await;
    api.done(&boss, done).await;

    let (_, caches) = api.call("GET", "cache", &boss, Value::Null).await;
    for cache in caches.as_array().unwrap() {
        assert_eq!(api.call("POST", &format!("cache/{}/flush", cache["code"].as_str().unwrap()), &boss, json!({})).await.0, OK);
    }

    // --- at set times ---
    let past = erust::services::token::now() - 3 * 86_400 - 5;
    let name = format!("test-{}.csv", std::process::id());
    let schedule = |direction: &str, file: &str, entity: &str| json!({
        "name": "Đêm", "direction": direction, "entity": entity, "file": file, "every": "day", "next_run_at": past, "is_active": true,
    });
    for bad in [schedule("export", "../x.csv", "products"), schedule("sideways", &name, "products"), schedule("export", &name, "secrets")] {
        assert_eq!(api.call("POST", "schedules", &boss, bad.clone()).await.0, BAD, "{bad}");
    }
    assert_eq!(api.call("POST", "schedules", &clerk, schedule("export", &name, "customers")).await.0, FORBIDDEN);
    let (_, id) = api.call("POST", "schedules", &boss, schedule("export", &name, "products")).await;
    cron::perform("exchanges").await.unwrap();
    let (status, text) = api.text("GET", &format!("/api/v1/admin/system/schedules/{id}/export"), &boss, String::new()).await;
    assert_eq!(status, OK);
    assert!(text.contains("SYS-1"));
    let now = erust::services::token::now();
    let next = number("SELECT next_run_at FROM exchange_schedules").await;
    assert!(next > now && next <= now + 86_400 && (next - past) % 86_400 == 0, "tomorrow at the same time: {next}");
    let before = number("SELECT COUNT(*) FROM operations").await;
    exchange::run_due().await.unwrap();
    assert_eq!(number("SELECT COUNT(*) FROM operations").await, before, "once a day");
    assert_eq!(api.call("PUT", &format!("schedules/{id}"), &boss, schedule("import", &name, "products")).await.0, OK);
    assert_eq!(api.call("POST", &format!("schedules/{id}/run"), &boss, json!({})).await.1, json!(true));
    let path = exchange::file(&name).unwrap();
    assert!(!path.exists(), "a file that was read is put aside");
    for entry in std::fs::read_dir(path.parent().unwrap()).unwrap().flatten() {
        if entry.file_name().to_string_lossy().starts_with(name.trim_end_matches("csv")) {
            std::fs::remove_file(entry.path()).unwrap();
        }
    }
    assert_eq!(api.call("POST", &format!("schedules/{id}/run"), &boss, json!({})).await.1, json!(false), "there is no file now");
    assert_eq!(api.call("DELETE", &format!("schedules/{id}"), &boss, Value::Null).await.0, OK);
    cron::minute().await;
    cron::clean().await.unwrap();
    assert_eq!(number("SELECT COUNT(*) FROM cron_tasks WHERE status = 'done'").await, cron::TASKS.len() as i64);

    // --- notices ---
    let (_, inbox) = api.call("GET", "notices", &boss, Value::Null).await;
    let import = inbox["items"].as_array().unwrap().iter().find(|n| n["title"].as_str().unwrap().ends_with("import products")).unwrap();
    assert_eq!(import["times"], 3, "the same trouble is one notice: {inbox}");
    assert_eq!(api.call("POST", "notices/read", &boss, json!({ "ids": [import["id"]] })).await.0, OK);
    let (_, after) = api.call("GET", "notices", &boss, Value::Null).await;
    assert_eq!(after["unread"].as_i64().unwrap(), inbox["unread"].as_i64().unwrap() - 1);
    assert_eq!(api.call("POST", "notices/read", &boss, json!({})).await.0, OK);
    assert_eq!(api.call("GET", "notices", &boss, Value::Null).await.1["unread"], 0);
    assert_eq!(api.call("DELETE", &format!("notices/{}", import["id"]), &boss, Value::Null).await.0, OK);

    // --- action log ---
    assert!(api.sign_in("clerk", "wrong-pass-1").await.is_none());
    assert!(api.sign_in("nobody-typed-secret", "x").await.is_none());
    let (_, log) = api.call("GET", "log?size=100", &boss, Value::Null).await;
    let entries = log["items"].as_array().unwrap();
    let has = |test: &dyn Fn(&Value) -> bool| entries.iter().any(test);
    assert!(has(&|e| e["username"] == "clerk" && e["resource"] == "sign-in" && e["succeeded"] == false));
    assert!(has(&|e| e["username"] == "clerk" && e["status"] == 403 && e["resource"] == "Magento_Customer::manage"), "attempts too");
    assert!(has(&|e| e["method"] == "GET" && e["path"].as_str().unwrap().ends_with("/export/customers")), "exports too");
    assert!(!has(&|e| e["method"] == "GET" && !e["path"].as_str().unwrap().contains("/export")), "but no other reading");
    assert!(!log.to_string().contains("nobody-typed-secret") && !log.to_string().contains("pass-1"));
    let (_, failed) = api.call("GET", "log?status=failed&q=clerk", &boss, Value::Null).await;
    assert!(failed["items"].as_array().unwrap().iter().all(|e| e["succeeded"] == false && e["username"] == "clerk"));
    assert_eq!(api.call("GET", "log", &clerk, Value::Null).await.0, FORBIDDEN);
    sql("INSERT INTO admin_log (created_at, username, method, path, resource, status, succeeded) VALUES (1767225600, 'old', 'PUT', '/a,b', 'r', 200, 1), (1767225601, 'old', 'PUT', '/c', 'r', 200, 1)").await;
    for _ in 0..2 {
        audit::archive().await.unwrap();
    }
    assert_eq!(number("SELECT COUNT(*) FROM admin_log WHERE username = 'old'").await, 0);
    let (_, archives) = api.call("GET", "log/archives", &boss, Value::Null).await;
    assert_eq!((&archives[0]["month"], &archives[0]["entries"]), (&json!("2026-01"), &json!(2)), "{archives}");
    let (_, text) = api.text("GET", "/api/v1/admin/system/log/archives/2026-01/export", &boss, String::new()).await;
    assert_eq!((text.lines().count(), text.contains("\"/a,b\"")), (3, true), "{text}");

    // --- events ---
    sql("INSERT INTO channel_events (channel, external_order_id, body_hash, status, attempts) VALUES ('shopee', 'S1', 'h', 'failed', 10)").await;
    let (_, sent) = api.call("GET", "webhooks?status=failed", &boss, Value::Null).await;
    assert_eq!(sent["items"][0]["order"], "S1", "{sent}");
    assert_eq!(api.call("POST", &format!("webhooks/{}/retry", sent["items"][0]["id"]), &boss, json!({})).await, (OK, json!(false)));
    assert_eq!(number("SELECT attempts FROM channel_events WHERE external_order_id = 'S1'").await, 1);
    for path in ["events", "events/status", "events/providers", "report"] {
        let (status, body) = api.call("GET", path, &boss, Value::Null).await;
        assert_eq!(status, OK, "{path}: {body}");
        assert!(!body.to_string().contains("test-token"));
        assert_eq!(api.call("GET", path, &clerk, Value::Null).await.0, FORBIDDEN);
    }

    // --- synonyms ---
    let finds = |term: &'static str| async move { search::products(term, 10, 0).await.unwrap().0.iter().any(|p| p.sku == "SYS-1") };
    assert!(finds("ao thu").await);
    assert!(!finds("shirt").await && !finds("hàng mẫu").await);
    let (status, id) = api.call("POST", "search/synonyms", &boss, json!({ "words": ["Shirt", "áo", "hàng  mẫu"] })).await;
    assert_eq!(status, OK, "{id}");
    for term in ["shirt", "SHIRT thử", "hàng mẫu", "hang mau thử", "áo"] {
        assert!(finds(term).await, "{term}");
    }
    assert!(!finds("shirt đỏ").await, "the other words still have to match");
    assert!(!finds("' | 'a").await || finds("a").await, "no query syntax");
    let mut ways = search::phrases("shirt thử").await.unwrap();
    ways.sort();
    assert_eq!(ways, ["hàng mẫu thử", "shirt thử", "áo thử"].iter().map(|s| s.to_string()).collect::<Vec<_>>());
    for bad in [json!(["one"]), json!(["a", "A"]), json!(["a,b", "c"]), json!(["a", "--"])] {
        assert_eq!(api.call("POST", "search/synonyms", &boss, json!({ "words": bad })).await.0, BAD);
    }
    assert_eq!(api.call("DELETE", &format!("search/synonyms/{id}"), &boss, Value::Null).await.0, OK);
    assert!(!finds("shirt").await);

    // Each account has a layout of its own.
    for (body, status) in [(json!({ "layout": "top", "navTheme": "realDark", "colorPrimary": "#722ed1", "footer": false }), OK),
        (json!({ "layout": "up" }), BAD), (json!({ "colorPrimary": "red;}" }), BAD), (json!({ "script": true }), BAD), (json!([]), BAD)] {
        assert_eq!(api.text("PUT", "/api/v1/admin/account/layout", &boss, body.to_string()).await.0, status, "{body}");
    }
    assert!(admin::layout(&boss).await.unwrap().contains("#722ed1"));
    assert_eq!(admin::layout(&clerk).await.unwrap(), "{}");

    // Custom variables can be taken away again.
    let save = json!({ "variable": { "code": "hotline", "name": "Hotline", "value": "1900" } }).to_string();
    assert_eq!(api.text("POST", "/rest/V1/variables", &boss, save).await.0, OK);
    assert_eq!(api.text("DELETE", "/rest/V1/variables/hotline/0", &boss, String::new()).await.0, OK);
    assert_eq!(api.text("DELETE", "/rest/V1/variables/hotline/0", &boss, String::new()).await.0, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(media::directory());
}
