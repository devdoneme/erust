//! Catalog without EAV: attributes are JSONB on the product, checked against
//! the JSON Schema (draft 7) of its category. See migration 0002.
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Map, Value};
use serde::Deserialize;

use super::{stock, ApiError, ApiResult};
use crate::models::product::money;

type Tx<'a> = sqlx::Transaction<'a, sqlx::Any>;
type Attributes = Map<String, Value>;

fn read(text: &str) -> Attributes {
    serde_json::from_str(text).unwrap_or_default()
}

// --- categories and their schemas ---

/// Attribute names go into search filters, so they are plain words.
fn check_names<'a>(names: impl Iterator<Item = &'a String>) -> ApiResult<()> {
    for name in names {
        let plain = name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if name.is_empty() || name.len() > 60 || !plain {
            return Err(ApiError::bad_request(format!("Attribute name {name:?}: use up to 60 letters a-z, digits and _.")));
        }
    }
    Ok(())
}

fn check_schema(schema: &Value) -> ApiResult<()> {
    let bad = |why: String| ApiError::bad_request(format!("attribute_schema is not a valid JSON Schema (draft 7): {why}"));
    if !schema.is_object() {
        return Err(bad("it must be an object".into()));
    }
    jsonschema::draft7::meta::validate(schema).map_err(|e| bad(e.to_string()))?;
    // Building it also refuses references to other documents.
    jsonschema::draft7::new(schema).map_err(|e| bad(e.to_string()))?;
    check_names(schema["properties"].as_object().into_iter().flat_map(|p| p.keys()))
}

/// Specs and options are checked as one object: the schema does not say on
/// which level an attribute is kept.
fn check(schema: &Value, specs: &Attributes, options: &Attributes) -> ApiResult<()> {
    let mut all = specs.clone();
    all.extend(options.clone());
    let validator = jsonschema::draft7::new(schema).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let errors: Vec<String> = validator
        .iter_errors(&Value::Object(all))
        .take(10)
        .map(|e| match e.instance_path().to_string() {
            path if path.is_empty() => e.to_string(),
            path => format!("{}: {e}", path.trim_start_matches('/')),
        })
        .collect();
    if errors.is_empty() { Ok(()) } else { Err(ApiError::bad_request(errors.join("; "))) }
}

#[derive(Deserialize)]
pub struct SaveCategory {
    name: Option<String>,
    slug: Option<String>,
    parent_id: Option<i64>,
    is_active: Option<bool>,
    attribute_schema: Option<Value>,
}

/// Lower case, without accents, words joined by -.
async fn slug(tx: &mut Tx<'_>, given: Option<&str>, name: &str) -> ApiResult<String> {
    let (slug,): (String,) = sqlx::query_as(
        "SELECT left(trim(BOTH '-' FROM regexp_replace(lower(unaccent($1)), '[^a-z0-9]+', '-', 'g')), 200)",
    )
    .bind(given.unwrap_or(name))
    .fetch_one(&mut **tx)
    .await?;
    if slug.is_empty() { Err(ApiError::bad_request("The slug needs a letter or digit.")) } else { Ok(slug) }
}

fn check_name(name: Option<&str>) -> ApiResult<Option<&str>> {
    match name.map(str::trim) {
        Some(name) if name.is_empty() || name.len() > 500 => Err(ApiError::bad_request("A name is required.")),
        name => Ok(name),
    }
}

/// Creates a category, or changes the given parts of `id`. A new schema binds
/// products when they are next saved; existing ones are left as they are.
pub async fn save_category(id: Option<i64>, c: &SaveCategory) -> ApiResult<Value> {
    let name = check_name(c.name.as_deref())?;
    if let Some(schema) = &c.attribute_schema {
        check_schema(schema)?;
    }
    let schema = c.attribute_schema.as_ref().map(Value::to_string);
    let mut tx = pool()?.begin().await?;
    let saved: Option<(i64,)> = if let Some(id) = id {
        let slug = match &c.slug {
            Some(given) => Some(slug(&mut tx, Some(given), "").await?),
            None => None,
        };
        sqlx::query_as(
            "UPDATE categories SET name = COALESCE($1, name), slug = COALESCE($2, slug), \
             attribute_schema = COALESCE($3::JSONB, attribute_schema), is_active = COALESCE($5, is_active) \
             WHERE id = $4 RETURNING id",
        )
        .bind(name)
        .bind(slug)
        .bind(schema)
        .bind(id)
        .bind(c.is_active.map(i64::from))
        .fetch_optional(&mut *tx)
        .await?
    } else {
        let name = name.ok_or_else(|| ApiError::bad_request("A name is required."))?;
        let slug = slug(&mut tx, c.slug.as_deref(), name).await?;
        // Under the default category (2) unless told otherwise.
        sqlx::query_as(
            "INSERT INTO categories (name, slug, parent_id, attribute_schema, is_active) \
             SELECT $1, $2, p.id, COALESCE($3, '{}')::JSONB, $5 FROM categories p WHERE p.id = $4 RETURNING id",
        )
        .bind(name)
        .bind(slug)
        .bind(schema)
        .bind(c.parent_id.unwrap_or(2))
        .bind(i64::from(c.is_active.unwrap_or(true)))
        .fetch_optional(&mut *tx)
        .await?
    };
    let (id,) = saved.ok_or_else(|| ApiError::not_found("The category doesn't exist."))?;
    tx.commit().await?;
    category(id).await
}

pub async fn category(id: i64) -> ApiResult<Value> {
    let (name, slug, parent, active, schema): (String, Option<String>, Option<i64>, i64, String) =
        sqlx::query_as("SELECT name, slug, parent_id, is_active, attribute_schema::TEXT FROM categories WHERE id = $1")
            .bind(id)
            .fetch_optional(pool()?)
            .await?
            .ok_or_else(|| ApiError::not_found("The category doesn't exist."))?;
    Ok(json!({ "id": id, "name": name, "slug": slug, "parent_id": parent, "is_active": active == 1,
        "attribute_schema": read(&schema) }))
}

async fn schema_of(tx: &mut Tx<'_>, category: i64) -> ApiResult<Value> {
    let (schema,): (String,) = sqlx::query_as("SELECT attribute_schema::TEXT FROM categories WHERE id = $1")
        .bind(category)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| ApiError::bad_request("The category doesn't exist."))?;
    Ok(Value::Object(read(&schema)))
}

// --- products ---

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveProduct {
    category_id: Option<i64>,
    brand_id: Option<i64>,
    name: Option<String>,
    slug: Option<String>,
    /// `draft`, `active` or `archived`.
    status: Option<String>,
    specs: Option<Attributes>,
    /// Added, or changed by SKU. A product keeps the variants not listed.
    #[serde(default)]
    variants: Vec<SaveVariant>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveVariant {
    sku: String,
    barcode: Option<String>,
    base_price: Option<f64>,
    cost_price: Option<f64>,
    weight_gram: Option<i64>,
    is_active: Option<bool>,
    variant_options: Option<Attributes>,
    /// What can be sold online.
    qty: Option<i64>,
}

fn cents(value: Option<f64>) -> ApiResult<Option<i64>> {
    match value {
        Some(v) if !(0.0..=1_000_000_000.0).contains(&v) => Err(ApiError::bad_request("The price is out of range.")),
        v => Ok(v.map(|v| (v * 100.0).round() as i64)),
    }
}

/// As text for a variant's name: "Đen / XL".
fn described(options: &Attributes) -> String {
    let texts = options.values().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string));
    texts.collect::<Vec<_>>().join(" / ")
}

struct Shared {
    category: i64,
    brand: Option<i64>,
    name: String,
    specs: Attributes,
    status: i64,
    disabled_as: &'static str,
}

/// Creates a product with its variants, or changes `id`. With one variant and
/// no options the product and what is sold are one row, a simple product.
pub async fn save_product(id: Option<i64>, p: &SaveProduct) -> ApiResult<Value> {
    let name = check_name(p.name.as_deref())?;
    if p.variants.len() > 500 {
        return Err(ApiError::bad_request("At most 500 variants can be saved at once."));
    }
    let mut tx = pool()?.begin().await?;
    type Row = (Option<i64>, Option<i64>, String, String, i64, String, String);
    let old: Option<Row> = match id {
        None => None,
        Some(id) => Some(
            sqlx::query_as(
                "SELECT category_id, brand_id, name, specs::TEXT, status, disabled_as, type_id FROM products p \
                 WHERE id = $1 AND NOT EXISTS (SELECT 1 FROM product_relations r WHERE r.child_id = p.id) FOR UPDATE",
            )
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::not_found("The product doesn't exist."))?,
        ),
    };
    let (status, disabled_as) = match p.status.as_deref() {
        Some("active") => (1, "draft"),
        Some("draft") => (2, "draft"),
        Some("archived") => (2, "archived"),
        Some(_) => return Err(ApiError::bad_request("status must be draft, active or archived.")),
        None => old.as_ref().map_or((1, "draft"), |o| (o.4, if o.5 == "archived" { "archived" } else { "draft" })),
    };
    let shared = Shared {
        category: p.category_id.or(old.as_ref().and_then(|o| o.0))
            .ok_or_else(|| ApiError::bad_request("A category_id is required."))?,
        brand: p.brand_id.or(old.as_ref().and_then(|o| o.1)),
        name: name.map(str::to_string).or(old.as_ref().map(|o| o.2.clone()))
            .ok_or_else(|| ApiError::bad_request("A name is required."))?,
        specs: p.specs.clone().or(old.as_ref().map(|o| read(&o.3))).unwrap_or_default(),
        status,
        disabled_as,
    };
    check_names(shared.specs.keys())?;
    let schema = schema_of(&mut tx, shared.category).await?;
    let slug = match (&p.slug, id) {
        (None, Some(_)) => None,
        (given, _) => Some(slug(&mut tx, given.as_deref(), &shared.name).await?),
    };

    let single = match &old {
        Some(old) => old.6 != "configurable",
        None => p.variants.len() == 1 && p.variants[0].variant_options.as_ref().is_none_or(Map::is_empty),
    };
    if p.variants.is_empty() && id.is_none() {
        return Err(ApiError::bad_request("At least one variant is required."));
    }
    if single && (p.variants.len() > 1 || p.variants.iter().any(|v| v.variant_options.as_ref().is_some_and(|o| !o.is_empty()))) {
        return Err(ApiError::bad_request("This product is sold as it is and cannot have variants."));
    }
    let parent = if single {
        match p.variants.first() {
            Some(v) => save_variant(&mut tx, &shared, &schema, v, id, true).await?,
            None => id.unwrap_or_default(),
        }
    } else if let Some(id) = id {
        id
    } else {
        // The general product is not sold itself; its SKU only has to be unique.
        let sku = format!("spu-{}", slug.as_deref().unwrap_or_default()).chars().take(64).collect::<String>();
        let (id,): (i64,) = sqlx::query_as(
            "INSERT INTO products (sku, name, price_cents, type_id) VALUES ($1, $2, 0, 'configurable') RETURNING id",
        )
        .bind(sku)
        .bind(&shared.name)
        .fetch_one(&mut *tx)
        .await?;
        id
    };
    if single {
        check(&schema, &shared.specs, &Map::new())?;
    }
    update_shared(&mut tx, parent, &shared, Some(shared.status)).await?;
    sqlx::query("UPDATE products SET slug = COALESCE($1, slug) WHERE id = $2").bind(slug).bind(parent).execute(&mut *tx).await?;
    if !single {
        for v in &p.variants {
            let child = save_variant(&mut tx, &shared, &schema, v, Some(parent), false).await?;
            sqlx::query("INSERT INTO product_relations (parent_id, child_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
                .bind(parent)
                .bind(child)
                .execute(&mut *tx)
                .await?;
        }
        refresh_variants(&mut tx, parent, &shared, &schema).await?;
        // Shown in lists: the lowest price it can be had for.
        sqlx::query(
            "UPDATE products SET price_cents = COALESCE((SELECT MIN(c.price_cents) FROM product_relations r \
             JOIN products c ON c.id = r.child_id WHERE r.parent_id = $1 AND c.status = 1), price_cents) WHERE id = $1",
        )
        .bind(parent)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("INSERT INTO category_products (category_id, product_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(shared.category)
        .bind(parent)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    super::price_rules::reindex_family(parent).await?;
    super::meili::flush().await;
    product(parent).await
}

async fn update_shared(tx: &mut Tx<'_>, id: i64, s: &Shared, status: Option<i64>) -> ApiResult<()> {
    sqlx::query(
        "UPDATE products SET category_id = $1, brand_id = $2, name = $3, specs = $4::JSONB, \
         status = COALESCE($5, status), disabled_as = $6, updated_at = now() WHERE id = $7",
    )
    .bind(s.category)
    .bind(s.brand)
    .bind(&s.name)
    .bind(Value::Object(s.specs.clone()).to_string())
    .bind(status)
    .bind(s.disabled_as)
    .bind(id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Variants repeat the specs of their product, so one index finds them by
/// both. Every variant, changed or not, has to fit the schema and be unique.
async fn refresh_variants(tx: &mut Tx<'_>, parent: i64, shared: &Shared, schema: &Value) -> ApiResult<()> {
    let children: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT p.id, p.sku, p.variant_options::TEXT FROM product_relations r JOIN products p ON p.id = r.child_id \
         WHERE r.parent_id = $1 ORDER BY p.id FOR UPDATE OF p",
    )
    .bind(parent)
    .fetch_all(&mut **tx)
    .await?;
    let mut seen: Vec<Attributes> = Vec::new();
    for (id, sku, options) in children {
        let options = read(&options);
        check(schema, &shared.specs, &options).map_err(|e| ApiError::bad_request(format!("{sku}: {}", e.1)))?;
        if seen.contains(&options) {
            return Err(ApiError::bad_request(format!("{sku} has the same options as another variant.")));
        }
        let name = match described(&options) {
            text if text.is_empty() => shared.name.clone(),
            text => format!("{} - {text}", shared.name),
        };
        let own = Shared { name, specs: shared.specs.clone(), ..*shared };
        update_shared(tx, id, &own, None).await?;
        seen.push(options);
    }
    Ok(())
}

/// `owner` is the row itself for a single product, otherwise the parent. An
/// SKU that belongs to something else is refused.
async fn save_variant(
    tx: &mut Tx<'_>,
    shared: &Shared,
    schema: &Value,
    v: &SaveVariant,
    owner: Option<i64>,
    single: bool,
) -> ApiResult<i64> {
    let sku = v.sku.trim();
    if sku.is_empty() || sku.len() > 64 {
        return Err(ApiError::bad_request("A SKU of at most 64 bytes is required."));
    }
    let barcode = v.barcode.as_deref().map(str::trim);
    if v.weight_gram.is_some_and(|w| !(0..=1_000_000_000).contains(&w)) || barcode.is_some_and(|b| b.len() > 128) {
        return Err(ApiError::bad_request("The weight or barcode is not valid."));
    }
    let (price, cost) = (cents(v.base_price)?, cents(v.cost_price)?);
    let options = v.variant_options.as_ref();
    if let Some(options) = options {
        check_names(options.keys())?;
        if let Some(twice) = options.keys().find(|k| shared.specs.contains_key(*k)) {
            return Err(ApiError::bad_request(format!("{twice} is both in specs and in variant_options.")));
        }
    }
    let existing: Option<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT p.id, (SELECT r.parent_id FROM product_relations r WHERE r.child_id = p.id LIMIT 1) \
         FROM products p WHERE p.sku = $1 FOR UPDATE",
    )
    .bind(sku)
    .fetch_optional(&mut **tx)
    .await?;
    let id = match existing {
        Some((id, parent)) if (if single { Some(id) } else { parent }) == owner && owner.is_some() => id,
        Some(_) => return Err(ApiError::bad_request(format!("SKU {sku} is already used."))),
        None if single && owner.is_some() => return Err(ApiError::bad_request("The SKU cannot be changed.")),
        None => {
            let price = price.ok_or_else(|| ApiError::bad_request(format!("{sku}: a base_price is required.")))?;
            sqlx::query_as::<_, (i64,)>("INSERT INTO products (sku, name, price_cents) VALUES ($1, $2, $3) RETURNING id")
                .bind(sku)
                .bind(&shared.name)
                .bind(price)
                .fetch_one(&mut **tx)
                .await?
                .0
        }
    };
    if single {
        check(schema, &shared.specs, &Map::new())?;
    }
    sqlx::query(
        "UPDATE products SET price_cents = COALESCE($1, price_cents), cost_price_cents = COALESCE($2, cost_price_cents), \
         weight_gram = COALESCE($3, weight_gram), barcode = CASE WHEN $4::TEXT IS NULL THEN barcode ELSE NULLIF($4, '') END, \
         variant_options = COALESCE($5::JSONB, variant_options), status = COALESCE($6, status) WHERE id = $7",
    )
    .bind(price)
    .bind(cost)
    .bind(v.weight_gram)
    .bind(barcode)
    .bind(options.map(|o| Value::Object(o.clone()).to_string()))
    .bind(v.is_active.map(|a| if a { 1_i64 } else { 2 }))
    .bind(id)
    .execute(&mut **tx)
    .await?;
    if let Some(qty) = v.qty {
        stock::set_online(tx, id, qty).await?;
    }
    Ok(id)
}

pub async fn product(id: i64) -> ApiResult<Value> {
    type Row = (Option<i64>, Option<i64>, String, Option<String>, i64, String, String, String);
    let p: Row = sqlx::query_as(
        "SELECT category_id, brand_id, name, slug, status, disabled_as, specs::TEXT, type_id FROM products WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool()?)
    .await?
    .ok_or_else(|| ApiError::not_found("The product doesn't exist."))?;
    type Variant = (i64, String, Option<String>, i64, i64, i64, i64, String, i64);
    let variants: Vec<Variant> = sqlx::query_as(
        "SELECT p.id, p.sku, p.barcode, p.price_cents, p.cost_price_cents, p.weight_gram, p.status, \
         p.variant_options::TEXT, s.qty FROM products p JOIN store_products s ON s.id = p.id AND s.store_id = 0 \
         WHERE p.id IN (SELECT child_id FROM product_relations WHERE parent_id = $1 \
            UNION ALL SELECT $1 WHERE $2 <> 'configurable') ORDER BY p.id",
    )
    .bind(id)
    .bind(&p.7)
    .fetch_all(pool()?)
    .await?;
    Ok(json!({
        "id": id, "category_id": p.0, "brand_id": p.1, "name": p.2, "slug": p.3,
        "status": if p.4 == 1 { "active" } else { p.5.as_str() }, "specs": read(&p.6),
        "variants": variants.into_iter().map(|v| json!({
            "id": v.0, "sku": v.1, "barcode": v.2, "base_price": money(v.3), "cost_price": money(v.4),
            "weight_gram": v.5, "is_active": v.6 == 1, "variant_options": read(&v.7), "qty": v.8,
        })).collect::<Vec<_>>(),
    }))
}

// --- the Magento API ---

/// The value the category's schema expects for a text, as the Magento API only
/// has texts. A text that does not fit stays one, for the schema to refuse.
fn typed(schema: &Value, code: &str, text: &str) -> Value {
    let wanted = schema["properties"][code]["type"].as_str().unwrap_or("string");
    let parsed = serde_json::from_str::<Value>(text).ok().filter(|v| match wanted {
        "integer" | "number" => v.is_number(),
        "boolean" => v.is_boolean(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        _ => false,
    });
    parsed.unwrap_or_else(|| json!(text))
}

/// Sets attributes from the Magento API; an empty text removes one.
pub async fn set_attributes(tx: &mut Tx<'_>, product: i64, changes: &[(String, String)]) -> ApiResult<()> {
    if changes.is_empty() {
        return Ok(());
    }
    check_names(changes.iter().map(|c| &c.0))?;
    // The caller has just written the product, so its row is locked.
    let (specs, options, category, parents): (String, String, Option<i64>, i64) = sqlx::query_as(
        "SELECT specs::TEXT, variant_options::TEXT, category_id, \
         (SELECT COUNT(*) FROM product_relations r WHERE r.parent_id = products.id) FROM products WHERE id = $1",
    )
    .bind(product)
    .fetch_one(&mut **tx)
    .await?;
    let (mut specs, mut options) = (read(&specs), read(&options));
    let schema = match category {
        Some(category) => schema_of(tx, category).await?,
        None => json!({}),
    };
    for (code, text) in changes {
        let target = if options.contains_key(code) { &mut options } else { &mut specs };
        if text.is_empty() {
            target.remove(code);
        } else {
            target.insert(code.clone(), typed(&schema, code, text));
        }
    }
    // What a general product lacks may be in its variants' options.
    if parents == 0 {
        check(&schema, &specs, &options)?;
    }
    sqlx::query("UPDATE products SET specs = $1::JSONB, variant_options = $2::JSONB, updated_at = now() WHERE id = $3")
        .bind(Value::Object(specs).to_string())
        .bind(Value::Object(options).to_string())
        .bind(product)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

// --- search ---

/// `specs.socket=LGA1700,AM5` and the like: any of the values.
pub struct Filter {
    /// `specs`, `options`, or one of the plain fields.
    pub group: String,
    pub name: String,
    pub values: Vec<String>,
}

pub struct Query {
    pub q: String,
    pub filters: Vec<Filter>,
    /// `specs.socket`
    pub facets: Vec<String>,
    pub price: (Option<f64>, Option<f64>),
    pub descending: Option<bool>,
    pub page: i64,
    pub size: i64,
}

fn field(name: &str) -> ApiResult<(String, String)> {
    let found = match name.split_once('.') {
        Some((group @ ("specs" | "options"), name)) => Some((group, name)),
        None if ["category_id", "brand_id"].contains(&name) => Some(("", name)),
        _ => None,
    };
    let (group, name) = found.ok_or_else(|| ApiError::bad_request(format!("{name} cannot be filtered by.")))?;
    check_names(std::iter::once(&name.to_string()))?;
    Ok((group.into(), name.into()))
}

/// Reads `?q=&filter[specs.socket]=LGA1700&facets=options.color&min_price=&max_price=&sort=price:asc&page=&page_size=`.
pub fn query(pairs: &[(String, String)]) -> ApiResult<Query> {
    let mut found = Query {
        q: String::new(), filters: Vec::new(), facets: Vec::new(), price: (None, None), descending: None, page: 1, size: 20,
    };
    let number = |v: &str| v.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| ApiError::bad_request("A number is not valid."));
    for (key, value) in pairs {
        match key.as_str() {
            "q" => found.q = value.trim().chars().take(200).collect(),
            "facets" => {
                for name in value.split(',').filter(|n| !n.is_empty()).take(30) {
                    field(name)?;
                    found.facets.push(name.into());
                }
            }
            "min_price" => found.price.0 = Some(number(value)?),
            "max_price" => found.price.1 = Some(number(value)?),
            "sort" => {
                found.descending = match value.as_str() {
                    "price:asc" => Some(false),
                    "price:desc" => Some(true),
                    _ => return Err(ApiError::bad_request("sort must be price:asc or price:desc.")),
                }
            }
            "page" => found.page = (number(value)? as i64).clamp(1, 100_000),
            "page_size" => found.size = (number(value)? as i64).clamp(1, 100),
            key => {
                let name = key.strip_prefix("filter[").and_then(|k| k.strip_suffix(']'));
                let (group, name) = field(name.ok_or_else(|| ApiError::bad_request(format!("Unknown parameter {key}.")))?)?;
                let values = value.split(',').map(str::trim).filter(|v| !v.is_empty()).take(50).map(str::to_string).collect();
                found.filters.push(Filter { group, name, values });
            }
        }
    }
    if found.filters.len() > 30 {
        return Err(ApiError::bad_request("At most 30 filters can be used."));
    }
    Ok(found)
}

/// Active variants. Meilisearch answers when MEILISEARCH_URL is set; without
/// it, or when it fails, PostgreSQL does, but then without facet counts.
pub async fn search(q: &Query) -> ApiResult<Value> {
    if super::meili::configured() {
        match super::meili::search(q).await {
            Ok(found) => return Ok(found),
            Err(error) => eprintln!("meilisearch: {}", error.1),
        }
    }
    in_database(q).await
}

/// Containment (@>) in the GIN indexes. A value may be a text or, when it
/// reads as one, a number or true/false; an array matches by any member.
async fn in_database(q: &Query) -> ApiResult<Value> {
    let mut sql = String::from(
        "FROM products p WHERE p.status = 1 AND p.type_id <> 'configurable' AND NOT EXISTS (SELECT 1 FROM \
         product_relations r JOIN products s ON s.id = r.parent_id WHERE r.child_id = p.id AND s.status <> 1)",
    );
    // Only column names from fixed lists and $n are put into the text.
    let mut texts: Vec<String> = Vec::new();
    for f in &q.filters {
        let mut any = Vec::new();
        for value in &f.values {
            if f.group.is_empty() {
                texts.push(value.clone());
                any.push(format!("p.{}::TEXT = ${}", f.name, texts.len()));
                continue;
            }
            let column = if f.group == "specs" { "p.specs" } else { "p.variant_options" };
            let mut forms = vec![json!(value), json!([value])];
            if let Some(other) = serde_json::from_str::<Value>(value).ok().filter(|v| v.is_number() || v.is_boolean()) {
                forms.extend([other.clone(), json!([other])]);
            }
            for form in forms {
                texts.push(json!({ f.name.as_str(): form }).to_string());
                any.push(format!("{column} @> ${}::JSONB", texts.len()));
            }
        }
        sql.push_str(&format!(" AND ({})", if any.is_empty() { "FALSE".into() } else { any.join(" OR ") }));
    }
    for (bound, sign) in [(q.price.0, ">="), (q.price.1, "<=")] {
        if let Some(value) = bound {
            texts.push(((value * 100.0).round() as i64).to_string());
            sql.push_str(&format!(" AND p.price_cents {sign} ${}::BIGINT", texts.len()));
        }
    }
    if !q.q.is_empty() {
        texts.push(super::search::match_query(&q.q).await?.unwrap_or_default());
        sql.push_str(&format!(
            " AND p.id IN (SELECT m.product_id FROM product_search m WHERE m.store_id = 0 \
             AND m.document @@ to_tsquery('shop', ${}))",
            texts.len()
        ));
    }
    let order = match q.descending {
        None => "p.id",
        Some(false) => "p.price_cents, p.id",
        Some(true) => "p.price_cents DESC, p.id",
    };
    type Row = (i64, String, String, i64, String, String);
    let page = format!(
        "SELECT p.id, p.sku, p.name, p.price_cents, p.specs::TEXT, p.variant_options::TEXT {sql} \
         ORDER BY {order} LIMIT {} OFFSET {}",
        q.size, (q.page - 1) * q.size
    );
    let count = format!("SELECT COUNT(*) {sql}");
    let mut rows = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(page));
    let mut total = sqlx::query_as::<_, (i64,)>(sqlx::AssertSqlSafe(count));
    for text in &texts {
        rows = rows.bind(text);
        total = total.bind(text);
    }
    let (rows, total) = (rows.fetch_all(pool()?), total.fetch_one(pool()?));
    let (rows, total) = tokio::try_join!(rows, total)?;
    Ok(json!({
        "items": rows.into_iter().map(|r| json!({
            "id": r.0, "sku": r.1, "name": r.2, "price": money(r.3), "specs": read(&r.4), "options": read(&r.5),
        })).collect::<Vec<_>>(),
        "total": total.0, "page": q.page, "page_size": q.size, "facets": null, "engine": "postgresql",
    }))
}
