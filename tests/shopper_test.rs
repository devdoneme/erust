//! The shop's pages around buying, as a browser uses them.
mod support;

use larust_support::axum::body::{to_bytes, Body};
use larust_support::axum::http::{header, Request, StatusCode};
use larust_support::axum::Router;
use larust_support::orm::{pool, sqlx};
use tower::ServiceExt;

const SEEN: StatusCode = StatusCode::OK;
const MOVED: StatusCode = StatusCode::SEE_OTHER;

struct Browser {
    app: Router,
    cookie: String,
    csrf: String,
}

impl Browser {
    fn new(app: &Router) -> Self {
        Self { app: app.clone(), cookie: String::new(), csrf: String::new() }
    }
    /// (status, where it sends to, page)
    async fn send(&mut self, method: &str, path: &str, form: &str) -> (StatusCode, String, String) {
        let request = Request::builder().method(method).uri(path).header("host", "shop.test")
            .header("content-type", "application/x-www-form-urlencoded").header("cookie", &self.cookie)
            .body(Body::from(form.to_string())).unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        for set in response.headers().get_all(header::SET_COOKIE) {
            self.cookie = set.to_str().unwrap().split(';').next().unwrap().to_string();
        }
        let to = response.headers().get("location").map(|l| l.to_str().unwrap().to_string()).unwrap_or_default();
        let status = response.status();
        let page = String::from_utf8_lossy(&to_bytes(response.into_body(), 1 << 21).await.unwrap()).into_owned();
        if let Some((_, rest)) = page.split_once("name=\"_csrf_token\" value=\"") {
            self.csrf = rest.split('"').next().unwrap().to_string();
        }
        (status, to, page)
    }
    async fn get(&mut self, path: &str) -> String {
        let (status, to, page) = self.send("GET", path, "").await;
        assert_eq!(status, SEEN, "{path} -> {to}: {page}");
        page
    }
    async fn post(&mut self, path: &str, form: &str) -> (StatusCode, String, String) {
        let form = format!("_csrf_token={}&{form}", self.csrf);
        self.send("POST", path, &form).await
    }
    /// Posts, and expects to be sent to `next`.
    async fn done(&mut self, path: &str, form: &str, next: &str) {
        let (status, to, page) = self.post(path, form).await;
        assert_eq!((status, to.as_str()), (MOVED, next), "{path}: {page}");
    }
}

async fn number(query: &'static str) -> i64 {
    sqlx::query_as::<_, (i64,)>(query).fetch_one(pool().unwrap()).await.unwrap().0
}

async fn run(query: &'static str) {
    sqlx::raw_sql(query).execute(pool().unwrap()).await.unwrap();
}

const PLACE: &str = "firstname=An&lastname=Le&telephone=0900000000&street=1+Main&city=Hanoi&country_id=VN";

#[tokio::test]
async fn shoppers_pages() {
    support::database("shopper").await;
    std::env::set_var("ADMIN_TOKEN", "test-token");
    std::env::set_var("API_PREFIX", "/rest");
    std::env::set_var("SESSION_SECURE_COOKIE", "false");
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    support::english().await;
    let app = erust::application().unwrap();
    let app = erust::http(&app).await.unwrap();
    let mut an = Browser::new(&app);

    // --- a guest compares, and is asked to sign in for a wish ---
    let page = an.get("/product/1").await;
    assert!(page.contains("Add to wish list") && page.contains("/product/1/review") && !page.contains("name=\"nickname\""), "{page}");
    assert_ne!(an.send("POST", "/compare", "product_id=1").await.0, MOVED, "needs a CSRF token");
    an.done("/compare", "product_id=1", "/compare").await;
    run("UPDATE products SET specs = '{\"size\": \"L\", \"warm\": true}' WHERE id = 1").await;
    let page = an.get("/compare").await;
    assert!(page.contains("Joust Duffle Bag") && page.contains(">size<") && page.contains(">Yes<"), "{page}");
    an.done("/cart/add", "product_id=1&sku=24-MB01&qty=1", "/cart").await;
    an.done("/wishlist", "product_id=2", "/account").await;
    let page = an.get("/account").await;
    assert!(page.contains("Please sign in to continue."), "{page}");
    assert!(!an.get("/account").await.contains("Please sign in to continue."), "said once");
    let account = "firstname=An&lastname=Le&email=an%40example.com&password=first-password";
    an.done("/account/register", account, "/product/2").await;
    an.get("/product/2").await;
    an.done("/wishlist", "product_id=2", "/wishlist").await;
    assert!(an.get("/wishlist").await.contains("Strive Shoulder Pack"));
    assert!(an.get("/product/2").await.contains("Remove from wish list"));
    an.done("/wishlist", "product_id=2&remove=1", "/wishlist").await;
    assert!(an.get("/wishlist").await.contains("Your wish list is empty."));
    assert!(an.get("/compare").await.contains("Joust Duffle Bag"), "taken along");
    an.done("/compare", "product_id=1&remove=1", "/compare").await;
    assert!(an.get("/compare").await.contains("nothing to compare"));
    assert_eq!(an.post("/wishlist", "product_id=999").await.0, StatusCode::NOT_FOUND);

    // --- addresses ---
    an.get("/account/addresses").await;
    let (status, _, page) = an.post("/account/addresses", &PLACE.replace("city=Hanoi", "city=+")).await;
    assert!(status == SEEN && page.contains("The address is incomplete.") && page.contains("value=\"1 Main\""), "{page}");
    an.done("/account/addresses", PLACE, "/account/addresses").await;
    let page = an.get("/account/addresses").await;
    assert!(page.contains("1 Main") && page.contains("Default"), "the first is the default: {page}");
    let first = number("SELECT MAX(id) FROM customer_addresses").await;
    let state = "firstname=An&lastname=Le&telephone=1&street=2+Side&city=Reno&country_id=US&region=NV&postcode=89501&default=1";
    an.done("/account/addresses", state, "/account/addresses").await;
    assert_eq!(number("SELECT COUNT(*) FROM customer_addresses WHERE is_default = 1").await, 1);
    let page = an.get("/checkout").await;
    assert!(page.contains("value=\"2 Side\"") && page.contains("value=\"an@example.com\""), "{page}");
    assert!(page.split("selected").any(|p| p.starts_with(">Nevada")), "the saved state is chosen");
    assert!(an.get(&format!("/checkout?address={first}")).await.contains("value=\"1 Main\""));
    assert!(an.get("/checkout?address=0").await.contains("Save in my address book"));
    an.done("/account/addresses", &format!("{PLACE}&id={first}").replace("1+Main", "3+New"), "/account/addresses").await;
    assert_eq!(number("SELECT COUNT(*) FROM customer_addresses WHERE street = '3 New'").await, 1);
    let mut eve = Browser::new(&app);
    eve.get("/account").await;
    eve.done("/account/register", &account.replace("an%40", "eve%40"), "/account").await;
    eve.get("/account/addresses").await;
    eve.done(&format!("/account/addresses/{first}/delete"), "", "/account/addresses").await;
    let (status, _, page) = eve.post("/account/addresses", &format!("{PLACE}&id={first}")).await;
    assert!(status == SEEN && page.contains("The address doesn&#39;t exist."), "{page}");
    assert_eq!(number("SELECT COUNT(*) FROM customer_addresses").await, 2, "not hers");
    an.done(&format!("/account/addresses/{first}/delete"), "", "/account/addresses").await;
    assert_eq!(number("SELECT COUNT(*) FROM customer_addresses").await, 1);

    // --- a gift, the order and its page ---
    assert!(!an.get("/cart").await.contains("/cart/gift"), "off until the shop wants it");
    an.done("/cart/gift", "sender=An&recipient=Bo&message=Hi", "/cart").await;
    assert_eq!(number("SELECT COUNT(*) FROM gift_messages").await, 0);
    run("INSERT INTO core_config_data (scope, scope_id, path, value) VALUES ('default', 0, 'sales/gift_options/allow_order', '1')").await;
    let (_, _, page) = an.post("/cart/gift", "sender=An&recipient=&message=Hi").await;
    assert!(page.contains("Sender, recipient and message are required."), "{page}");
    an.done("/cart/gift", "sender=An&recipient=Bo&message=Happy+birthday", "/cart").await;
    assert!(an.get("/cart").await.contains("Happy birthday"));
    let order = format!("{PLACE}&email=an%40example.com&save_address=1");
    run("INSERT INTO core_config_data (scope, scope_id, path, value) VALUES ('default', 0, 'payment/checkmo/title', 'By <check>'), \
         ('default', 0, 'payment/checkmo/payable_to', 'The Shop'), ('default', 0, 'payment/checkmo/allowspecific', '1'), \
         ('default', 0, 'payment/checkmo/specificcountry', 'VN')").await;
    let page = an.get("/checkout").await;
    assert!(page.contains("By &lt;check&gt;") && page.contains("The Shop"), "{page}");
    let abroad = order.replace("country_id=VN", "country_id=DE&payment=checkmo&postcode=10115").replace("&save_address=1", "");
    assert!(an.post("/checkout", &abroad).await.2.contains("The requested payment method is not available."));
    let (status, _, page) = an.post("/checkout", &order).await;
    assert!(page.contains("The Shop"), "how to pay: {page}");
    assert!(status == SEEN && page.contains("Your order number is 1."), "{page}");
    assert_eq!(number("SELECT COUNT(*) FROM customer_addresses").await, 2, "kept");
    let page = an.get("/account").await;
    assert!(page.contains("/account/orders/1"), "{page}");
    let page = an.get("/account/orders/1").await;
    assert!(page.contains("Joust Duffle Bag") && page.contains("$39.00") && page.contains("The Shop") && page.contains("Happy birthday") && page.contains("1 Main"), "{page}");
    assert_eq!(eve.send("GET", "/account/orders/1", "").await.0, StatusCode::NOT_FOUND);
    // Signed in before anything is in the cart: it is still the customer's.
    an.get("/product/2").await;
    an.done("/cart/add", "product_id=2&sku=24-MB04&qty=1", "/cart").await;
    assert_eq!(number("SELECT COUNT(*) FROM quotes WHERE is_active = 1 AND customer_id = (SELECT id FROM customers WHERE email = 'an@example.com')").await, 1);
    // What a guest picked on another device joins that cart.
    let mut phone = Browser::new(&app);
    phone.get("/product/1").await;
    phone.done("/cart/add", "product_id=1&sku=24-MB01&qty=2", "/cart").await;
    phone.done("/account/login", "email=an%40example.com&password=first-password", "/account").await;
    let page = phone.get("/cart").await;
    assert!(page.contains("Joust Duffle Bag") && page.contains("Strive Shoulder Pack"), "{page}");
    assert_eq!(number("SELECT COUNT(*) FROM quotes WHERE is_active = 1").await, 1);

    // --- review ---
    let review = "nickname=An&title=Good&detail=Holds+a+lot&rating=4";
    let (_, _, page) = an.post("/product/1/review", &review.replace("rating=4", "rating=9")).await;
    assert!(page.contains("a rating of 1 to 5 are required") && page.contains("Holds a lot"), "{page}");
    an.done("/product/1/review", review, "/product/1").await;
    let page = an.get("/product/1").await;
    assert!(page.contains("once it is approved") && !page.contains("Holds a lot") && !page.contains("name=\"nickname\""), "{page}");
    let mut guest = Browser::new(&app);
    guest.get("/product/1").await;
    guest.done("/product/1/review", review, "/account").await;
    assert_eq!(number("SELECT COUNT(*) FROM reviews").await, 1);

    // --- alerts ---
    let (_, _, page) = an.post("/product/1/alert", "kind=stock&sku=24-MB01").await;
    assert!(page.contains("The product is in stock."), "{page}");
    an.done("/product/1/alert", "kind=price&sku=24-MB01", "/product/1").await;
    assert!(an.get("/product/1").await.contains("We will send you an email."));
    assert_eq!(number("SELECT COUNT(*) FROM product_alerts WHERE kind = 'price'").await, 1);

    // --- contact ---
    assert!(an.get("/contact").await.contains("value=\"An Le\""));
    guest.get("/contact").await;
    let (_, _, page) = guest.post("/contact", "name=Bo&email=nowhere&comment=%3Cb%3EHi").await;
    assert!(page.contains("a valid email address and a comment are required") && page.contains("&lt;b&gt;Hi"), "{page}");
    guest.done("/contact", "name=Bo&email=bo%40example.com&comment=Hello", "/contact").await;
    assert_eq!(number("SELECT COUNT(*) FROM contact_messages").await, 1);

    // --- a forgotten password ---
    run("INSERT INTO core_config_data (scope, scope_id, path, value) VALUES ('default', 0, 'customer/captcha/enable', '0')").await;
    guest.get("/account/forgot").await;
    guest.done("/account/forgot", "email=nobody%40example.com", "/account").await;
    let same = guest.get("/account").await;
    guest.done("/account/forgot", "email=an%40example.com", "/account").await;
    let known = guest.get("/account").await;
    assert!(same.contains("If there is an account") && known.contains("If there is an account"));
    assert_eq!(number("SELECT COUNT(*) FROM password_resets").await, 1);
    run("UPDATE password_resets SET token_hash = encode(sha256('the-key'), 'hex')").await;
    let page = guest.get("/account/reset?token=the-key&email=an%40example.com").await;
    assert!(page.contains("value=\"the-key\""), "{page}");
    let (_, _, page) = guest.post("/account/reset", "token=wrong&email=an%40example.com&password=second-password").await;
    assert!(page.contains("The password token is expired or invalid."), "{page}");
    guest.done("/account/reset", "token=the-key&email=an%40example.com&password=second-password", "/account").await;
    assert!(an.get("/account").await.contains("Sign in"), "signed out everywhere");
    an.done("/account/login", "email=an%40example.com&password=second-password", "/account").await;
}
