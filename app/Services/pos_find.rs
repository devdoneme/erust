//! What a cashier picks from: a register's products, by barcode or words, and
//! narrowed down by category, stock, price and attributes. Variants are listed
//! one by one, as each is sold and counted by itself.
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};

use super::store::{self, Store};
use super::{listing, ApiError, ApiResult};
use crate::models::product::money;

const PAGE: i64 = 40;
/// Deep enough for a shop, and the till has little room.
const DEPTH: usize = 4;

/// The register's store view and the place its goods are taken from.
pub async fn register(id: i64) -> ApiResult<(Store, i64)> {
    let (code, location): (String, i64) =
        sqlx::query_as("SELECT s.code, r.stock_location_id FROM pos_registers r JOIN stores s ON s.id = r.store_id WHERE r.id = $1")
            .bind(id)
            .fetch_optional(pool()?)
            .await?
            .ok_or_else(|| ApiError::not_found("The register doesn't exist."))?;
    Ok((store::named(&code).await?, location))
}

#[derive(Default)]
pub struct Wanted {
    pub q: String,
    /// With everything below it; 0 is all.
    pub category: i64,
    pub in_stock: bool,
    /// In the store's currency, in hundredths.
    pub price: (Option<i64>, Option<i64>),
    /// Attribute and value; all have to fit.
    pub attributes: Vec<(String, String)>,
    pub sort: String,
    pub page: i64,
}

impl Wanted {
    /// From `?q=&category=&in_stock=1&min=&max=&sort=&page=&a_{attribute}=`.
    pub fn read(pairs: &[(String, String)]) -> ApiResult<Self> {
        let mut w = Self::default();
        for (key, value) in pairs.iter().map(|(k, v)| (k.as_str(), v.trim())).filter(|(_, v)| !v.is_empty()) {
            let bad = || ApiError::bad_request(format!("{key} is not valid."));
            let cents = || value.parse::<f64>().ok().filter(|v| (0.0..=1e12).contains(v)).map(|v| (v * 100.0).round() as i64).ok_or_else(bad);
            match key {
                "q" => w.q = value.into(),
                "category" => w.category = value.parse().map_err(|_| bad())?,
                "in_stock" => w.in_stock = value == "1",
                "min" => w.price.0 = Some(cents()?),
                "max" => w.price.1 = Some(cents()?),
                "sort" => w.sort = value.into(),
                "page" => w.page = value.parse().map_err(|_| bad())?,
                _ => {
                    if let Some(name) = key.strip_prefix("a_").filter(|_| w.attributes.len() < 12) {
                        w.attributes.push((name.into(), value.into()));
                    }
                }
            }
        }
        w.page = w.page.clamp(1, 1000);
        Ok(w)
    }
}

/// $1 is the place, $2 the store view.
const SOLD: &str = "FROM (SELECT p.*, COALESCE((SELECT l.on_hand - l.committed - l.reserved FROM inventory_levels l \
        WHERE l.variant_id = p.id AND l.location_id = CASE WHEN p.type_id IN ('virtual', 'downloadable') THEN 0 ELSE $1 END), 0) AS there \
     FROM store_products p WHERE p.store_id = $2 AND p.status = 1 AND p.type_id NOT IN ('configurable', 'grouped')) p";

/// What is in a bundle has to be there; the bundle itself is not counted.
const IN_STOCK: &str = " AND CASE WHEN p.type_id = 'bundle' THEN NOT EXISTS (SELECT 1 FROM bundle_components b JOIN products c ON c.id = b.child_id \
        WHERE b.bundle_id = p.id AND b.qty > COALESCE((SELECT l.on_hand - l.committed - l.reserved FROM inventory_levels l \
            WHERE l.variant_id = c.id AND l.location_id = CASE WHEN c.type_id IN ('virtual', 'downloadable') THEN 0 ELSE $1 END), 0)) \
        ELSE p.there > 0 END";

async fn rows(store: &Store, location: i64, rest: &str, texts: &[String]) -> ApiResult<Vec<Value>> {
    // Only constants and $n are put into the text; every value is bound.
    let sql = format!("SELECT p.sku, p.name, p.type_id, p.there, p.final_cents {SOLD} WHERE {rest}");
    let mut query = sqlx::query_as::<_, (String, String, String, i64, i64)>(sqlx::AssertSqlSafe(sql)).bind(location).bind(store.id);
    for text in texts {
        query = query.bind(text);
    }
    Ok(query
        .fetch_all(pool()?)
        .await?
        .into_iter()
        .map(|(sku, name, kind, qty, cents)| json!({
            // A bundle has no price or stock of its own; the preview shows both.
            "sku": sku, "name": name, "type_id": kind,
            "qty": (kind != "bundle").then_some(qty),
            "price": (kind != "bundle").then(|| money(store.convert(cents))),
        }))
        .collect())
}

/// An exact SKU or barcode, whatever else is chosen: a scan has to work. Else
/// a page of what fits, and whether there is `more`.
pub async fn products(store: &Store, location: i64, w: &Wanted) -> ApiResult<Value> {
    let q = w.q.trim();
    if !q.is_empty() && w.page == 1 {
        let rest = "(p.sku = $3 OR p.id = (SELECT b.id FROM products b WHERE b.barcode = $3)) ORDER BY p.id LIMIT 20";
        let found = rows(store, location, rest, &[q.to_string()]).await?;
        if !found.is_empty() {
            // Two products with one barcode: the cashier has to choose.
            return Ok(json!({ "exact": found.len() == 1, "items": found, "more": false }));
        }
    }
    let mut texts: Vec<String> = Vec::new();
    let mut next = |text: String| {
        texts.push(text);
        format!("${}", texts.len() + 2)
    };
    let mut sql = String::from("TRUE");
    if !q.is_empty() {
        let at = next(q.into());
        sql.push_str(&format!(" AND (strpos(lower(p.name), lower({at})) > 0 OR strpos(lower(p.sku), lower({at})) > 0)"));
    }
    // A variant is in the categories of its product.
    const OWN: &str = "SELECT p.id UNION ALL SELECT r.parent_id FROM product_relations r JOIN products o ON o.id = r.parent_id \
        WHERE r.child_id = p.id AND o.type_id = 'configurable'";
    if w.category > 0 {
        let at = next(w.category.to_string());
        sql.push_str(&format!(
            " AND EXISTS (SELECT 1 FROM category_products cp WHERE cp.product_id IN ({OWN}) AND cp.category_id IN \
             (WITH RECURSIVE t AS (SELECT {at}::TEXT::BIGINT AS id UNION SELECT c.id FROM categories c JOIN t ON c.parent_id = t.id \
              WHERE c.is_active = 1) SELECT id FROM t))"
        ));
    }
    for (name, value) in &w.attributes {
        let any: Vec<String> = listing::forms(name, value)
            .into_iter()
            .map(|form| {
                let at = next(form);
                format!("v.specs @> {at}::JSONB OR v.variant_options @> {at}::JSONB")
            })
            .collect();
        sql.push_str(&format!(" AND EXISTS (SELECT 1 FROM products v WHERE v.id IN ({OWN}) AND ({}))", any.join(" OR ")));
    }
    for (bound, sign) in [(w.price.0, ">="), (w.price.1, "<=")] {
        if let Some(cents) = bound {
            let at = next(store.to_base(cents).to_string());
            sql.push_str(&format!(" AND p.type_id <> 'bundle' AND p.final_cents {sign} {at}::TEXT::BIGINT"));
        }
    }
    if w.in_stock {
        sql.push_str(IN_STOCK);
    }
    let order = match w.sort.as_str() {
        "price_asc" => "p.final_cents, p.id",
        "price_desc" => "p.final_cents DESC, p.id",
        "newest" => "p.id DESC",
        _ => "p.name, p.id",
    };
    // One more than shown tells whether there is another page.
    let rest = format!("{sql} ORDER BY {order} LIMIT {} OFFSET {}", PAGE + 1, (w.page - 1) * PAGE);
    let mut items = rows(store, location, &rest, &texts).await?;
    let more = items.len() as i64 > PAGE;
    items.truncate(PAGE as usize);
    Ok(json!({ "exact": false, "items": items, "more": more }))
}

/// The categories to choose from, and the attributes of the chosen one.
pub async fn filters(store: &Store, category: i64) -> ApiResult<Value> {
    let categories = listing::categories_in(store, store.root_category_id, DEPTH).await?;
    let schema: Option<(String,)> = if category > 0 {
        sqlx::query_as("SELECT attribute_schema::TEXT FROM categories WHERE id = $1 AND is_active = 1")
            .bind(category)
            .fetch_optional(pool()?)
            .await?
    } else {
        None
    };
    let attributes = match schema {
        Some((schema,)) => listing::filters(category, &serde_json::from_str(&schema).unwrap_or_default()).await?,
        None => Vec::new(),
    };
    Ok(json!({ "categories": categories, "attributes": attributes }))
}
