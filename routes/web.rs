// The storefront. Every form post is CSRF-checked.
use crate::controllers::{
    cms_controller as cms,
    account_controller as account, backend_controller as backend, store_controller as store, storefront_controller as shop,
};
use larust_http::{Route, Router};

pub fn routes() -> Router {
    Route::get("/", shop::home)
        .get("/theme.css", shop::theme)
        .get("/page/{identifier}", cms::page)
        .get("/product/{id}", shop::product)
        .get("/store", store::page)
        .post("/store", store::switch)
        .get("/cart", shop::cart_view)
        .post("/cart/add", shop::add)
        .post("/cart/items/{id}", shop::update_item)
        .post("/cart/coupon", shop::coupon)
        .post("/checkout", shop::checkout)
        .get("/account", account::account)
        .post("/account/login", account::login)
        .post("/account/register", account::register)
        .post("/account/logout", account::logout)
        .get("/admin/login", backend::login_page)
        .post("/admin/login", backend::login)
        .get("/admin/orders", backend::orders)
        .post("/admin/orders/{id}/{action}", backend::order_action)
        .get("/admin/products", backend::products)
        .post("/admin/products", backend::save_product)
        .middleware(larust_http::axum::middleware::from_fn(
            larust_http::csrf::verify,
        ))
}
