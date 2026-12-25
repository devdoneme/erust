//! `/api/v1/admin`: the lists behind the admin's tables. Unlike the shop's
//! they include drafts, and are for admins only.
use larust_http::axum::extract::{Path, Query};
use larust_http::axum::http::{HeaderMap, StatusCode};
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use serde::Deserialize;

use crate::middleware::admin::authorize;
use crate::models::product::money;
use crate::controllers::catalog_controller::check_date;
use crate::services::{emails, media, ApiError, ApiResult};

const PRODUCTS: &str = "Magento_Catalog::products";
const CATEGORIES: &str = "Magento_Catalog::categories";
const ORDERS: &str = "Magento_Sales::actions_view";

fn one() -> i64 {
    1
}

fn twenty() -> i64 {
    20
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct List {
    #[serde(default)]
    q: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    category_id: i64,
    #[serde(default)]
    group_id: i64,
    /// UTC days, both included.
    from: Option<String>,
    to: Option<String>,
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "twenty")]
    size: i64,
}

impl List {
    fn size(&self) -> i64 {
        self.size.clamp(1, 100)
    }

    fn offset(&self) -> i64 {
        (self.page.clamp(1, 1_000_000) - 1) * self.size()
    }
}

/// Whether the admin may use it; a failing check is still an error.
async fn may(headers: &HeaderMap, resource: &str) -> ApiResult<bool> {
    match authorize(headers, resource).await {
        Ok(()) => Ok(true),
        Err(ApiError(StatusCode::FORBIDDEN, _)) => Ok(false),
        Err(error) => Err(error),
    }
}

/// GET /admin/products?q=&status=&category_id= - one row per product, not per
/// variant; a variant's SKU or barcode finds its product.
pub async fn products(headers: HeaderMap, Query(l): Query<List>) -> ApiResult<Json<Value>> {
    authorize(&headers, PRODUCTS).await?;
    if !["", "active", "draft", "archived"].contains(&l.status.as_str()) {
        return Err(ApiError::bad_request("status must be draft, active or archived."));
    }
    const WHERE: &str = "FROM products p WHERE NOT EXISTS (SELECT 1 FROM product_relations r WHERE r.child_id = p.id) \
        AND ($1 = '' OR strpos(lower(p.name), lower($1)) > 0 OR strpos(lower(p.sku), lower($1)) > 0 OR p.barcode = $1 \
            OR p.id IN (SELECT r.parent_id FROM product_relations r JOIN products c ON c.id = r.child_id \
                WHERE strpos(lower(c.sku), lower($1)) > 0 OR c.barcode = $1)) \
        AND ($2 = '' OR CASE WHEN p.status = 1 THEN 'active' ELSE p.disabled_as END = $2) \
        AND ($3 = 0 OR p.category_id = $3)";
    let q = l.q.trim();
    type Row = (i64, String, String, String, i64, String, Option<String>, i64, i64);
    // Only the constant WHERE is interpolated; every value is bound.
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT p.id, p.sku, p.name, p.type_id, p.price_cents, \
         CASE WHEN p.status = 1 THEN 'active' ELSE p.disabled_as END, \
         (SELECT c.name FROM categories c WHERE c.id = p.category_id), \
         CASE WHEN p.type_id = 'configurable' THEN COALESCE((SELECT SUM(online_qty(r.child_id))::BIGINT \
            FROM product_relations r WHERE r.parent_id = p.id), 0) ELSE online_qty(p.id) END, \
         (SELECT COUNT(*) FROM product_relations r WHERE r.parent_id = p.id) \
         {WHERE} ORDER BY p.id DESC LIMIT $4 OFFSET $5"
    )))
    .bind(q)
    .bind(&l.status)
    .bind(l.category_id)
    .bind(l.size())
    .bind(l.offset())
    .fetch_all(pool()?)
    .await?;
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) {WHERE}")))
        .bind(q)
        .bind(&l.status)
        .bind(l.category_id)
        .fetch_one(pool()?)
        .await?;
    let mut items: Vec<Value> = rows
        .into_iter()
        .map(|r| json!({
            "id": r.0, "sku": r.1, "name": r.2, "type": r.3, "price": money(r.4), "status": r.5,
            "category": r.6, "qty": r.7, "variants": r.8,
        }))
        .collect();
    media::decorate(&mut items).await?;
    Ok(Json(json!({ "items": items, "total": total })))
}

/// GET /admin/categories - all of them; the tree is made from `parent_id`.
pub async fn categories(headers: HeaderMap) -> ApiResult<Json<Vec<Value>>> {
    if !may(&headers, PRODUCTS).await? {
        authorize(&headers, CATEGORIES).await?;
    }
    let rows: Vec<(i64, Option<i64>, String, Option<String>, i64, i64, i64)> = sqlx::query_as(
        "SELECT c.id, c.parent_id, c.name, c.slug, c.is_active, \
         (SELECT COUNT(*) FROM jsonb_object_keys(CASE jsonb_typeof(c.attribute_schema->'properties') WHEN 'object' \
            THEN c.attribute_schema->'properties' ELSE '{}'::JSONB END)), \
         (SELECT COUNT(*) FROM category_products p WHERE p.category_id = c.id) \
         FROM categories c ORDER BY c.position, c.id",
    )
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|r| json!({
        "id": r.0, "parent_id": r.1, "name": r.2, "slug": r.3, "is_active": r.4 == 1, "attributes": r.5, "products": r.6,
    })).collect()))
}

/// GET /admin/customers?q=&group_id=
pub async fn customers(headers: HeaderMap, Query(l): Query<List>) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Customer::manage").await?;
    const WHERE: &str = "FROM customers c WHERE ($1 = '' OR strpos(lower(c.email COLLATE \"default\"), lower($1)) > 0 \
        OR strpos(lower(c.firstname || ' ' || c.lastname), lower($1)) > 0 OR strpos(COALESCE(c.telephone, ''), $1) > 0) \
        AND ($2 = 0 OR c.group_id = $2)";
    let q = l.q.trim();
    type Row = (i64, String, String, String, Option<String>, i64, i64, i64);
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT c.id, c.email::TEXT, c.firstname, c.lastname, c.telephone, c.group_id, \
         (SELECT COUNT(*) FROM sales_orders o WHERE o.customer_id = c.id AND o.status <> 'canceled'), \
         COALESCE((SELECT SUM(o.grand_total_cents)::BIGINT FROM sales_orders o \
            WHERE o.customer_id = c.id AND o.status <> 'canceled'), 0) \
         {WHERE} ORDER BY c.id DESC LIMIT $3 OFFSET $4"
    )))
    .bind(q)
    .bind(l.group_id)
    .bind(l.size())
    .bind(l.offset())
    .fetch_all(pool()?)
    .await?;
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) {WHERE}")))
        .bind(q)
        .bind(l.group_id)
        .fetch_one(pool()?)
        .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| json!({
            "id": r.0, "email": r.1, "firstname": r.2, "lastname": r.3, "telephone": r.4, "group_id": r.5,
            "orders": r.6, "spent": money(r.7),
        }))
        .collect();
    Ok(Json(json!({ "items": items, "total": total })))
}

/// GET /admin/rules/{catalog|sales}
pub async fn rules(headers: HeaderMap, Path(kind): Path<String>) -> ApiResult<Json<Vec<Value>>> {
    let (resource, query) = match kind.as_str() {
        "catalog" => (
            "Magento_CatalogRule::promo_catalog",
            "SELECT rule_id, name, is_active, from_date, to_date, simple_action, amount, NULL::TEXT, 0::BIGINT \
             FROM catalog_rules ORDER BY sort_order, rule_id LIMIT 1000",
        ),
        "sales" => (
            "Magento_SalesRule::quote",
            "SELECT rule_id, name, is_active, from_date, to_date, simple_action, amount, coupon_code::TEXT, times_used \
             FROM sales_rules ORDER BY sort_order, rule_id LIMIT 1000",
        ),
        _ => return Err(ApiError::not_found("Unknown kind of rule.")),
    };
    authorize(&headers, resource).await?;
    type Row = (i64, String, i64, Option<String>, Option<String>, String, i64, Option<String>, i64);
    let rows: Vec<Row> = sqlx::query_as(query).fetch_all(pool()?).await?;
    Ok(Json(rows.into_iter().map(|r| json!({
        "rule_id": r.0, "name": r.1, "is_active": r.2 == 1, "from_date": r.3, "to_date": r.4, "simple_action": r.5,
        "discount_amount": if r.5 == "buy_x_get_y" { r.6 as f64 } else { money(r.6) }, "coupon_code": r.7, "times_used": r.8,
    })).collect()))
}

/// GET /admin/documents/{invoices|shipments|creditmemos}?q=&from=&to= - `q` is
/// a number of the document or its order, or a part of the customer's name,
/// email or tracking number.
pub async fn all_documents(headers: HeaderMap, Path(kind): Path<String>, Query(l): Query<List>) -> ApiResult<Json<Value>> {
    let (resource, table, kind, total, tracks) = match kind.as_str() {
        "invoices" => ("Magento_Sales::sales_invoice", "sales_invoices", "invoice", "d.order_grand_total_cents", "'[]'"),
        "shipments" => ("Magento_Sales::shipment", "sales_shipments", "shipment", "NULL::BIGINT", "d.tracks"),
        "creditmemos" => ("Magento_Sales::sales_creditmemo", "sales_creditmemos", "creditmemo", "d.order_grand_total_cents", "'[]'"),
        _ => return Err(ApiError::not_found("Unknown kind of document.")),
    };
    authorize(&headers, resource).await?;
    check_date(l.from.as_deref()).await?;
    check_date(l.to.as_deref()).await?;
    let q = l.q.trim().trim_start_matches('#');
    // Only the names chosen above are interpolated; every value is bound.
    let from = format!(
        "FROM (SELECT d.entity_id, d.order_id, d.created_at, {total} AS total, {tracks} AS tracks, o.customer_email, o.order_currency_code, \
            CASE WHEN left(o.shipping_address, 1) = '{{' THEN concat_ws(' ', o.shipping_address::JSONB->>'firstname', o.shipping_address::JSONB->>'lastname') \
                ELSE '' END AS name FROM {table} d JOIN sales_orders o ON o.entity_id = d.order_id) f \
         WHERE ($1 = '' OR f.entity_id::TEXT = $1 OR f.order_id::TEXT = $1 OR strpos(lower(f.customer_email || ' ' || f.name || ' ' || f.tracks), lower($1)) > 0) \
         AND ($2 = '' OR f.created_at >= unixepoch(NULLIF($2, ''))) AND ($3 = '' OR f.created_at < unixepoch(NULLIF($3, '')) + 86400)"
    );
    let (since, until) = (l.from.as_deref().unwrap_or_default(), l.to.as_deref().unwrap_or_default());
    type Row = (i64, i64, i64, Option<i64>, String, String, String, String, i64);
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT f.entity_id, f.order_id, f.created_at, f.total, f.tracks, f.customer_email, f.order_currency_code, f.name, \
         COALESCE((SELECT SUM(i.qty)::BIGINT FROM sales_document_items i WHERE i.kind = '{kind}' AND i.document_id = f.entity_id), 0) \
         {from} ORDER BY f.entity_id DESC LIMIT $4 OFFSET $5"
    )))
    .bind(q)
    .bind(since)
    .bind(until)
    .bind(l.size())
    .bind(l.offset())
    .fetch_all(pool()?)
    .await?;
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) {from}")))
        .bind(q)
        .bind(since)
        .bind(until)
        .fetch_one(pool()?)
        .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| json!({
            "id": r.0, "order_id": r.1, "created_at": r.2, "grand_total": r.3.map(money),
            "tracks": serde_json::from_str::<Value>(&r.4).unwrap_or_default(),
            "customer_email": if emails::is_placeholder(&r.5) { "" } else { r.5.as_str() },
            "order_currency_code": r.6, "customer": r.7, "qty": r.8,
        }))
        .collect();
    Ok(Json(json!({ "items": items, "total": total })))
}

/// GET /admin/orders/{id}/documents - its invoices, shipments and credit memos.
pub async fn documents(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Vec<Value>>> {
    authorize(&headers, ORDERS).await?;
    let rows: Vec<(String, i64, i64, Option<i64>, String)> = sqlx::query_as(
        "SELECT 'invoice', entity_id, created_at, order_grand_total_cents, '[]' FROM sales_invoices WHERE order_id = $1 \
         UNION ALL SELECT 'shipment', entity_id, created_at, NULL::BIGINT, tracks FROM sales_shipments WHERE order_id = $1 \
         UNION ALL SELECT 'creditmemo', entity_id, created_at, order_grand_total_cents, '[]' FROM sales_creditmemos \
         WHERE order_id = $1 ORDER BY 3, 1, 2",
    )
    .bind(id)
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|r| json!({
        "kind": r.0, "id": r.1, "created_at": r.2, "grand_total": r.3.map(money),
        "tracks": serde_json::from_str::<Value>(&r.4).unwrap_or_default(),
    })).collect()))
}

/// GET /admin/summary - what needs doing now. A part the admin may not see is
/// left out.
pub async fn summary(headers: HeaderMap) -> ApiResult<Json<Value>> {
    let mut found = json!({});
    if may(&headers, ORDERS).await? {
        let (pending, to_ship, held): (i64, i64, i64) = sqlx::query_as(
            "SELECT COUNT(*) FILTER (WHERE status = 'pending'), \
             COUNT(*) FILTER (WHERE status IN ('pending', 'processing') AND shipped = 0), \
             COUNT(*) FILTER (WHERE status = 'holded') FROM sales_orders",
        )
        .fetch_one(pool()?)
        .await?;
        found["orders"] = json!({ "pending": pending, "to_ship": to_ship, "held": held });
    }
    if may(&headers, "Erust_Pos::stock").await? {
        let (alerts,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM inventory_alerts WHERE resolved_at IS NULL")
            .fetch_one(pool()?)
            .await?;
        found["oversold"] = json!(alerts);
    }
    if may(&headers, "Erust_Channels::channels").await? {
        let (failed,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM channel_listings WHERE last_error IS NOT NULL")
            .fetch_one(pool()?)
            .await?;
        found["sync_errors"] = json!(failed);
    }
    // Signed in with none of these is fine; not signed in is not.
    Ok(Json(found))
}
