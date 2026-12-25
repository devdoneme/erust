use std::collections::HashMap;

use larust_http::axum::extract::{Path, Query};
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use crate::middleware::admin::authorize;
use crate::models::product::{COLUMNS, TYPES};
use crate::models::{Category, Product};
use crate::services::{catalog, stock, store, ApiError, ApiResult};

/// Filters as `?, ?` pairs so the SQL stays static; NULL disables one.
const WHERE: &str = "FROM store_products p WHERE store_id = $1 AND status = 1 \
    AND ($2 IS NULL OR sku = $3) AND ($4 IS NULL OR name ILIKE $5) \
    AND ($6 IS NULL OR price_cents >= $7) AND ($8 IS NULL OR price_cents <= $9)";

#[derive(Default)]
struct Filters {
    sku: Option<String>,
    name_like: Option<String>,
    min_cents: Option<i64>,
    max_cents: Option<i64>,
}

/// `searchCriteria[filterGroups][N][filters][0][...]`; groups are ANDed.
/// Anything unsupported is an error rather than silently returning everything.
fn filters(query: &HashMap<String, String>) -> ApiResult<Filters> {
    let unsupported = || ApiError::bad_request("Unsupported search filter.");
    let mut found = Filters::default();
    let mut used = 0;
    for group in 0..4 {
        let key = |name: &str| format!("searchCriteria[filterGroups][{group}][filters][0][{name}]");
        let Some(field) = query.get(&key("field")) else { continue };
        let value = query.get(&key("value")).ok_or_else(unsupported)?;
        let condition = query.get(&key("conditionType")).map_or("eq", String::as_str);
        let cents = || value.parse::<f64>().map(|v| (v * 100.0).round() as i64).map_err(|_| unsupported());
        let repeated = match (field.as_str(), condition) {
            ("sku", "eq") => found.sku.replace(value.clone()).is_some(),
            ("name", "like") => found.name_like.replace(value.clone()).is_some(),
            ("price", "gteq") => found.min_cents.replace(cents()?).is_some(),
            ("price", "lteq") => found.max_cents.replace(cents()?).is_some(),
            _ => return Err(unsupported()),
        };
        if repeated {
            return Err(unsupported());
        }
        used += 3;
    }
    let given = query.keys().filter(|k| k.starts_with("searchCriteria[filterGroups]")).count();
    let conditions = query.keys().filter(|k| k.ends_with("[conditionType]")).count();
    if given != used / 3 * 2 + conditions {
        return Err(unsupported());
    }
    Ok(found)
}

/// GET /V1/products - paging and the filters above. Only enabled products.
pub async fn products(Query(query): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let number = |key: &str, default: i64| {
        query
            .get(&format!("searchCriteria[{key}]"))
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(default)
    };
    let page_size = number("pageSize", 20).clamp(1, 100);
    let current_page = number("currentPage", 1).clamp(1, 1_000_000);
    let f = filters(&query)?;
    let store = store::current().await?;

    let list = format!(
        "SELECT p.id, p.sku, p.name, p.price_cents, p.status, p.type_id, p.qty, p.final_cents {WHERE} ORDER BY id LIMIT $10 OFFSET $11"
    );
    // Only the constant WHERE is interpolated; every value is bound.
    let items: Vec<Product> = sqlx::query_as(sqlx::AssertSqlSafe(list))
        .bind(store.id)
        .bind(&f.sku).bind(&f.sku)
        .bind(&f.name_like).bind(&f.name_like)
        .bind(f.min_cents).bind(f.min_cents)
        .bind(f.max_cents).bind(f.max_cents)
        .bind(page_size)
        .bind((current_page - 1) * page_size)
        .fetch_all(pool()?)
        .await?;
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) {WHERE}")))
        .bind(store.id)
        .bind(&f.sku).bind(&f.sku)
        .bind(&f.name_like).bind(&f.name_like)
        .bind(f.min_cents).bind(f.min_cents)
        .bind(f.max_cents).bind(f.max_cents)
        .fetch_one(pool()?)
        .await?;

    Ok(Json(json!({
        "items": items.iter().map(|p| p.to_magento(&store)).collect::<Vec<_>>(),
        "search_criteria": { "page_size": page_size, "current_page": current_page },
        "total_count": total,
    })))
}

/// GET /V1/search?searchCriteria[filterGroups][0][filters][0][value]=term
pub async fn search(Query(query): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let number = |key: &str, default: i64| {
        query
            .get(&format!("searchCriteria[{key}]"))
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(default)
    };
    let page_size = number("pageSize", 20).clamp(1, 100);
    let current_page = number("currentPage", 1).clamp(1, 1_000_000);
    let term = query
        .get("searchCriteria[filterGroups][0][filters][0][value]")
        .ok_or_else(|| ApiError::bad_request("A search term is required."))?;
    let (items, total) =
        crate::services::search::products(term, page_size, (current_page - 1) * page_size).await?;
    Ok(Json(json!({
        "items": items.iter().map(|p| json!({ "id": p.id })).collect::<Vec<_>>(),
        "total_count": total,
    })))
}

/// The product as this store view has it; store 0 knows every product.
async fn find(store_id: i64, sku: &str) -> ApiResult<Option<Product>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM store_products p WHERE p.store_id = $1 AND p.sku = $2"
    )))
    .bind(store_id)
    .bind(sku)
    .fetch_optional(pool()?)
    .await?)
}

fn no_product() -> ApiError {
    ApiError::not_found("The product that was requested doesn't exist.")
}

pub async fn product(Path(sku): Path<String>) -> ApiResult<Json<Value>> {
    let store = store::current().await?;
    let found = find(store.id, &sku).await?.filter(|p| p.status == 1).ok_or_else(no_product)?;
    with_attributes(&found, &store).await
}

/// One product also lists its attributes, all as texts.
async fn with_attributes(product: &Product, store: &store::Store) -> ApiResult<Json<Value>> {
    let attributes: Vec<(String, String)> = sqlx::query_as(
        "SELECT attribute_code, value FROM product_attributes WHERE product_id = $1 AND value IS NOT NULL \
         UNION ALL SELECT 'barcode', barcode FROM products WHERE id = $1 AND barcode IS NOT NULL ORDER BY 1",
    )
    .bind(product.id)
    .fetch_all(pool()?)
    .await?;
    let mut shown = product.to_magento(store);
    shown["media_gallery_entries"] = json!(crate::controllers::media_controller::entries(product.id).await?);
    shown["custom_attributes"] = attributes
        .into_iter()
        .map(|(code, value)| json!({ "attribute_code": code, "value": value }))
        .collect();
    Ok(Json(shown))
}

#[derive(Deserialize)]
pub struct SaveProduct {
    product: ProductInput,
}

#[derive(Deserialize)]
struct ProductInput {
    sku: String,
    // Required for a new product, otherwise kept when left out.
    name: Option<String>,
    price: Option<f64>,
    status: Option<i64>,
    type_id: Option<String>,
    extension_attributes: Option<Extension>,
    custom_attributes: Option<Vec<Attribute>>,
}

#[derive(Deserialize)]
struct Attribute {
    attribute_code: String,
    value: String,
}

#[derive(Deserialize)]
struct Extension {
    stock_item: Option<Stock>,
    website_ids: Option<Vec<i64>>,
}

#[derive(Deserialize)]
struct Stock {
    qty: i64,
}

/// Magento attributes that erust keeps in columns; '' clears them.
const SPECIAL: [(&str, &str); 4] = [
    ("barcode", "UPDATE products SET barcode = NULLIF($1, '') WHERE id = $2"),
    ("special_price", "UPDATE products SET special_price_cents = \
        ROUND(NULLIF($1, '')::NUMERIC * 100)::BIGINT WHERE id = $2"),
    ("special_from_date", "UPDATE products SET special_from_date = NULLIF($1, '') WHERE id = $2"),
    ("special_to_date", "UPDATE products SET special_to_date = NULLIF($1, '') WHERE id = $2"),
];

/// Dates are compared as text, so only real 'YYYY-MM-DD' dates may be stored.
pub(crate) async fn check_date(value: Option<&str>) -> ApiResult<()> {
    let Some(value) = value else { return Ok(()) };
    let (valid,): (i64,) = sqlx::query_as("SELECT CASE WHEN $1 ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}$' AND pg_input_is_valid($1, 'date') THEN 1 ELSE 0 END")
        .bind(value)
        .fetch_one(pool()?)
        .await?;
    if valid == 1 { Ok(()) } else { Err(ApiError::bad_request("Dates must be YYYY-MM-DD.")) }
}

/// POST /V1/products - creates, or updates the product with the same SKU.
///
/// Under `/rest/{store}/V1` an existing product's name and status are saved for
/// that store view only, and its prices for the website when
/// `catalog/price/scope` is 1. Everything else is shared by all stores.
pub async fn save_product(
    headers: HeaderMap,
    Json(body): Json<SaveProduct>,
) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Catalog::products").await?;
    let input = body.product;
    let store = store::current().await?;
    let sku = input.sku.trim();
    let name = input.name.as_deref().map(str::trim);
    if sku.is_empty() || sku.len() > 64 || name == Some("") {
        return Err(ApiError::bad_request("A SKU (max 64 bytes) and a name are required."));
    }
    if input.price.is_some_and(|p| !(0.0..=1_000_000_000.0).contains(&p)) {
        return Err(ApiError::bad_request("The price is out of range."));
    }
    let (stock, website_ids) = input.extension_attributes.map(|e| (e.stock_item, e.website_ids)).unwrap_or_default();
    let qty = stock.map(|s| s.qty);
    if qty.is_some_and(|q| !(0..=1_000_000_000).contains(&q)) {
        return Err(ApiError::bad_request("The stock quantity is out of range."));
    }
    if input.status.is_some_and(|s| s != 1 && s != 2) {
        return Err(ApiError::bad_request("Status must be 1 (enabled) or 2 (disabled)."));
    }
    if input.type_id.as_deref().is_some_and(|t| !TYPES.contains(&t)) {
        return Err(ApiError::bad_request("type_id must be simple, configurable, bundle, grouped, virtual or downloadable."));
    }
    let existing = find(0, sku).await?;
    // The type is fixed at creation, as in Magento.
    if let (Some(wanted), Some(existing)) = (input.type_id.as_deref(), &existing) {
        if existing.type_id != wanted {
            return Err(ApiError::bad_request("The product type cannot be changed."));
        }
    }
    if existing.is_none() && (name.is_none() || input.price.is_none()) {
        return Err(ApiError::bad_request("A new product needs a name and a price."));
    }

    let attributes = input.custom_attributes.unwrap_or_default();
    for a in attributes.iter().filter(|a| !a.value.is_empty()) {
        match a.attribute_code.as_str() {
            "special_price" if !a.value.parse::<f64>().is_ok_and(|v| (0.0..=1_000_000_000.0).contains(&v)) => {
                return Err(ApiError::bad_request("The special price is out of range."));
            }
            "special_from_date" | "special_to_date" => check_date(Some(&a.value)).await?,
            _ => {}
        }
    }

    // A new product has no default values yet, so it is always saved as such.
    let store_id = store.write_scope().filter(|_| existing.is_some());
    let own_prices = store_id.is_some() && store.website_prices();
    let price = input.price.map(cents);
    let mut tx = pool()?.begin().await?;

    // Omitted values keep the current ones on update.
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO products (sku, name, price_cents, status, type_id) \
         VALUES ($1, COALESCE($2, ''), COALESCE($3, 0), COALESCE($4, 1), COALESCE($5, 'simple')) \
         ON CONFLICT (sku) DO UPDATE SET name = COALESCE($6, products.name), price_cents = COALESCE($7, products.price_cents), \
         status = COALESCE($8, products.status) RETURNING id",
    )
    .bind(sku)
    .bind(name)
    .bind(price)
    .bind(input.status)
    .bind(input.type_id.as_deref())
    .bind(name.filter(|_| store_id.is_none()))
    .bind(price.filter(|_| !own_prices))
    .bind(input.status.filter(|_| store_id.is_none()))
    .fetch_one(&mut *tx)
    .await?;
    if let Some(qty) = qty {
        stock::set_online(&mut tx, id, qty).await?;
    }
    if let Some(store_id) = store_id {
        sqlx::query(
            "INSERT INTO product_store_values (product_id, store_id, name, status) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (product_id, store_id) DO UPDATE SET \
             name = COALESCE(excluded.name, product_store_values.name), \
             status = COALESCE(excluded.status, product_store_values.status)",
        )
        .bind(id)
        .bind(store_id)
        .bind(name)
        .bind(input.status)
        .execute(&mut *tx)
        .await?;
    }
    if own_prices {
        sqlx::query(
            "INSERT INTO product_website_prices (product_id, website_id, price_cents) VALUES ($1, $2, $3) \
             ON CONFLICT (product_id, website_id) DO UPDATE SET price_cents = COALESCE(excluded.price_cents, product_website_prices.price_cents)",
        )
        .bind(id)
        .bind(store.website_id)
        .bind(price)
        .execute(&mut *tx)
        .await?;
    }
    // Created for a store: sold on its website rather than the default one.
    let website_ids = website_ids
        .or_else(|| (existing.is_none() && store.write_scope().is_some()).then(|| vec![store.website_id]));
    if let Some(ids) = website_ids {
        sqlx::query("DELETE FROM product_websites WHERE product_id = $1").bind(id).execute(&mut *tx).await?;
        for website in ids {
            assign_website(&mut tx, id, website).await?;
        }
    }

    // Listed attributes are set or replaced; an empty value removes one.
    let mut specs = Vec::new();
    for attribute in attributes {
        if own_prices && attribute.attribute_code == "special_price" {
            let special = attribute.value.parse::<f64>().ok().map(cents);
            sqlx::query(
                "UPDATE product_website_prices SET special_price_cents = $1 WHERE product_id = $2 AND website_id = $3",
            )
            .bind(special)
            .bind(id)
            .bind(store.website_id)
            .execute(&mut *tx)
            .await?;
        } else if let Some((_, update)) = SPECIAL.iter().find(|(code, _)| *code == attribute.attribute_code) {
            sqlx::query(*update).bind(&attribute.value).bind(id).execute(&mut *tx).await?;
        } else {
            specs.push((attribute.attribute_code, attribute.value));
        }
    }
    catalog::set_attributes(&mut tx, id, &specs).await?;
    tx.commit().await?;

    reindex_product(sku).await?;
    let shown = if store.explicit { store.id } else { 0 };
    // A store view that does not sell the product answers with the defaults.
    let saved = match find(shown, sku).await? {
        Some(product) => product,
        None => find(0, sku).await?.ok_or_else(no_product)?,
    };
    with_attributes(&saved, &store).await
}

fn cents(value: f64) -> i64 {
    (value * 100.0).round() as i64
}

pub(crate) async fn reindex_product(sku: &str) -> ApiResult<()> {
    crate::services::price_rules::reindex(Some(sku)).await?;
    crate::services::opensearch::index_product(sku).await;
    Ok(())
}

async fn assign_website(tx: &mut sqlx::Transaction<'_, sqlx::Any>, product: i64, website: i64) -> ApiResult<()> {
    let known: Option<(i64,)> = sqlx::query_as("SELECT id FROM websites WHERE id = $1 AND id > 0")
        .bind(website)
        .fetch_optional(&mut **tx)
        .await?;
    if known.is_none() {
        return Err(ApiError::bad_request(format!("No website with ID {website}.")));
    }
    sqlx::query("INSERT INTO product_websites (product_id, website_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(product)
        .bind(website)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

#[derive(Deserialize)]
pub struct WebsiteLink {
    #[serde(rename = "productWebsiteLink")]
    link: WebsiteId,
}

#[derive(Deserialize)]
struct WebsiteId {
    website_id: i64,
}

/// POST /V1/products/{sku}/websites
pub async fn add_website(
    headers: HeaderMap,
    Path(sku): Path<String>,
    Json(body): Json<WebsiteLink>,
) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Catalog::products").await?;
    let id = find(0, &sku).await?.ok_or_else(no_product)?.id;
    let mut tx = pool()?.begin().await?;
    assign_website(&mut tx, id, body.link.website_id).await?;
    tx.commit().await?;
    reindex_product(&sku).await?;
    Ok(Json(true))
}

/// DELETE /V1/products/{sku}/websites/{websiteId}
pub async fn remove_website(
    headers: HeaderMap,
    Path((sku, website)): Path<(String, i64)>,
) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Catalog::products").await?;
    let id = find(0, &sku).await?.ok_or_else(no_product)?.id;
    let done = sqlx::query("DELETE FROM product_websites WHERE product_id = $1 AND website_id = $2")
        .bind(id)
        .bind(website)
        .execute(pool()?)
        .await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::not_found("The product is not on this website."));
    }
    reindex_product(&sku).await?;
    Ok(Json(true))
}

/// DELETE /rest/{store}/V1/products/{sku}/store-values - back to the default
/// values ("Use Default Value" in Magento's admin).
pub async fn use_defaults(headers: HeaderMap, Path(sku): Path<String>) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Catalog::products").await?;
    let store = store::current().await?;
    let store_id = store.write_scope().ok_or_else(|| ApiError::bad_request("Name a store view in the URL."))?;
    let id = find(0, &sku).await?.ok_or_else(no_product)?.id;
    let mut tx = pool()?.begin().await?;
    sqlx::query("DELETE FROM product_store_values WHERE product_id = $1 AND store_id = $2")
        .bind(id)
        .bind(store_id)
        .execute(&mut *tx)
        .await?;
    if store.website_prices() {
        sqlx::query("DELETE FROM product_website_prices WHERE product_id = $1 AND website_id = $2")
            .bind(id)
            .bind(store.website_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    reindex_product(&sku).await?;
    Ok(Json(true))
}

/// This store view's categories and the root of the tree to show: the store's
/// own root when the client named the store, else the top of the catalog.
pub(crate) async fn category_rows() -> ApiResult<(Vec<Category>, i64)> {
    let store = store::current().await?;
    let all: Vec<Category> = sqlx::query_as(
        "SELECT id, parent_id, name, is_active, position FROM store_categories \
         WHERE store_id = $1 ORDER BY position, id",
    )
    .bind(store.id)
    .fetch_all(pool()?)
    .await?;
    let own = store.write_scope().map(|_| store.root_category_id);
    let root = all
        .iter()
        .find(|c| own.map_or(c.parent_id.is_none(), |id| c.id == id))
        .ok_or_else(|| ApiError::not_found("No root category."))?
        .id;
    Ok((all, root))
}

/// GET /V1/categories
pub async fn categories() -> ApiResult<Json<Value>> {
    let (all, root) = category_rows().await?;
    let tree = all.iter().find(|c| c.id == root).map(|c| c.tree(&all, 0));
    Ok(Json(tree.unwrap_or_default()))
}

#[derive(Deserialize)]
pub struct UpdateCategory {
    category: CategoryChanges,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CategoryChanges {
    name: Option<String>,
    is_active: Option<bool>,
}

/// PUT /V1/categories/{id} - for one store view when the URL names it.
pub async fn update_category(
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(body): Json<UpdateCategory>,
) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Catalog::categories").await?;
    category_exists(id).await?;
    let CategoryChanges { name, is_active } = body.category;
    let name = name.map(|n| n.trim().to_string());
    if name.as_deref() == Some("") {
        return Err(ApiError::bad_request("A category name is required."));
    }
    let query = match store::current().await?.write_scope() {
        None => sqlx::query(
            "UPDATE categories SET name = COALESCE($1, name), is_active = COALESCE($2, is_active) WHERE id = $3",
        )
        .bind(name)
        .bind(is_active.map(i64::from))
        .bind(id),
        Some(store_id) => sqlx::query(
            "INSERT INTO category_store_values (name, is_active, category_id, store_id) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (category_id, store_id) DO UPDATE SET \
             name = COALESCE(excluded.name, category_store_values.name), \
             is_active = COALESCE(excluded.is_active, category_store_values.is_active)",
        )
        .bind(name)
        .bind(is_active.map(i64::from))
        .bind(id)
        .bind(store_id),
    };
    query.execute(pool()?).await?;
    Ok(Json(true))
}

#[derive(Deserialize)]
pub struct SaveCategory {
    category: CategoryInput,
}

#[derive(Deserialize)]
struct CategoryInput {
    name: String,
    parent_id: Option<i64>,
    is_active: Option<bool>,
    position: Option<i64>,
}

async fn category_exists(id: i64) -> ApiResult<()> {
    sqlx::query_as::<_, (i64,)>("SELECT id FROM categories WHERE id = $1")
        .bind(id)
        .fetch_optional(pool()?)
        .await?
        .map(|_| ())
        .ok_or_else(|| ApiError::not_found("No such category."))
}

/// POST /V1/categories - under `parent_id`, or the default category (2).
pub async fn create_category(headers: HeaderMap, Json(body): Json<SaveCategory>) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Catalog::categories").await?;
    let input = body.category;
    if input.name.trim().is_empty() {
        return Err(ApiError::bad_request("A category name is required."));
    }
    let parent = input.parent_id.unwrap_or(2);
    category_exists(parent).await?;
    let created: Category = sqlx::query_as(
        "INSERT INTO categories (parent_id, name, is_active, position) VALUES ($1, $2, $3, $4) \
         RETURNING id, parent_id, name, is_active, position",
    )
    .bind(parent)
    .bind(input.name.trim())
    .bind(i64::from(input.is_active.unwrap_or(true)))
    .bind(input.position.unwrap_or(0))
    .fetch_one(pool()?)
    .await?;
    Ok(Json(json!({
        "id": created.id,
        "parent_id": parent,
        "name": created.name,
        "is_active": created.is_active == 1,
        "position": created.position,
    })))
}

/// GET /V1/categories/{id}/products - products assigned to the category itself.
pub async fn category_products(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_Catalog::categories").await?;
    category_exists(id).await?;
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT p.sku, c.position FROM category_products c JOIN products p ON p.id = c.product_id \
         WHERE c.category_id = $1 ORDER BY c.position, p.id",
    )
    .bind(id)
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows
        .into_iter()
        .map(|(sku, position)| json!({ "sku": sku, "position": position, "category_id": id.to_string() }))
        .collect()))
}

#[derive(Deserialize)]
pub struct AssignProduct {
    #[serde(rename = "productLink")]
    product_link: ProductLink,
}

#[derive(Deserialize)]
struct ProductLink {
    sku: String,
    #[serde(default)]
    position: i64,
}

/// POST /V1/categories/{id}/products
pub async fn assign_product(
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(body): Json<AssignProduct>,
) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Catalog::categories").await?;
    category_exists(id).await?;
    let product = find(0, &body.product_link.sku).await?.ok_or_else(no_product)?;
    sqlx::query(
        "INSERT INTO category_products (category_id, product_id, position) VALUES ($1, $2, $3) \
         ON CONFLICT (category_id, product_id) DO UPDATE SET position = excluded.position",
    )
    .bind(id)
    .bind(product.id)
    .bind(body.product_link.position)
    .execute(pool()?)
    .await?;
    crate::services::price_rules::reindex(Some(&product.sku)).await?;
    Ok(Json(true))
}

/// DELETE /V1/categories/{id}/products/{sku}
pub async fn unassign_product(
    headers: HeaderMap,
    Path((id, sku)): Path<(i64, String)>,
) -> ApiResult<Json<bool>> {
    authorize(&headers, "Magento_Catalog::categories").await?;
    let product = find(0, &sku).await?.ok_or_else(no_product)?;
    let removed = sqlx::query("DELETE FROM category_products WHERE category_id = $1 AND product_id = $2")
        .bind(id)
        .bind(product.id)
        .execute(pool()?)
        .await?;
    if removed.rows_affected() == 0 {
        return Err(ApiError::not_found("The product is not in this category."));
    }
    crate::services::price_rules::reindex(Some(&sku)).await?;
    Ok(Json(true))
}
