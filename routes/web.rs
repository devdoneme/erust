// The storefront. Every form post is CSRF-checked.
use crate::controllers::{
    cms_controller as cms, download_controller as download, feed_controller as feed, media_controller as media,
    account_controller as account, backend_controller as backend, pos_controller as pos, store_controller as store, storefront_controller as shop,
    theme_controller as theme,
};
use larust_http::{Route, Router};

pub fn routes() -> Router {
    Route::get("/", shop::home)
        .get("/search", shop::search)
        .get("/category/{id}", shop::category)
        .get("/theme/{name}/*file", theme::asset)
        .get("/media/catalog/product/{file}", media::file)
        .get("/page/{identifier}", cms::page)
        .get("/sitemap.xml", feed::sitemap)
        .get("/robots.txt", feed::robots)
        .get("/rss/new", feed::rss)
        .get("/product/{id}", shop::product)
        .get("/download/{hash}", download::download)
        .get("/store", store::page)
        .post("/store", store::switch)
        .get("/cart", shop::cart_view)
        .post("/cart/add", shop::add)
        .post("/cart/items/{id}", shop::update_item)
        .post("/cart/coupon", shop::coupon)
        .get("/checkout", shop::checkout_view)
        .post("/checkout", shop::checkout)
        .post("/newsletter", shop::newsletter)
        .get("/account", account::account)
        .post("/account/login", account::login)
        .post("/account/register", account::register)
        .post("/account/logout", account::logout)
        .get("/pos", pos::screen)
        .get("/pos/manage", pos::manage)
        .get("/pos/assets/{name}", pos::asset)
        .get("/pos/receipt/{order}", pos::receipt_page)
        .get("/pos/api/*path", pos::proxy)
        .post("/pos/api/*path", pos::proxy)
        .get("/admin/login", backend::login_page)
        .post("/admin/login", backend::login)
        .get("/admin/api/session", backend::session_info)
        .post("/admin/api/logout", backend::logout)
        .get("/admin/api/rest/*path", backend::rest)
        .post("/admin/api/rest/*path", backend::rest)
        .put("/admin/api/rest/*path", backend::rest)
        .delete("/admin/api/rest/*path", backend::rest)
        .get("/admin/api/v1/*path", backend::api)
        .post("/admin/api/v1/*path", backend::api)
        .put("/admin/api/v1/*path", backend::api)
        .delete("/admin/api/v1/*path", backend::api)
        .get("/admin/preview", theme::end_preview)
        .get("/admin/preview/{name}", theme::preview)
        .get("/admin", backend::app)
        .get("/admin/*path", backend::app)
        .middleware(larust_http::axum::middleware::from_fn(
            larust_http::csrf::verify,
        ))
}
