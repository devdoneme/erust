//! What other programs read: Magento_Sitemap, Magento_Robots, Magento_Rss,
//! Magento_Directory's countries, and Magento_ImportExport's product CSV.
use larust_http::axum::extract::Path;
use larust_http::axum::http::{header, HeaderMap};
use larust_http::axum::response::{IntoResponse, Response};
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};

use crate::middleware::admin::{authorize, username};
use crate::services::emails::escape;
use crate::services::{exchange, store, tax, ApiError, ApiResult};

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
pub(crate) const COUNTRIES: [(&str, &str, &str); 40] = [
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
    json!({ "id": c.0, "two_letter_abbreviation": c.0, "three_letter_abbreviation": c.1, "full_name_english": c.2,
        "available_regions": tax::regions(c.0).map(|all| all.iter().map(|(code, name)| json!({ "id": format!("{}-{code}", c.0), "code": code, "name": name })).collect::<Vec<_>>()),
    })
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

/// GET /V1/export/products - the default values of every product.
pub async fn export(headers: HeaderMap) -> ApiResult<Response> {
    authorize(&headers, "Magento_ImportExport::export").await?;
    Ok(typed("text/csv; charset=utf-8", exchange::export("products").await?.0))
}

/// POST /V1/import/products - a CSV body; adds or updates by SKU. All rows are
/// saved or, when any has an error, none.
pub async fn import(headers: HeaderMap, body: String) -> ApiResult<Json<Value>> {
    authorize(&headers, "Magento_ImportExport::import").await?;
    let mut done = exchange::import("products", &body, false, &username(&headers).await?).await?;
    if !done.errors.is_empty() {
        done.errors.truncate(100);
        return Err(ApiError::bad_request(format!("Nothing was imported. {}.", done.errors.join("; "))));
    }
    Ok(Json(json!({ "created": done.created, "updated": done.updated })))
}
