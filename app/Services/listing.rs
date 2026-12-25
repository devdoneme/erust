//! Products as shoppers see them in lists: one card per product, whatever its
//! number of variants, for the current store view.
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};

use super::{media, opensearch, search, store, ApiResult};
use crate::models::Product;

/// How many products the filter values are collected from.
const SAMPLE: i64 = 5000;
const MAX_VALUES: usize = 20;
/// Counting on past this costs more than the products themselves, and nobody
/// turns that many pages.
pub const COUNTED: i64 = 5000;

#[derive(Default)]
pub struct Wanted {
    pub q: String,
    /// With everything below it; 0 is the whole shop.
    pub category: i64,
    /// Attribute and any of these values, which one variant has to have all of.
    pub attributes: Vec<(String, Vec<String>)>,
    /// In the shopper's currency, in hundredths.
    pub price: (Option<i64>, Option<i64>),
    pub sort: String,
    pub page: i64,
    pub size: i64,
    /// Whether the number of all matches is needed.
    pub count: bool,
}

/// A category and all below it that shoppers may see. `$n` is its id.
macro_rules! tree {
    ($n:literal) => {
        concat!(
            "(WITH RECURSIVE t AS (SELECT ", $n, "::BIGINT AS id UNION SELECT c.id FROM categories c JOIN t ON c.parent_id = t.id \
             WHERE c.is_active = 1) SELECT id FROM t)"
        )
    };
}

pub fn card(store: &store::Store, p: &Product, stock: i64) -> Value {
    let price = |cents: i64| store.format(store.convert(cents));
    // Bundles and groups have no stock of their own to go by.
    let counted = !["bundle", "grouped"].contains(&p.type_id.as_str());
    json!({
        "id": p.id, "url": format!("/product/{}", p.id), "sku": p.sku, "name": p.name, "price": price(p.final_cents),
        "was": (p.final_cents < p.price_cents).then(|| price(p.price_cents)),
        "off": if p.final_cents < p.price_cents { (p.price_cents - p.final_cents) * 100 / p.price_cents } else { 0 },
        "has_variants": p.type_id == "configurable", "sold_out": counted && stock <= 0,
    })
}

/// (cards, number of all matches: `COUNTED` + 1 when there are more, 0 when
/// it was not asked for)
pub async fn find(w: &Wanted) -> ApiResult<(Vec<Value>, i64)> {
    let store = store::current().await?;
    let (size, offset) = (w.size.clamp(1, 60), (w.page.max(1) - 1) * w.size.clamp(1, 60));
    let only_words = w.category == 0 && w.attributes.is_empty() && w.price == (None, None) && w.sort.is_empty();
    if opensearch::configured() && !w.q.trim().is_empty() && only_words {
        let (items, total) = search::products(&w.q, size, offset).await?;
        let mut cards: Vec<Value> = items.iter().map(|p| card(&store, p, p.qty)).collect();
        media::decorate(&mut cards).await?;
        return Ok((cards, total));
    }
    // Only constants and $n are put into the text; every value is bound.
    let mut sql = String::from(
        "FROM store_products p WHERE p.store_id = $1 AND p.status = 1 \
         AND NOT EXISTS (SELECT 1 FROM product_relations r WHERE r.child_id = p.id)",
    );
    if w.category > 0 {
        sql.push_str(concat!(" AND p.id IN (SELECT cp.product_id FROM category_products cp WHERE cp.category_id IN ", tree!("$2"), ")"));
    } else {
        sql.push_str(" AND $2::BIGINT IS NOT NULL");
    }
    let mut texts: Vec<String> = Vec::new();
    let mut next = |text: String| {
        texts.push(text);
        format!("${}", texts.len() + 2)
    };
    if !w.q.trim().is_empty() {
        let words = next(search::match_query(&w.q).await?.unwrap_or_default());
        // A variant's SKU or colour finds its product.
        sql.push_str(&format!(
            " AND p.id IN (SELECT COALESCE(r.parent_id, m.product_id) FROM product_search m \
             LEFT JOIN product_relations r ON r.child_id = m.product_id WHERE m.document @@ to_tsquery('shop', {words}) \
             AND m.store_id = CASE WHEN EXISTS (SELECT 1 FROM product_store_values v WHERE v.product_id = m.product_id \
                AND v.store_id = $1 AND v.name IS NOT NULL) THEN $1 ELSE 0 END)"
        ));
    }
    if !w.attributes.is_empty() {
        sql.push_str(
            " AND p.id IN (SELECT COALESCE(r.parent_id, v.id) FROM products v \
             LEFT JOIN product_relations r ON r.child_id = v.id WHERE v.status = 1",
        );
        for (name, values) in &w.attributes {
            let mut any = Vec::new();
            for value in values {
                for form in forms(name, value) {
                    let at = next(form);
                    any.push(format!("v.specs @> {at}::JSONB OR v.variant_options @> {at}::JSONB"));
                }
            }
            sql.push_str(&format!(" AND ({})", if any.is_empty() { "FALSE".into() } else { any.join(" OR ") }));
        }
        sql.push(')');
    }
    for (bound, sign) in [(w.price.0, ">="), (w.price.1, "<=")] {
        if let Some(cents) = bound {
            let at = next(store.to_base(cents).to_string());
            sql.push_str(&format!(" AND p.final_cents {sign} {at}::BIGINT"));
        }
    }
    let order = match w.sort.as_str() {
        "price_asc" => "p.final_cents, p.id",
        "price_desc" => "p.final_cents DESC, p.id",
        "name" => "p.name, p.id",
        _ => "p.id DESC",
    };
    let list = format!(
        "SELECT p.id, p.sku, p.name, p.price_cents, p.status, p.type_id, CASE WHEN p.type_id = 'configurable' THEN \
            COALESCE((SELECT SUM(online_qty(r.child_id))::BIGINT FROM product_relations r JOIN products c ON c.id = r.child_id \
            WHERE r.parent_id = p.id AND c.status = 1), 0) ELSE p.qty END AS qty, p.final_cents \
         {sql} ORDER BY {order} LIMIT {size} OFFSET {offset}"
    );
    let most = if w.count { COUNTED + 1 } else { 0 };
    let count = format!("SELECT COUNT(*) FROM (SELECT 1 {sql} LIMIT {most}) found");
    let mut rows = sqlx::query_as::<_, Product>(sqlx::AssertSqlSafe(list)).bind(store.id).bind(w.category);
    let mut total = sqlx::query_as::<_, (i64,)>(sqlx::AssertSqlSafe(count)).bind(store.id).bind(w.category);
    for text in &texts {
        rows = rows.bind(text);
        total = total.bind(text);
    }
    let (rows, total) = tokio::try_join!(rows.fetch_all(pool()?), total.fetch_one(pool()?))?;
    let mut cards: Vec<Value> = rows.iter().map(|p| card(&store, p, p.qty)).collect();
    media::decorate(&mut cards).await?;
    Ok((cards, total.0))
}

/// How an attribute with this value can be stored: by itself or in a list, as
/// text or as the number or yes/no it reads as. For `@>`.
pub fn forms(name: &str, value: &str) -> Vec<String> {
    let mut forms = vec![json!(value), json!([value])];
    let other = larust_support::serde_json::from_str::<Value>(value).ok().filter(|v| v.is_number() || v.is_boolean());
    forms.extend(other.into_iter().flat_map(|v| [v.clone(), json!([v])]));
    forms.into_iter().map(|form| json!({ name: form }).to_string()).collect()
}

/// What a category's products can be filtered by: the attributes of its
/// schema, with the values that are in use.
pub async fn filters(category: i64, schema: &Value) -> ApiResult<Vec<Value>> {
    let Some(properties) = schema["properties"].as_object() else { return Ok(Vec::new()) };
    let names: Vec<&String> = properties.iter().filter(|(_, a)| a["type"] != "object").map(|(n, _)| n).take(12).collect();
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(String, String)> = sqlx::query_as(concat!(
        "WITH f AS MATERIALIZED (SELECT p.id FROM products p WHERE p.status = 1 AND p.id IN (SELECT cp.product_id \
            FROM category_products cp WHERE cp.category_id IN ", tree!("$1"), ") ORDER BY p.id DESC LIMIT $2) \
         SELECT a.key, x.value FROM products v \
         CROSS JOIN LATERAL jsonb_each(v.specs || v.variant_options) a \
         CROSS JOIN LATERAL jsonb_array_elements_text(CASE jsonb_typeof(a.value) WHEN 'array' THEN a.value \
            ELSE jsonb_build_array(a.value) END) x \
         WHERE v.status = 1 AND v.id IN (SELECT id FROM f UNION ALL SELECT r.child_id FROM product_relations r JOIN f ON f.id = r.parent_id) \
         AND a.key = ANY(string_to_array($3, ',')) GROUP BY 1, 2 ORDER BY 1, COUNT(*) DESC, 2",
    ))
    .bind(category)
    .bind(SAMPLE)
    .bind(names.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(","))
    .fetch_all(pool()?)
    .await?;
    Ok(names
        .into_iter()
        .filter_map(|name| {
            let about = &properties[name];
            let mut values: Vec<&str> = rows.iter().filter(|r| r.0 == *name).map(|r| r.1.as_str()).take(MAX_VALUES).collect();
            // S, M, L in the order the schema has them, not by popularity.
            let listed: Vec<String> = about["enum"].as_array().or(about["items"]["enum"].as_array()).into_iter().flatten()
                .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string)).collect();
            if !listed.is_empty() {
                values.sort_by_key(|v| listed.iter().position(|l| l == v).unwrap_or(usize::MAX));
            } else if values.iter().all(|v| v.parse::<f64>().is_ok()) {
                values.sort_by(|a, b| a.parse::<f64>().unwrap_or(0.0).total_cmp(&b.parse().unwrap_or(0.0)));
            }
            // One value narrows nothing down.
            (values.len() > 1).then(|| json!({ "name": name, "label": label(name, about), "values": values }))
        })
        .collect())
}

/// `title` from the schema, else the attribute's own name.
pub fn label(name: &str, about: &Value) -> String {
    about["title"].as_str().filter(|t| !t.is_empty()).unwrap_or(name).to_string()
}

/// The categories below `parent`, `depth` levels deep, in this store's words.
pub async fn categories(parent: i64, depth: usize) -> ApiResult<Vec<Value>> {
    categories_in(&*store::current().await?, parent, depth).await
}

pub async fn categories_in(store: &store::Store, parent: i64, depth: usize) -> ApiResult<Vec<Value>> {
    let rows: Vec<(i64, i64, String)> = sqlx::query_as(
        "SELECT c.id, c.parent_id, COALESCE(v.name, c.name) FROM categories c \
         LEFT JOIN category_store_values v ON v.category_id = c.id AND v.store_id = $1 \
         WHERE c.parent_id IS NOT NULL AND COALESCE(v.is_active, c.is_active) = 1 ORDER BY c.position, c.id LIMIT 2000",
    )
    .bind(store.id)
    .fetch_all(pool()?)
    .await?;
    fn below(rows: &[(i64, i64, String)], parent: i64, depth: usize) -> Vec<Value> {
        if depth == 0 {
            return Vec::new();
        }
        let own = rows.iter().filter(|r| r.1 == parent);
        own.map(|r| json!({ "id": r.0, "name": r.2, "url": format!("/category/{}", r.0), "children": below(rows, r.0, depth - 1) })).collect()
    }
    Ok(below(&rows, parent, depth))
}

/// An attribute's value for people; true and false are the theme's to word.
pub fn readable(value: &Value) -> Value {
    match value {
        Value::Array(items) => json!(items.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string)).collect::<Vec<_>>().join(", ")),
        Value::String(_) | Value::Bool(_) => value.clone(),
        other => json!(other.to_string()),
    }
}
