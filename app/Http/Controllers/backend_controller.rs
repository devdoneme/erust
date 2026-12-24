//! Admin pages. The session holds an ordinary admin token, so expiry, ACL
//! resources and every action are exactly those of the REST API.
use larust_http::axum::body::Bytes;
use larust_http::axum::extract::Path;
use larust_http::axum::http::{header, HeaderMap, StatusCode};
use larust_http::axum::response::{IntoResponse, Redirect, Response};
use larust_http::axum::{Form, Json};
use larust_http::session::Session;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json};
use larust_support::view;
use serde::Deserialize;

use crate::controllers::{catalog_controller as catalog, order_controller as order};
use crate::middleware::admin::authorize;
use crate::models::Product;
use crate::services::{admin, currency, store, ApiError, ApiResult};

const TOKEN_KEY: &str = "admin_token";

/// The signed-in admin's headers, or `None` to show the sign-in page.
async fn signed_in(session: &Session) -> Option<HeaderMap> {
    let token: String = session.get(TOKEN_KEY).await.ok().flatten()?;
    admin::resources(&token).await.ok().flatten()?;
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, format!("Bearer {token}").parse().ok()?);
    Some(headers)
}

fn to_login() -> Response {
    Redirect::to("/admin/login").into_response()
}

async fn login_view(session: &Session, error: String) -> Response {
    let csrf_token = larust_http::csrf::token(session).await;
    view!("admin.login", { error, csrf_token }).into_response()
}

pub async fn login_page(session: Session) -> Response {
    login_view(&session, String::new()).await
}

#[derive(Deserialize)]
pub struct Login {
    username: String,
    password: String,
}

pub async fn login(session: Session, Form(form): Form<Login>) -> ApiResult<Response> {
    match admin::issue_token(&form.username, form.password).await {
        Ok(token) => {
            let failed = |_| ApiError::bad_request("Could not start the session.");
            // A new session id on sign-in defeats session fixation.
            session.cycle_id().await.map_err(failed)?;
            session.insert(TOKEN_KEY, token).await.map_err(failed)?;
            Ok(Redirect::to("/admin/orders").into_response())
        }
        Err(error) => Ok(login_view(&session, error.1).await),
    }
}

struct OrderRow {
    id: i64,
    email: String,
    total: String,
    status: String,
    actions: Vec<&'static str>,
}

async fn orders_view(session: &Session, headers: &HeaderMap, error: String) -> ApiResult<Response> {
    authorize(headers, "Magento_Sales::actions_view").await?;
    let rows: Vec<(i64, String, i64, String, String, i64, i64, i64)> = sqlx::query_as(
        "SELECT entity_id, customer_email, order_grand_total_cents, order_currency_code, status, invoiced, shipped, \
         (SELECT COALESCE(SUM(i.qty_invoiced - i.qty_refunded), 0) FROM sales_order_items i \
          WHERE i.order_id = entity_id) FROM sales_orders ORDER BY entity_id DESC LIMIT 50",
    )
    .fetch_all(pool()?)
    .await?;
    let orders: Vec<OrderRow> = rows
        .into_iter()
        .map(|(id, email, cents, code, status, invoiced, shipped, refundable)| {
            let open = status != "canceled" && status != "closed";
            let mut actions = Vec::new();
            if open && invoiced == 0 {
                actions.push("invoice");
            }
            if open && shipped == 0 {
                actions.push("ship");
            }
            if status == "pending" {
                actions.push("cancel");
            }
            if open && refundable > 0 {
                actions.push("refund");
            }
            OrderRow { id, email, total: currency::format(cents, &code), status, actions }
        })
        .collect();
    let csrf_token = larust_http::csrf::token(session).await;
    Ok(view!("admin.orders", { orders, error, csrf_token }).into_response())
}

pub async fn orders(session: Session) -> ApiResult<Response> {
    match signed_in(&session).await {
        Some(headers) => orders_view(&session, &headers, String::new()).await,
        None => Ok(to_login()),
    }
}

pub async fn order_action(
    session: Session,
    Path((id, action)): Path<(i64, String)>,
) -> ApiResult<Response> {
    let Some(headers) = signed_in(&session).await else {
        return Ok(to_login());
    };
    let result = match action.as_str() {
        "invoice" => order::invoice(headers.clone(), Path(id), Bytes::new()).await.map(|_| ()),
        "ship" => order::ship(headers.clone(), Path(id), Bytes::new()).await.map(|_| ()),
        "cancel" => order::cancel(headers.clone(), Path(id)).await.map(|_| ()),
        "refund" => order::refund(headers.clone(), Path(id), Bytes::new()).await.map(|_| ()),
        _ => Err(ApiError::not_found("Unknown action.")),
    };
    match result {
        Ok(_) => Ok(Redirect::to("/admin/orders").into_response()),
        Err(ApiError(status, message)) if status != StatusCode::INTERNAL_SERVER_ERROR => {
            let page = orders_view(&session, &headers, message).await?;
            Ok((status, page).into_response())
        }
        Err(error) => Err(error),
    }
}

struct ProductRow {
    sku: String,
    name: String,
    kind: String,
    price: String,
    qty: i64,
}

async fn products_view(session: &Session, headers: &HeaderMap, error: String) -> ApiResult<Response> {
    authorize(headers, "Magento_Catalog::products").await?;
    let items: Vec<Product> = sqlx::query_as(
        "SELECT p.id, p.sku, p.name, p.price_cents, p.status, p.type_id, p.qty, p.final_cents FROM store_products p \
         WHERE p.store_id = 0 ORDER BY p.id DESC LIMIT 50",
    )
    .fetch_all(pool()?)
    .await?;
    let store = store::current().await?;
    let products: Vec<ProductRow> = items
        .into_iter()
        .map(|p| ProductRow {
            price: currency::format(p.price_cents, &store.base),
            sku: p.sku,
            name: p.name,
            kind: p.type_id,
            qty: p.qty,
        })
        .collect();
    let csrf_token = larust_http::csrf::token(session).await;
    Ok(view!("admin.products", { products, error, csrf_token }).into_response())
}

pub async fn products(session: Session) -> ApiResult<Response> {
    match signed_in(&session).await {
        Some(headers) => products_view(&session, &headers, String::new()).await,
        None => Ok(to_login()),
    }
}

#[derive(Deserialize)]
pub struct ProductForm {
    sku: String,
    name: String,
    price: f64,
    qty: i64,
}

pub async fn save_product(session: Session, Form(f): Form<ProductForm>) -> ApiResult<Response> {
    let Some(headers) = signed_in(&session).await else {
        return Ok(to_login());
    };
    let body = serde_json::from_value(json!({ "product": {
        "sku": f.sku, "name": f.name, "price": f.price,
        "extension_attributes": { "stock_item": { "qty": f.qty } },
    }}))
    .map_err(|_| ApiError::bad_request("Invalid product."))?;
    match catalog::save_product(headers.clone(), Json(body)).await {
        Ok(_) => Ok(Redirect::to("/admin/products").into_response()),
        Err(ApiError(status, message)) if status != StatusCode::INTERNAL_SERVER_ERROR => {
            let page = products_view(&session, &headers, message).await?;
            Ok((status, page).into_response())
        }
        Err(error) => Err(error),
    }
}
