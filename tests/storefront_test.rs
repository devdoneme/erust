use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{header, Request, StatusCode};
use larust_support::axum::Router;
use tower::ServiceExt;

struct Browser {
    app: Router,
    cookie: String,
}

impl Browser {
    async fn send(&mut self, method: &str, path: &str, form: &str) -> (StatusCode, String) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("cookie", &self.cookie)
            .body(Body::from(form.to_string()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        if let Some(set) = response.headers().get(header::SET_COOKIE) {
            self.cookie = set.to_str().unwrap().split(';').next().unwrap().to_string();
        }
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }
}

fn token(page: &str) -> String {
    let at = page.find("name=\"_csrf_token\"").expect("csrf field");
    let rest = &page[at..];
    let start = rest.find("value=\"").unwrap() + 7;
    rest[start..start + rest[start..].find('"').unwrap()].to_string()
}

#[tokio::test]
async fn shopper_can_buy_through_the_pages() {
    let db = std::env::temp_dir().join(format!("erust-shop-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&db);
    std::env::set_var("DB_CONNECTION", "sqlite");
    std::env::set_var("DB_DATABASE", &db);
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    // `application()` loads the config that sessions and views read.
    let _app = erust::application().unwrap();
    let app = erust::routes::web::routes()
        .with_sessions(larust_support::orm::pool().unwrap(), false)
        .await
        .unwrap()
        .into_axum_router();
    let mut shopper = Browser { app, cookie: String::new() };

    let (status, home) = shopper.send("GET", "/?q=duffle", "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(home.contains("Joust Duffle Bag") && !home.contains("Strive"), "{home}");

    let (_, hostile) = shopper.send("GET", "/?q=%22%3E%3Cscript%3E", "").await;
    assert!(!hostile.contains("<script>"), "search term must be escaped");

    let (_, page) = shopper.send("GET", "/product/1", "").await;
    let csrf = token(&page);
    let add = "product_id=1&sku=24-MB01&qty=2";
    let (status, _) = shopper.send("POST", "/cart/add", add).await;
    assert_ne!(status, StatusCode::SEE_OTHER, "a post without a token is refused");
    let (status, _) = shopper.send("POST", "/cart/add", &format!("_csrf_token={csrf}&{add}")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);

    let (_, cart) = shopper.send("GET", "/cart", "").await;
    assert!(cart.contains("total $78.00"), "{cart}");
    let csrf = token(&cart);
    // Change the quantity, use a coupon and put both back.
    let item = "/cart/items/1";
    assert_ne!(shopper.send("POST", item, "qty=1").await.0, StatusCode::SEE_OTHER, "needs a CSRF token");
    assert_eq!(shopper.send("POST", item, &format!("_csrf_token={csrf}&qty=1")).await.0, StatusCode::SEE_OTHER);
    let (_, wrong) = shopper.send("POST", "/cart/coupon", &format!("_csrf_token={csrf}&code=nope")).await;
    assert!(wrong.contains("class=\"error\""), "{wrong}");
    assert_eq!(shopper.send("POST", "/cart/coupon", &format!("_csrf_token={csrf}&code=h20")).await.0, StatusCode::SEE_OTHER);
    let (_, cheaper) = shopper.send("GET", "/cart", "").await;
    assert!(cheaper.contains("Discount -$6.80") && cheaper.contains("total $32.20"), "{cheaper}");
    assert_eq!(shopper.send("POST", "/cart/coupon", &format!("_csrf_token={csrf}&code=")).await.0, StatusCode::SEE_OTHER);
    assert_eq!(shopper.send("POST", item, &format!("_csrf_token={csrf}&qty=2")).await.0, StatusCode::SEE_OTHER);
    let (status, done) = shopper
        .send("POST", "/checkout", &format!(
            "_csrf_token={csrf}&email=a%40example.com&firstname=A&lastname=B&street=1&city=C\
             &postcode=1&country_id=VN&telephone=1"
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(done.contains("Your order number is 1."), "{done}");
    let (_, empty) = shopper.send("GET", "/cart", "").await;
    assert!(empty.contains("Your cart is empty."));

    // Admin pages require sign-in and follow the account's ACL resources.
    let mut clerk = Browser { app: shopper.app.clone(), cookie: String::new() };
    assert_eq!(clerk.send("GET", "/admin/orders", "").await.0, StatusCode::SEE_OTHER);
    erust::services::admin::save("clerk", "clerk-password".into(), "Magento_Sales::actions_view,Magento_Sales::invoice")
        .await
        .unwrap();
    let (_, login) = clerk.send("GET", "/admin/login", "").await;
    let form = format!("_csrf_token={}&username=clerk&password=clerk-password", token(&login));
    let before = clerk.cookie.clone();
    assert_eq!(clerk.send("POST", "/admin/login", &form).await.0, StatusCode::SEE_OTHER);
    assert_ne!(clerk.cookie, before, "session id changes on sign-in");
    let (status, orders) = clerk.send("GET", "/admin/orders", "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(orders.contains("a@example.com"), "{orders}");
    let csrf = format!("_csrf_token={}", token(&orders));
    assert_eq!(clerk.send("POST", "/admin/orders/1/invoice", &csrf).await.0, StatusCode::SEE_OTHER);
    let (status, denied) = clerk.send("POST", "/admin/orders/1/refund", &csrf).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    assert_eq!(clerk.send("GET", "/admin/products", "").await.0, StatusCode::FORBIDDEN);

    // A cart filled before registering ends up in the new account's history.
    let mut member = Browser { app: shopper.app.clone(), cookie: String::new() };
    let (_, page) = member.send("GET", "/product/2", "").await;
    let form = format!("_csrf_token={}&product_id=2&sku=24-MB04&qty=1", token(&page));
    assert_eq!(member.send("POST", "/cart/add", &form).await.0, StatusCode::SEE_OTHER);
    let (_, signin) = member.send("GET", "/account", "").await;
    let form = format!(
        "_csrf_token={}&firstname=M&lastname=N&email=m%40example.com&password=member-password",
        token(&signin)
    );
    assert_eq!(member.send("POST", "/account/register", &form).await.0, StatusCode::SEE_OTHER);
    let (_, cart) = member.send("GET", "/cart", "").await;
    let form = format!(
        "_csrf_token={}&email=m%40example.com&firstname=M&lastname=N&street=1&city=C\
         &postcode=1&country_id=VN&telephone=1",
        token(&cart)
    );
    assert_eq!(member.send("POST", "/checkout", &form).await.0, StatusCode::OK);
    let (_, account) = member.send("GET", "/account", "").await;
    assert!(account.contains("$37.00") && !account.contains("$78.00"), "{account}");
    let out = format!("_csrf_token={}", token(&account));
    assert_eq!(member.send("POST", "/account/logout", &out).await.0, StatusCode::SEE_OTHER);
    let (_, after) = member.send("GET", "/account", "").await;
    assert!(after.contains("Sign in") && !after.contains("$37.00"));

    let _ = std::fs::remove_file(&db);
}
