//! The shop's pages around buying: orders, addresses, wish list, comparison,
//! reviews, alerts, gift messages, contact and a forgotten password. What they
//! change goes through the REST handlers, so the rules are the same.
use larust_http::axum::extract::{Path, Query};
use larust_http::axum::http::HeaderMap;
use larust_http::axum::response::{IntoResponse, Redirect, Response};
use larust_http::axum::{Form, Json};
use larust_http::session::Session;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use serde::{Deserialize, Serialize};

use crate::controllers::account_controller::{ask_signin, signed_in};
use crate::controllers::storefront_controller::{cart_page, current_cart, product_page, typed_address};
use crate::controllers::theme_controller::{self as theme, notice};
use crate::controllers::{address_controller as address, content_controller, engagement_controller as engagement, feed_controller, link_controller as link, sales_controller};
use crate::models::product::COLUMNS;
use crate::models::Product;
use crate::services::{captcha, checkout, currency, listing, media, store, ApiError, ApiResult};

fn to(path: &str) -> ApiResult<Response> {
    Ok(Redirect::to(path).into_response())
}

/// A REST handler's body from what a form sent.
fn body<T: serde::de::DeserializeOwned>(value: Value) -> ApiResult<Json<T>> {
    serde_json::from_value(value).map(Json).map_err(|_| ApiError::bad_request("Please fill in the whole form."))
}

async fn sku_of(id: i64) -> ApiResult<String> {
    sqlx::query_as::<_, (String,)>("SELECT sku FROM products WHERE id = $1")
        .bind(id)
        .fetch_optional(pool()?)
        .await?
        .map(|(sku,)| sku)
        .ok_or_else(|| ApiError::not_found("Page not found."))
}

// --- orders ---

type Order = (String, i64, String, String, String, String, i64, i64, i64, i64, i64, String, Option<String>, String);

/// GET /account/orders/{id} - one of the customer's own.
pub async fn order(session: Session, Path(id): Path<i64>) -> ApiResult<Response> {
    let Some((customer, _)) = signed_in(&session).await else {
        return Ok(ask_signin(&session, &format!("/account/orders/{id}")).await);
    };
    let found: Option<Order> = sqlx::query_as(
        "SELECT status, created_at, order_currency_code, shipping_address, payment_method, shipping_method, order_subtotal_cents, \
         order_discount_cents, order_tax_cents, order_shipping_cents, order_grand_total_cents, quote_id, coupon_code, payment_info \
         FROM sales_orders WHERE entity_id = $1 AND customer_id = $2",
    )
    .bind(id)
    .bind(customer)
    .fetch_optional(pool()?)
    .await?;
    let Some((status, at, code, place, payment, shipping, subtotal, discount, tax, freight, total, quote, coupon, info)) = found else {
        return theme::or_missing(&session, Err(ApiError::not_found("Page not found."))).await;
    };
    let show = |cents: i64| currency::format(cents, &code);
    let some = |cents: i64| (cents != 0).then(|| show(cents));
    let items: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT sku, name, qty_ordered, order_price_cents FROM sales_order_items WHERE order_id = $1 ORDER BY item_id",
    )
    .bind(id)
    .fetch_all(pool()?)
    .await?;
    let shipments: Vec<(i64, String)> =
        sqlx::query_as("SELECT created_at, tracks FROM sales_shipments WHERE order_id = $1 ORDER BY entity_id")
            .bind(id)
            .fetch_all(pool()?)
            .await?;
    let comments: Vec<(i64, String)> = sqlx::query_as(
        "SELECT created_at, comment FROM sales_order_comments WHERE order_id = $1 AND is_visible_on_front = 1 ORDER BY entity_id",
    )
    .bind(id)
    .fetch_all(pool()?)
    .await?;
    let gift = sales_controller::read_gifts(&quote).await?.into_iter().find(|g| g["item_id"] == 0);
    let page = json!({ "order": {
        "id": id, "status": status, "created_at": at, "payment": payment, "payment_info": checkout::read_info(&info), "coupon": coupon,
        "carrier": shipping.split('_').next().unwrap_or_default(),
        "address": serde_json::from_str::<Value>(&place).unwrap_or_default(),
        "items": items.iter().map(|(sku, name, qty, price)| json!({
            "sku": sku, "name": name, "qty": qty, "price": show(*price), "total": show(price * qty),
        })).collect::<Vec<_>>(),
        "subtotal": show(subtotal), "discount": some(-discount), "tax": some(tax), "shipping": show(freight), "total": show(total),
        "shipments": shipments.iter().map(|(at, tracks)| json!({
            "at": at, "tracks": serde_json::from_str::<Value>(tracks).unwrap_or_default(),
        })).collect::<Vec<_>>(),
        "comments": comments.iter().map(|(at, text)| json!({ "at": at, "text": text })).collect::<Vec<_>>(),
        "gift": gift,
    }});
    theme::page(&session, "order", page).await
}

// --- addresses ---

async fn addresses_page(session: &Session, headers: HeaderMap, error: String, form: Value) -> ApiResult<Response> {
    let Json(addresses) = address::list(headers).await?;
    let Json(countries) = feed_controller::countries().await;
    theme::page(session, "addresses", json!({ "addresses": addresses, "countries": countries, "error": error, "form": form })).await
}

/// GET /account/addresses, with `?edit={id}` to change one.
pub async fn addresses(session: Session, Query(pairs): Query<Vec<(String, String)>>) -> ApiResult<Response> {
    let Some((_, headers)) = signed_in(&session).await else { return Ok(ask_signin(&session, "/account/addresses").await) };
    let edit = pairs.iter().find(|(k, _)| k == "edit").and_then(|(_, v)| v.parse::<i64>().ok());
    let Json(all) = address::list(headers.clone()).await?;
    let mut form = all.as_array().into_iter().flatten().find(|a| a["id"].as_i64() == edit).cloned().unwrap_or_else(|| json!({}));
    if let Some(lines) = form["street"].as_array() {
        form["street"] = json!(lines.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"));
    }
    addresses_page(&session, headers, String::new(), form).await
}

#[derive(Deserialize, Serialize)]
pub struct AddressForm {
    id: Option<i64>,
    firstname: String,
    lastname: String,
    telephone: String,
    street: String,
    city: String,
    #[serde(default)]
    postcode: String,
    country_id: String,
    region: Option<String>,
    default: Option<String>,
}

/// POST /account/addresses - a new one, or the one with `id`.
pub async fn save_address(session: Session, Form(f): Form<AddressForm>) -> ApiResult<Response> {
    let Some((_, headers)) = signed_in(&session).await else { return Ok(ask_signin(&session, "/account/addresses").await) };
    let mut form = serde_json::to_value(&f).unwrap_or_default();
    form["default_shipping"] = json!(f.default.is_some());
    let sent = body(json!({ "address": typed_address(&form) }))?;
    let result = match f.id {
        Some(id) => address::update(headers.clone(), Path(id), sent).await,
        None => address::add(headers.clone(), sent).await,
    };
    match result {
        Ok(_) => {
            notice(&session, "address.saved").await;
            to("/account/addresses")
        }
        Err(error) => addresses_page(&session, headers, error.1, form).await,
    }
}

/// POST /account/addresses/{id}/delete
pub async fn delete_address(session: Session, Path(id): Path<i64>) -> ApiResult<Response> {
    let Some((_, headers)) = signed_in(&session).await else { return Ok(ask_signin(&session, "/account/addresses").await) };
    // One that is gone already is what was wanted.
    if address::remove(headers, Path(id)).await.is_ok() {
        notice(&session, "address.deleted").await;
    }
    to("/account/addresses")
}

// --- wish list ---

#[derive(Deserialize)]
pub struct ProductForm {
    product_id: i64,
    /// Sent by the button that takes it off again.
    remove: Option<String>,
}

pub async fn wishlist(session: Session) -> ApiResult<Response> {
    let Some((customer, _)) = signed_in(&session).await else { return Ok(ask_signin(&session, "/wishlist").await) };
    let products = products(
        "wishlist_items w JOIN store_products p ON p.id = w.product_id WHERE p.store_id = $1 AND w.customer_id = $2::TEXT::BIGINT",
        &customer.to_string(),
    )
    .await?;
    theme::page(&session, "wishlist", json!({ "products": products })).await
}

/// Cards of what `from` finds; `$2` is `key`.
async fn products(from: &'static str, key: &str) -> ApiResult<Vec<Value>> {
    let store = store::current().await?;
    let found: Vec<Product> = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {COLUMNS} FROM {from} AND p.status = 1 ORDER BY p.id LIMIT 200")))
        .bind(store.id)
        .bind(key)
        .fetch_all(pool()?)
        .await?;
    // A configurable product has no stock itself; its page says what is left.
    let mut cards: Vec<Value> =
        found.iter().map(|p| listing::card(&store, p, if p.type_id == "configurable" { 1 } else { p.qty })).collect();
    media::decorate(&mut cards).await?;
    Ok(cards)
}

pub async fn change_wishlist(session: Session, Form(f): Form<ProductForm>) -> ApiResult<Response> {
    let product = format!("/product/{}", f.product_id);
    let Some((_, headers)) = signed_in(&session).await else { return Ok(ask_signin(&session, &product).await) };
    let sku = match sku_of(f.product_id).await {
        Ok(sku) => sku,
        Err(error) => return theme::or_missing(&session, Err(error)).await,
    };
    if f.remove.is_some() {
        let _ = engagement::wishlist_remove(headers, Path(sku)).await?;
    } else if let Err(error) = engagement::wishlist_add(headers, Path(sku)).await {
        return theme::or_missing(&session, Err(error)).await;
    } else {
        notice(&session, "wishlist.added").await;
    }
    to("/wishlist")
}

// --- comparison ---

const COMPARE_KEY: &str = "compare_list";

/// The customer's list, or the session's own. (headers, id for the REST API)
async fn compare_list(session: &Session, make: bool) -> ApiResult<Option<(HeaderMap, String)>> {
    if let Some((_, headers)) = signed_in(session).await {
        return Ok(Some((headers, "mine".into())));
    }
    if let Some(id) = session.get::<String>(COMPARE_KEY).await.ok().flatten() {
        // Unused lists are cleaned up.
        if link::compare(HeaderMap::new(), Path(id.clone())).await.is_ok() {
            return Ok(Some((HeaderMap::new(), id)));
        }
    }
    if !make {
        return Ok(None);
    }
    let Json(id) = link::create_compare().await?;
    session.insert(COMPARE_KEY, &id).await.map_err(|_| ApiError::bad_request("Could not start the session."))?;
    Ok(Some((HeaderMap::new(), id)))
}

/// What was picked before signing in joins the customer's list.
pub(crate) async fn claim_compare(session: &Session, headers: HeaderMap) -> ApiResult<()> {
    let Some(id) = session.remove::<String>(COMPARE_KEY).await.ok().flatten() else { return Ok(()) };
    let mine = link::compare_id(&headers, "mine").await?;
    sqlx::query(
        "INSERT INTO compare_items (list_id, product_id) SELECT $1, i.product_id FROM compare_items i \
         JOIN compare_lists l ON l.id = i.list_id WHERE l.id = $2 AND l.customer_id IS NULL ON CONFLICT DO NOTHING",
    )
    .bind(mine)
    .bind(id)
    .execute(pool()?)
    .await?;
    Ok(())
}

pub async fn compare(session: Session) -> ApiResult<Response> {
    let Some((headers, id)) = compare_list(&session, false).await? else {
        return theme::page(&session, "compare", json!({ "products": [], "rows": [] })).await;
    };
    let id = link::compare_id(&headers, &id).await?;
    let products = products("compare_items c JOIN store_products p ON p.id = c.product_id WHERE p.store_id = $1 AND c.list_id = $2", &id).await?;
    let specs: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT p.id, p.specs::TEXT, COALESCE(k.attribute_schema::TEXT, '{}') FROM compare_items c JOIN products p ON p.id = c.product_id \
         LEFT JOIN categories k ON k.id = p.category_id WHERE c.list_id = $1",
    )
    .bind(&id)
    .fetch_all(pool()?)
    .await?;
    let read = |text: &str| serde_json::from_str::<Value>(text).unwrap_or_default();
    // One row for each attribute any of them has, in one order for all.
    let mut names: Vec<(String, String)> = Vec::new();
    for (_, own, schema) in &specs {
        let (own, schema) = (read(own), read(schema));
        for (name, value) in own.as_object().into_iter().flatten() {
            if !value.is_object() && !names.iter().any(|(n, _)| n == name) {
                names.push((name.clone(), listing::label(name, &schema["properties"][name])));
            }
        }
    }
    let rows: Vec<Value> = names
        .iter()
        .map(|(name, label)| {
            let values: Vec<Value> = products
                .iter()
                .map(|p| specs.iter().find(|s| p["id"] == s.0).map(|s| read(&s.1)[name].clone()).filter(|v| !v.is_null()).map(|v| listing::readable(&v)).unwrap_or_default())
                .collect();
            json!({ "label": label, "values": values })
        })
        .collect();
    theme::page(&session, "compare", json!({ "products": products, "rows": rows })).await
}

pub async fn change_compare(session: Session, Form(f): Form<ProductForm>) -> ApiResult<Response> {
    let Some((headers, id)) = compare_list(&session, true).await? else { return to("/compare") };
    let sku = match sku_of(f.product_id).await {
        Ok(sku) => sku,
        Err(error) => return theme::or_missing(&session, Err(error)).await,
    };
    let path = Path((id, sku));
    if f.remove.is_some() {
        let _ = link::compare_remove(headers, path).await?;
    } else if let Err(error) = link::compare_add(headers, path).await {
        return product_page(&session, f.product_id, error.1, json!({})).await;
    }
    to("/compare")
}

// --- on the product's page ---

#[derive(Deserialize, Serialize)]
pub struct ReviewForm {
    nickname: String,
    title: String,
    detail: String,
    rating: i64,
}

/// GET /product/{id}/review - signs in first, then back to the form.
pub async fn review_form(session: Session, Path(id): Path<i64>) -> ApiResult<Response> {
    let form = format!("/product/{id}#review");
    if signed_in(&session).await.is_none() { Ok(ask_signin(&session, &form).await) } else { to(&form) }
}

pub async fn review(session: Session, Path(id): Path<i64>, Form(f): Form<ReviewForm>) -> ApiResult<Response> {
    let Some((_, headers)) = signed_in(&session).await else { return Ok(ask_signin(&session, &format!("/product/{id}#review")).await) };
    let sku = match sku_of(id).await {
        Ok(sku) => sku,
        Err(error) => return theme::or_missing(&session, Err(error)).await,
    };
    let form = serde_json::to_value(&f).unwrap_or_default();
    let mut sent = form.clone();
    sent["sku"] = json!(sku);
    match engagement::create_review(headers, body(sent)?).await {
        Ok(_) => {
            notice(&session, "review.thanks").await;
            to(&format!("/product/{id}"))
        }
        Err(error) => {
            let result = product_page(&session, id, error.1, form).await;
            theme::or_missing(&session, result).await
        }
    }
}

#[derive(Deserialize)]
pub struct AlertForm {
    kind: String,
    /// The chosen variant, which has its own stock.
    sku: String,
}

/// POST /product/{id}/alert
pub async fn alert(session: Session, Path(id): Path<i64>, Form(f): Form<AlertForm>) -> ApiResult<Response> {
    let page = format!("/product/{id}");
    let Some((_, headers)) = signed_in(&session).await else { return Ok(ask_signin(&session, &page).await) };
    match link::alert_add(headers, Path((f.sku, f.kind))).await {
        Ok(_) => {
            notice(&session, "alert.saved").await;
            to(&page)
        }
        Err(error) => {
            let result = product_page(&session, id, error.1, json!({})).await;
            theme::or_missing(&session, result).await
        }
    }
}

// --- gift message ---

#[derive(Deserialize)]
pub struct GiftForm {
    sender: String,
    recipient: String,
    message: String,
}

/// POST /cart/gift - all three fields empty take the message off again.
pub async fn gift(session: Session, Form(f): Form<GiftForm>) -> ApiResult<Response> {
    if store::current().await?.config("sales/gift_options/allow_order") != Some("1") {
        return to("/cart");
    }
    let Some(cart) = current_cart(&session).await else { return to("/cart") };
    if [&f.sender, &f.recipient, &f.message].iter().all(|v| v.trim().is_empty()) {
        sqlx::query("DELETE FROM gift_messages WHERE quote_id = $1 AND item_id = 0").bind(cart).execute(pool()?).await?;
        return to("/cart");
    }
    let sent = body(json!({ "giftMessage": { "sender": f.sender, "recipient": f.recipient, "message": f.message } }))?;
    match sales_controller::gift(Path(cart), sent).await {
        Ok(_) => {
            notice(&session, "gift.saved").await;
            to("/cart")
        }
        Err(error) => cart_page(&session, error.1).await,
    }
}

// --- contact ---

#[derive(Deserialize, Serialize)]
pub struct ContactForm {
    name: String,
    email: String,
    #[serde(default)]
    telephone: String,
    comment: String,
    #[serde(default, skip_serializing)]
    captcha: String,
}

async fn contact_page(session: &Session, form: Value, error: String) -> ApiResult<Response> {
    let shown = json!({ captcha::CONTACT: captcha::show(session, captcha::CONTACT, "").await? });
    theme::page(session, "contact", json!({ "form": form, "error": error, "captcha": shown })).await
}

pub async fn contact(session: Session) -> ApiResult<Response> {
    let mut form = json!({});
    if let Some((_, headers)) = signed_in(&session).await {
        let Json(me) = crate::controllers::customer_controller::me(headers).await?;
        form = json!({ "email": me["email"], "firstname": me["firstname"], "lastname": me["lastname"] });
    }
    contact_page(&session, form, String::new()).await
}

pub async fn send_contact(session: Session, Form(f): Form<ContactForm>) -> ApiResult<Response> {
    let form = serde_json::to_value(&f).unwrap_or_default();
    if let Err(error) = captcha::check(&session, captcha::CONTACT, "", Some(&f.captcha)).await {
        return contact_page(&session, form, error.1).await;
    }
    match content_controller::contact(body(form.clone())?).await {
        Ok(_) => {
            notice(&session, "contact.sent").await;
            to("/contact")
        }
        Err(error) => contact_page(&session, form, error.1).await,
    }
}

// --- a forgotten password ---

pub async fn forgot(session: Session) -> ApiResult<Response> {
    forgot_page(&session, "", String::new()).await
}

async fn forgot_page(session: &Session, email: &str, error: String) -> ApiResult<Response> {
    let shown = json!({ captcha::FORGOT: captcha::show(session, captcha::FORGOT, "").await? });
    theme::page(session, "forgot", json!({ "form": { "email": email }, "error": error, "captcha": shown })).await
}

#[derive(Deserialize)]
pub struct ForgotForm {
    email: String,
    captcha: Option<String>,
}

/// Says the same whether there is such an account or not.
pub async fn send_forgot(session: Session, Form(f): Form<ForgotForm>) -> ApiResult<Response> {
    if let Err(error) = captcha::check(&session, captcha::FORGOT, "", f.captcha.as_deref()).await {
        return forgot_page(&session, &f.email, error.1).await;
    }
    let _ = address::forgot_password(body(json!({ "email": f.email }))?).await?;
    notice(&session, "forgot.sent").await;
    to("/account")
}

#[derive(Default, Deserialize)]
pub struct ResetLink {
    #[serde(default)]
    token: String,
    #[serde(default)]
    email: String,
}

/// GET /account/reset?token=&email= - the link from the mail.
pub async fn reset(session: Session, Query(l): Query<ResetLink>) -> ApiResult<Response> {
    reset_page(&session, l, String::new()).await
}

async fn reset_page(session: &Session, l: ResetLink, error: String) -> ApiResult<Response> {
    let mut page = theme::page(session, "reset", json!({ "form": { "token": l.token, "email": l.email }, "error": error })).await?;
    // The address holds the key to the account: no other site is told it.
    page.headers_mut().insert("referrer-policy", larust_http::axum::http::HeaderValue::from_static("no-referrer"));
    Ok(page)
}

#[derive(Deserialize)]
pub struct ResetForm {
    token: String,
    email: String,
    password: String,
}

pub async fn save_reset(session: Session, Form(f): Form<ResetForm>) -> ApiResult<Response> {
    let sent = body(json!({ "email": f.email, "resetToken": f.token, "newPassword": f.password }))?;
    match address::reset_password(sent).await {
        Ok(_) => {
            notice(&session, "forgot.done").await;
            to("/account")
        }
        Err(error) => reset_page(&session, ResetLink { token: f.token, email: f.email }, error.1).await,
    }
}
