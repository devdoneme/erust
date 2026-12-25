//! Puts shop pages into the store's theme, serves the theme's files, and lets
//! an admin change, preview and publish a theme.
use larust_http::axum::body::Body;
use larust_http::axum::extract::{Path, Request};
use larust_http::axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use larust_http::axum::response::{Html, IntoResponse, Redirect, Response};
use larust_http::axum::Json;
use larust_http::session::Session;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use tower::ServiceExt;

use crate::controllers::backend_controller::{signed_in, to_login};
use crate::controllers::storefront_controller::{cart_key, CUSTOMER_KEY};
use crate::middleware::admin::authorize;
use crate::models::product::COLUMNS;
use crate::models::Product;
use crate::services::listing::{self, Wanted};
use crate::services::theme::{self, Theme};
use crate::services::{media, store, ApiError, ApiResult};

const THEMES: &str = "Magento_Theme::theme";
/// The theme an admin is looking at before publishing it.
const PREVIEW_KEY: &str = "theme_preview";
const NOTICE_KEY: &str = "notice";

fn broken(error: String) -> ApiError {
    eprintln!("theme: {error}");
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, "Internal Error.".into())
}

async fn previewed(session: &Session) -> Option<String> {
    let name: String = session.get(PREVIEW_KEY).await.ok().flatten()?;
    // Only for as long as the admin is signed in and may do it.
    authorize(&signed_in(session).await?, THEMES).await.ok()?;
    theme::exists(&name).then_some(name)
}

async fn cart_count(session: &Session) -> ApiResult<i64> {
    let Some(cart) = session.get::<String>(&cart_key().await?).await.ok().flatten() else { return Ok(0) };
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(SUM(i.qty)::BIGINT, 0) FROM quote_items i JOIN quotes q ON q.id = i.quote_id \
         WHERE q.id = $1 AND q.is_active = 1",
    )
    .bind(cart)
    .fetch_one(pool()?)
    .await?;
    Ok(count)
}

/// What a section shows besides its settings.
async fn section_data(kind: &str, settings: &Value, context: &Value) -> ApiResult<Value> {
    let count = settings["count"].as_i64().unwrap_or(8);
    let of = |category: i64, sort: &str, size: i64| Wanted { category, sort: sort.into(), size, page: 1, ..Wanted::default() };
    Ok(match kind {
        "products" => {
            let wanted = of(settings["category"].as_i64().unwrap_or(0), settings["sort"].as_str().unwrap_or_default(), count);
            json!(listing::find(&wanted).await?.0)
        }
        "related" => {
            let store = store::current().await?;
            let product = context["product"]["id"].as_i64().unwrap_or(0);
            let linked: Vec<Product> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT {COLUMNS} FROM product_links l JOIN store_products p ON p.id = l.linked_id WHERE p.store_id = $1 \
                 AND l.product_id = $2 AND l.link_type = 'related' AND p.status = 1 ORDER BY l.position, p.id LIMIT $3"
            )))
            .bind(store.id)
            .bind(product)
            .bind(count)
            .fetch_all(pool()?)
            .await?;
            let category = context["product"]["category"]["id"].as_i64().unwrap_or(0);
            if linked.is_empty() && category > 0 {
                let mut near = listing::find(&of(category, "", count + 1)).await?.0;
                near.retain(|c| c["id"] != product);
                near.truncate(count as usize);
                json!(near)
            } else {
                let mut cards: Vec<Value> = linked.iter().map(|p| listing::card(&store, p, if p.type_id == "configurable" { 1 } else { p.qty })).collect();
                media::decorate(&mut cards).await?;
                json!(cards)
            }
        }
        "categories" => json!(listing::categories(store::current().await?.root_category_id, 1).await?),
        _ => Value::Null,
    })
}

/// Says `key` of the theme's texts once, on the next page.
pub(crate) async fn notice(session: &Session, key: &str) {
    let _ = session.insert(NOTICE_KEY, key).await;
}

/// `templates/{name}.html` with the sections chosen for that page.
pub(crate) async fn page(session: &Session, name: &str, mut context: Value) -> ApiResult<Response> {
    let store = store::current().await?;
    let preview = previewed(session).await;
    let wanted = preview.clone().unwrap_or_else(|| theme::active(&store));
    let theme = theme::get(&wanted).or_else(|error| {
        eprintln!("theme {wanted}: {error}");
        theme::get(theme::DEFAULT)
    })
    .map_err(broken)?;
    let chosen = theme.chosen(&store, preview.is_some());
    let lang = theme.language(&store);
    if let Some(error) = context["error"].as_str() {
        context["error"] = json!(theme.message(&lang, error));
    }
    let shared = json!({
        "lang": lang, "page": name, "preview": preview.is_some(), "theme": theme.about["title"], "settings": chosen["settings"],
        "shop": {
            "name": store.config("general/store_information/name").unwrap_or(&store.name),
            "currency": store.currency, "url": store.base_url(), "currencies": store.available.len(),
        },
        "categories": listing::categories(store.root_category_id, 2).await?,
        "cart_count": cart_count(session).await?,
        "signed_in": session.get::<String>(CUSTOMER_KEY).await.ok().flatten().is_some(),
        "csrf_token": larust_http::csrf::token(session).await,
        "notice": larust_http::session::take::<String>(session, NOTICE_KEY).await.ok().flatten(),
        "gifts": store.config("sales/gift_options/allow_order") == Some("1"),
    });
    let mut all = shared;
    if let (Some(all), Value::Object(own)) = (all.as_object_mut(), context) {
        all.extend(own);
    }

    let mut sections = String::new();
    for (index, section) in chosen["pages"][name].as_array().into_iter().flatten().enumerate() {
        if section["enabled"] == false {
            continue;
        }
        let kind = section["type"].as_str().unwrap_or_default();
        let wants = theme.sections.get(kind).and_then(|s| s["data"].as_str()).unwrap_or_default();
        let data = section_data(wants, &section["settings"], &all).await?;
        all["section"] = json!({ "id": format!("section-{index}"), "type": kind, "settings": section["settings"], "data": data });
        match theme.render(&format!("sections/{kind}.html"), &minijinja::Value::from_serialize(&all)) {
            Ok(html) => sections.push_str(&html),
            // One broken section does not take the shop down.
            Err(error) => {
                eprintln!("theme {}: {error}", theme.name);
                if preview.is_some() {
                    sections.push_str(&format!("<pre style=\"color:#b00020;padding:1rem;overflow:auto\">{}</pre>", crate::services::emails::escape(&error)));
                }
            }
        }
    }
    let context = minijinja::context! {
        sections => minijinja::Value::from_safe_string(sections),
        ..minijinja::Value::from_serialize(&all)
    };
    let html = theme.render(&format!("templates/{name}.html"), &context).map_err(broken)?;
    let mut response = Html(html).into_response();
    if preview.is_some() {
        // Shown inside the admin's theme editor, on the same site.
        response.headers_mut().insert("x-frame-options", HeaderValue::from_static("SAMEORIGIN"));
    }
    Ok(response)
}

/// A page that does not exist is a page of the theme too.
pub(crate) async fn or_missing(session: &Session, result: ApiResult<Response>) -> ApiResult<Response> {
    match result {
        Err(ApiError(StatusCode::NOT_FOUND, _)) => {
            let page = page(session, "missing", json!({})).await?;
            Ok((StatusCode::NOT_FOUND, page).into_response())
        }
        other => other,
    }
}

/// GET /theme/{name}/{file} - from the theme's `assets`, or its parent's.
pub async fn asset(Path((name, file)): Path<(String, String)>, request: Request) -> ApiResult<Response> {
    let path = theme::asset(&name, &file).ok_or_else(|| ApiError::not_found("Page not found."))?;
    // The address has the theme's version in it, so a change has a new one.
    let versioned = request.uri().query().is_some_and(|q| q.starts_with("v="));
    let Ok(file) = tower_http::services::ServeFile::new(path).oneshot(request).await;
    let mut response = file.map(Body::new);
    let cache = if versioned { "public, max-age=31536000, immutable" } else { "no-cache" };
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    Ok(response)
}

/// GET /admin/preview/{name} - the shop in this theme, with its draft, for
/// this browser only.
pub async fn preview(session: Session, Path(name): Path<String>) -> ApiResult<Response> {
    let Some(headers) = signed_in(&session).await else { return Ok(to_login()) };
    authorize(&headers, THEMES).await?;
    find(&name)?;
    session.insert(PREVIEW_KEY, name).await.map_err(|_| ApiError::bad_request("Could not start the preview."))?;
    Ok(Redirect::to("/").into_response())
}

/// GET /admin/preview - back to what everyone sees.
pub async fn end_preview(session: Session) -> ApiResult<Response> {
    session.remove::<String>(PREVIEW_KEY).await.map_err(|_| ApiError::bad_request("Could not end the preview."))?;
    Ok(Redirect::to("/").into_response())
}

// --- the editor's API ---

fn find(name: &str) -> ApiResult<std::sync::Arc<Theme>> {
    if !theme::exists(name) {
        return Err(ApiError::not_found("No such theme."));
    }
    // Whoever writes the theme needs to read what is wrong with it.
    theme::get(name).map_err(ApiError::bad_request)
}

pub async fn list(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, THEMES).await?;
    let store = store::current().await?;
    let active = theme::active(&store);
    Ok(Json(theme::names().into_iter().map(|name| match find(&name) {
        Ok(t) => json!({
            "name": name, "title": t.about["title"], "version": t.about["version"], "parent": t.about["parent"],
            "active": name == active, "has_draft": t.has_draft(&store), "error": null,
        }),
        Err(error) => json!({ "name": name, "title": name, "active": name == active, "has_draft": false, "error": error.1 }),
    }).collect()))
}

async fn described(name: &str) -> ApiResult<Json<Value>> {
    let theme = find(name)?;
    let store = store::Store::again().await?;
    Ok(Json(json!({
        "theme": theme.about, "sections": theme.sections, "active": theme::active(&store) == name,
        "has_draft": theme.has_draft(&store), "values": theme.chosen(&store, true),
    })))
}

/// GET /admin/themes/{name} - what can be set, and what is.
pub async fn show(headers: HeaderMap, Path(name): Path<String>) -> ApiResult<Json<Value>> {
    authorize(&headers, THEMES).await?;
    described(&name).await
}

/// PUT /admin/themes/{name}/draft - seen in the preview only.
pub async fn save_draft(headers: HeaderMap, Path(name): Path<String>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    authorize(&headers, THEMES).await?;
    theme::save_draft(&*find(&name)?, &body).await?;
    described(&name).await
}

pub async fn drop_draft(headers: HeaderMap, Path(name): Path<String>) -> ApiResult<Json<Value>> {
    authorize(&headers, THEMES).await?;
    theme::drop_draft(&*find(&name)?).await?;
    described(&name).await
}

/// POST /admin/themes/{name}/publish - the draft and the theme go live.
pub async fn publish(headers: HeaderMap, Path(name): Path<String>) -> ApiResult<Json<Value>> {
    authorize(&headers, THEMES).await?;
    let store = store::current().await?;
    theme::publish(&*find(&name)?, &store).await?;
    described(&name).await
}
