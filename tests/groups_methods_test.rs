mod support;

use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{Request, StatusCode};
use larust_support::axum::Router;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

const OK: StatusCode = StatusCode::OK;
const BAD: StatusCode = StatusCode::BAD_REQUEST;
const ADMIN: &str = "test-token";

struct Api(Router);

impl Api {
    async fn call(&self, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if !token.is_empty() {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = self.0.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn ok(&self, method: &str, path: &str, token: &str, body: Value) -> Value {
        let (status, value) = self.call(method, path, token, body).await;
        assert_eq!(status, OK, "{method} {path}: {value}");
        value
    }

    async fn gql(&self, token: &str, query: &str) -> Value {
        self.ok("POST", "/graphql", token, json!({ "query": query })).await
    }

    async fn product(&self, sku: &str, price: f64) {
        self.ok("POST", "/V1/products", ADMIN, json!({ "product": { "sku": sku, "name": sku, "price": price,
            "extension_attributes": { "stock_item": { "qty": 100 } } } })).await;
    }

    async fn guest(&self, sku: &str, qty: i64) -> (String, Value) {
        let id = self.ok("POST", "/V1/guest-carts", "", json!({})).await;
        let base = format!("/V1/guest-carts/{}", id.as_str().unwrap());
        let item = self.ok("POST", &format!("{base}/items"), "", json!({ "cartItem": { "sku": sku, "qty": qty } })).await;
        (base, item)
    }
}

fn ship_to(country: &str, carrier: &str, method: &str) -> Value {
    json!({ "addressInformation": { "shipping_address": { "email": "a@example.com", "firstname": "A",
        "lastname": "B", "street": ["1"], "city": "C", "postcode": "100", "country_id": country, "telephone": "1" },
        "shipping_carrier_code": carrier, "shipping_method_code": method } })
}

fn pay(method: &str) -> Value {
    json!({ "paymentMethod": { "method": method } })
}

// One test function: the database pool and env vars are process-wide.
#[tokio::test]
async fn groups_methods_and_customer_graphql() {
    support::database("groups_methods").await;
    std::env::set_var("ADMIN_TOKEN", ADMIN);
    std::env::set_var("SHIPPING_METHODS", "flatrate,tablerate,freeshipping");
    std::env::set_var("PAYMENT_METHODS", "checkmo,purchaseorder");
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    erust::services::methods::validate().unwrap();
    let api = Api(erust::routes::api::v1()
        .post("/graphql", erust::controllers::graphql_controller::handle)
        .into_axum_router());
    api.product("G-1", 100.0).await;

    // --- customers in a group ---
    let account = json!({ "customer": { "email": "w@example.com", "firstname": "W", "lastname": "H" },
        "password": "correct-horse" });
    let customer = api.ok("POST", "/V1/customers", "", account).await["id"].clone();
    let login = r#"mutation { generateCustomerToken(email: "w@example.com", password: "correct-horse") { token } }"#;
    let token = api.gql("", login).await["data"]["generateCustomerToken"]["token"].as_str().unwrap().to_string();
    assert_eq!(api.ok("GET", "/V1/customers/me", &token, json!({})).await["group_id"], 1);
    let move_to = format!("/V1/customers/{customer}/group");
    assert_eq!(api.call("PUT", &move_to, &token, json!({ "group_id": 2 })).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(api.call("PUT", &move_to, ADMIN, json!({ "group_id": 99 })).await.0, BAD);
    api.ok("PUT", &move_to, ADMIN, json!({ "group_id": 2 })).await;

    let tier = |group: &str, qty: i64, kind: &str, price: f64| json!({ "sku": "G-1", "customer_group": group,
        "quantity": qty, "price_type": kind, "price": price });
    api.ok("POST", "/V1/products/tier-prices", ADMIN, json!({ "prices": [
        tier("ALL GROUPS", 5, "discount", 10.0), tier("Wholesale", 1, "fixed", 70.0)] })).await;
    // One bad price keeps the whole request out.
    assert_eq!(api.call("POST", "/V1/products/tier-prices", ADMIN, json!({ "prices": [
        tier("ALL GROUPS", 1, "fixed", 1.0), tier("Nobody", 1, "fixed", 1.0)] })).await.0, BAD);
    let stored = api.ok("POST", "/V1/products/tier-prices-information", ADMIN, json!({ "skus": ["G-1"] })).await;
    assert_eq!(stored.as_array().unwrap().len(), 2, "{stored}");

    // Guests get the quantity price only from five units on.
    let (base, item) = api.guest("G-1", 4).await;
    assert_eq!(item["price"], 100.0);
    let path = format!("{base}/items/{}", item["item_id"]);
    assert_eq!(api.ok("PUT", &path, "", json!({ "cartItem": { "qty": 5 } })).await["price"], 90.0);
    assert_eq!(api.call("PUT", &path, "", json!({ "cartItem": { "qty": 101 } })).await.0, BAD, "stock");
    let (other, _) = api.guest("G-1", 1).await;
    let foreign = format!("{other}/items/{}", item["item_id"]);
    assert_eq!(api.call("PUT", &foreign, "", json!({ "cartItem": { "qty": 1 } })).await.0, StatusCode::NOT_FOUND);
    assert_eq!(api.call("DELETE", &foreign, "", json!({})).await.0, StatusCode::NOT_FOUND);
    api.ok("DELETE", &path, "", json!({})).await;
    assert_eq!(api.ok("GET", &format!("{base}/items"), "", json!({})).await, json!([]));

    // Wholesale customers get their own price, and rules can target a group.
    let cart = api.gql(&token, "{ customerCart { id } }").await;
    assert_eq!(cart["data"]["customerCart"]["id"], "mine", "{cart}");
    let add = r#"mutation { addSimpleProductsToCart(input: { cart_id: "mine",
        cart_items: [{ data: { sku: "G-1", quantity: 1 } }] }) { cart { items { id } prices { subtotal { value } } } } }"#;
    let added = api.gql(&token, add).await;
    assert_eq!(added["data"]["addSimpleProductsToCart"]["cart"]["prices"]["subtotal"]["value"], 70.0, "{added}");
    assert!(api.gql("", add).await["errors"].is_array(), "'mine' needs a token");
    let subtotal = "{ cart(cart_id: \"mine\") { prices { subtotal { value } discount { value } } } }";
    let rule = |action: &str, amount: i64| json!({ "rule": { "name": "W", "simple_action": action,
        "discount_amount": amount, "customer_group_ids": [2] } });
    api.ok("POST", "/V1/catalogRules", ADMIN, rule("to_fixed", 60)).await;
    api.ok("POST", "/V1/salesRules", ADMIN, rule("by_fixed", 5)).await;
    let prices = api.gql(&token, subtotal).await["data"]["cart"]["prices"].clone();
    assert_eq!((&prices["subtotal"]["value"], &prices["discount"]["value"]), (&json!(60.0), &json!(-5.0)));
    let totals = api.ok("GET", &format!("{other}/totals"), "", json!({})).await;
    assert_eq!((&totals["subtotal"], &totals["discount_amount"]), (&json!(100.0), &json!(0.0)));
    // A new group is covered by unrestricted rules straight away.
    api.ok("POST", "/V1/catalogRules", ADMIN,
        json!({ "rule": { "name": "All", "simple_action": "to_fixed", "discount_amount": 95 } })).await;
    let vip = api.ok("POST", "/V1/customerGroups", ADMIN, json!({ "group": { "code": "VIP" } })).await["id"].clone();
    api.ok("PUT", &move_to, ADMIN, json!({ "group_id": vip })).await;
    assert_eq!(api.gql(&token, subtotal).await["data"]["cart"]["prices"]["subtotal"]["value"], 95.0);

    // --- groups are renamed and deleted ---
    let group = |id: &Value| format!("/V1/customerGroups/{id}");
    api.ok("PUT", &group(&vip), ADMIN, json!({ "group": { "code": "Khách quý" } })).await;
    assert_eq!(api.call("PUT", &group(&json!(0)), ADMIN, json!({ "group": { "code": "x" } })).await.0, StatusCode::NOT_FOUND);
    assert_eq!(api.call("PUT", &group(&vip), ADMIN, json!({ "group": { "code": "wholesale" } })).await.0, BAD, "taken");
    assert_eq!(api.call("DELETE", &group(&json!(1)), ADMIN, json!({})).await.0, BAD);
    assert_eq!(api.call("DELETE", &group(&json!(2)), ADMIN, json!({})).await.0, BAD, "a rule is for it");
    let groups = api.ok("GET", "/V1/customerGroups/search", ADMIN, json!({})).await;
    let quy = groups["items"].as_array().unwrap().iter().find(|g| g["id"] == vip).unwrap().clone();
    assert_eq!((&quy["code"], &quy["customers"]), (&json!("Khách quý"), &json!(1)));
    api.ok("DELETE", &group(&vip), ADMIN, json!({})).await;
    assert_eq!(api.ok("GET", "/V1/customers/me", &token, json!({})).await["group_id"], 1, "moved to General");

    // --- shipping methods ---
    let rates = |rows: Value| json!({ "rates": rows });
    let rate = |country: &str, min: f64, price: f64| json!({ "country_id": country, "postcode": "*", "min_subtotal": min, "price": price });
    api.ok("PUT", "/V1/shipping/tablerates", ADMIN,
        rates(json!([rate("*", 0.0, 20.0), rate("VN", 0.0, 9.0), rate("VN", 150.0, 3.0)]))).await;
    let twice = rates(json!([rate("VN", 0.0, 1.0), rate("vn", 0.0, 2.0)]));
    assert_eq!(api.call("PUT", "/V1/shipping/tablerates", ADMIN, twice).await.0, BAD);
    let (base, item) = api.guest("G-1", 1).await; // 95.00
    let estimate = |country: &str| json!({ "address": { "country_id": country } });
    let path = format!("{base}/estimate-shipping-methods");
    let offered = api.ok("POST", &path, "", estimate("US")).await;
    assert_eq!(offered.as_array().unwrap().len(), 2, "not enough for free shipping: {offered}");
    assert_eq!(offered[1]["amount"], 20.0);
    assert_eq!(api.ok("POST", &path, "", estimate("VN")).await[1]["amount"], 9.0);
    // A part of a postcode is nearer than the whole country, and the longer part nearer still.
    let near = |postcode: &str, price: f64| json!({ "country_id": "VN", "postcode": postcode, "min_subtotal": 0.0, "price": price });
    let all = [rate("*", 0.0, 20.0), rate("VN", 0.0, 9.0), rate("VN", 150.0, 3.0)];
    api.ok("PUT", "/V1/shipping/tablerates", ADMIN, rates(json!([all[0], all[1], all[2], near("7*", 5.0), near("700*", 4.0), near("70001", 1.0)]))).await;
    for (postcode, price) in [("70001", 1.0), ("70002", 4.0), ("71000", 5.0), ("10000", 9.0)] {
        let to = json!({ "address": { "country_id": "VN", "postcode": postcode } });
        assert_eq!(api.ok("POST", &path, "", to).await[1]["amount"], price, "{postcode}");
    }
    api.ok("PUT", "/V1/shipping/tablerates", ADMIN, rates(json!(all))).await;
    let info = format!("{base}/shipping-information");
    assert_eq!(api.call("POST", &info, "", ship_to("VN", "freeshipping", "freeshipping")).await.0, BAD);
    let saved = api.ok("POST", &info, "", ship_to("VN", "tablerate", "bestway")).await;
    assert_eq!(saved["totals"]["shipping_amount"], 9.0);
    // Two units pass 150.00 and 100.00: a cheaper row, and free shipping.
    let line = format!("{base}/items/{}", item["item_id"]);
    api.ok("PUT", &line, "", json!({ "cartItem": { "qty": 2 } })).await;
    assert_eq!(api.ok("GET", &format!("{base}/totals"), "", json!({})).await["shipping_amount"], 3.0);
    api.ok("POST", &info, "", ship_to("VN", "freeshipping", "freeshipping")).await;
    // Falling below the threshold blocks the order rather than changing its price.
    api.ok("PUT", &line, "", json!({ "cartItem": { "qty": 1 } })).await;
    let order = format!("{base}/order");
    assert_eq!(api.call("PUT", &order, "", pay("checkmo")).await.0, BAD);
    api.ok("POST", &info, "", ship_to("VN", "tablerate", "bestway")).await;

    // --- payment methods ---
    assert_eq!(api.call("PUT", &order, "", pay("banktransfer")).await.0, BAD, "not enabled");
    assert_eq!(api.call("PUT", &order, "", pay("free")).await.0, BAD, "not free of charge");
    assert_eq!(api.call("PUT", &order, "", pay("purchaseorder")).await.0, BAD, "needs a number");
    let id = api.ok("PUT", &order, "",
        json!({ "paymentMethod": { "method": "purchaseorder", "po_number": "PO-7" } })).await;
    let placed = api.ok("GET", &format!("/V1/orders/{id}"), ADMIN, json!({})).await;
    assert_eq!(placed["payment"]["po_number"], "PO-7");
    assert_eq!(placed["shipping_method"], "tablerate_bestway");
    assert_eq!(placed["grand_total"], 104.0);

    // --- the settings of payment methods ---
    let set = |path: &str, value: &str| {
        let body = json!({ "scope": "default", "scope_id": 0, "path": format!("payment/{path}"), "value": value });
        let api = &api;
        async move { api.call("PUT", "/V1/config", ADMIN, body).await.0 }
    };
    for (path, value) in [
        ("checkmo/instructions", "x"), ("banktransfer/payable_to", "x"), ("checkmo/specificcountry", "VN,XX"), ("free/min_order_total", "1"),
        ("checkmo/order_status", "complete"), ("free/order_status", "complete"), ("checkmo/title", " "), ("paypal/active", "1"), ("checkmo/min_order_total", "-1"),
    ] {
        assert_eq!(set(path, value).await, BAD, "{path}");
    }
    for (path, value) in [
        ("banktransfer/active", "1"), ("banktransfer/title", "Bank <b>"), ("banktransfer/instructions", "Account 1\nBank <i>"), ("banktransfer/sort_order", "5"),
        ("purchaseorder/sort_order", "9"), ("purchaseorder/min_order_total", "150"), ("checkmo/max_order_total", "150"), ("checkmo/sort_order", "7"),
        ("checkmo/allowspecific", "1"), ("checkmo/specificcountry", "US,VN"), ("cashondelivery/active", "1"), ("cashondelivery/allowspecific", "1"),
    ] {
        assert_eq!(set(path, value).await, OK, "{path}");
    }
    let codes = |v: Value| v.as_array().unwrap().iter().map(|m| m["code"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let (base, _) = api.guest("G-1", 1).await;
    let offered = format!("{base}/payment-methods");
    assert_eq!(codes(api.ok("GET", &offered, "", Value::Null).await), ["banktransfer"], "no country yet");
    api.ok("POST", &format!("{base}/shipping-information"), "", ship_to("VN", "flatrate", "flatrate")).await;
    let all = api.ok("GET", &offered, "", Value::Null).await;
    assert_eq!(all[0]["title"], "Bank <b>");
    assert_eq!(codes(all), ["banktransfer", "checkmo"], "one only for other countries, one only from 150");
    let order = format!("{base}/order");
    assert_eq!(api.call("PUT", &order, "", pay("cashondelivery")).await.0, BAD, "nowhere");
    assert_eq!(api.call("PUT", &order, "", json!({ "paymentMethod": { "method": "purchaseorder", "po_number": "1" } })).await.0, BAD, "too little");
    api.ok("POST", &format!("{base}/shipping-information"), "", ship_to("DE", "flatrate", "flatrate")).await;
    assert_eq!(api.call("PUT", &order, "", pay("checkmo")).await.0, BAD, "not from there");
    let id = api.ok("PUT", &order, "", pay("banktransfer")).await;
    assert_eq!(set("banktransfer/instructions", "Changed").await, OK);
    let placed = api.ok("GET", &format!("/V1/orders/{id}"), ADMIN, json!({})).await;
    assert_eq!(placed["status"], "pending");
    let info = placed["extension_attributes"]["payment_additional_info"].as_array().unwrap();
    assert!(info.contains(&json!({ "key": "instructions", "value": "Account 1\nBank <i>" })), "as it was: {placed}");
    let (base, _) = api.guest("G-1", 2).await;
    api.ok("POST", &format!("{base}/shipping-information"), "", ship_to("VN", "flatrate", "flatrate")).await;
    assert_eq!(codes(api.ok("GET", &format!("{base}/payment-methods"), "", Value::Null).await), ["banktransfer", "purchaseorder"]);

    // Nothing to pay: only `free`, invoiced at once if so wished.
    api.product("G-0", 0.0).await;
    api.ok("PUT", "/V1/config", ADMIN, json!({ "scope": "default", "scope_id": 0, "path": "carriers/freeshipping/free_shipping_subtotal", "value": "0" })).await;
    for (status, invoices) in [("pending", 0), ("processing", 1)] {
        assert_eq!(set("free/order_status", status).await, OK);
        let (base, _) = api.guest("G-0", 1).await;
        api.ok("POST", &format!("{base}/shipping-information"), "", ship_to("VN", "freeshipping", "freeshipping")).await;
        assert_eq!(codes(api.ok("GET", &format!("{base}/payment-methods"), "", Value::Null).await), ["free"]);
        assert_eq!(api.call("PUT", &format!("{base}/order"), "", pay("banktransfer")).await.0, BAD);
        let id = api.ok("PUT", &format!("{base}/order"), "", pay("free")).await;
        assert_eq!(api.ok("GET", &format!("/V1/orders/{id}"), ADMIN, json!({})).await["status"], status);
        let query = "SELECT COUNT(*) FROM sales_invoices WHERE order_id = $1";
        let (count,): (i64,) = sqlx::query_as(query).bind(id.as_i64()).fetch_one(pool().unwrap()).await.unwrap();
        assert_eq!(count, invoices);
    }
    assert_eq!(set("free/active", "0").await, OK);
    let (base, _) = api.guest("G-0", 1).await;
    api.ok("POST", &format!("{base}/shipping-information"), "", ship_to("VN", "freeshipping", "freeshipping")).await;
    assert_eq!(api.ok("GET", &format!("{base}/payment-methods"), "", Value::Null).await, json!([]));
    for path in ["checkmo/allowspecific", "checkmo/max_order_total"] {
        assert_eq!(set(path, "0").await, OK);
    }

    // --- a customer buys through GraphQL ---
    let item = added["data"]["addSimpleProductsToCart"]["cart"]["items"][0]["id"].clone();
    let update = api.gql(&token, &format!("mutation {{ updateCartItems(input: {{ cart_id: \"mine\",
        cart_items: [{{ cart_item_id: {item}, quantity: 3 }}] }}) {{ cart {{ items {{ quantity }} }} }} }}")).await;
    assert_eq!(update["data"]["updateCartItems"]["cart"]["items"][0]["quantity"], 3, "{update}");
    let coupon = api.gql(&token, r#"mutation { applyCouponToCart(input: { cart_id: "mine", coupon_code: "H20" })
        { cart { prices { discount { value } } } } }"#).await;
    assert_eq!(coupon["data"]["applyCouponToCart"]["cart"]["prices"]["discount"]["value"], -57.0, "{coupon}");
    let shipped = api.gql(&token, r#"mutation { setShippingInformationOnCart(input: { cart_id: "mine",
        email: "w@example.com", carrier_code: "flatrate", method_code: "flatrate", address: { firstname: "W",
        lastname: "H", street: ["1"], city: "C", postcode: "1", country_code: "VN", telephone: "1" } })
        { cart { prices { grand_total { value } } } } }"#).await;
    assert_eq!(shipped["data"]["setShippingInformationOnCart"]["cart"]["prices"]["grand_total"]["value"], 243.0, "{shipped}");
    let done = api.gql(&token, r#"mutation { placeOrder(input: { cart_id: "mine",
        payment_method: { code: "checkmo" } }) { order { order_number } } }"#).await;
    let number = done["data"]["placeOrder"]["order"]["order_number"].clone();
    assert!(number.is_string(), "{done}");
    let me = api.gql(&token, "{ customer { email orders { items { number grand_total { value } } } } }").await;
    assert_eq!(me["data"]["customer"]["orders"]["items"], json!([{ "number": number, "grand_total": { "value": 243.0 } }]));
    assert!(api.gql("", "{ customer { email } }").await["errors"].is_array());
    // Slow password checks cannot be stacked in one request.
    let many: String = (0..5).map(|i| format!("a{i}: generateCustomerToken(email: \"x\", password: \"y\") {{ token }} ")).collect();
    assert!(api.gql("", &format!("mutation {{ {many} }}")).await["errors"][0]["message"].as_str().unwrap().contains("complex"));

    // --- catalog filters ---
    let gear = "/V1/categories/3/products";
    api.ok("POST", gear, ADMIN, json!({ "productLink": { "sku": "G-1" } })).await;
    api.ok("POST", gear, ADMIN, json!({ "productLink": { "sku": "24-MB01" } })).await;
    let list = api.gql("", "{ products(filter: { category_id: { eq: 2 } }, sort: { price: DESC })
        { total_count items { sku } } }").await;
    assert_eq!(list["data"]["products"], json!({ "total_count": 2, "items": [{ "sku": "G-1" }, { "sku": "24-MB01" }] }), "{list}");
    let list = api.gql("", "{ products(filter: { price: { from: 33, to: 95 } }, pageSize: 1) { total_count items { sku } } }").await;
    assert_eq!(list["data"]["products"], json!({ "total_count": 2, "items": [{ "sku": "24-MB01" }] }), "{list}");

    std::env::set_var("SHIPPING_METHODS", "flatrat");
    assert!(erust::services::methods::validate().is_err());
}
