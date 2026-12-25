//! Web, POS and three marketplaces selling the same stock. The marketplaces
//! are played by a local server that checks every signature on its own.
//! Needs Redis: ERUST_REDIS_TEST_URL=redis://127.0.0.1:56379
mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use erust::services::{inventory_worker, stock};
use hmac::{Hmac, Mac};
use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{HeaderMap, Method, Request, Uri};
use larust_support::axum::{Json, Router};
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

const ADMIN: &str = "test-token";
const HOOK: &str = "https://shop.example/api/v1/channels/shopee/webhook";

fn sign(key: &str, text: &str) -> String {
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(key.as_bytes()).unwrap();
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

/// What the marketplaces know and were told.
#[derive(Default)]
struct Fake {
    orders: HashMap<String, Value>,
    /// (channel, "stock" or "price", number)
    calls: Vec<(String, String, String)>,
    refreshed: Vec<String>,
    down: bool,
}
type Shared = Arc<Mutex<Fake>>;

async fn marketplace(fake: Shared, method: Method, uri: Uri, headers: HeaderMap, body: String) -> Json<Value> {
    let path = uri.path().to_string();
    let decode = |q: &str| -> Vec<(String, String)> {
        reqwest::Url::parse(&format!("http://x/?{q}")).unwrap().query_pairs().into_owned().collect()
    };
    let mut query = decode(uri.query().unwrap_or_default());
    query.sort();
    let get = |name: &str| query.iter().find(|q| q.0 == name).map(|q| q.1.clone()).unwrap_or_default();
    let pairs = |all: &[(String, String)]| all.iter().filter(|q| q.0 != "sign").map(|(k, v)| format!("{k}{v}")).collect::<String>();
    let mut fake = fake.lock().unwrap();
    if fake.down {
        return Json(json!({ "error": "down", "code": 500, "message": "down for the test" }));
    }
    let json: Value = serde_json::from_str(&body).unwrap_or_default();
    let order = |fake: &Fake, id: &str| fake.orders.get(id).cloned().unwrap_or_default();

    if let Some(rest) = path.strip_prefix("/tiktok") {
        if rest == "/api/v2/token/refresh" {
            fake.refreshed.push("tiktok".into());
            return Json(json!({ "code": 0, "data": { "access_token": "t-access", "refresh_token": "t-2", "access_token_expire_in": 4102444800_i64 } }));
        }
        // The real server sees the same path, but this one sits behind /tiktok.
        assert_eq!(headers["x-tts-access-token"], "t-access");
        assert_eq!(get("sign"), sign("t-secret", &format!("t-secret{rest}{}{body}t-secret", pairs(&query))), "tiktok signature");
        if method == Method::GET {
            return Json(json!({ "code": 0, "data": { "orders": [order(&fake, &get("ids"))] } }));
        }
        assert_eq!(json["skus"][0]["id"], "202");
        let (kind, value) = if rest.ends_with("/inventory/update") { ("stock", &json["skus"][0]["inventory"][0]["quantity"]) }
            else { ("price", &json["skus"][0]["price"]["amount"]) };
        fake.calls.push(("tiktok".into(), kind.into(), value.to_string().replace('"', "")));
        return Json(json!({ "code": 0, "data": {} }));
    }
    if let Some(rest) = path.strip_prefix("/lazada") {
        query.extend(decode(&body));
        query.sort();
        let given = query.iter().find(|q| q.0 == "sign").unwrap().1.clone();
        assert_eq!(given, sign("l-secret", &format!("{rest}{}", pairs(&query))).to_uppercase(), "lazada signature");
        if rest == "/auth/token/refresh" {
            fake.refreshed.push("lazada".into());
            return Json(json!({ "code": "0", "access_token": "l-access", "refresh_token": "l-2", "expires_in": 9000 }));
        }
        if rest == "/order/items/get" {
            let id = query.iter().find(|q| q.0 == "order_id").unwrap().1.clone();
            return Json(json!({ "code": "0", "data": order(&fake, &id) }));
        }
        let payload = query.iter().find(|q| q.0 == "payload").unwrap().1.clone();
        let inner = |tag: &str| payload.split(&format!("<{tag}>")).nth(1).map(|r| r.split('<').next().unwrap().to_string());
        assert_eq!((inner("ItemId"), inner("SkuId")), (Some("301".into()), Some("302".into())));
        let (kind, value) = match inner("Price") { Some(p) => ("price", p), None => ("stock", inner("SellableQuantity").unwrap()) };
        fake.calls.push(("lazada".into(), kind.into(), value));
        return Json(json!({ "code": "0" }));
    }
    if path == "/api/v2/auth/access_token/get" {
        assert_eq!(get("sign"), sign("s-key", &format!("11{path}{}", get("timestamp"))));
        let next = format!("s-{}", fake.refreshed.len() + 2);
        fake.refreshed.push(json["refresh_token"].as_str().unwrap().into());
        return Json(json!({ "error": "", "access_token": "s-access", "refresh_token": next, "expire_in": 14400 }));
    }
    assert_eq!(get("sign"), sign("s-key", &format!("11{path}{}{}22", get("timestamp"), get("access_token"))), "shopee signature");
    match path.as_str() {
        "/api/v2/order/get_order_detail" => Json(json!({ "error": "", "response": { "order_list": [order(&fake, &get("order_sn_list"))] } })),
        "/api/v2/product/update_stock" => {
            fake.calls.push(("shopee".into(), "stock".into(), json["stock_list"][0]["seller_stock"][0]["stock"].to_string()));
            Json(json!({ "error": "", "response": { "failure_list": [] } }))
        }
        "/api/v2/product/update_price" => {
            fake.calls.push(("shopee".into(), "price".into(), json["price_list"][0]["original_price"].to_string()));
            Json(json!({ "error": "", "response": { "failure_list": [] } }))
        }
        other => panic!("unexpected {other}"),
    }
}

#[derive(Clone)]
struct Api(Router, Shared);

impl Api {
    async fn raw(&self, method: &str, path: &str, auth: &str, body: String) -> (u16, Value) {
        let request = Request::builder().method(method).uri(path).header("content-type", "application/json")
            .header("authorization", auth).body(Body::from(body)).unwrap();
        let response = self.0.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
    async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        self.raw(method, path, &format!("Bearer {ADMIN}"), body.to_string()).await
    }
    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, value) = self.call(method, path, body).await;
        assert_eq!(status, 200, "{method} {path}: {value}");
        value
    }
    /// (on hand, committed, reserved, sellable online) in the web stock.
    async fn level(&self, sku: &str) -> (i64, i64, i64, i64) {
        let l = &self.ok("GET", &format!("/api/v1/inventory/levels/{sku}"), json!({})).await[0];
        let n = |k: &str| l[k].as_i64().unwrap();
        (n("on_hand"), n("committed"), n("reserved"), n("available_online"))
    }
    async fn product(&self, sku: &str, qty: i64) {
        self.ok("POST", "/rest/V1/products", json!({ "product": { "sku": sku, "name": sku, "price": 10,
            "extension_attributes": { "stock_item": { "qty": qty } } } })).await;
    }
    async fn cart(&self, sku: &str, qty: i64) -> String {
        let id = self.ok("POST", "/rest/V1/guest-carts", json!({})).await;
        let base = format!("/rest/V1/guest-carts/{}", id.as_str().unwrap());
        self.ok("POST", &format!("{base}/items"), json!({ "cartItem": { "sku": sku, "qty": qty } })).await;
        base
    }
    async fn ship_to(&self, cart: &str) -> u16 {
        self.call("POST", &format!("{cart}/shipping-information"), json!({ "addressInformation": {
            "shipping_address": { "email": "a@example.com", "firstname": "A", "lastname": "B", "street": ["1"], "city": "H",
                "postcode": "100000", "country_id": "VN", "telephone": "09" },
            "shipping_carrier_code": "flatrate", "shipping_method_code": "flatrate" } })).await.0
    }
    async fn order(&self, cart: &str) -> (u16, Value) {
        self.call("PUT", &format!("{cart}/order"), json!({ "paymentMethod": { "method": "checkmo" } })).await
    }
    async fn shopee_says(&self, order: &str, status: &str, at: i64) -> u16 {
        let body = json!({ "code": 3, "shop_id": 22, "timestamp": at, "data": { "ordersn": order, "status": status } }).to_string();
        let auth = sign("s-key", &format!("{HOOK}|{body}"));
        self.raw("POST", "/api/v1/channels/shopee/webhook", &auth, body).await.0
    }
    fn shopee_order(&self, order: &str, status: &str, qty: i64) {
        self.1.lock().unwrap().orders.insert(order.into(), json!({ "order_sn": order, "order_status": status,
            "item_list": [{ "item_id": 101, "model_id": 102, "model_quantity_purchased": qty }] }));
    }
    fn told(&self, channel: &str, kind: &str) -> Vec<String> {
        self.1.lock().unwrap().calls.iter().filter(|c| c.0 == channel && c.1 == kind).map(|c| c.2.clone()).collect()
    }
    async fn wait_told(&self, channel: &str, kind: &str, value: &str) {
        let started = Instant::now();
        while self.told(channel, kind).last().map(String::as_str) != Some(value) {
            assert!(started.elapsed() < Duration::from_secs(20), "{channel} {kind}: wanted {value}, was told {:?}", self.told(channel, kind));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// What must hold at any time: nothing is sold twice, the sums of the open
/// reservations are the levels, and the ledger adds up to what is there.
async fn consistent() {
    let (wrong,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM inventory_levels l WHERE on_hand < committed + reserved \
         OR committed <> COALESCE((SELECT SUM(open_quantity) FROM inventory_reservations r WHERE r.variant_id = l.variant_id \
            AND r.location_id = l.location_id AND r.status = 'confirmed'), 0) \
         OR reserved <> COALESCE((SELECT SUM(open_quantity) FROM inventory_reservations r WHERE r.variant_id = l.variant_id \
            AND r.location_id = l.location_id AND r.status = 'pending'), 0) \
         OR on_hand <> COALESCE((SELECT SUM(delta_on_hand) FROM inventory_ledger g WHERE g.variant_id = l.variant_id \
            AND g.location_id = l.location_id), 0)",
    ).fetch_one(pool().unwrap()).await.unwrap();
    assert_eq!(wrong, 0, "stock does not add up");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_stock_for_web_shops_and_marketplaces() {
    let Ok(redis) = std::env::var("ERUST_REDIS_TEST_URL") else {
        eprintln!("skipped: ERUST_REDIS_TEST_URL is not set");
        return;
    };
    support::database("channels").await;
    let fake: Shared = Shared::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let answering = fake.clone();
    let server = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: String| marketplace(answering.clone(), method, uri, headers, body));
    tokio::spawn(async move { larust_support::axum::serve(listener, server).await.unwrap() });
    for (name, value) in [
        ("ADMIN_TOKEN", ADMIN), ("MODULES", "shopee,tiktok,lazada"), ("REDIS_URL", &redis),
        ("REDIS_PREFIX", &format!("test{}", std::process::id())),
        ("SHOPEE_API_URL", &base), ("SHOPEE_PARTNER_ID", "11"), ("SHOPEE_PARTNER_KEY", "s-key"), ("SHOPEE_SHOP_ID", "22"),
        ("SHOPEE_WEBHOOK_URL", HOOK), ("SHOPEE_REFRESH_TOKEN", "s-1"),
        ("TIKTOK_APP_KEY", "t-key"), ("TIKTOK_APP_SECRET", "t-secret"), ("TIKTOK_SHOP_CIPHER", "c"), ("TIKTOK_REFRESH_TOKEN", "t-1"),
        ("TIKTOK_API_URL", &format!("{base}/tiktok")), ("TIKTOK_AUTH_URL", &format!("{base}/tiktok")),
        ("LAZADA_APP_KEY", "l-key"), ("LAZADA_APP_SECRET", "l-secret"), ("LAZADA_REFRESH_TOKEN", "l-1"),
        ("LAZADA_API_URL", &format!("{base}/lazada")), ("LAZADA_AUTH_URL", &format!("{base}/lazada")),
    ] {
        std::env::set_var(name, value);
    }
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let api = Api(erust::services::store::wrap(larust_http::Router::new().merge("/rest", erust::routes::api::v1())
        .merge("/api/v1", erust::routes::api::channels()).into_axum_router(), "/rest"), fake);

    // --- 50 at once for the last one: 25 on the web, 25 in five shops' tills ---
    api.product("LAST", 1).await;
    let mut carts = Vec::new();
    for _ in 0..25 {
        carts.push(api.cart("LAST", 1).await);
    }
    let mut tills = Vec::new();
    for i in 0..5 {
        let id = api.ok("POST", "/rest/V1/pos/registers", json!({ "register": { "code": format!("t{i}"), "name": "T",
            "store_code": "default", "country_id": "VN", "stock_location": "web" } })).await;
        tills.push(api.ok("POST", &format!("/rest/V1/pos/registers/{id}/open"), json!({ "opening_amount": 0 })).await);
    }
    let mut buyers = tokio::task::JoinSet::new();
    for (i, cart) in carts.into_iter().enumerate() {
        let (web, pos, till) = (api.clone(), api.clone(), tills[i % 5].clone());
        // Straight to the order would fail without an address, so both steps.
        buyers.spawn(async move { web.ship_to(&cart).await == 200 && web.order(&cart).await.0 == 200 });
        buyers.spawn(async move {
            pos.call("POST", &format!("/rest/V1/pos/sessions/{till}/sales"), json!({ "request_id": format!("rush-{i:04}"),
                "items": [{ "sku": "LAST", "qty": 1 }], "payments": [{ "method": "cash", "amount": 10 }] })).await.0 == 200
        });
    }
    let won = buyers.join_all().await.into_iter().filter(|w| *w).count();
    assert_eq!(won, 1, "exactly one of 50 gets the last one");
    let (on_hand, committed, reserved, online) = api.level("LAST").await;
    assert_eq!((on_hand - committed, reserved, online), (0, 0, 0));
    consistent().await;

    // --- a cart's hold: 15 minutes, its own changes, and the end of it ---
    api.product("HELD", 5).await;
    let cart = api.cart("HELD", 3).await;
    assert_eq!(api.ship_to(&cart).await, 200);
    assert_eq!(api.level("HELD").await, (5, 0, 3, 2));
    assert_eq!(api.ship_to(&cart).await, 200, "the same step again holds nothing twice");
    assert_eq!(api.level("HELD").await, (5, 0, 3, 2));
    api.ok("POST", &format!("{cart}/items"), json!({ "cartItem": { "sku": "HELD", "qty": 2 } })).await;
    assert_eq!(api.ship_to(&cart).await, 200, "what it holds itself is not in its way");
    assert_eq!(api.level("HELD").await, (5, 0, 5, 0));
    assert_eq!(stock::expire_holds().await.unwrap(), 0);
    sqlx::query("UPDATE inventory_reservations SET expires_at = now() WHERE status = 'pending'").execute(pool().unwrap()).await.unwrap();
    let ended = tokio::join!(stock::expire_holds(), stock::expire_holds(), stock::expire_holds());
    assert_eq!(ended.0.unwrap() + ended.1.unwrap() + ended.2.unwrap(), 1);
    assert_eq!(api.level("HELD").await, (5, 0, 0, 5));
    let (status, id) = api.order(&cart).await;
    assert_eq!((status, api.level("HELD").await), (200, (5, 5, 0, 0)), "still there, so it can be ordered after all");
    let item = &api.ok("GET", &format!("/rest/V1/orders/{id}"), json!({})).await["items"][0]["item_id"];
    api.ok("POST", &format!("/rest/V1/order/{id}/ship"), json!({ "items": [{ "order_item_id": item, "qty": 2 }] })).await;
    assert_eq!(api.level("HELD").await, (3, 3, 0, 0), "shipping is what takes goods off the shelf");
    consistent().await;

    // --- listings ---
    api.product("TEE", 50).await;
    let listing = |channel: &str, item: &str, sku: &str, price: Value| json!({ "sku": "TEE", "channel": channel,
        "external_item_id": item, "external_sku_id": sku, "channel_price": price });
    for bad in [listing("ebay", "1", "1", json!(null)), listing("tiktok", "1", "", json!(null)), listing("lazada", "1/../2", "3", json!(null))] {
        assert_eq!(api.call("POST", "/api/v1/channels/listings", bad).await.0, 400);
    }
    let worker = tokio::spawn(inventory_worker::run());
    api.ok("POST", "/api/v1/channels/listings", listing("shopee", "101", "102", json!(150000))).await;
    api.ok("POST", "/api/v1/channels/listings", listing("tiktok", "201", "202", json!(150000))).await;
    api.ok("POST", "/api/v1/channels/listings", listing("lazada", "301", "302", json!(null))).await;
    for channel in ["shopee", "tiktok", "lazada"] {
        api.wait_told(channel, "stock", "50").await;
    }
    assert_eq!((api.told("shopee", "price"), api.told("tiktok", "price"), api.told("lazada", "price").len()),
        (vec!["150000.0".to_string()], vec!["150000".to_string()], 0));

    // --- one message five times, at once: taken from stock once ---
    api.shopee_order("S-1", "READY_TO_SHIP", 2);
    let again = tokio::join!(api.shopee_says("S-1", "READY_TO_SHIP", 1), api.shopee_says("S-1", "READY_TO_SHIP", 1),
        api.shopee_says("S-1", "READY_TO_SHIP", 1), api.shopee_says("S-1", "READY_TO_SHIP", 1), api.shopee_says("S-1", "READY_TO_SHIP", 1));
    assert_eq!(again, (200, 200, 200, 200, 200));
    // And once more with another time in it, so as another message.
    assert_eq!(api.shopee_says("S-1", "READY_TO_SHIP", 2).await, 200);
    assert_eq!(api.level("TEE").await, (50, 2, 0, 48));
    let forged = json!({ "code": 3, "shop_id": 22, "data": { "ordersn": "S-1", "status": "CANCELLED" } }).to_string();
    assert_eq!(api.raw("POST", "/api/v1/channels/shopee/webhook", &sign("guess", &forged), forged).await.0, 401);
    assert_eq!(api.raw("POST", "/api/v1/channels/ebay/webhook", "", "{}".into()).await.0, 404);

    // --- 20 orders within a second: one or two calls, with the right number ---
    api.wait_told("shopee", "stock", "48").await;
    let before = api.told("shopee", "stock").len();
    let rush = Instant::now();
    for i in 0..20 {
        api.shopee_order(&format!("R-{i}"), "READY_TO_SHIP", 1);
        assert_eq!(api.shopee_says(&format!("R-{i}"), "READY_TO_SHIP", 1).await, 200);
    }
    println!("20 orders in {:?}", rush.elapsed());
    api.wait_told("shopee", "stock", "28").await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let calls = api.told("shopee", "stock").split_off(before);
    println!("Shopee was called {} times: {calls:?}", calls.len());
    assert!(calls.len() <= 2 && calls.last().unwrap() == "28", "{calls:?}");
    for channel in ["tiktok", "lazada"] {
        assert_eq!(api.told(channel, "stock").last().unwrap(), "28", "{channel}");
    }

    // --- shipped, cancelled, partly cancelled, and answers that come late ---
    api.shopee_order("S-1", "SHIPPED", 2);
    api.shopee_says("S-1", "SHIPPED", 3).await;
    assert_eq!(api.level("TEE").await, (48, 20, 0, 28));
    api.shopee_order("S-1", "READY_TO_SHIP", 2);
    api.shopee_says("S-1", "READY_TO_SHIP", 4).await;
    assert_eq!(api.level("TEE").await, (48, 20, 0, 28), "an order does not go back");
    api.shopee_order("R-0", "CANCELLED", 1);
    api.shopee_says("R-0", "CANCELLED", 5).await;
    assert_eq!(api.level("TEE").await, (48, 19, 0, 29));
    let tiktok = |lines: usize, status: &str| json!({ "id": "T-1", "status": status,
        "line_items": vec![json!({ "product_id": "201", "sku_id": "202" }); lines] });
    let hook = |id: &str, at: i64| { let body = json!({ "type": 1, "timestamp": at, "data": { "order_id": id } }).to_string();
        (sign("t-secret", &format!("t-key{body}")), body) };
    for (at, lines, wanted) in [(1, 3, 26), (2, 1, 28)] {
        api.1.lock().unwrap().orders.insert("T-1".into(), tiktok(lines, "AWAITING_SHIPMENT"));
        let (auth, body) = hook("T-1", at);
        assert_eq!(api.raw("POST", "/api/v1/channels/tiktok/webhook", &auth, body).await.0, 200);
        assert_eq!(api.level("TEE").await.3, wanted, "{lines} units on TikTok");
    }
    consistent().await;

    // --- more sold than there is: recorded, reported, covered when goods come ---
    let unit = |status: &str| json!({ "product_id": 301, "sku_id": 302, "status": status });
    api.1.lock().unwrap().orders.insert("777".into(), json!(vec![unit("pending"); 30]));
    let body = json!({ "message_type": 0, "data": { "trade_order_id": "777" } }).to_string();
    assert_eq!(api.raw("POST", "/api/v1/channels/lazada/webhook", &sign("l-secret", &format!("l-key{body}")), body).await.0, 200);
    assert_eq!(api.level("TEE").await, (48, 48, 0, 0));
    let alert = &api.ok("GET", "/api/v1/inventory/alerts", json!({})).await[0];
    assert_eq!((&alert["kind"], &alert["quantity"], &alert["order"]), (&json!("OVERSOLD_ALERT"), &json!(2), &json!("777")));
    consistent().await;
    api.ok("POST", "/rest/V1/pos/stock/moves", json!({ "to": "web", "items": [{ "sku": "TEE", "qty": 12 }], "reason": "new goods" })).await;
    assert_eq!(api.level("TEE").await, (60, 50, 0, 10), "the missing two are covered first");
    assert_eq!(api.ok("GET", "/api/v1/inventory/alerts", json!({})).await, json!([]));

    // --- safety stock: kept from the web and marketplaces, not from shops ---
    api.ok("PUT", "/api/v1/inventory/levels/TEE/safety-stock", json!({ "qty": 4 })).await;
    assert_eq!(api.level("TEE").await, (60, 50, 0, 6));
    for channel in ["shopee", "tiktok", "lazada"] {
        api.wait_told(channel, "stock", "6").await;
    }
    api.ok("POST", &format!("/rest/V1/pos/sessions/{}/sales", tills[0]), json!({ "request_id": "over-safety",
        "items": [{ "sku": "TEE", "qty": 8 }], "payments": [{ "method": "cash", "amount": 80 }] })).await;
    assert_eq!(api.level("TEE").await, (52, 50, 0, 0));
    api.wait_told("lazada", "stock", "0").await;

    // --- a marketplace that is down: orders and numbers arrive afterwards ---
    api.1.lock().unwrap().down = true;
    api.shopee_order("LATE", "READY_TO_SHIP", 1);
    assert_eq!(api.shopee_says("LATE", "READY_TO_SHIP", 1).await, 200, "stored, so Shopee need not send it again");
    assert_eq!(api.level("TEE").await.1, 50);
    api.ok("PUT", "/api/v1/inventory/levels/TEE/safety-stock", json!({ "qty": 0 })).await;
    let started = Instant::now();
    while !api.ok("GET", "/api/v1/channels/listings", json!({})).await.as_array().unwrap().iter().all(|l| l["last_error"].is_string()) {
        assert!(started.elapsed() < Duration::from_secs(15), "errors are shown with the listings");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    api.1.lock().unwrap().down = false;
    sqlx::query("UPDATE channel_events SET next_attempt_at = now()").execute(pool().unwrap()).await.unwrap();
    for channel in ["shopee", "tiktok", "lazada"] {
        api.wait_told(channel, "stock", "1").await;
    }
    assert_eq!(api.level("TEE").await, (52, 51, 0, 1));
    consistent().await;

    // --- a worker that stops halfway: the next one finishes ---
    worker.abort();
    let _ = worker.await;
    api.ok("POST", "/rest/V1/pos/stock/moves", json!({ "to": "web", "items": [{ "sku": "TEE", "qty": 4 }], "reason": "more" })).await;
    let second = tokio::spawn(inventory_worker::run());
    api.wait_told("shopee", "stock", "5").await;
    second.abort();

    let fake = api.1.lock().unwrap();
    assert_eq!(fake.refreshed.iter().filter(|r| r.starts_with("s-")).count(), 1, "a refresh token is used once: {:?}", fake.refreshed);
}
