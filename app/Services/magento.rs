//! Access to an existing Magento Open Source database (EAV catalog). Read-only
//! unless `MAGENTO_ALLOW_WRITES=1`.
//! Adobe Commerce (`row_id` staging) and table prefixes are not supported.
use std::sync::OnceLock;

use larust_support::orm::sqlx::{self, mysql::MySqlPool, mysql::MySqlPoolOptions};
use larust_support::serde_json::{json, Value};

use super::{ApiError, ApiResult};

static POOL: OnceLock<MySqlPool> = OnceLock::new();

fn pool() -> ApiResult<&'static MySqlPool> {
    if let Some(pool) = POOL.get() {
        return Ok(pool);
    }
    let url = larust_support::config_env::env("MAGENTO_DATABASE_URL");
    if url.is_empty() {
        return Err(ApiError::not_found("No Magento database is configured."));
    }
    let pool = MySqlPoolOptions::new().max_connections(5).connect_lazy(&url)?;
    Ok(POOL.get_or_init(|| pool))
}

/// One EAV value: the store's own row wins over the default store (0).
macro_rules! value {
    ($table:literal, $code:literal, $cast:literal) => {
        concat!(
            "(SELECT CAST(v.value AS ", $cast, ") FROM ", $table, " v ",
            "JOIN eav_attribute a ON a.attribute_id = v.attribute_id ",
            "JOIN eav_entity_type t ON t.entity_type_id = a.entity_type_id ",
            "WHERE t.entity_type_code = 'catalog_product' AND a.attribute_code = '", $code, "' ",
            "AND v.entity_id = e.entity_id AND v.store_id IN (0, ?) ",
            "ORDER BY v.store_id DESC LIMIT 1)"
        )
    };
}

macro_rules! select {
    ($tail:literal) => {
        concat!(
            "SELECT CAST(e.entity_id AS SIGNED) AS id, e.sku, e.type_id, ",
            "CAST(e.attribute_set_id AS SIGNED) AS attribute_set_id, ",
            value!("catalog_product_entity_varchar", "name", "CHAR"), " AS name, ",
            value!("catalog_product_entity_decimal", "price", "DOUBLE"), " AS price, ",
            value!("catalog_product_entity_int", "status", "SIGNED"), " AS status, ",
            value!("catalog_product_entity_int", "visibility", "SIGNED"), " AS visibility, ",
            "CAST(s.qty AS DOUBLE) AS qty, CAST(s.is_in_stock AS SIGNED) AS is_in_stock ",
            "FROM catalog_product_entity e ",
            "LEFT JOIN cataloginventory_stock_item s ON s.product_id = e.entity_id AND s.stock_id = 1 ",
            $tail
        )
    };
}

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    sku: String,
    type_id: String,
    attribute_set_id: i64,
    name: Option<String>,
    price: Option<f64>,
    status: Option<i64>,
    visibility: Option<i64>,
    qty: Option<f64>,
    is_in_stock: Option<i64>,
}

impl Row {
    fn to_magento(&self) -> Value {
        json!({
            "id": self.id,
            "sku": self.sku,
            "name": self.name,
            "attribute_set_id": self.attribute_set_id,
            "price": self.price,
            "status": self.status,
            "visibility": self.visibility,
            "type_id": self.type_id,
            "extension_attributes": {
                "stock_item": { "qty": self.qty, "is_in_stock": self.is_in_stock == Some(1) }
            }
        })
    }
}

pub async fn product(sku: &str, store_id: i64) -> ApiResult<Value> {
    sqlx::query_as::<_, Row>(select!("WHERE e.sku = ?"))
        .bind(store_id)
        .bind(store_id)
        .bind(store_id)
        .bind(store_id)
        .bind(sku)
        .fetch_optional(pool()?)
        .await?
        .map(|row| row.to_magento())
        .ok_or_else(|| ApiError::not_found("The product that was requested doesn't exist."))
}

pub async fn products(store_id: i64, page_size: i64, current_page: i64) -> ApiResult<Value> {
    let rows = sqlx::query_as::<_, Row>(select!("ORDER BY e.entity_id LIMIT ? OFFSET ?"))
        .bind(store_id)
        .bind(store_id)
        .bind(store_id)
        .bind(store_id)
        .bind(page_size)
        .bind((current_page - 1) * page_size)
        .fetch_all(pool()?)
        .await?;
    let (total,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM catalog_product_entity")
        .fetch_one(pool()?)
        .await?;
    Ok(json!({
        "items": rows.iter().map(Row::to_magento).collect::<Vec<_>>(),
        "search_criteria": { "page_size": page_size, "current_page": current_page },
        "total_count": total,
    }))
}

macro_rules! category_value {
    ($table:literal, $code:literal, $cast:literal) => {
        concat!(
            "(SELECT CAST(v.value AS ", $cast, ") FROM ", $table, " v ",
            "JOIN eav_attribute a ON a.attribute_id = v.attribute_id ",
            "JOIN eav_entity_type t ON t.entity_type_id = a.entity_type_id ",
            "WHERE t.entity_type_code = 'catalog_category' AND a.attribute_code = '", $code, "' ",
            "AND v.entity_id = c.entity_id AND v.store_id IN (0, ?) ",
            "ORDER BY v.store_id DESC LIMIT 1)"
        )
    };
}

#[derive(sqlx::FromRow)]
struct CategoryRow {
    id: i64,
    parent_id: i64,
    position: i64,
    level: i64,
    name: Option<String>,
    is_active: Option<i64>,
}

fn tree(node: &CategoryRow, all: &[CategoryRow]) -> Value {
    json!({
        "id": node.id,
        "parent_id": node.parent_id,
        "name": node.name,
        "is_active": node.is_active == Some(1),
        "position": node.position,
        "level": node.level,
        // Following `level` as well keeps corrupt parent loops from recursing forever.
        "children_data": all.iter()
            .filter(|c| c.parent_id == node.id && c.level > node.level)
            .map(|c| tree(c, all))
            .collect::<Vec<_>>(),
    })
}

/// The whole tree under Magento's technical root (the row with `parent_id` 0).
pub async fn categories(store_id: i64) -> ApiResult<Value> {
    let rows: Vec<CategoryRow> = sqlx::query_as(concat!(
        "SELECT CAST(c.entity_id AS SIGNED) AS id, CAST(c.parent_id AS SIGNED) AS parent_id, ",
        "CAST(c.position AS SIGNED) AS position, CAST(c.level AS SIGNED) AS level, ",
        category_value!("catalog_category_entity_varchar", "name", "CHAR"), " AS name, ",
        category_value!("catalog_category_entity_int", "is_active", "SIGNED"), " AS is_active ",
        "FROM catalog_category_entity c ORDER BY c.position, c.entity_id"
    ))
    .bind(store_id)
    .bind(store_id)
    .fetch_all(pool()?)
    .await?;
    rows.iter()
        .find(|c| c.parent_id == 0)
        .map(|root| tree(root, &rows))
        .ok_or_else(|| ApiError::not_found("No root category."))
}

/// Values for one product; `None` leaves an attribute alone.
#[derive(Default)]
pub struct Changes {
    pub name: Option<String>,
    pub price: Option<f64>,
    pub status: Option<i64>,
    pub visibility: Option<i64>,
}

/// `catalog_eav_attribute.is_global`: 0 store, 1 global, 2 website.
const ATTRIBUTE: &str = "SELECT CAST(a.attribute_id AS SIGNED), CAST(c.is_global AS SIGNED) \
    FROM eav_attribute a JOIN eav_entity_type t ON t.entity_type_id = a.entity_type_id \
    JOIN catalog_eav_attribute c ON c.attribute_id = a.attribute_id \
    WHERE t.entity_type_code = 'catalog_product' AND a.attribute_code = ?";

macro_rules! upsert {
    ($table:literal) => {
        concat!(
            "INSERT INTO ", $table, " (attribute_id, store_id, entity_id, value) VALUES (?, ?, ?, ?) ",
            "ON DUPLICATE KEY UPDATE value = VALUES(value)"
        )
    };
}

/// The (attribute, store) to write to, honouring the attribute's scope.
async fn target(
    tx: &mut sqlx::Transaction<'_, sqlx::MySql>,
    code: &str,
    store_id: i64,
) -> ApiResult<(i64, i64)> {
    let (attribute_id, scope): (i64, i64) = sqlx::query_as(ATTRIBUTE)
        .bind(code)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| ApiError::bad_request(format!("The attribute {code} does not exist.")))?;
    if scope != 0 && store_id != 0 {
        // Magento would never read, or would inconsistently read, such a row.
        return Err(ApiError::bad_request(format!("{code} is not store scoped here; use store_id=0.")));
    }
    Ok((attribute_id, store_id))
}

/// Writes EAV values of an existing product in one transaction. Magento's
/// observers, URL rewrites, "on save" indexers and caches do not run.
pub async fn save_product(sku: &str, store_id: i64, changes: &Changes) -> ApiResult<()> {
    if larust_support::config_env::env("MAGENTO_ALLOW_WRITES") != "1" {
        return Err(ApiError(
            larust_http::axum::http::StatusCode::FORBIDDEN,
            "Writing to the Magento database is disabled (MAGENTO_ALLOW_WRITES).".into(),
        ));
    }
    let mut tx = pool()?.begin().await?;
    let (id,): (i64,) = sqlx::query_as(
        "SELECT CAST(entity_id AS SIGNED) FROM catalog_product_entity WHERE sku = ? FOR UPDATE",
    )
    .bind(sku)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::not_found("The product that was requested doesn't exist."))?;
    let store: Option<(i64,)> = sqlx::query_as("SELECT CAST(store_id AS SIGNED) FROM store WHERE store_id = ?")
        .bind(store_id)
        .fetch_optional(&mut *tx)
        .await?;
    if store.is_none() {
        return Err(ApiError::bad_request("No such store."));
    }

    if let Some(name) = &changes.name {
        let (attribute, store) = target(&mut tx, "name", store_id).await?;
        sqlx::query(upsert!("catalog_product_entity_varchar"))
            .bind(attribute).bind(store).bind(id).bind(name)
            .execute(&mut *tx).await?;
    }
    if let Some(price) = changes.price {
        let (attribute, store) = target(&mut tx, "price", store_id).await?;
        sqlx::query(upsert!("catalog_product_entity_decimal"))
            .bind(attribute).bind(store).bind(id).bind(price)
            .execute(&mut *tx).await?;
    }
    for (code, value) in [("status", changes.status), ("visibility", changes.visibility)] {
        let Some(value) = value else { continue };
        let (attribute, store) = target(&mut tx, code, store_id).await?;
        sqlx::query(upsert!("catalog_product_entity_int"))
            .bind(attribute).bind(store).bind(id).bind(value)
            .execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE catalog_product_entity SET updated_at = CURRENT_TIMESTAMP WHERE entity_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}
