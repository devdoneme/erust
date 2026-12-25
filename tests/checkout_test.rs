mod support;

use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{Request, StatusCode};
use larust_support::axum::Router;
use larust_support::orm::sqlx;
use larust_support::serde_json::{self, json, Value};
use tower::ServiceExt;

async fn call(app: &Router, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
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
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn new_cart(app: &Router, sku: &str, qty: i64) -> String {
    let (_, id) = call(app, "POST", "/V1/guest-carts", "", json!({})).await;
    let base = format!("/V1/guest-carts/{}", id.as_str().unwrap());
    let (status, body) = call(app, "POST", &format!("{base}/items"), "",
        json!({ "cartItem": { "sku": sku, "qty": qty } })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    base
}

/// Choosing how to ship also holds the goods.
async fn ship_to(app: &Router, base: &str) -> (StatusCode, Value) {
    call(app, "POST", &format!("{base}/shipping-information"), "",
        json!({ "addressInformation": {
            "shipping_address": {
                "email": "a@example.com", "firstname": "A", "lastname": "B",
                "street": ["1 Main"], "city": "Hanoi", "postcode": "100000",
                "country_id": "VN", "telephone": "0900000000"
            },
            "shipping_carrier_code": "flatrate", "shipping_method_code": "flatrate"
        }})).await
}

async fn filled_cart(app: &Router, sku: &str, qty: i64) -> String {
    let base = new_cart(app, sku, qty).await;
    let (status, body) = ship_to(app, &base).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    base
}

// One test function: the database pool and env vars are process-wide.
#[tokio::test]
async fn guest_checkout_flow() {
    support::database("checkout").await;
    std::env::set_var("ADMIN_TOKEN", "test-token");
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let app = erust::routes::api::v1().into_axum_router();

    let product = json!({ "product": { "sku": "T-1", "name": "Tee", "price": 19.99,
        "extension_attributes": { "stock_item": { "qty": 3 } } } });
    let (status, _) = call(&app, "POST", "/V1/products", "wrong", product.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(&app, "POST", "/V1/products", "test-token", product).await;
    assert_eq!(status, StatusCode::OK);

    let (_, list) = call(&app, "GET", "/V1/products?searchCriteria%5BpageSize%5D=1", "", json!({})).await;
    assert_eq!(list["total_count"], 3);
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    let (_, tree) = call(&app, "GET", "/V1/categories", "", json!({})).await;
    assert_eq!(tree["children_data"][0]["children_data"][0]["name"], "Gear");

    // Two carts both want 2 of 3 units: only one order may succeed.
    let first = new_cart(&app, "T-1", 2).await;
    let second = new_cart(&app, "T-1", 2).await;
    let (status, _) = call(&app, "POST", &format!("{first}/items"), "",
        json!({ "cartItem": { "sku": "T-1", "qty": 2 } })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "cart may not exceed stock");

    let (a, b) = tokio::join!(ship_to(&app, &first), ship_to(&app, &second));
    assert_eq!(i32::from(a.0 == StatusCode::OK) + i32::from(b.0 == StatusCode::OK), 1, "{} {}", a.1, b.1);

    let pay = json!({ "paymentMethod": { "method": "checkmo" } });
    let first_order = format!("{first}/order");
    let second_order = format!("{second}/order");
    let (a, b) = tokio::join!(
        call(&app, "PUT", &first_order, "", pay.clone()),
        call(&app, "PUT", &second_order, "", pay.clone()),
    );
    let (won, lost, won_path) = if a.0 == StatusCode::OK {
        (a, b, first_order)
    } else {
        (b, a, second_order)
    };
    assert_eq!(won.0, StatusCode::OK, "{}", won.1);
    assert_eq!(lost.0, StatusCode::BAD_REQUEST, "{}", lost.1);

    // The same cart cannot be ordered twice.
    let (status, _) = call(&app, "PUT", &won_path, "", pay).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (_, order) = call(&app, "GET", &format!("/V1/orders/{}", won.1), "test-token", json!({})).await;
    assert_eq!(order["grand_total"], 49.98); // 2 x 19.99 + 2 x 5.00
    let (_, sold) = call(&app, "GET", "/V1/products/T-1", "", json!({})).await;
    assert_eq!(sold["extension_attributes"]["stock_item"]["qty"], 1);

    // Order lifecycle: cancel restocks once; invoice + ship completes.
    let order_id = won.1.as_i64().unwrap();
    let cancel = format!("/V1/orders/{order_id}/cancel");
    let (status, _) = call(&app, "POST", &cancel, "", json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(&app, "POST", &cancel, "test-token", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "POST", &cancel, "test-token", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, restocked) = call(&app, "GET", "/V1/products/T-1", "", json!({})).await;
    assert_eq!(restocked["extension_attributes"]["stock_item"]["qty"], 3);

    // Customer account, own cart, coupon.
    let account = json!({ "customer": { "email": "c@example.com", "firstname": "C", "lastname": "D" },
        "password": "correct-horse" });
    let (status, _) = call(&app, "POST", "/V1/customers", "", account.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "POST", "/V1/customers", "", account).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let login = json!({ "username": "c@example.com", "password": "correct-horse" });
    let (status, token) = call(&app, "POST", "/V1/integration/customer/token", "", login.clone()).await;
    assert_eq!(status, StatusCode::OK, "{token}");
    let token = token.as_str().unwrap().to_string();
    let (status, _) = call(&app, "GET", "/V1/customers/me", "nope", json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    call(&app, "POST", "/V1/carts/mine", &token, json!({})).await;
    let (status, item) = call(&app, "POST", "/V1/carts/mine/items", &token,
        json!({ "cartItem": { "sku": "24-MB01", "qty": 1 } })).await;
    assert_eq!(status, StatusCode::OK, "{item}");
    assert!(item.get("quote_id").is_none());
    let (status, _) = call(&app, "PUT", "/V1/carts/mine/coupons/nope", &token, json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&app, "PUT", "/V1/carts/mine/coupons/h20", &token, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let (_, totals) = call(&app, "GET", "/V1/carts/mine/totals", &token, json!({})).await;
    assert_eq!(totals["grand_total"], 32.2); // 34 - 20% + 5
    let (status, _) = call(&app, "POST", "/V1/carts/mine/shipping-information", &token,
        json!({ "addressInformation": { "shipping_address": {
            "email": "c@example.com", "firstname": "C", "lastname": "D", "street": ["1"],
            "city": "Hanoi", "postcode": "1", "country_id": "VN", "telephone": "1" },
            "shipping_carrier_code": "flatrate", "shipping_method_code": "flatrate" } })).await;
    assert_eq!(status, StatusCode::OK);
    let (status, mine) = call(&app, "PUT", "/V1/carts/mine/order", &token,
        json!({ "paymentMethod": { "method": "checkmo" } })).await;
    assert_eq!(status, StatusCode::OK, "{mine}");
    for step in ["invoice", "ship"] {
        let (status, body) =
            call(&app, "POST", &format!("/V1/order/{mine}/{step}"), "test-token", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let (_, done) = call(&app, "GET", &format!("/V1/orders/{mine}"), "test-token", json!({})).await;
    assert_eq!(done["status"], "complete");

    // Credit memo: shipped goods stay out of stock, and only once.
    let refund = format!("/V1/order/{mine}/refund");
    let (status, _) = call(&app, "POST", &refund, "test-token", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "POST", &refund, "test-token", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, bag) = call(&app, "GET", "/V1/products/24-MB01", "", json!({})).await;
    assert_eq!(bag["extension_attributes"]["stock_item"]["qty"], 99);

    // Tax applies to goods for the shipping country.
    sqlx::query("INSERT INTO tax_rates (country_id, rate_ppm) VALUES ('VN', 100000)")
        .execute(larust_support::orm::pool().unwrap())
        .await
        .unwrap();
    let taxed = filled_cart(&app, "24-MB04", 1).await;
    let (_, totals) = call(&app, "GET", &format!("{taxed}/totals"), "", json!({})).await;
    assert_eq!(totals["tax_amount"], 3.2);
    assert_eq!(totals["grand_total"], 40.2); // 32 + 3.20 + 5

    // Admin accounts are limited to their ACL resources.
    erust::services::admin::save("clerk", "clerk-password".into(), "Magento_Sales::actions_view")
        .await
        .unwrap();
    let sign_in = json!({ "username": "clerk", "password": "clerk-password" });
    let (status, clerk) = call(&app, "POST", "/V1/integration/admin/token", "", sign_in).await;
    assert_eq!(status, StatusCode::OK, "{clerk}");
    let clerk = clerk.as_str().unwrap().to_string();
    let (status, _) = call(&app, "GET", &format!("/V1/orders/{mine}"), &clerk, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "POST", &format!("/V1/order/{mine}/refund"), &clerk, json!({})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Changing the account ends its sessions.
    erust::services::admin::save("clerk", "new-password-1".into(), "Magento_Backend::all")
        .await
        .unwrap();
    let (status, _) = call(&app, "GET", &format!("/V1/orders/{mine}"), &clerk, json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Configurable parents group simple variants and are not sold directly.
    let parent = json!({ "product": { "sku": "CF-1", "name": "Shirt", "price": 10.0,
        "type_id": "configurable", "extension_attributes": { "stock_item": { "qty": 5 } } } });
    let (status, _) = call(&app, "POST", "/V1/products", "test-token", parent).await;
    assert_eq!(status, StatusCode::OK);
    let attach = json!({ "childSku": "T-1" });
    let child = "/V1/configurable-products/CF-1/child";
    let (status, _) = call(&app, "POST", child, "test-token", attach.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "POST", child, "test-token", attach).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, variants) = call(&app, "GET", "/V1/configurable-products/CF-1/children", "", json!({})).await;
    assert_eq!(variants[0]["sku"], "T-1");
    let (_, cart) = call(&app, "POST", "/V1/guest-carts", "", json!({})).await;
    let (status, _) = call(&app, "POST", &format!("/V1/guest-carts/{}/items", cart.as_str().unwrap()), "",
        json!({ "cartItem": { "sku": "CF-1", "qty": 1 } })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Choosing options on the parent puts the matching variant in the cart.
    let colour = json!({ "product": { "sku": "T-1", "name": "Tee", "price": 19.99,
        "custom_attributes": [{ "attribute_code": "color", "value": "red" }] } });
    let (status, _) = call(&app, "POST", "/V1/products", "test-token", colour).await;
    assert_eq!(status, StatusCode::OK);
    let items = format!("/V1/guest-carts/{}/items", cart.as_str().unwrap());
    let choose = |value: &str| json!({ "cartItem": { "sku": "CF-1", "qty": 1, "product_option": {
        "extension_attributes": { "configurable_item_options": [
            { "option_id": "color", "option_value": value }] } } } });
    let (status, _) = call(&app, "POST", &items, "", choose("blue")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, chosen) = call(&app, "POST", &items, "", choose("red")).await;
    assert_eq!(status, StatusCode::OK, "{chosen}");
    assert_eq!(chosen["sku"], "T-1");

    // Search filters narrow the list; unknown ones are refused.
    let search = "/V1/products?searchCriteria%5BfilterGroups%5D%5B0%5D%5Bfilters%5D%5B0%5D%5Bfield%5D=name\
        &searchCriteria%5BfilterGroups%5D%5B0%5D%5Bfilters%5D%5B0%5D%5Bvalue%5D=%25Bag%25\
        &searchCriteria%5BfilterGroups%5D%5B0%5D%5Bfilters%5D%5B0%5D%5BconditionType%5D=like";
    let (_, bags) = call(&app, "GET", search, "", json!({})).await;
    assert_eq!(bags["total_count"], 1, "{bags}");
    assert_eq!(bags["items"][0]["sku"], "24-MB01");
    let (status, _) = call(&app, "GET", &search.replace("=like", "=nin"), "", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = call(&app, "DELETE", "/V1/configurable-products/CF-1/children/T-1", "test-token", json!({})).await;
    assert_eq!(status, StatusCode::OK);

    // A bundle is priced from its components and consumes their stock.
    let kit = json!({ "product": { "sku": "KIT", "name": "Kit", "price": 0, "type_id": "bundle" } });
    let (status, _) = call(&app, "POST", "/V1/products", "test-token", kit).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "POST", "/V1/bundle-products/KIT/components", "test-token",
        json!({ "childSku": "24-MB04", "qty": 2 })).await;
    assert_eq!(status, StatusCode::OK);
    let stock = |body: Value| body["extension_attributes"]["stock_item"]["qty"].as_i64().unwrap();
    let before = stock(call(&app, "GET", "/V1/products/24-MB04", "", json!({})).await.1);
    let cart = filled_cart(&app, "KIT", 3).await;
    let (_, kit_totals) = call(&app, "GET", &format!("{cart}/totals"), "", json!({})).await;
    assert_eq!(kit_totals["subtotal"], 192.0); // 3 kits x 2 x 32
    let (status, _) = call(&app, "POST", &format!("{cart}/items"), "",
        json!({ "cartItem": { "sku": "KIT", "qty": 1000 } })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, kit_order) = call(&app, "PUT", &format!("{cart}/order"), "",
        json!({ "paymentMethod": { "method": "checkmo" } })).await;
    assert_eq!(status, StatusCode::OK, "{kit_order}");
    assert_eq!(stock(call(&app, "GET", "/V1/products/24-MB04", "", json!({})).await.1), before - 6);
    let (status, _) =
        call(&app, "POST", &format!("/V1/orders/{kit_order}/cancel"), "test-token", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stock(call(&app, "GET", "/V1/products/24-MB04", "", json!({})).await.1), before);
    assert_eq!(stock(call(&app, "GET", "/V1/products/KIT", "", json!({})).await.1), 0);

    // Cron drops only carts idle for 30 days, never ordered ones.
    let db_pool = larust_support::orm::pool().unwrap();
    let (_, stale) = call(&app, "POST", "/V1/guest-carts", "", json!({})).await;
    let stale = stale.as_str().unwrap();
    let (_, fresh) = call(&app, "POST", "/V1/guest-carts", "", json!({})).await;
    sqlx::query("UPDATE quotes SET updated_at = 0 WHERE id = $1 OR is_active = 0")
        .bind(stale)
        .execute(db_pool)
        .await
        .unwrap();
    erust::services::cron::clean().await.unwrap();
    let (status, _) = call(&app, "GET", &format!("/V1/guest-carts/{stale}/items"), "", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let fresh_items = format!("/V1/guest-carts/{}/items", fresh.as_str().unwrap());
    assert_eq!(call(&app, "GET", &fresh_items, "", json!({})).await.0, StatusCode::OK);
    let (status, _) = call(&app, "GET", &format!("/V1/orders/{mine}"), "test-token", json!({})).await;
    assert_eq!(status, StatusCode::OK);

    // The search index follows product saves and attribute changes.
    let find = |term: &str| format!("/V1/search?searchCriteria%5BfilterGroups%5D%5B0%5D%5Bfilters%5D%5B0%5D%5Bvalue%5D={term}");
    let (_, hit) = call(&app, "GET", &find("duff"), "", json!({})).await;
    assert_eq!(hit["total_count"], 1, "{hit}");
    let renamed = json!({ "product": { "sku": "24-MB01", "name": "Weekender", "price": 34,
        "custom_attributes": [{ "attribute_code": "material", "value": "canvas" }] } });
    let (status, _) = call(&app, "POST", "/V1/products", "test-token", renamed).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(call(&app, "GET", &find("duffle"), "", json!({})).await.1["total_count"], 0);
    assert_eq!(call(&app, "GET", &find("weekender%20canvas"), "", json!({})).await.1["total_count"], 1);
    // FTS operators in user input are treated as plain words.
    let (status, odd) = call(&app, "GET", &find("%22%20OR%20%2A%20NEAR%28"), "", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{odd}");

    // Six wrong passwords lock the account, even for the right one.
    for _ in 0..6 {
        let bad = json!({ "username": "c@example.com", "password": "wrong-password" });
        call(&app, "POST", "/V1/integration/customer/token", "", bad).await;
    }
    let (status, _) = call(&app, "POST", "/V1/integration/customer/token", "", login).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

}
