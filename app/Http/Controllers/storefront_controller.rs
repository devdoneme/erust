//! Server-rendered storefront. The cart id lives in the session, and every
//! cart action goes through the REST cart handlers so the rules are the same.
use larust_http::axum::extract::{Path, Query};
use larust_http::axum::response::{IntoResponse, Redirect, Response};
use larust_http::axum::{Form, Json};
use larust_http::session::Session;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use serde::{Deserialize, Serialize};

use crate::controllers::account_controller::{claim_cart, signed_in};
use crate::controllers::cart_controller as cart;
use crate::controllers::content_controller::agreements;
use crate::controllers::theme_controller as theme;
use crate::models::product::{is_virtual, COLUMNS};
use crate::models::Product;
use crate::services::store::{self, Store};
use crate::services::listing::{self, Wanted};
use crate::services::{media, methods, ApiError, ApiResult};

/// The signed-in customer's token in the session.
pub(crate) const CUSTOMER_KEY: &str = "customer_token";

/// Carts belong to a website, so the session keeps one for each.
pub(crate) async fn cart_key() -> ApiResult<String> {
    Ok(match store::current().await?.website_id {
        1 => "cart_id".into(),
        id => format!("cart_id_{id}"),
    })
}

/// An amount from a REST answer, already in the shopper's currency.
fn amount(store: &Store, value: &Value) -> String {
    store.format((value.as_f64().unwrap_or_default() * 100.0).round() as i64)
}

type Pairs = Vec<(String, String)>;

const PAGE_SIZE: i64 = 24;

/// Reads `?q=&a_size=M&a_size=L&min=&max=&sort=&page=`. What makes no sense is
/// left out: an address someone typed or shared should still show something.
fn wanted(pairs: &Pairs, category: i64) -> Wanted {
    let mut w = Wanted { category, page: 1, size: PAGE_SIZE, count: true, ..Wanted::default() };
    let cents = |v: &str| v.trim().parse::<f64>().ok().filter(|v| (0.0..=1e9).contains(v)).map(|v| (v * 100.0).round() as i64);
    for (key, value) in pairs {
        match key.as_str() {
            "q" => w.q = value.trim().chars().take(200).collect(),
            "min" => w.price.0 = cents(value),
            "max" => w.price.1 = cents(value),
            "sort" if ["price_asc", "price_desc", "name"].contains(&value.as_str()) => w.sort = value.clone(),
            "page" => w.page = value.parse::<i64>().unwrap_or(1).clamp(1, 10_000),
            key => {
                let Some(name) = key.strip_prefix("a_").filter(|n| !n.is_empty() && !value.is_empty()) else { continue };
                let room = w.attributes.len() < 12;
                match w.attributes.iter_mut().find(|(n, _)| n == name) {
                    Some((_, values)) if values.len() < 50 => values.push(value.clone()),
                    Some(_) => {}
                    None if room => w.attributes.push((name.into(), vec![value.clone()])),
                    None => {}
                }
            }
        }
    }
    w
}

/// The same address with another page number.
fn page_url(path: &str, pairs: &Pairs, page: i64) -> String {
    let mut query = reqwest::Url::parse("http://shop/").expect("a constant address");
    {
        let mut to = query.query_pairs_mut();
        to.extend_pairs(pairs.iter().filter(|(k, v)| k != "page" && !v.is_empty()));
        if page > 1 {
            to.append_pair("page", &page.to_string());
        }
    }
    match query.query() {
        Some(q) if !q.is_empty() => format!("{path}?{q}"),
        _ => path.into(),
    }
}

/// Everything a list of products needs, for search and categories alike.
async fn listed(path: &str, pairs: &Pairs, w: Wanted, filters: Vec<Value>) -> ApiResult<Value> {
    let (products, total) = listing::find(&w).await?;
    let more = total > listing::COUNTED;
    let total = total.min(listing::COUNTED);
    let pages = (total + PAGE_SIZE - 1) / PAGE_SIZE;
    let filters: Vec<Value> = filters
        .into_iter()
        .map(|mut f| {
            let chosen = w.attributes.iter().find(|(n, _)| f["name"] == **n).map(|(_, v)| v.as_slice()).unwrap_or_default();
            f["values"] = f["values"].as_array().into_iter().flatten()
                .map(|v| json!({ "value": v, "checked": chosen.iter().any(|c| v == c) })).collect();
            f
        })
        .collect();
    let given = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()).unwrap_or_default();
    // Around the current page only.
    let near: Vec<Value> = (1..=pages).filter(|p| (p - w.page).abs() <= 2)
        .map(|p| json!({ "number": p, "url": page_url(path, pairs, p), "current": p == w.page })).collect();
    Ok(json!({
        "path": path, "q": w.q, "products": products, "total": total, "more": more, "filters": filters, "sort": w.sort,
        "min": given("min"), "max": given("max"),
        "filtered": !w.attributes.is_empty() || w.price != (None, None),
        "clear_url": page_url(path, &pairs.iter().filter(|(k, _)| k == "q").cloned().collect(), 1),
        "pagination": {
            "pages": near, "count": pages,
            "previous": (w.page > 1).then(|| page_url(path, pairs, w.page - 1)),
            "next": (w.page < pages).then(|| page_url(path, pairs, w.page + 1)),
        },
    }))
}

pub async fn home(session: Session, Query(pairs): Query<Pairs>) -> ApiResult<Response> {
    if pairs.iter().any(|(k, v)| k == "q" && !v.trim().is_empty()) {
        return search_page(&session, &pairs).await;
    }
    theme::page(&session, "home", json!({})).await
}

async fn search_page(session: &Session, pairs: &Pairs) -> ApiResult<Response> {
    let context = listed("/search", pairs, wanted(pairs, 0), Vec::new()).await?;
    theme::page(session, "search", context).await
}

/// GET /search - everything, or what `q` finds.
pub async fn search(session: Session, Query(pairs): Query<Pairs>) -> ApiResult<Response> {
    search_page(&session, &pairs).await
}

/// A category shoppers may see: its name here, parent and schema.
async fn visible_category(id: i64) -> ApiResult<Option<(String, i64, Value)>> {
    let row: Option<(String, i64, String)> = sqlx::query_as(
        "SELECT COALESCE(v.name, c.name), c.parent_id, c.attribute_schema::TEXT FROM categories c \
         LEFT JOIN category_store_values v ON v.category_id = c.id AND v.store_id = $1 \
         WHERE c.id = $2 AND c.parent_id IS NOT NULL AND COALESCE(v.is_active, c.is_active) = 1",
    )
    .bind(store::current().await?.id)
    .bind(id)
    .fetch_optional(pool()?)
    .await?;
    Ok(row.map(|(name, parent, schema)| (name, parent, serde_json::from_str(&schema).unwrap_or_default())))
}

async fn category_page(session: &Session, id: i64, pairs: &Pairs) -> ApiResult<Response> {
    let store = store::current().await?;
    let (name, parent, schema) = visible_category(id).await?.ok_or_else(|| ApiError::not_found("Page not found."))?;
    let path = format!("/category/{id}");
    let mut context = listed(&path, pairs, wanted(pairs, id), listing::filters(id, &schema).await?).await?;
    let above = if parent == store.root_category_id { None } else { visible_category(parent).await? };
    context["category"] = json!({
        "id": id, "name": name, "children": listing::categories(id, 1).await?,
        "parent": above.map(|(name, ..)| json!({ "name": name, "url": format!("/category/{parent}") })),
    });
    theme::page(session, "category", context).await
}

pub async fn category(session: Session, Path(id): Path<i64>, Query(pairs): Query<Pairs>) -> ApiResult<Response> {
    let result = category_page(&session, id, &pairs).await;
    theme::or_missing(&session, result).await
}

// Pages are addressed by id because a SKU may contain slashes.
/// `form` is a review that was refused.
pub(crate) async fn product_page(session: &Session, id: i64, error: String, form: Value) -> ApiResult<Response> {
    let store = store::current().await?;
    let one = |from: &str, end: &str| format!("SELECT {COLUMNS} FROM {from} WHERE p.store_id = $1 AND p.status = 1 AND {end}");
    let product: Product = sqlx::query_as(sqlx::AssertSqlSafe(one("store_products p", "p.id = $2")))
        .bind(store.id)
        .bind(id)
        .fetch_optional(pool()?)
        .await?
        .ok_or_else(|| ApiError::not_found("Page not found."))?;
    let (category, specs): (Option<i64>, String) =
        sqlx::query_as("SELECT category_id, specs::TEXT FROM products WHERE id = $1").bind(id).fetch_one(pool()?).await?;
    let category = match category {
        Some(id) => visible_category(id).await?.map(|(name, _, schema)| (id, name, schema)),
        None => None,
    };
    let schema = category.as_ref().map(|c| c.2.clone()).unwrap_or_default();
    let specs: Vec<Value> = serde_json::from_str::<Value>(&specs).unwrap_or_default().as_object().into_iter().flatten()
        .filter(|(_, v)| !v.is_object())
        .map(|(name, v)| json!({ "label": listing::label(name, &schema["properties"][name]), "value": listing::readable(v) }))
        .collect();

    // A configurable product is bought through one of its variants, a grouped
    // one through its members.
    let choices: Vec<Product> = match product.type_id.as_str() {
        "configurable" => {
            let sql = one("product_relations r JOIN store_products p ON p.id = r.child_id", "r.parent_id = $2 ORDER BY p.id");
            sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(store.id).bind(id).fetch_all(pool()?).await?
        }
        "grouped" => {
            let sql = one("product_links l JOIN store_products p ON p.id = l.linked_id",
                "l.product_id = $2 AND l.link_type = 'associated' ORDER BY l.position, p.id");
            sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(store.id).bind(id).fetch_all(pool()?).await?
        }
        _ => Vec::new(),
    };
    let options: Vec<(i64, String)> = sqlx::query_as(
        "SELECT p.id, p.variant_options::TEXT FROM product_relations r JOIN products p ON p.id = r.child_id WHERE r.parent_id = $1",
    )
    .bind(id)
    .fetch_all(pool()?)
    .await?;
    let mut axes: Vec<(String, Vec<Value>)> = Vec::new();
    let mut choices: Vec<Value> = choices
        .iter()
        .map(|p| {
            let mut card = listing::card(&store, p, p.qty);
            let own: Value = options.iter().find(|o| o.0 == p.id).and_then(|o| serde_json::from_str(&o.1).ok()).unwrap_or_default();
            let texts: serde_json::Map<String, Value> = own.as_object().into_iter().flatten()
                .map(|(name, v)| (name.clone(), json!(listing::readable(v).as_str().map_or_else(|| v.to_string(), str::to_string)))).collect();
            for (name, value) in &texts {
                match axes.iter_mut().find(|(n, _)| n == name) {
                    Some((_, values)) if !values.contains(value) => values.push(value.clone()),
                    Some(_) => {}
                    None => axes.push((name.clone(), vec![value.clone()])),
                }
            }
            card["options"] = Value::Object(texts);
            card
        })
        .collect();
    let axes: Vec<Value> = axes
        .into_iter()
        .map(|(name, mut values)| {
            let about = &schema["properties"][&name];
            if let Some(order) = about["enum"].as_array() {
                let texts: Vec<Value> = order.iter().map(|v| json!(v.as_str().map_or_else(|| v.to_string(), str::to_string))).collect();
                values.sort_by_key(|v| texts.iter().position(|t| t == v).unwrap_or(usize::MAX));
            }
            json!({ "name": name, "label": listing::label(&name, about), "values": values })
        })
        .collect();

    let reviews: Vec<(String, String, String, i64)> = sqlx::query_as(
        "SELECT nickname, title, detail, rating FROM reviews WHERE product_id = $1 AND status = 'approved' ORDER BY id DESC LIMIT 50",
    )
    .bind(id)
    .fetch_all(pool()?)
    .await?;
    let (wished, reviewed): (i64, i64) = match signed_in(session).await {
        Some((customer, _)) => sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM wishlist_items WHERE customer_id = $1 AND product_id = $2), \
             (SELECT COUNT(*) FROM reviews WHERE customer_id = $1 AND product_id = $2)",
        )
        .bind(customer)
        .bind(id)
        .fetch_one(pool()?)
        .await?,
        None => (0, 0),
    };
    let stars = reviews.iter().map(|r| r.3).sum::<i64>() as f64 / reviews.len().max(1) as f64;
    let any_left = choices.iter().any(|c| c["sold_out"] == false);
    let mut shown = listing::card(&store, &product, if product.type_id == "configurable" { i64::from(any_left) } else { product.qty });
    shown["type"] = json!(product.type_id);
    media::decorate(&mut choices).await?;
    media::decorate(std::slice::from_mut(&mut shown)).await?;
    // Its own pictures and then those of its variants, each once.
    let family: Vec<i64> = std::iter::once(id).chain(options.iter().map(|o| o.0)).collect();
    let pictures = media::own(&family).await?;
    let mut images: Vec<Value> = Vec::new();
    for (file, label) in family.iter().filter_map(|id| pictures.get(id)).flatten() {
        let url = media::url(file);
        if !images.iter().any(|i| i["url"] == url) {
            images.push(json!({ "url": url, "label": label }));
        }
    }
    shown["images"] = json!(images);
    shown["specs"] = json!(specs);
    shown["category"] = json!(category.map(|(id, name, _)| json!({ "id": id, "name": name, "url": format!("/category/{id}") })));
    theme::page(session, "product", json!({
        "product": shown, "choices": choices, "axes": axes, "error": error, "form": form, "wished": wished, "reviewed": reviewed,
        "reviews": {
            "count": reviews.len(), "average": (stars * 10.0).round() / 10.0,
            "items": reviews.into_iter().map(|(name, title, detail, rating)| json!({
                "nickname": name, "title": title, "detail": detail, "rating": rating,
            })).collect::<Vec<_>>(),
        },
    }))
    .await
}

pub async fn product(session: Session, Path(id): Path<i64>) -> ApiResult<Response> {
    let result = product_page(&session, id, String::new(), json!({})).await;
    theme::or_missing(&session, result).await
}

/// The session's cart, if it has not been ordered or cleaned up since.
pub(crate) async fn current_cart(session: &Session) -> Option<String> {
    let id: String = session.get(&cart_key().await.ok()?).await.ok().flatten()?;
    let _ = cart::items(Path(id.clone())).await.ok()?;
    Some(id)
}

#[derive(Deserialize)]
pub struct AddForm {
    product_id: i64,
    sku: String,
    qty: i64,
}

pub async fn add(session: Session, Form(form): Form<AddForm>) -> ApiResult<Response> {
    let cart_id = match current_cart(&session).await {
        Some(id) => id,
        None => {
            let Json(id) = cart::create().await?;
            session
                .insert(&cart_key().await?, &id)
                .await
                .map_err(|_| ApiError::bad_request("Could not start a cart."))?;
            if let Some((customer, _)) = signed_in(&session).await {
                claim_cart(&session, customer).await?;
            }
            // The customer may have one from another device.
            session.get(&cart_key().await?).await.ok().flatten().unwrap_or(id)
        }
    };
    let body = serde_json::from_value(json!({ "cartItem": { "sku": form.sku, "qty": form.qty } }))
        .map_err(|_| ApiError::bad_request("Invalid cart item."))?;
    match cart::add_item(Path(cart_id), Json(body)).await {
        Ok(_) => Ok(Redirect::to("/cart").into_response()),
        Err(error) => product_page(&session, form.product_id, error.1, json!({})).await,
    }
}

/// The cart as the cart and checkout pages show it; `None` when it is empty.
async fn cart_context(session: &Session) -> ApiResult<Option<Value>> {
    let store = store::current().await?;
    let Some(id) = current_cart(session).await else { return Ok(None) };
    let Json(rows) = cart::items(Path(id.clone())).await?;
    let rows = rows.as_array().cloned().unwrap_or_default();
    if rows.is_empty() {
        return Ok(None);
    }
    let products: Vec<(i64, i64)> =
        sqlx::query_as("SELECT item_id, product_id FROM quote_items WHERE quote_id = $1").bind(&id).fetch_all(pool()?).await?;
    let pictures = media::main(&products.iter().map(|p| p.1).collect::<Vec<_>>()).await?;
    let picture = |item: &Value| {
        let product = products.iter().find(|p| *item == p.0)?.1;
        pictures.get(&product).map(|(file, label)| json!({ "url": media::url(file), "label": label }))
    };
    let Json(totals) = cart::totals(Path(id.clone())).await?;
    // Only shown when there is one.
    let some = |v: f64| (v != 0.0).then(|| amount(&store, &json!(v)));
    let number = |key: &str| totals[key].as_f64().unwrap_or_default();
    let cents = (number("base_grand_total") * 100.0).round() as i64;
    let saved: Option<(Option<String>,)> =
        sqlx::query_as("SELECT coupon_code FROM quotes WHERE id = $1").bind(&id).fetch_optional(pool()?).await?;
    let nothing_to_ship = rows.iter().all(|r| is_virtual(r["product_type"].as_str().unwrap_or_default()));
    let choice = |code: &str, title: &str| json!({ "code": code, "title": title });
    let carriers: Vec<Value> =
        if nothing_to_ship { Vec::new() } else { methods::carriers(&store).iter().map(|c| choice(c.0, c.2)).collect() };
    let payments: Vec<Value> = methods::payments_for(&store, cents)
        .iter()
        .map(|p| json!({ "code": p.code, "title": p.title, "countries": p.countries, "info": p.info }))
        .collect();
    let Json(wanted) = agreements().await?;
    let manual: Vec<&Value> = wanted.as_array().into_iter().flatten().filter(|a| a["mode"] == "manual").collect();
    Ok(Some(json!({
        "items": rows.iter().map(|r| json!({
            "id": r["item_id"], "image": picture(&r["item_id"]), "sku": r["sku"], "name": r["name"], "qty": r["qty"], "price": amount(&store, &r["price"]),
            "total": amount(&store, &json!(r["price"].as_f64().unwrap_or_default() * r["qty"].as_f64().unwrap_or_default())),
        })).collect::<Vec<_>>(),
        "subtotal": amount(&store, &totals["subtotal"]),
        "discount": some(-number("discount_amount")), "tax": some(number("tax_amount")),
        "shipping": amount(&store, &totals["shipping_amount"]), "total": amount(&store, &totals["grand_total"]),
        "coupon": saved.and_then(|(code,)| code), "carriers": carriers, "payments": payments,
        "agreements": manual,
        // Sent back by the checkbox, so a change made meanwhile is noticed.
        "agreement_ids": manual.iter().map(|a| a["agreement_id"].to_string()).collect::<Vec<_>>().join(","),
    })))
}

pub(crate) async fn cart_page(session: &Session, error: String) -> ApiResult<Response> {
    let gift = match current_cart(session).await {
        Some(id) => crate::controllers::sales_controller::read_gifts(&id).await?.into_iter().find(|g| g["item_id"] == 0),
        None => None,
    };
    theme::page(session, "cart", json!({ "cart": cart_context(session).await?, "gift": gift, "error": error })).await
}

pub async fn cart_view(session: Session) -> ApiResult<Response> {
    cart_page(&session, String::new()).await
}

async fn checkout_page(session: &Session, error: String, form: Value) -> ApiResult<Response> {
    let Some(cart) = cart_context(session).await? else { return Ok(Redirect::to("/cart").into_response()) };
    let Json(countries) = crate::controllers::feed_controller::countries().await;
    theme::page(session, "checkout", json!({ "cart": cart, "error": error, "form": form, "countries": countries })).await
}

/// GET /checkout - with what is known about a signed-in customer filled in.
pub async fn checkout_view(session: Session, Query(pairs): Query<Pairs>) -> ApiResult<Response> {
    let mut form = json!({});
    if let Some((_, headers)) = signed_in(&session).await {
        let Json(me) = crate::controllers::customer_controller::me(headers.clone()).await?;
        let Json(saved) = crate::controllers::address_controller::list(headers).await?;
        let saved = saved.as_array().cloned().unwrap_or_default();
        let wanted = pairs.iter().find(|(k, _)| k == "address").and_then(|(_, v)| v.parse::<i64>().ok());
        let start = match wanted {
            Some(id) => saved.iter().find(|a| a["id"] == id),
            None => saved.iter().find(|a| a["default_shipping"] == true),
        };
        form = start.cloned().unwrap_or_else(|| json!({ "firstname": me["firstname"], "lastname": me["lastname"] }));
        form["email"] = me["email"].clone();
        if let Some(lines) = form["street"].as_array() {
            form["street"] = json!(lines.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "));
        }
        form["addresses"] = json!(saved);
    }
    checkout_page(&session, String::new(), form).await
}

#[derive(Deserialize)]
pub struct Newsletter {
    email: String,
}

/// POST /newsletter
pub async fn newsletter(session: Session, Form(f): Form<Newsletter>) -> ApiResult<Response> {
    let body = serde_json::from_value(json!({ "email": f.email })).map_err(|_| ApiError::bad_request("Please enter a valid email address."))?;
    let error = match crate::controllers::engagement_controller::subscribe(Json(body)).await {
        Ok(_) => String::new(),
        Err(error) => error.1,
    };
    theme::page(&session, "subscribed", json!({ "error": error })).await
}

/// Back to the cart, or the cart page with the reason it did not work.
async fn cart_result<T>(session: &Session, result: ApiResult<T>) -> ApiResult<Response> {
    match result {
        Ok(_) => Ok(Redirect::to("/cart").into_response()),
        Err(error) => cart_page(session, error.1).await,
    }
}

#[derive(Deserialize)]
pub struct ItemForm {
    qty: i64,
}

/// POST /cart/items/{id} - sets the quantity; 0 removes the item.
pub async fn update_item(session: Session, Path(item): Path<i64>, Form(f): Form<ItemForm>) -> ApiResult<Response> {
    let Some(id) = current_cart(&session).await else {
        return Ok(Redirect::to("/cart").into_response());
    };
    let path = Path((id, item));
    if f.qty == 0 {
        return cart_result(&session, cart::remove_item(path).await).await;
    }
    let body = serde_json::from_value(json!({ "cartItem": { "qty": f.qty } }))
        .map_err(|_| ApiError::bad_request("Invalid quantity."))?;
    cart_result(&session, cart::update_item(path, Json(body)).await).await
}

#[derive(Deserialize)]
pub struct CouponForm {
    code: String,
}

/// POST /cart/coupon - an empty code removes the coupon.
pub async fn coupon(session: Session, Form(f): Form<CouponForm>) -> ApiResult<Response> {
    let Some(id) = current_cart(&session).await else {
        return Ok(Redirect::to("/cart").into_response());
    };
    let code = f.code.trim();
    if code.is_empty() {
        return cart_result(&session, cart::remove_coupon(Path(id)).await).await;
    }
    cart_result(&session, cart::apply_coupon(Path((id, code.to_string()))).await).await
}

#[derive(Deserialize, Serialize)]
pub struct CheckoutForm {
    // Without a choice the first enabled method is used.
    shipping: Option<String>,
    payment: Option<String>,
    po_number: Option<String>,
    /// The ids of the agreements that were shown and accepted.
    agree: Option<String>,
    email: String,
    firstname: String,
    lastname: String,
    street: String,
    city: String,
    #[serde(default)]
    postcode: String,
    country_id: String,
    region: Option<String>,
    telephone: String,
    /// Ticked to keep it in the address book.
    save_address: Option<String>,
}

/// The address fields of a form as the REST API wants them.
pub(crate) fn typed_address(form: &Value) -> Value {
    let mut address = form.clone();
    address["street"] = json!([form["street"]]);
    address
}

pub async fn checkout(session: Session, Form(f): Form<CheckoutForm>) -> ApiResult<Response> {
    let store = store::current().await?;
    let typed = serde_json::to_value(&f).unwrap_or_default();
    let Some(cart_id) = current_cart(&session).await else {
        return Ok(Redirect::to("/cart").into_response());
    };
    let carriers = methods::carriers(&store);
    let carrier = match &f.shipping {
        Some(code) => carriers.iter().find(|c| c.0 == code),
        None => carriers.first(),
    };
    // Whether one is needed is for the cart to say: a virtual one is not shipped.
    let (carrier, method) = carrier.map(|c| (c.0, c.1)).unwrap_or_default();
    let country = f.country_id.to_string();
    let shipping = serde_json::from_value(json!({ "addressInformation": {
        "shipping_address": {
            "email": f.email.as_str(), "firstname": f.firstname, "lastname": f.lastname,
            "street": [f.street], "city": f.city, "postcode": f.postcode,
            "country_id": f.country_id, "region": f.region, "telephone": f.telephone,
        },
        "shipping_carrier_code": carrier, "shipping_method_code": method,
    }}))
    .map_err(|_| ApiError::bad_request("Invalid address."))?;
    if let Err(error) = cart::shipping_information(Path(cart_id.clone()), Json(shipping)).await {
        return checkout_page(&session, error.1, typed).await;
    }
    let agreed: Vec<i64> = f.agree.iter().flat_map(|ids| ids.split(',')).filter_map(|id| id.parse().ok()).collect();
    let payment = match f.payment {
        Some(chosen) => chosen,
        None => {
            let (totals, _) = crate::services::checkout::cart_totals(&cart_id).await?;
            let offers = methods::payments_for(&store, totals.grand_total);
            offers.iter().find(|p| p.is_for(Some(&country))).map(|p| p.code.to_string()).unwrap_or_default()
        }
    };
    let payment = serde_json::from_value(json!({ "paymentMethod": {
        "method": payment, "po_number": f.po_number,
        "extension_attributes": { "agreement_ids": agreed },
    }}))
        .map_err(|_| ApiError::bad_request("Invalid payment."))?;
    match cart::place_order(Path(cart_id), Json(payment)).await {
        Ok(Json(order_id)) => {
            let _ = session.remove::<String>(&cart_key().await?).await;
            if f.save_address.is_some() {
                if let Some((_, headers)) = signed_in(&session).await {
                    let address = serde_json::from_value(json!({ "address": typed_address(&typed) }));
                    if let Ok(address) = address {
                        // The order is placed; not keeping the address must not look like a failure.
                        let _ = crate::controllers::address_controller::add(headers, Json(address)).await;
                    }
                }
            }
            let (code, info): (String, String) =
                sqlx::query_as("SELECT payment_method, payment_info FROM sales_orders WHERE entity_id = $1").bind(order_id).fetch_one(pool()?).await?;
            let payment = json!({ "code": code, "info": crate::services::checkout::read_info(&info) });
            theme::page(&session, "success", json!({ "order_id": order_id, "email": f.email, "payment": payment })).await
        }
        Err(error) => checkout_page(&session, error.1, typed).await,
    }
}
