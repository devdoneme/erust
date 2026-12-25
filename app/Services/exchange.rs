//! CSV files with products, customers, stock and tax rates
//! (Magento_ImportExport, Magento_TaxImportExport), at once or at set times.
use std::collections::HashSet;
use std::path::PathBuf;

use larust_support::orm::{pool, sqlx};

use super::operations::{self, Outcome, Task};
use super::{csv, media, methods, stock, tax, ApiError, ApiResult};
use crate::controllers::feed_controller::COUNTRIES;

type Tx = sqlx::Transaction<'static, sqlx::Any>;

pub const ENTITIES: [&str; 5] = ["products", "customers", "stock", "tax_rates", "table_rates"];

const PRODUCTS: &[&str] = &["sku", "product_type", "name", "price", "qty", "product_online", "base_image", "additional_images"];
const CUSTOMERS: &[&str] = &["email", "firstname", "lastname", "telephone", "group"];
const STOCK: &[&str] = &["sku", "location", "qty", "safety_stock"];
const TAX_RATES: &[&str] =
    &["Code", "Country", "State", "Zip/Post Code", "Rate", "Zip/Post is Range", "Range From", "Range To"];
const TABLE_RATES: &[&str] = &["Country", "Region/State", "Zip/Postal Code", "Order Subtotal (and above)", "Shipping Price"];

/// The resource that is needed besides that for importing or exporting.
pub fn resource(entity: &str) -> ApiResult<Option<&'static str>> {
    match entity {
        "products" => Ok(None),
        "customers" => Ok(Some("Magento_Customer::manage")),
        "stock" => Ok(Some("Erust_Pos::stock")),
        "tax_rates" => Ok(Some("Magento_Tax::manage_tax")),
        "table_rates" => Ok(Some("Magento_Shipping::config_shipping")),
        _ => Err(ApiError::bad_request("entity must be products, customers, stock, tax_rates or table_rates.")),
    }
}

fn percent(bp: i64) -> String {
    format!("{}.{:02}", bp / 100, bp % 100)
}

// --- out ---

pub async fn export(entity: &str) -> ApiResult<(String, i64)> {
    resource(entity)?;
    let mut lines = 0;
    let mut out = String::new();
    let mut add = |fields: &[String]| {
        out.push_str(&csv::line(fields));
        lines += 1;
    };
    match entity {
        "products" => {
            add(&PRODUCTS.map_strings());
            let rows: Vec<(String, String, String, i64, i64, i64)> =
                sqlx::query_as("SELECT sku, type_id, name, price_cents, online_qty(id), status FROM products ORDER BY id")
                    .fetch_all(pool()?)
                    .await?;
            let pictures: Vec<(String, String, String)> = sqlx::query_as(
                "SELECT p.sku, split_part(string_agg(i.file, ',' ORDER BY i.position, i.id), ',', 1), \
                 COALESCE(string_agg(i.file, ',' ORDER BY i.position, i.id) FILTER (WHERE i.id <> (SELECT o.id FROM product_images o \
                    WHERE o.product_id = p.id ORDER BY o.position, o.id LIMIT 1)), '') \
                 FROM products p JOIN product_images i ON i.product_id = p.id GROUP BY p.id",
            )
            .fetch_all(pool()?)
            .await?;
            let mut pictures: std::collections::HashMap<_, _> = pictures.into_iter().map(|(sku, first, more)| (sku, (first, more))).collect();
            for (sku, kind, name, cents, qty, status) in rows {
                let (first, more) = pictures.remove(&sku).unwrap_or_default();
                add(&[sku, kind, name, percent(cents), qty.to_string(), i64::from(status == 1).to_string(), first, more]);
            }
        }
        "customers" => {
            add(&CUSTOMERS.map_strings());
            let rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
                "SELECT c.email::TEXT, c.firstname, c.lastname, COALESCE(c.telephone, ''), COALESCE(g.code::TEXT, '') \
                 FROM customers c LEFT JOIN customer_groups g ON g.id = c.group_id ORDER BY c.id",
            )
            .fetch_all(pool()?)
            .await?;
            for (email, first, last, telephone, group) in rows {
                add(&[email, first, last, telephone, group]);
            }
        }
        "stock" => {
            add(&STOCK.map_strings());
            let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
                "SELECT p.sku, l.code::TEXT, v.on_hand, v.safety_stock FROM inventory_levels v JOIN products p ON p.id = v.variant_id \
                 JOIN locations l ON l.id = v.location_id WHERE p.type_id = 'simple' ORDER BY p.id, l.id",
            )
            .fetch_all(pool()?)
            .await?;
            for (sku, place, qty, safety) in rows {
                add(&[sku, place, qty.to_string(), safety.to_string()]);
            }
        }
        "table_rates" => {
            add(&TABLE_RATES.map_strings());
            let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
                "SELECT country_id::TEXT, postcode::TEXT, min_subtotal_cents, price_cents FROM shipping_tablerates \
                 ORDER BY country_id, postcode, min_subtotal_cents",
            )
            .fetch_all(pool()?)
            .await?;
            for (country, postcode, from, price) in rows {
                add(&[country, "*".into(), postcode, percent(from), percent(price)]);
            }
        }
        _ => {
            add(&TAX_RATES.map_strings());
            for (_, country, region, postcode, from, to, ppm) in tax::all().await? {
                let end = |v: Option<i64>| v.map(|v| v.to_string()).unwrap_or_default();
                let range = if from.is_some() { "1" } else { "" };
                let code = format!("{country}-{region}-{postcode}-Rate 1");
                add(&[code, country, region, postcode, tax::percent(ppm).to_string(), range.into(), end(from), end(to)]);
            }
        }
    }
    Ok((out, lines - 1))
}

trait Strings {
    fn map_strings(&self) -> Vec<String>;
}

impl Strings for [&str] {
    fn map_strings(&self) -> Vec<String> {
        self.iter().map(|s| s.to_string()).collect()
    }
}

// --- in ---

struct Record {
    line: usize,
    values: Vec<(String, String)>,
}

impl Record {
    /// An empty value is none: it keeps what there is.
    fn get(&self, name: &str) -> Option<&str> {
        self.values.iter().find(|(n, _)| n == name).map(|(_, v)| v.trim()).filter(|v| !v.is_empty())
    }

    fn whole(&self, name: &str) -> Result<Option<i64>, String> {
        match self.get(name).map(str::parse::<i64>) {
            None => Ok(None),
            Some(Ok(v)) if (0..=1_000_000_000).contains(&v) => Ok(Some(v)),
            Some(_) => Err(format!("invalid {name}")),
        }
    }
}

/// The rows, once the columns are known to be right. Errors are for the file
/// as a whole.
fn read(text: &str, known: &[&str], key: &[&str], errors: &mut Vec<String>) -> Result<Vec<Record>, String> {
    let mut records = csv::parse(text)?.into_iter();
    let (_, header) = records.next().ok_or("The file is empty.")?;
    let header: Vec<String> = header.iter().map(|h| h.trim().to_string()).collect();
    if let Some(unknown) = header.iter().find(|h| !known.contains(&h.as_str())) {
        return Err(format!("Unknown column: {unknown}."));
    }
    let repeated = (1..header.len()).any(|n| header[..n].contains(&header[n]));
    if repeated || key.iter().any(|k| !header.iter().any(|h| h == k)) {
        return Err(format!("The file needs one {} column and no column twice.", key.join(" and one ")));
    }
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for (line, values) in records {
        if values.len() != header.len() {
            errors.push(format!("Line {line}: {} columns instead of {}", values.len(), header.len()));
            continue;
        }
        let record = Record { line, values: header.iter().cloned().zip(values).collect() };
        // Rates may share a country; they differ by the rest of the place.
        let place: &[&str] = match known {
            _ if known == TAX_RATES => &["Country", "State", "Zip/Post Code", "Range From", "Range To"],
            _ if known == TABLE_RATES => &["Country", "Zip/Postal Code", "Order Subtotal (and above)"],
            _ => key,
        };
        let whole: Vec<&str> = place.iter().map(|k| record.get(k).unwrap_or("*")).collect();
        let whole = whole.join("\0");
        let name: Vec<String> = key.iter().map(|k| record.get(k).unwrap_or_default().to_string()).collect();
        if let Some(n) = name.iter().position(String::is_empty) {
            errors.push(format!("Line {line}: {} is missing", key[n]));
        } else if !seen.insert(if known == PRODUCTS { whole } else { whole.to_lowercase() }) {
            // SKUs tell upper from lower case; the others do not.
            errors.push(format!("Line {line}: {} {} is repeated", key[0].to_uppercase(), name[0]));
        } else {
            found.push(record);
        }
    }
    Ok(found)
}

/// Adds or updates. All rows are saved or, when any has an error or it is only
/// a check, none.
pub async fn import(entity: &str, text: &str, check_only: bool, username: &str) -> ApiResult<Outcome> {
    resource(entity)?;
    let (known, key): (&[&str], &[&str]) = match entity {
        "products" => (PRODUCTS, &["sku"]),
        "customers" => (CUSTOMERS, &["email"]),
        "stock" => (STOCK, &["sku", "location"]),
        "table_rates" => (TABLE_RATES, &["Country"]),
        _ => (TAX_RATES, &["Country"]),
    };
    let mut done = Outcome::default();
    let records = match read(text, known, key, &mut done.errors) {
        Ok(records) => records,
        Err(error) => return Ok(Outcome { errors: vec![error], ..done }),
    };
    done.total = records.len() as i64;
    let mut changed = Vec::new();
    // Pictures to keep once everything else is right: (where, name).
    let mut pictures = Vec::new();
    let mut tx = pool()?.begin().await?;
    match entity {
        "products" => products(&mut tx, &records, &mut done, &mut changed, &mut pictures).await?,
        "customers" => customers(&mut tx, &records, &mut done).await?,
        "stock" => levels(&mut tx, &records, &mut done, username).await?,
        "table_rates" => table_rates(&mut tx, &records, &mut done).await?,
        _ => tax_rates(&mut tx, &records, &mut done).await?,
    }
    if check_only || !done.errors.is_empty() {
        // Dropping the transaction undoes every row.
        return Ok(done);
    }
    for (path, name) in pictures {
        let bytes = tokio::fs::read(path).await.map_err(media::failed)?;
        media::write(media::directory(), &name, &bytes).await?;
    }
    tx.commit().await?;
    if changed.len() > 200 {
        super::price_rules::reindex(None).await?;
        if super::opensearch::configured() {
            super::opensearch::reindex().await?;
        }
    } else {
        for sku in &changed {
            crate::controllers::catalog_controller::reindex_product(sku).await?;
        }
    }
    Ok(done)
}

struct Product<'a> {
    sku: &'a str,
    kind: Option<&'a str>,
    name: Option<&'a str>,
    cents: Option<i64>,
    qty: Option<i64>,
    status: Option<i64>,
    /// The main one and others.
    pictures: (Option<&'a str>, Vec<&'a str>),
}

fn read_product(r: &Record) -> Result<Product<'_>, String> {
    let sku = r.get("sku").filter(|s| s.len() <= 64).ok_or("a SKU of at most 64 bytes is required")?;
    let kind = r.get("product_type");
    if kind.is_some_and(|k| !crate::models::product::TYPES.contains(&k)) {
        return Err("unknown product_type".into());
    }
    let cents = match r.get("price").map(str::parse::<f64>) {
        None => None,
        Some(Ok(v)) if (0.0..=1_000_000_000.0).contains(&v) => Some((v * 100.0).round() as i64),
        Some(_) => return Err("invalid price".into()),
    };
    let status = match r.get("product_online") {
        None => None,
        Some("1") => Some(1),
        Some("0" | "2") => Some(2),
        Some(_) => return Err("product_online must be 1 or 0".into()),
    };
    let more = r.get("additional_images").unwrap_or_default().split(',').map(str::trim).filter(|n| !n.is_empty()).collect();
    Ok(Product { sku, kind, name: r.get("name"), cents, qty: r.whole("qty")?, status, pictures: (r.get("base_image"), more) })
}

/// The name a picture from a file is or will be kept under. It is one that is
/// kept already, or one waiting in `storage/exchange/images`.
async fn picture(given: &str, pending: &mut Vec<(PathBuf, String)>) -> Result<String, String> {
    if media::is_kept_name(given) && tokio::fs::try_exists(media::directory().join(given)).await.unwrap_or(false) {
        return Ok(given.into());
    }
    let path = media::waiting().join(given);
    if let Some((_, name)) = pending.iter().find(|(p, _)| *p == path) {
        return Ok(name.clone());
    }
    let bytes = match media::is_plain_name(given) {
        true => tokio::fs::read(&path).await.ok(),
        false => None,
    };
    let bytes = bytes.ok_or_else(|| format!("there is no picture {given}"))?;
    let plain = media::plain(given).await.map_err(|e| e.1)?;
    let name = media::name(&plain, &bytes).map_err(|why| format!("{given}: {why}"))?;
    pending.push((path, name.clone()));
    Ok(name)
}

async fn products(
    tx: &mut Tx,
    records: &[Record],
    done: &mut Outcome,
    changed: &mut Vec<String>,
    pending: &mut Vec<(PathBuf, String)>,
) -> ApiResult<()> {
    for record in records {
        let line = record.line;
        let row = match read_product(record) {
            Ok(row) => row,
            Err(error) => {
                done.errors.push(format!("Line {line}: {error}"));
                continue;
            }
        };
        let existing: Option<(i64, String)> = sqlx::query_as("SELECT id, type_id FROM products WHERE sku = $1")
            .bind(row.sku)
            .fetch_optional(&mut **tx)
            .await?;
        let mut names = Vec::new();
        for (given, first) in row.pictures.0.iter().map(|n| (*n, true)).chain(row.pictures.1.iter().map(|n| (*n, false))) {
            match picture(given, pending).await {
                Ok(name) => names.push((name, first)),
                Err(error) => done.errors.push(format!("Line {line}: {error}")),
            }
        }
        let id = if let Some((id, kind)) = existing {
            if row.kind.is_some_and(|k| k != kind) {
                done.errors.push(format!("Line {line}: the product type cannot be changed"));
                continue;
            }
            sqlx::query(
                "UPDATE products SET name = COALESCE($1, name), price_cents = COALESCE($2, price_cents), \
                 status = COALESCE($3, status) WHERE id = $4",
            )
            .bind(row.name)
            .bind(row.cents)
            .bind(row.status)
            .bind(id)
            .execute(&mut **tx)
            .await?;
            if let Some(qty) = row.qty {
                stock::set_online(tx, id, qty).await?;
            }
            done.updated += 1;
            id
        } else {
            let (Some(name), Some(cents)) = (row.name, row.cents) else {
                done.errors.push(format!("Line {line}: a new product needs a name and a price"));
                continue;
            };
            let (id,): (i64,) = sqlx::query_as(
                "INSERT INTO products (sku, name, price_cents, status, type_id) VALUES ($1, $2, $3, $4, $5) RETURNING id",
            )
            .bind(row.sku)
            .bind(name)
            .bind(cents)
            .bind(row.status.unwrap_or(1))
            .bind(row.kind.unwrap_or("simple"))
            .fetch_one(&mut **tx)
            .await?;
            stock::set_online(tx, id, row.qty.unwrap_or(0)).await?;
            done.created += 1;
            id
        };
        for (name, first) in names {
            if let Err(error) = media::add(tx, id, &name, "", first).await {
                done.errors.push(format!("Line {line}: {}", error.1));
            }
        }
        changed.push(row.sku.to_string());
    }
    Ok(())
}

/// New customers get a password nobody knows; they claim the account through
/// the password reset.
async fn customers(tx: &mut Tx, records: &[Record], done: &mut Outcome) -> ApiResult<()> {
    let (random,): (String,) = sqlx::query_as("SELECT random_hex(32)").fetch_one(&mut **tx).await?;
    let hash = super::admin::hashed(random).await?;
    let groups: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, lower(code::TEXT) FROM customer_groups WHERE id > 0").fetch_all(&mut **tx).await?;
    for r in records {
        let mut wrong = |what: &str| done.errors.push(format!("Line {}: {what}", r.line));
        let email = r.get("email").unwrap_or_default();
        if !email.contains('@') || email.len() > 254 {
            wrong("invalid email");
            continue;
        }
        let telephone = match r.get("telephone") {
            None => None,
            Some(text) => match super::pos_desk::phone(text) {
                Some(number) => Some(number),
                None => {
                    wrong("invalid telephone");
                    continue;
                }
            },
        };
        let group = match r.get("group").map(str::to_lowercase) {
            None => None,
            Some(code) => match groups.iter().find(|(_, c)| *c == code) {
                Some((id, _)) => Some(*id),
                None => {
                    wrong("there is no such customer group");
                    continue;
                }
            },
        };
        let taken: Option<(i64,)> = sqlx::query_as("SELECT id FROM customers WHERE telephone = $1 AND email <> $2")
            .bind(telephone.as_deref())
            .bind(email)
            .fetch_optional(&mut **tx)
            .await?;
        if taken.is_some() {
            wrong("another customer has this telephone");
            continue;
        }
        let changed = sqlx::query(
            "UPDATE customers SET firstname = COALESCE($1, firstname), lastname = COALESCE($2, lastname), \
             telephone = COALESCE($3, telephone), group_id = COALESCE($4, group_id) WHERE email = $5",
        )
        .bind(r.get("firstname"))
        .bind(r.get("lastname"))
        .bind(telephone.as_deref())
        .bind(group)
        .bind(email)
        .execute(&mut **tx)
        .await?;
        if changed.rows_affected() > 0 {
            done.updated += 1;
            continue;
        }
        let (Some(first), Some(last)) = (r.get("firstname"), r.get("lastname")) else {
            wrong("a new customer needs a firstname and a lastname");
            continue;
        };
        sqlx::query(
            "INSERT INTO customers (email, firstname, lastname, telephone, group_id, password_hash) VALUES ($1, $2, $3, $4, COALESCE($5, 1), $6)",
        )
        .bind(email)
        .bind(first)
        .bind(last)
        .bind(telephone.as_deref())
        .bind(group)
        .bind(&hash)
        .execute(&mut **tx)
        .await?;
        done.created += 1;
    }
    Ok(())
}

async fn levels(tx: &mut Tx, records: &[Record], done: &mut Outcome, username: &str) -> ApiResult<()> {
    let places: Vec<(i64, String)> = sqlx::query_as("SELECT id, lower(code::TEXT) FROM locations").fetch_all(&mut **tx).await?;
    let mut rows = Vec::new();
    for r in records {
        let sku = r.get("sku").unwrap_or_default();
        let code = r.get("location").unwrap_or_default().to_lowercase();
        let place = places.iter().find(|(_, c)| *c == code).map(|(id, _)| *id);
        let product: Option<(i64,)> = sqlx::query_as("SELECT id FROM products WHERE sku = $1 AND type_id = 'simple'")
            .bind(sku)
            .fetch_optional(&mut **tx)
            .await?;
        match (product, place, r.whole("qty"), r.whole("safety_stock")) {
            (None, ..) => done.errors.push(format!("Line {}: there is no simple product {sku}", r.line)),
            (_, None, ..) => done.errors.push(format!("Line {}: there is no stock location {code}", r.line)),
            (_, _, Err(error), _) | (_, _, _, Err(error)) => done.errors.push(format!("Line {}: {error}", r.line)),
            (Some((product,)), Some(place), Ok(qty), Ok(safety)) => rows.push((product, place, qty, safety, sku, r.line)),
        }
    }
    rows.sort_unstable();
    stock::lock(tx, &rows.iter().map(|r| r.0).collect::<Vec<_>>()).await?;
    for (product, place, qty, safety, sku, line) in rows {
        if let Some(qty) = qty {
            if let Err(error) = stock::set_counted(tx, place, (product, sku), qty, "CSV import", username).await {
                done.errors.push(format!("Line {line}: {}", error.1));
                continue;
            }
        }
        if let Some(safety) = safety {
            sqlx::query(
                "INSERT INTO inventory_levels (variant_id, location_id, safety_stock) VALUES ($1, $2, $3) \
                 ON CONFLICT (variant_id, location_id) DO UPDATE SET safety_stock = excluded.safety_stock, updated_at = now()",
            )
            .bind(product)
            .bind(place)
            .bind(safety)
            .execute(&mut **tx)
            .await?;
        }
        done.updated += 1;
    }
    Ok(())
}

pub fn country(code: &str) -> Option<&'static str> {
    COUNTRIES.iter().map(|c| c.0).find(|c| c.eq_ignore_ascii_case(code))
}

/// The file Magento writes. `Code` is only a name; the place counts.
async fn tax_rates(tx: &mut Tx, records: &[Record], done: &mut Outcome) -> ApiResult<()> {
    for r in records {
        let mut wrong = |what: &str| done.errors.push(format!("Line {}: {what}", r.line));
        let text = |name: &str| r.get(name).unwrap_or_default();
        let postcode = match text("Zip/Post is Range") {
            "" | "0" => text("Zip/Post Code").to_string(),
            _ => format!("{}-{}", text("Range From"), text("Range To")),
        };
        let place = match tax::Place::read(text("Country"), text("State"), &postcode) {
            Ok(place) => place,
            Err(error) => {
                wrong(error);
                continue;
            }
        };
        if !matches!(text("Zip/Post is Range"), "" | "0") && place.range.is_none() {
            wrong("Range From and Range To must be numbers, the smaller one first");
            continue;
        }
        let Some(ppm) = r.get("Rate").and_then(tax::parse) else {
            wrong("the rate must be a number from 0 to 100");
            continue;
        };
        if tax::save(tx, &place, ppm).await? { done.created += 1 } else { done.updated += 1 }
    }
    Ok(())
}

async fn table_rates(tx: &mut Tx, records: &[Record], done: &mut Outcome) -> ApiResult<()> {
    for r in records {
        let mut wrong = |what: &str| done.errors.push(format!("Line {}: {what}", r.line));
        if !matches!(r.get("Region/State"), None | Some("*")) {
            wrong("shipping prices are not by state, use postcodes");
            continue;
        }
        let place = match methods::TablePlace::read(r.get("Country").unwrap_or_default(), r.get("Zip/Postal Code").unwrap_or_default()) {
            Ok(place) => place,
            Err(error) => {
                wrong(error);
                continue;
            }
        };
        let amount = |name: &str| r.get(name).and_then(|v| v.parse::<f64>().ok()).filter(|v| (0.0..=1_000_000_000.0).contains(v)).map(|v| (v * 100.0).round() as i64);
        let from = if r.get("Order Subtotal (and above)").is_none() { Some(0) } else { amount("Order Subtotal (and above)") };
        let (Some(from), Some(price)) = (from, amount("Shipping Price")) else {
            wrong("the order subtotal and the shipping price must be amounts");
            continue;
        };
        if methods::save_table_rate(tx, &place, from, price).await? { done.created += 1 } else { done.updated += 1 }
    }
    Ok(())
}

// --- at set times ---

/// A plain name, so that nothing outside the folder can be reached.
pub fn is_file_name(name: &str) -> bool {
    name.len() <= 100
        && name.strip_suffix(".csv").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)))
}

pub fn file(name: &str) -> ApiResult<PathBuf> {
    if !is_file_name(name) {
        return Err(ApiError::bad_request("The file name must be letters, digits, - or _ and end in .csv."));
    }
    Ok(crate::paths().storage().join("exchange").join(name))
}

async fn write(entity: String, name: String) -> ApiResult<Outcome> {
    let failed = |e: std::io::Error| ApiError::bad_request(format!("{name}: {e}"));
    let (text, total) = export(&entity).await?;
    let path = file(&name)?;
    if let Some(folder) = path.parent() {
        tokio::fs::create_dir_all(folder).await.map_err(failed)?;
    }
    // Whoever fetches it never sees half a file.
    let half = path.with_extension("part");
    tokio::fs::write(&half, text).await.map_err(failed)?;
    tokio::fs::rename(&half, &path).await.map_err(failed)?;
    Ok(Outcome { total, ..Outcome::default() })
}

async fn load(entity: String, name: String, username: String) -> ApiResult<Outcome> {
    let failed = |e: std::io::Error| ApiError::bad_request(format!("{name}: {e}"));
    let path = file(&name)?;
    let text = tokio::fs::read_to_string(&path).await.map_err(failed)?;
    let done = import(&entity, &text, false, &username).await?;
    if done.errors.is_empty() {
        // Not read again next time.
        tokio::fs::rename(&path, path.with_extension(format!("{}.done", super::token::now()))).await.map_err(failed)?;
    }
    Ok(done)
}

pub async fn run_schedule(id: i64, username: &str) -> ApiResult<bool> {
    let row: Option<(String, String, String)> =
        sqlx::query_as("SELECT direction, entity, file FROM exchange_schedules WHERE id = $1").bind(id).fetch_optional(pool()?).await?;
    let (direction, entity, name) = row.ok_or_else(|| ApiError::not_found("This schedule does not exist."))?;
    sqlx::query("UPDATE exchange_schedules SET last_run_at = unixepoch() WHERE id = $1").bind(id).execute(pool()?).await?;
    let task = Task { kind: &direction, entity: &entity, label: &name, username, check_only: false };
    if direction == "export" {
        operations::finish(task, write(entity.clone(), name.clone())).await
    } else {
        operations::finish(task, load(entity.clone(), name.clone(), username.to_string())).await
    }
}

/// Does what is due. The next time is set first, so two schedulers cannot do
/// the same; times that were missed are not made up for.
pub async fn run_due() -> ApiResult<()> {
    let due: Vec<(i64,)> = sqlx::query_as(
        "UPDATE exchange_schedules s SET next_run_at = (SELECT EXTRACT(EPOCH FROM MIN(t))::BIGINT FROM generate_series( \
            to_timestamp(s.next_run_at) AT TIME ZONE 'UTC', (now() AT TIME ZONE 'UTC') + INTERVAL '2 months', ('1 ' || s.every)::INTERVAL) t \
            WHERE t > now() AT TIME ZONE 'UTC') \
         WHERE s.is_active = 1 AND s.next_run_at <= unixepoch() RETURNING s.id",
    )
    .fetch_all(pool()?)
    .await?;
    let mut problem = Ok(());
    for (id,) in due {
        if let Err(error) = run_schedule(id, "scheduler").await {
            problem = Err(error);
        }
    }
    problem
}
