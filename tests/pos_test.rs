//! Point of sale, on the application as `serve` builds it.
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

struct Api(Router);

impl Api {
    async fn raw(&self, method: &str, path: &str, headers: &[(&str, &str)], body: String) -> (StatusCode, Option<String>, String) {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = self.0.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
        let status = response.status();
        let cookie = response.headers().get("set-cookie").map(|c| c.to_str().unwrap().split(';').next().unwrap().to_string());
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, cookie, String::from_utf8_lossy(&bytes).into_owned())
    }
    async fn call(&self, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        let bearer = format!("Bearer {token}");
        let headers = [("content-type", "application/json"), ("authorization", bearer.as_str())];
        let (status, _, body) = self.raw(method, &format!("/rest/V1/{path}"), &headers, body.to_string()).await;
        (status, serde_json::from_str(&body).unwrap_or(Value::Null))
    }
    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, value) = self.call(method, path, ADMIN, body).await;
        assert_eq!(status, OK, "{method} {path}: {value}");
        value
    }
    async fn stock(&self, sku: &str) -> i64 {
        self.ok("GET", &format!("products/{sku}"), json!({})).await["extension_attributes"]["stock_item"]["qty"].as_i64().unwrap()
    }
}

fn sale(id: &str, items: Value, payments: Value) -> Value {
    json!({ "request_id": id, "items": items, "payments": payments })
}

async fn count(table: &'static str) -> i64 {
    let query = format!("SELECT COUNT(*) FROM {table}");
    sqlx::query_as::<_, (i64,)>(sqlx::AssertSqlSafe(query)).fetch_one(pool().unwrap()).await.unwrap().0
}

#[tokio::test]
async fn registers_sales_returns_and_the_drawer() {
    support::database("pos").await;
    std::env::set_var("ADMIN_TOKEN", ADMIN);
    std::env::set_var("API_PREFIX", "/rest");
    std::env::set_var("SESSION_SECURE_COOKIE", "false");
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let app = erust::application().unwrap();
    let api = Api(erust::http(&app).await.unwrap());
    let none = || json!({});
    sqlx::query("INSERT INTO tax_rates (country_id, rate_ppm) VALUES ('VN', 100000)").execute(pool().unwrap()).await.unwrap();
    api.ok("POST", "products", json!({ "product": { "sku": "CUP", "name": "Cup", "price": 10,
        "extension_attributes": { "stock_item": { "qty": 5 } },
        "custom_attributes": [{ "attribute_code": "barcode", "value": "8930001" }] } })).await;

    // --- registers and one open session each ---
    let register = json!({ "register": { "code": "front", "name": "Front", "store_code": "default", "country_id": "vn" } });
    assert_eq!(api.call("POST", "pos/registers", "", register.clone()).await.0, StatusCode::UNAUTHORIZED);
    let till = api.ok("POST", "pos/registers", register.clone()).await;
    let open = format!("pos/registers/{till}/open");
    assert_eq!(api.call("POST", &open, ADMIN, json!({ "opening_amount": -1 })).await.0, BAD);
    let session = api.ok("POST", &open, json!({ "opening_amount": 100 })).await;
    assert_eq!(api.call("POST", &open, ADMIN, json!({ "opening_amount": 100 })).await.0, BAD, "already open");
    assert_eq!(api.call("POST", "pos/registers", ADMIN, register).await.0, BAD, "not while open");
    let at = |action: &str| format!("pos/sessions/{session}/{action}");

    // --- finding products ---
    let find = |q: &str| format!("pos/products?register_id={till}&q={q}");
    let scanned = api.ok("GET", &find("8930001"), none()).await;
    assert_eq!((&scanned["exact"], &scanned["items"][0]["sku"]), (&json!(true), &json!("CUP")));
    assert_eq!(api.ok("GET", &find("duffle"), none()).await["items"][0]["price"], 34.0);
    assert_eq!(api.ok("GET", &find("%25"), none()).await["items"], json!([]), "no wildcards");

    // --- a preview changes nothing ---
    let two = json!([{ "sku": "CUP", "qty": 1 }, { "sku": "CUP", "qty": 1 }]);
    let shown = api.ok("POST", &at("preview"), sale("preview-1", two.clone(), json!([]))).await;
    assert_eq!((&shown["grand_total"], &shown["tax_amount"]), (&json!(22.0), &json!(2.0)));
    assert_eq!((api.stock("CUP").await, count("sales_orders").await, count("quotes").await), (5, 0, 0));
    assert_eq!(api.call("POST", &at("preview"), ADMIN, sale("preview-2", json!([{ "sku": "CUP", "qty": 6 }]), json!([]))).await.0, BAD);
    assert_eq!(api.call("POST", &at("preview"), ADMIN, sale("preview-3", json!([]), json!([]))).await.0, BAD);

    // --- payments that do not fit leave nothing behind ---
    let pay = |list: &[(&str, f64)]| -> Value { list.iter().map(|(m, a)| json!({ "method": m, "amount": a })).collect() };
    for (n, bad) in [pay(&[]), pay(&[("cash", 21.99)]), pay(&[("card", 22.01)]), pay(&[("card", 23.0), ("cash", 1.0)]),
        pay(&[("cash", 11.0), ("cash", 11.0)]), pay(&[("gold", 22.0)]), pay(&[("cash", -22.0)])].into_iter().enumerate() {
        let id = format!("bad-sale-{n}");
        assert_eq!(api.call("POST", &at("sales"), ADMIN, sale(&id, two.clone(), bad.clone())).await.0, BAD, "{bad}");
    }
    let mut stale = sale("stale-total", two.clone(), pay(&[("cash", 22.0)]));
    stale["grand_total"] = json!(20);
    assert_eq!(api.call("POST", &at("sales"), ADMIN, stale).await.0, BAD, "the price changed");
    assert_eq!((api.stock("CUP").await, count("sales_orders").await), (5, 0));

    // --- sold once, however often it is sent ---
    let mixed = sale("sale-0001", two.clone(), pay(&[("card", 12.0), ("cash", 20.0)]));
    let sales = at("sales");
    let (a, b) = tokio::join!(api.call("POST", &sales, ADMIN, mixed.clone()), api.call("POST", &sales, ADMIN, mixed.clone()));
    assert_eq!((a.0, b.0), (OK, OK), "{a:?} {b:?}");
    assert_eq!(a.1, b.1);
    let receipt = a.1;
    assert_eq!((&receipt["change"], &receipt["status"], &receipt["cashier"]), (&json!(10.0), &json!("complete"), &json!("api")));
    assert_eq!(receipt["payments"], json!([{ "method": "card", "amount": 12.0, "reference": "" }, { "method": "cash", "amount": 10.0, "reference": "" }]));
    assert_eq!((api.stock("CUP").await, count("pos_sales").await), (3, 1));
    let order = &receipt["order_id"];
    let saved = api.ok("GET", &format!("orders/{order}"), none()).await;
    assert_eq!((&saved["shipping_method"], &saved["shipping_amount"]), (&json!("pos_instore"), &json!(0.0)));

    // Two tills want the last three; only one sale fits.
    let three = |id: &str| sale(id, json!([{ "sku": "CUP", "qty": 2 }]), pay(&[("cash", 22.0)]));
    let (a, b) = tokio::join!(api.call("POST", &sales, ADMIN, three("race-0001")), api.call("POST", &sales, ADMIN, three("race-0002")));
    assert!((a.0 == OK) != (b.0 == OK), "{a:?} {b:?}");
    assert_eq!(api.stock("CUP").await, 1);

    // --- a customer keeps their web cart, and a coupon works ---
    api.call("POST", "customers", "", json!({ "password": "password-123",
        "customer": { "email": "c@example.com", "firstname": "C", "lastname": "D" } })).await;
    let shopper = api.call("POST", "integration/customer/token", "",
        json!({ "username": "c@example.com", "password": "password-123" })).await.1;
    let shopper = shopper.as_str().unwrap();
    assert_eq!(api.call("POST", "carts/mine", shopper, none()).await.0, OK);
    let mut bought = sale("sale-0002", json!([{ "sku": "24-MB01", "qty": 1 }]), pay(&[("transfer", 29.92)]));
    bought["customer_email"] = json!("c@example.com");
    bought["coupon_code"] = json!("H20");
    let second = api.ok("POST", &at("sales"), bought).await;
    assert_eq!((&second["discount_amount"], &second["grand_total"]), (&json!(-6.8), &json!(29.92)));
    assert_eq!(api.call("GET", "carts/mine/items", shopper, none()).await.1, json!([]));
    let web = json!({ "paymentMethod": { "method": "pos" } });
    assert_ne!(api.call("PUT", "carts/mine/order", shopper, web).await.0, OK);

    // --- returns ---
    let item = &receipt["items"][0]["item_id"];
    let back = |id: &str, qty: i64, method: &str, restock: bool| json!({ "request_id": id, "order_id": order,
        "items": [{ "order_item_id": item, "qty": qty }], "method": method, "restock": restock });
    let refunds = at("refunds");
    for _ in 0..2 {
        let r = api.ok("POST", &refunds, back("back-0001", 1, "cash", true)).await;
        assert_eq!((r["refunds"].as_array().unwrap().len(), &r["refunds"][0]["amount"]), (1, &json!(11.0)));
    }
    assert_eq!(api.stock("CUP").await, 2);
    assert_eq!(api.call("POST", &refunds, ADMIN, back("back-0002", 2, "cash", true)).await.0, BAD, "only one is left");
    assert_eq!(api.ok("POST", &refunds, back("back-0003", 1, "card", false)).await["status"], "closed");
    assert_eq!(api.stock("CUP").await, 2, "broken goods stay out");

    // --- the drawer: 100 + 10 + 22 - 11 - 50 ---
    let cash = |amount: f64| json!({ "amount": amount, "reason": "Bank" });
    assert_eq!(api.call("POST", &at("cash"), ADMIN, cash(-121.01)).await.0, BAD);
    api.ok("POST", &at("cash"), cash(-50.0)).await;
    let report = api.ok("GET", &format!("pos/sessions/{session}"), none()).await;
    assert_eq!((&report["expected_cash"], &report["sales_count"]), (&json!(71.0), &json!(3)));
    assert_eq!(report["payments"], json!({ "card": 12.0, "cash": 32.0, "transfer": 29.92 }));
    assert_eq!(report["refunds"], json!({ "card": 11.0, "cash": 11.0, "transfer": 0.0 }));
    let closed = api.ok("POST", &at("close"), json!({ "counted_amount": 70.5 })).await;
    assert_eq!((&closed["difference"], &closed["closed_by"]), (&json!(-0.5), &json!("api")));
    assert_eq!(api.call("POST", &sales, ADMIN, three("too-late-1")).await.0, BAD);
    assert_eq!(api.call("POST", &at("close"), ADMIN, json!({ "counted_amount": 1 })).await.0, BAD);

    // --- the screen, for a cashier who may do nothing else ---
    erust::services::admin::save("mai", "password-123".into(), "Erust_Pos::sell").await.unwrap();
    let form = "application/x-www-form-urlencoded";
    let (_, cookie, page) = api.raw("GET", "/admin/login", &[], String::new()).await;
    let field = page.split("name=\"_csrf_token\" value=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    let cookie = cookie.unwrap();
    let login = format!("_csrf_token={field}&username=mai&password=password-123");
    let (status, fresh, _) = api.raw("POST", "/admin/login", &[("cookie", &cookie), ("content-type", form)], login).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let cookie = fresh.unwrap_or(cookie);
    let (status, _, page) = api.raw("GET", "/pos", &[("cookie", &cookie)], String::new()).await;
    assert_eq!(status, OK, "{page}");
    let csrf = page.split("data-csrf=\"").nth(1).unwrap().split('"').next().unwrap();
    let json_type = ("content-type", "application/json");
    let open = format!("/pos/api/registers/{till}/open");
    let body = json!({ "opening_amount": 5 }).to_string();
    assert_ne!(api.raw("POST", &open, &[("cookie", &cookie), json_type], body.clone()).await.0, OK, "needs the CSRF token");
    let trusted = [("cookie", cookie.as_str()), json_type, ("x-csrf-token", csrf)];
    let (status, _, id) = api.raw("POST", &open, &trusted, body.clone()).await;
    assert_eq!(status, OK, "{id}");
    let (_, _, report) = api.raw("GET", &format!("/pos/api/sessions/{id}"), &trusted, String::new()).await;
    assert!(report.contains("\"opened_by\":\"mai\""), "{report}");
    let setup = json!({ "register": { "code": "x", "name": "X", "store_code": "default", "country_id": "VN" } });
    assert_eq!(api.raw("POST", "/pos/api/registers", &trusted, setup.to_string()).await.0, StatusCode::FORBIDDEN);
    assert_eq!(api.raw("GET", "/pos/api/../orders/1", &trusted, String::new()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(api.raw("GET", "/pos/api/registers", &[], String::new()).await.0, StatusCode::UNAUTHORIZED);
    let (status, _, page) = api.raw("GET", &format!("/pos/receipt/{order}"), &trusted, String::new()).await;
    assert!(status == OK && page.contains("2 x Cup") && page.contains("$22.00"), "{page}");
}
