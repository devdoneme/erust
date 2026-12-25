//! What other programs read: Magento_Sitemap, Magento_Robots, Magento_Rss,
//! Magento_Directory's countries, and Magento_ImportExport's product CSV.
use larust_http::axum::extract::Path;
use larust_http::axum::http::{header, HeaderMap};
use larust_http::axum::response::{IntoResponse, Response};
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};

use crate::controllers::catalog_controller::reindex_product;
use crate::middleware::admin::authorize;
use crate::services::emails::escape;
use crate::services::{csv, stock, store, ApiError, ApiResult};

fn typed(kind: &'static str, body: String) -> Response {
    ([(header::CONTENT_TYPE, kind)], body).into_response()
}

/// Most addresses the sitemap protocol allows in one file.
const SITEMAP_LIMIT: i64 = 50_000;

pub async fn sitemap() -> ApiResult<Response> {
    let store = store::current().await?;
    // A rewrite that serves a page is that page's public address.
    let paths: Vec<(String,)> = sqlx::query_as(
        "SELECT COALESCE((SELECT u.request_path FROM url_rewrites u WHERE u.target_path = a.path \
            AND u.redirect_type = 0 AND u.store_id IN (0, $1) ORDER BY u.store_id DESC, u.id LIMIT 1), a.path) FROM ( \
            SELECT '' AS path, 0 AS kind, 0 AS id \
            UNION ALL SELECT 'page/' || identifier, 1, MIN(id) FROM cms_pages \
                WHERE is_active = 1 AND store_id IN (0, $2) GROUP BY identifier \
            UNION ALL SELECT 'product/' || p.id, 2, p.id FROM store_products p WHERE p.store_id = $3 AND p.status = 1 \
         ) a ORDER BY a.kind, a.id LIMIT $4",
    )
    .bind(store.id)
    .bind(store.id)
    .bind(store.id)
    .bind(SITEMAP_LIMIT)
    .fetch_all(pool()?)
    .await?;
    let base = store.base_url();
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    for (path,) in paths {
        xml.push_str(&format!("<url><loc>{}</loc></url>\n", escape(&format!("{base}/{path}"))));
    }
    xml.push_str("</urlset>\n");
    Ok(typed("application/xml", xml))
}

/// Pages that are private or different for every visitor.
pub async fn robots() -> ApiResult<Response> {
    let base = store::current().await?.base_url();
    Ok(typed(
        "text/plain; charset=utf-8",
        format!("User-agent: *\nDisallow: /admin/\nDisallow: /cart\nDisallow: /account\nSitemap: {base}/sitemap.xml\n"),
    ))
}

/// GET /rss/new - the newest products.
pub async fn rss() -> ApiResult<Response> {
    let store = store::current().await?;
    let rows: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT p.id, p.name, p.final_cents FROM store_products p WHERE p.store_id = $1 AND p.status = 1 \
         ORDER BY p.id DESC LIMIT 20",
    )
    .bind(store.id)
    .fetch_all(pool()?)
    .await?;
    let base = escape(&store.base_url());
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rss version=\"2.0\"><channel><title>{0}</title>\
         <link>{base}/</link><description>{0}</description>\n",
        escape(&store.name)
    );
    for (id, name, cents) in rows {
        xml.push_str(&format!(
            "<item><title>{}</title><link>{base}/product/{id}</link><guid>{base}/product/{id}</guid>\
             <description>{}</description></item>\n",
            escape(&name),
            escape(&store.format(store.convert(cents)))
        ));
    }
    xml.push_str("</channel></rss>\n");
    Ok(typed("application/rss+xml", xml))
}

/// ISO 3166-1 alpha-2, alpha-3 and English short name.
const COUNTRIES: [(&str, &str, &str); 40] = [
    ("AE", "ARE", "United Arab Emirates"), ("AR", "ARG", "Argentina"), ("AT", "AUT", "Austria"),
    ("AU", "AUS", "Australia"), ("BE", "BEL", "Belgium"), ("BR", "BRA", "Brazil"), ("CA", "CAN", "Canada"),
    ("CH", "CHE", "Switzerland"), ("CL", "CHL", "Chile"), ("CN", "CHN", "China"), ("CZ", "CZE", "Czechia"),
    ("DE", "DEU", "Germany"), ("DK", "DNK", "Denmark"), ("ES", "ESP", "Spain"), ("FI", "FIN", "Finland"),
    ("FR", "FRA", "France"), ("GB", "GBR", "United Kingdom"), ("GR", "GRC", "Greece"),
    ("HK", "HKG", "Hong Kong"), ("ID", "IDN", "Indonesia"), ("IE", "IRL", "Ireland"), ("IN", "IND", "India"),
    ("IT", "ITA", "Italy"), ("JP", "JPN", "Japan"), ("KR", "KOR", "South Korea"), ("MX", "MEX", "Mexico"),
    ("MY", "MYS", "Malaysia"), ("NL", "NLD", "Netherlands"), ("NO", "NOR", "Norway"),
    ("NZ", "NZL", "New Zealand"), ("PH", "PHL", "Philippines"), ("PL", "POL", "Poland"),
    ("PT", "PRT", "Portugal"), ("SE", "SWE", "Sweden"), ("SG", "SGP", "Singapore"), ("TH", "THA", "Thailand"),
    ("TW", "TWN", "Taiwan"), ("US", "USA", "United States"), ("VN", "VNM", "Vietnam"), ("ZA", "ZAF", "South Africa"),
];

fn country_json(c: &(&str, &str, &str)) -> Value {
    json!({ "id": c.0, "two_letter_abbreviation": c.0, "three_letter_abbreviation": c.1, "full_name_english": c.2 })
}

pub async fn countries() -> Json<Value> {
    Json(COUNTRIES.iter().map(country_json).collect())
}

pub async fn country(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    COUNTRIES
        .iter()
        .find(|c| c.0.eq_ignore_ascii_case(&id))
        .map(|c| Json(country_json(c)))
        .ok_or_else(|| ApiError::not_found("The country isn't available."))
}

const COLUMNS: [&str; 6] = ["sku", "product_type", "name", "price", "qty", "product_online"];

/// GET /V1/export/products - the default values of every product.
pub async fn export(headers: HeaderMap) -> ApiResult<Response> {
    authorize(&headers, "Magento_ImportExport::export").await?;
    let rows: Vec<(String, String, String, i64, i64, i64)> =
        sqlx::query_as("SELECT sku, type_id, name, price_cents, online_qty(id), status FROM products ORDER BY id")
            .fetch_all(pool()?)
            .await?;
    let mut out = csv::line(&COLUMNS);
    for (sku, kind, name, cents, qty, status) in rows {
        let price = format!("{}.{:02}", cents / 100, cents % 100);
        out.push_str(&csv::line(&[sku, kind, name, price, qty.to_string(), i64::from(status == 1).to_string()]));
    }
    Ok(typed("text/csv; charset=utf-8", out))
}

struct Row {
    sku: String,
    kind: Option<String>,
    name: Option<String>,
    cents: Option<i64>,
    qty: Option<i64>,
    status: Option<i64>,
}

fn read_row(header: &[String], record: &[String]) -> Result<Row, String> {
    if record.len() != header.len() {
        return Err(format!("{} columns instead of {}", record.len(), header.len()));
    }
    // An empty value keeps what the product has.
    let get = |name: &str| {
        header.iter().position(|h| h == name).map(|n| record[n].trim()).filter(|v| !v.is_empty()).map(str::to_string)
    };
    let sku = get("sku").filter(|s| s.len() <= 64).ok_or("a SKU of at most 64 bytes is required")?;
    let kind = get("product_type");
    if kind.as_deref().is_some_and(|k| !crate::models::product::TYPES.contains(&k)) {
        return Err("unknown product_type".into());
    }
    let cents = match get("price").map(|v| v.parse::<f64>()) {
        None => None,
        Some(Ok(v)) if (0.0..=1_000_000_000.0).contains(&v) => Some((v * 100.0).round() as i64),
        Some(_) => return Err("invalid price".into()),
    };
    let qty = match get("qty").map(|v| v.parse::<i64>()) {
        None => None,
        Some(Ok(v)) if (0..=1_000_000_000).contains(&v) => Some(v),
        Some(_) => return Err("invalid qty".into()),
    };
    let status = match get("product_online").as_deref() {
        None => None,
        Some("1") => Some(1),
        Some("0" | "2") => Some(2),
        Some(_) => return Err("product_online must be 1 or 0".into()),
    };
    Ok(Row { sku, kind, name: get("name"), cents, qty, status })
}

/// POST /V1/import/products - a CSV body; adds or updates by SKU. All rows are
/// saved or, when any has an error, none.
pub async fn import(headers: HeaderMap, body: String) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_ImportExport::import").await?;
    let mut records = csv::parse(&body).map_err(ApiError::bad_request)?.into_iter();
    let (_, header) = records.next().ok_or_else(|| ApiError::bad_request("The file is empty."))?;
    if let Some(unknown) = header.iter().find(|h| !COLUMNS.contains(&h.as_str())) {
        return Err(ApiError::bad_request(format!("Unknown column: {unknown}.")));
    }
    let repeated = (1..header.len()).any(|n| header[..n].contains(&header[n]));
    if repeated || !header.iter().any(|h| h == "sku") {
        return Err(ApiError::bad_request("The file needs one sku column and no column twice."));
    }

    let mut errors = Vec::new();
    let mut rows: Vec<(usize, Row)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (line, record) in records {
        match read_row(&header, &record) {
            Ok(row) if !seen.insert(row.sku.clone()) => errors.push(format!("Line {line}: SKU {} is repeated", row.sku)),
            Ok(row) => rows.push((line, row)),
            Err(error) => errors.push(format!("Line {line}: {error}")),
        }
    }

    let (mut created, mut updated) = (0, 0);
    let mut changed = Vec::new();
    let mut tx = pool()?.begin().await?;
    for (line, row) in &rows {
        let existing: Option<(i64, String)> = sqlx::query_as("SELECT id, type_id FROM products WHERE sku = $1")
            .bind(&row.sku)
            .fetch_optional(&mut *tx)
            .await?;
        if let Some((id, kind)) = existing {
            if row.kind.as_ref().is_some_and(|k| *k != kind) {
                errors.push(format!("Line {line}: the product type cannot be changed"));
                continue;
            }
            sqlx::query(
                "UPDATE products SET name = COALESCE($1, name), price_cents = COALESCE($2, price_cents), \
                 status = COALESCE($3, status) WHERE id = $4",
            )
            .bind(&row.name)
            .bind(row.cents)
            .bind(row.status)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            if let Some(qty) = row.qty {
                stock::set_online(&mut tx, id, qty).await?;
            }
            updated += 1;
        } else {
            let (Some(name), Some(cents)) = (&row.name, row.cents) else {
                errors.push(format!("Line {line}: a new product needs a name and a price"));
                continue;
            };
            let (id,): (i64,) = sqlx::query_as(
                "INSERT INTO products (sku, name, price_cents, status, type_id) VALUES ($1, $2, $3, $4, $5) RETURNING id",
            )
            .bind(&row.sku)
            .bind(name)
            .bind(cents)
            .bind(row.status.unwrap_or(1))
            .bind(row.kind.as_deref().unwrap_or("simple"))
            .fetch_one(&mut *tx)
            .await?;
            stock::set_online(&mut tx, id, row.qty.unwrap_or(0)).await?;
            created += 1;
        }
        changed.push(row.sku.clone());
    }
    if !errors.is_empty() {
        errors.truncate(100);
        // Dropping the transaction undoes every row.
        return Err(ApiError::bad_request(format!("Nothing was imported. {}.", errors.join("; "))));
    }
    tx.commit().await?;
    for sku in &changed {
        reindex_product(sku).await?;
    }
    Ok(Json(json!({ "created": created, "updated": updated })))
}
