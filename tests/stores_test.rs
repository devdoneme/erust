use erust::services::currency;
use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{header, Request, StatusCode};
use larust_support::axum::Router;
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

const OK: StatusCode = StatusCode::OK;
const BAD: StatusCode = StatusCode::BAD_REQUEST;
const MISSING: StatusCode = StatusCode::NOT_FOUND;
const ADMIN: &str = "test-token";

struct Api(Router);

impl Api {
    async fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: String) -> (StatusCode, String, Vec<String>) {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = self.0.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
        let status = response.status();
        let cookies = response.headers().get_all(header::SET_COOKIE).iter()
            .map(|c| c.to_str().unwrap().split(';').next().unwrap().to_string()).collect();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned(), cookies)
    }

    /// `store` is the code in the REST path, "" for none.
    async fn call(&self, method: &str, store: &str, path: &str, currency: &str, body: Value) -> (StatusCode, Value) {
        let path = if store.is_empty() { format!("/rest{path}") } else { format!("/rest/{store}{path}") };
        let token = format!("Bearer {ADMIN}");
        let mut headers = vec![("content-type", "application/json"), ("authorization", token.as_str())];
        if !currency.is_empty() {
            headers.push(("content-currency", currency));
        }
        let (status, text, _) = self.send(method, &path, &headers, body.to_string()).await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn ok(&self, method: &str, store: &str, path: &str, body: Value) -> Value {
        let (status, value) = self.call(method, store, path, "", body).await;
        assert_eq!(status, OK, "{method} {store} {path}: {value}");
        value
    }

    async fn config(&self, scope: &str, id: &Value, path: &str, value: Value) -> StatusCode {
        self.call("PUT", "", "/V1/config", "", json!({ "scope": scope, "scope_id": id, "path": path, "value": value })).await.0
    }

    async fn gql(&self, headers: &[(&str, &str)], query: &str) -> Value {
        let mut all = vec![("content-type", "application/json")];
        all.extend(headers);
        serde_json::from_str(&self.send("POST", "/graphql", &all, json!({ "query": query }).to_string()).await.1).unwrap()
    }

    async fn cart(&self, store: &str, sku: &str, qty: i64) -> String {
        let id = self.ok("POST", store, "/V1/guest-carts", json!({})).await;
        let base = format!("/V1/guest-carts/{}", id.as_str().unwrap());
        self.ok("POST", store, &format!("{base}/items"), json!({ "cartItem": { "sku": sku, "qty": qty } })).await;
        base
    }
}

fn ship() -> Value {
    json!({ "addressInformation": { "shipping_address": { "email": "a@example.com", "firstname": "A",
        "lastname": "B", "street": ["1"], "city": "C", "postcode": "1", "country_id": "VN", "telephone": "1" },
        "shipping_carrier_code": "flatrate", "shipping_method_code": "flatrate" } })
}

fn cents(v: &Value) -> i64 {
    (v.as_f64().unwrap() * 100.0).round() as i64
}

#[test]
fn currency_arithmetic() {
    assert_eq!(currency::ratio(1999, 150 * currency::ONE, currency::ONE, 100), 299_900); // 2998.5 yen
    assert_eq!(currency::ratio(-1999, 150 * currency::ONE, currency::ONE, 100), -299_900);
    assert_eq!(currency::round(149, 100), 100);
    assert_eq!(currency::format(299_900, "JPY"), "¥2999");
    assert_eq!(currency::format(-1205, "EUR"), "-€12.05");
    assert_eq!(currency::format(1200, "CHF"), "CHF 12.00");
}

// One test function: the database pool and env vars are process-wide.
#[tokio::test]
async fn websites_store_views_and_currencies() {
    let db = std::env::temp_dir().join(format!("erust-stores-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&db);
    std::env::set_var("DB_CONNECTION", "sqlite");
    std::env::set_var("DB_DATABASE", &db);
    std::env::set_var("ADMIN_TOKEN", ADMIN);
    std::env::set_var("API_PREFIX", "/rest");
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    // The application as `serve` builds it.
    let app = erust::application().unwrap();
    // `Application::serve` replaces the fallback, so the test does as well.
    let api = Api(erust::http(&app).await.unwrap().fallback(|| async { StatusCode::IM_A_TEAPOT }));
    assert_eq!(api.send("GET", "/no-such-page", &[], String::new()).await.0, MISSING);
    assert_eq!(api.send("GET", "/nested/no-such-page", &[], String::new()).await.0, MISSING);

    // --- a French view on the main website, and a Japanese website ---
    let fr = api.ok("POST", "", "/V1/store/storeViews", json!({ "store": { "group_id": 1, "code": "fr", "name": "Français" } })).await;
    for code in ["fr", "all", "V1", "a-b"] {
        let body = json!({ "store": { "group_id": 1, "code": code, "name": "X" } });
        assert_eq!(api.call("POST", "", "/V1/store/storeViews", "", body).await.0, BAD, "{code}");
    }
    let japan = api.ok("POST", "", "/V1/store/websites", json!({ "website": { "code": "japan", "name": "Japan" } })).await;
    let root = api.ok("POST", "", "/V1/categories", json!({ "category": { "name": "JP Root", "parent_id": 1 } })).await["id"].clone();
    let group = api.ok("POST", "", "/V1/store/storeGroups", json!({ "group": { "website_id": japan, "code": "jp_group",
        "name": "JP", "root_category_id": root } })).await;
    let ja = api.ok("POST", "", "/V1/store/storeViews", json!({ "store": { "group_id": group, "code": "ja", "name": "日本語" } })).await;
    assert_eq!(api.call("GET", "nope", "/V1/products", "", json!({})).await.0, MISSING);

    // --- settings and rates ---
    assert_eq!(api.config("websites", &japan, "currency/options/default", json!("JPY")).await, BAD, "no rate yet");
    api.ok("PUT", "", "/V1/directory/currency/rates",
        json!({ "rates": [{ "currency_to": "JPY", "rate": 150 }, { "currency_to": "EUR", "rate": 0.9 }] })).await;
    let half = json!({ "rates": [{ "currency_to": "GBP", "rate": 0.8 }, { "currency_to": "EUR", "rate": 0 }] });
    assert_eq!(api.call("PUT", "", "/V1/directory/currency/rates", "", half).await.0, BAD);
    assert_eq!(api.config("websites", &japan, "currency/options/default", json!("JPY")).await, OK);
    assert_eq!(api.config("stores", &fr, "currency/options/allow", json!("USD,EUR,GBP")).await, OK);
    assert_eq!(api.config("websites", &japan, "currency/options/base", json!("JPY")).await, BAD, "base is global");
    assert_eq!(api.config("stores", &json!(99), "general/locale/code", json!("fr_FR")).await, BAD);
    assert_eq!(api.config("default", &json!(0), "currency/options/defualt", json!("EUR")).await, BAD, "typo");
    assert_eq!(api.config("stores", &fr, "general/locale/code", json!("fr_FR")).await, OK);
    let info = api.ok("GET", "fr", "/V1/directory/currency", json!({})).await;
    assert_eq!(info["available_currency_codes"], json!(["EUR", "USD"]), "GBP has no rate: {info}");
    let info = api.ok("GET", "ja", "/V1/directory/currency", json!({})).await;
    assert_eq!((&info["base_currency_code"], &info["default_display_currency_code"]), (&json!("USD"), &json!("JPY")));

    // --- catalog per store view and website ---
    let new = |sku: &str, price: f64| json!({ "product": { "sku": sku, "name": sku, "price": price,
        "extension_attributes": { "stock_item": { "qty": 50 } } } });
    api.ok("POST", "", "/V1/products", new("S-1", 19.99)).await;
    let saved = api.ok("POST", "fr", "/V1/products", json!({ "product": { "sku": "S-1", "name": "Sac rouge" } })).await;
    assert_eq!(saved["name"], "Sac rouge");
    assert_eq!(api.ok("GET", "", "/V1/products/S-1", json!({})).await["name"], "S-1");
    assert_eq!(api.ok("GET", "default", "/V1/products/S-1", json!({})).await["name"], "S-1");
    // Each view is searched by its own names.
    let search = |word: &str| format!("/V1/search?searchCriteria%5BfilterGroups%5D%5B0%5D%5Bfilters%5D%5B0%5D%5Bvalue%5D={word}");
    assert_eq!(api.ok("GET", "fr", &search("rouge"), json!({})).await["total_count"], 1);
    assert_eq!(api.ok("GET", "", &search("rouge"), json!({})).await["total_count"], 0);
    // Not on the Japanese website until assigned.
    assert_eq!(api.call("GET", "ja", "/V1/products/S-1", "", json!({})).await.0, MISSING);
    assert_eq!(api.ok("GET", "ja", "/V1/products", json!({})).await["total_count"], 0);
    let link = json!({ "productWebsiteLink": { "sku": "S-1", "website_id": japan } });
    api.ok("POST", "", "/V1/products/S-1/websites", link).await;
    let seen = api.ok("GET", "ja", "/V1/products/S-1", json!({})).await;
    assert_eq!((&seen["price"], &seen["price_info"]["final_price"], &seen["price_info"]["currency_code"]),
        (&json!(19.99), &json!(2999.0), &json!("JPY")));
    // The admin scope sees everything, and only admins see it.
    let (status, ..) = api.send("GET", "/rest/all/V1/products", &[], String::new()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(api.ok("GET", "all", "/V1/products", json!({})).await["total_count"], 3);
    // A product created for a store is sold on its website only.
    api.ok("POST", "ja", "/V1/products", new("J-1", 10.0)).await;
    assert_eq!(api.call("GET", "", "/V1/products/J-1", "", json!({})).await.0, MISSING);
    // Status per view.
    api.ok("POST", "fr", "/V1/products", json!({ "product": { "sku": "24-MB04", "status": 2 } })).await;
    assert_eq!(api.call("GET", "fr", "/V1/products/24-MB04", "", json!({})).await.0, MISSING);
    assert_eq!(api.call("GET", "", "/V1/products/24-MB04", "", json!({})).await.0, OK);
    api.ok("DELETE", "fr", "/V1/products/24-MB04/store-values", json!({})).await;
    assert_eq!(api.call("GET", "fr", "/V1/products/24-MB04", "", json!({})).await.0, OK);
    // Categories: own root and own names.
    api.ok("PUT", "fr", "/V1/categories/3", json!({ "category": { "name": "Équipement" } })).await;
    let tree = api.ok("GET", "fr", "/V1/categories", json!({})).await;
    assert_eq!((&tree["name"], &tree["children_data"][0]["name"]), (&json!("Default Category"), &json!("Équipement")));
    assert_eq!(api.ok("GET", "ja", "/V1/categories", json!({})).await["name"], "JP Root");
    // CMS pages: the view's own page, else the shared one.
    let page = |title: &str| json!({ "page": { "identifier": "about", "title": title, "content": "x" } });
    api.ok("POST", "", "/V1/cmsPage", page("About")).await;
    api.ok("POST", "fr", "/V1/cmsPage", page("À propos")).await;
    assert_eq!(api.ok("GET", "fr", "/V1/cmsPage/about", json!({})).await["title"], "À propos");
    assert_eq!(api.ok("GET", "ja", "/V1/cmsPage/about", json!({})).await["title"], "About");

    // --- website prices, only while the price scope is "website" ---
    let dearer = json!({ "product": { "sku": "S-1", "price": 30 } });
    assert_eq!(api.config("default", &json!(0), "catalog/price/scope", json!("1")).await, OK);
    api.ok("POST", "ja", "/V1/products", dearer).await;
    assert_eq!(api.ok("GET", "ja", "/V1/products/S-1", json!({})).await["price"], 30.0);
    assert_eq!(api.ok("GET", "", "/V1/products/S-1", json!({})).await["price"], 19.99);
    api.ok("POST", "", "/V1/catalogRules", json!({ "rule": { "name": "JP", "simple_action": "by_percent",
        "discount_amount": 50, "website_ids": [japan], "skus": ["S-1"] } })).await;
    assert_eq!(api.ok("GET", "ja", "/V1/products/S-1", json!({})).await["price_info"]["final_price"], 2250.0);
    assert_eq!(api.ok("GET", "", "/V1/products/S-1", json!({})).await["price_info"]["final_price"], 19.99);
    assert_eq!(api.config("default", &json!(0), "catalog/price/scope", Value::Null).await, OK);
    assert_eq!(api.ok("GET", "ja", "/V1/products/S-1", json!({})).await["price"], 19.99);
    api.ok("DELETE", "", "/V1/catalogRules/1", json!({})).await;

    // --- an order in yen: 3 x 19.99 USD, 10% off, 7% tax, 5.00 each to ship ---
    larust_support::orm::sqlx::query("INSERT INTO tax_rates (country_id, rate_bp) VALUES ('VN', 700)")
        .execute(larust_support::orm::pool().unwrap()).await.unwrap();
    api.ok("POST", "", "/V1/salesRules", json!({ "rule": { "name": "JP10", "simple_action": "by_percent",
        "discount_amount": 10, "website_ids": [japan] } })).await;
    let cart = api.cart("ja", "S-1", 3).await;
    api.ok("POST", "ja", &format!("{cart}/shipping-information"), ship()).await;
    let t = api.ok("GET", "ja", &format!("{cart}/totals"), json!({})).await;
    // Base: 59.97 - 6.00 + 3.78 + 15.00. Yen: 3 x 2999 - 900 + 567 + 2250.
    assert_eq!((&t["base_grand_total"], &t["grand_total"], &t["quote_currency_code"]), (&json!(72.75), &json!(10914.0), &json!("JPY")), "{t}");
    // The cart belongs to its website.
    assert_eq!(api.call("GET", "", &format!("{cart}/totals"), "", json!({})).await.0, MISSING);
    assert_eq!(api.call("PUT", "fr", &format!("{cart}/order"), "", json!({ "paymentMethod": { "method": "checkmo" } })).await.0, MISSING);
    assert_eq!(api.call("POST", "all", "/V1/guest-carts", "", json!({})).await.0, BAD);
    // Payment methods can differ per store.
    assert_eq!(api.config("websites", &japan, "payment/cashondelivery/active", json!("1")).await, OK);
    assert_eq!(api.config("stores", &ja, "payment/checkmo/active", json!("0")).await, OK);
    let order = |method: &str| json!({ "paymentMethod": { "method": method } });
    assert_eq!(api.call("PUT", "ja", &format!("{cart}/order"), "", order("checkmo")).await.0, BAD);
    let id = api.ok("PUT", "ja", &format!("{cart}/order"), order("cashondelivery")).await;
    let o = api.ok("GET", "", &format!("/V1/orders/{id}"), json!({})).await;
    assert_eq!((&o["store_id"], &o["order_currency_code"], &o["base_currency_code"], &o["base_to_order_rate"]),
        (&ja, &json!("JPY"), &json!("USD"), &json!(150.0)), "{o}");
    assert_eq!((&o["items"][0]["price"], &o["items"][0]["base_price"]), (&json!(2999.0), &json!(19.99)));
    // A later rate change does not touch the order.
    api.ok("PUT", "", "/V1/directory/currency/rates", json!({ "rates": [{ "currency_to": "JPY", "rate": 100 }] })).await;
    // Split invoices and refunds stay in whole yen and add up in both currencies.
    let one = json!({ "items": [{ "order_item_id": o["items"][0]["item_id"], "qty": 1 }] });
    for (action, document) in [("invoice", "invoices"), ("refund", "creditmemo")] {
        let mut sums = [0, 0];
        for n in 0..3 {
            let mut body = one.clone();
            if n == 0 {
                body["arguments"] = json!({ "shipping_amount": 7.77 });
            }
            let number = api.ok("POST", "", &format!("/V1/order/{id}/{action}"), body).await;
            let d = api.ok("GET", "", &format!("/V1/{document}/{number}"), json!({})).await;
            for key in ["discount_amount", "tax_amount", "shipping_amount", "grand_total"] {
                assert_eq!(cents(&d[key]) % 100, 0, "{key} in yen: {d}");
            }
            sums[0] += cents(&d["grand_total"]);
            sums[1] += cents(&d["base_grand_total"]);
        }
        assert_eq!(sums, [1_091_400, 7_275], "{action}");
    }
    assert_eq!(api.ok("GET", "", &format!("/V1/orders/{id}"), json!({})).await["status"], "closed");

    // --- currency choice ---
    let cart = api.cart("fr", "S-1", 1).await;
    let (_, t) = api.call("GET", "fr", &format!("{cart}/totals"), "EUR", json!({})).await;
    assert_eq!((&t["subtotal"], &t["base_subtotal"]), (&json!(17.99), &json!(19.99)));
    assert_eq!(api.call("GET", "fr", &format!("{cart}/totals"), "JPY", json!({})).await.0, BAD, "not allowed here");
    // The same cart in another view of the website shows that view's names.
    let items = format!("{cart}/items");
    assert_eq!(api.ok("GET", "fr", &items, json!({})).await[0]["name"], "Sac rouge");
    assert_eq!(api.ok("GET", "default", &items, json!({})).await[0]["name"], "S-1");
    // Taken off the website while in a cart: not sold.
    api.ok("POST", "fr", &format!("{cart}/shipping-information"), ship()).await;
    api.ok("DELETE", "", "/V1/products/S-1/websites/1", json!({})).await;
    assert_eq!(api.call("PUT", "fr", &format!("{cart}/order"), "", order("checkmo")).await.0, BAD);
    api.ok("POST", "", "/V1/products/S-1/websites", json!({ "productWebsiteLink": { "website_id": 1 } })).await;

    // --- GraphQL headers ---
    let query = "{ storeConfig { store_code locale } currency { available_currency_codes } availableStores { store_code }
        products(filter: { sku: { eq: \"S-1\" }, price: { from: 17.98, to: 18 } }) { items { name final_price { value currency } } } }";
    let g = api.gql(&[("store", "fr"), ("content-currency", "EUR")], query).await["data"].clone();
    assert_eq!(g["storeConfig"], json!({ "store_code": "fr", "locale": "fr_FR" }));
    assert_eq!(g["availableStores"], json!([{ "store_code": "default" }, { "store_code": "fr" }]));
    assert_eq!(g["products"]["items"], json!([{ "name": "Sac rouge", "final_price": { "value": 17.99, "currency": "EUR" } }]));
    let (status, ..) = api.send("POST", "/graphql", &[("content-type", "application/json"), ("store", "nope")],
        json!({ "query": "{ storeConfig { store_code } }" }).to_string()).await;
    assert_eq!(status, MISSING);

    // --- one account, one cart per website ---
    let account = json!({ "customer": { "email": "c@example.com", "firstname": "C", "lastname": "D" }, "password": "correct-horse" });
    api.ok("POST", "ja", "/V1/customers", account).await;
    let token = api.ok("POST", "", "/V1/integration/customer/token", json!({ "username": "c@example.com", "password": "correct-horse" })).await;
    let bearer = format!("Bearer {}", token.as_str().unwrap());
    let headers = [("content-type", "application/json"), ("authorization", bearer.as_str())];
    let item = json!({ "cartItem": { "sku": "S-1", "qty": 1 } }).to_string();
    for store in ["ja", "fr"] {
        assert_eq!(api.send("POST", &format!("/rest/{store}/V1/carts/mine"), &headers, "{}".into()).await.0, OK);
    }
    assert_eq!(api.send("POST", "/rest/ja/V1/carts/mine/items", &headers, item).await.0, OK);
    assert_eq!(api.send("GET", "/rest/fr/V1/carts/mine/items", &headers, String::new()).await.1, "[]");
    assert!(api.send("GET", "/rest/ja/V1/carts/mine/items", &headers, String::new()).await.1.contains("1999.0"));

    // --- storefront: host, cookies, switcher ---
    let home = |headers: Vec<(&'static str, String)>| {
        let api = &api;
        async move {
            let headers: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
            api.send("GET", "/", &headers, String::new()).await.1
        }
    };
    let html = home(vec![]).await;
    assert!(html.contains("$19.99") && !html.contains("J-1"), "{html}");
    assert_eq!(api.config("websites", &japan, "web/unsecure/base_url", json!("https://jp.example.com/")).await, OK);
    let html = home(vec![("host", "jp.example.com".into())]).await;
    assert!(html.contains("¥1999") && html.contains("J-1") && !html.contains("Joust"), "{html}");
    let html = home(vec![("cookie", "store=fr; currency=EUR".into())]).await;
    assert!(html.contains("Sac rouge") && html.contains("€17.99"), "{html}");
    let html = home(vec![("cookie", "store=admin; currency=XXX".into())]).await;
    assert!(html.contains("$19.99") && !html.contains("J-1"), "bad cookies are ignored: {html}");
    let (_, html, cookies) = api.send("GET", "/store", &[], String::new()).await;
    let at = html.find("name=\"_csrf_token\"").unwrap();
    let token = html[at..].split("value=\"").nth(1).unwrap().split('"').next().unwrap();
    let headers = [("cookie", cookies[0].as_str()), ("content-type", "application/x-www-form-urlencoded")];
    let (status, _, set) = api.send("POST", "/store", &headers, format!("_csrf_token={token}&store=fr")).await;
    assert_eq!((status, set.contains(&"store=fr".to_string())), (StatusCode::SEE_OTHER, true), "{set:?}");
    assert_eq!(api.send("POST", "/store", &headers, format!("_csrf_token={token}&store=admin")).await.0, MISSING);
    assert_eq!(api.send("POST", "/store", &headers, format!("_csrf_token={token}&currency=JPY")).await.0, BAD);

    // --- a disabled view is gone; a default one cannot be disabled ---
    let off = json!({ "store": { "is_active": false } });
    assert_eq!(api.call("PUT", "", "/V1/store/storeViews/1", "", off.clone()).await.0, BAD);
    api.ok("PUT", "", &format!("/V1/store/storeViews/{fr}"), off).await;
    assert_eq!(api.call("GET", "fr", "/V1/products", "", json!({})).await.0, MISSING);

    // --- a yen base currency works in whole yen throughout ---
    assert_eq!(api.config("default", &json!(0), "currency/options/base", json!("JPY")).await, OK);
    api.ok("POST", "", "/V1/products", new("Y-1", 1005.0)).await;
    api.ok("POST", "", "/V1/catalogRules", json!({ "rule": { "name": "Y", "simple_action": "by_percent", "discount_amount": 5, "skus": ["Y-1"] } })).await;
    let y = api.ok("GET", "", "/V1/products/Y-1", json!({})).await;
    assert_eq!(y["price_info"], json!({ "regular_price": 1005.0, "final_price": 955.0, "currency_code": "JPY" })); // 954.75
    let cart = api.cart("", "Y-1", 1).await;
    api.ok("POST", "", &format!("{cart}/shipping-information"), ship()).await;
    let t = api.ok("GET", "", &format!("{cart}/totals"), json!({})).await;
    assert_eq!((&t["tax_amount"], &t["grand_total"], &t["base_grand_total"]), (&json!(67.0), &json!(1027.0), &json!(1027.0))); // 66.85

    let _ = std::fs::remove_file(&db);
}
