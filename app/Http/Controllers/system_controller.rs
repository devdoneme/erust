//! `/api/v1/admin/system`: Magento's System menu. Moving data in and out,
//! caches and indexes, the action log, events, notices and
//! the words the search knows.
use larust_http::axum::body::{to_bytes, Body};
use larust_http::axum::extract::{Path, Query, Request};
use larust_http::axum::http::{header, HeaderMap};
use larust_http::axum::response::{IntoResponse, Response};
use larust_http::axum::Json;
use larust_support::config_env::env;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};
use serde::Deserialize;

use crate::middleware::admin::{allowed, authorize, username};
use crate::modules;
use crate::services::operations::{self, Outcome, Task};
use crate::services::{acl, cache, channels, exchange, meili, opensearch, price_rules, tax, token, ApiError, ApiResult};

const IMPORT: &str = "Magento_ImportExport::import";
const EXPORT: &str = "Magento_ImportExport::export";
const HISTORY: &str = "Magento_ImportExport::history";
const TAX: &str = "Magento_Tax::manage_tax";
const CACHE: &str = "Magento_Backend::cache";
const INDEX: &str = "Magento_Indexer::index";
const BULK: &str = "Magento_AsynchronousOperations::system_magento_logging_bulk_operations";
const NOTICES: &str = "Magento_AdminNotification::show_list";
const SEARCH: &str = "Magento_Search::synonyms";
const LOG: &str = "Erust_System::action_log";
const EVENTS: &str = "Erust_System::events";
const REPORT: &str = "Erust_System::report";

/// Files for the import: some hundred thousand products.
const LARGEST: usize = 64 << 20;
const PAGE: i64 = 20;

fn bad(message: &str) -> ApiError {
    ApiError::bad_request(message)
}

fn parsed(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_default()
}

fn download(name: &str, text: String) -> Response {
    let headers = [
        (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
        (header::CACHE_CONTROL, "no-store".to_string()),
    ];
    (headers, Body::from(text)).into_response()
}

#[derive(Deserialize)]
pub struct Paged {
    #[serde(default)]
    page: i64,
    #[serde(default)]
    size: i64,
    #[serde(default)]
    q: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    status: String,
}

impl Paged {
    fn size(&self) -> i64 {
        if self.size == 0 { PAGE } else { self.size.clamp(1, 100) }
    }

    fn offset(&self) -> i64 {
        (self.page.clamp(1, 1_000_000) - 1) * self.size()
    }
}

// --- data transfer ---

/// Those for whom this kind of data is meant, not only its files.
async fn may_exchange(headers: &HeaderMap, own: &str, entity: &str) -> ApiResult<()> {
    if let Some(more) = exchange::resource(entity)? {
        authorize(headers, more).await?;
    }
    authorize(headers, own).await
}

/// GET /admin/system/export/{entity}
pub async fn export(headers: HeaderMap, Path(entity): Path<String>) -> ApiResult<Response> {
    may_exchange(&headers, EXPORT, &entity).await?;
    Ok(download(&format!("{entity}.csv"), exchange::export(&entity).await?.0))
}

#[derive(Deserialize)]
pub struct Import {
    entity: String,
    #[serde(default)]
    file: String,
    /// 1 only looks for mistakes.
    #[serde(default)]
    check: i64,
}

/// POST /admin/system/import?entity=&file=&check= with the CSV as its body.
/// Answers with the number of the operation, which goes on in the background.
pub async fn import(headers: HeaderMap, Query(wanted): Query<Import>, request: Request) -> ApiResult<Json<i64>> {
    may_exchange(&headers, IMPORT, &wanted.entity).await?;
    let who = username(&headers).await?;
    let bytes = to_bytes(request.into_body(), LARGEST).await.map_err(|_| bad("The file is larger than 64 MB."))?;
    let text = String::from_utf8(bytes.to_vec()).map_err(|_| bad("The file is not saved as UTF-8."))?;
    let check_only = wanted.check == 1;
    let task = Task { kind: "import", entity: &wanted.entity, label: &wanted.file, username: &who, check_only };
    let (entity, name) = (wanted.entity.clone(), who.clone());
    Ok(Json(operations::start(task, async move { exchange::import(&entity, &text, check_only, &name).await }).await?))
}

const OPERATION: &str = "SELECT id, kind, entity, label, username, check_only, status, total, created, updated, errors::TEXT, started_at, finished_at FROM operations";
type Operation = (i64, String, String, String, String, i64, String, i64, i64, i64, String, i64, Option<i64>);

fn operation_json(r: Operation) -> Value {
    json!({
        "id": r.0, "kind": r.1, "entity": r.2, "label": r.3, "username": r.4, "check_only": r.5 == 1, "status": r.6,
        "total": r.7, "created": r.8, "updated": r.9, "errors": parsed(&r.10), "started_at": r.11, "finished_at": r.12,
    })
}

/// GET /admin/system/operations?kind= - `import` for the import history.
pub async fn operations(headers: HeaderMap, Query(p): Query<Paged>) -> ApiResult<Json<Value>> {
    if p.kind == "import" {
        allowed(&headers, &[HISTORY, IMPORT, BULK]).await?;
    } else {
        authorize(&headers, BULK).await?;
    }
    operations::sweep().await?;
    // A check is no import.
    let filter = "WHERE ($1 = '' OR (kind = $1 AND check_only = 0)) AND ($2 = '' OR status = $2)";
    let rows: Vec<Operation> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!("{OPERATION} {filter} ORDER BY id DESC LIMIT $3 OFFSET $4")))
            .bind(&p.kind)
            .bind(&p.status)
            .bind(p.size())
            .bind(p.offset())
            .fetch_all(pool()?)
            .await?;
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM operations {filter}")))
        .bind(&p.kind)
        .bind(&p.status)
        .fetch_one(pool()?)
        .await?;
    Ok(Json(json!({ "items": rows.into_iter().map(operation_json).collect::<Vec<_>>(), "total": total })))
}

/// GET /admin/system/operations/{id} - also for whoever started it.
pub async fn operation(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    let who = allowed(&headers, &[BULK, HISTORY, IMPORT, INDEX, "Magento_Catalog::products"]).await?;
    operations::sweep().await?;
    let row: Option<Operation> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!("{OPERATION} WHERE id = $1"))).bind(id).fetch_optional(pool()?).await?;
    let row = row.filter(|r| r.4 == who.name() || acl::covers(who.resources(), BULK));
    row.map(|r| Json(operation_json(r))).ok_or_else(|| ApiError::not_found("There is no such operation."))
}

#[derive(Deserialize)]
pub struct TaxRate {
    /// Of the rate to change.
    id: Option<i64>,
    country: String,
    #[serde(default)]
    region: String,
    #[serde(default)]
    postcode: String,
    /// In percent.
    rate: f64,
}

pub async fn tax_rates(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, TAX).await?;
    Ok(Json(tax::all().await?.into_iter().map(|(id, country, region, postcode, _, _, ppm)| {
        json!({ "id": id, "country": country, "region": region, "postcode": postcode, "rate": tax::percent(ppm) })
    }).collect()))
}

/// PUT tax-rates - one rate for each place.
pub async fn save_tax_rate(headers: HeaderMap, Json(t): Json<TaxRate>) -> ApiResult<Json<bool>> {
    authorize(&headers, TAX).await?;
    let place = tax::Place::read(&t.country, &t.region, &t.postcode).map_err(|e| bad(&format!("Tax rate: {e}.")))?;
    let ppm = tax::parse(&t.rate.to_string()).ok_or_else(|| bad("The rate must be a number from 0 to 100."))?;
    let mut tx = pool()?.begin().await?;
    if let Some(id) = t.id {
        let done = sqlx::query("DELETE FROM tax_rates WHERE id = $1").bind(id).execute(&mut *tx).await?;
        let _ = found(done.rows_affected())?;
    }
    if !tax::save(&mut tx, &place, ppm).await? {
        return Err(bad("There is already a rate for this place."));
    }
    tx.commit().await?;
    Ok(Json(true))
}

pub async fn delete_tax_rate(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, TAX).await?;
    let done = sqlx::query("DELETE FROM tax_rates WHERE id = $1").bind(id).execute(pool()?).await?;
    found(done.rows_affected())
}

fn found(rows: u64) -> ApiResult<Json<bool>> {
    if rows == 0 { Err(ApiError::not_found("It no longer exists.")) } else { Ok(Json(true)) }
}

#[derive(Deserialize)]
pub struct Schedule {
    name: String,
    direction: String,
    entity: String,
    file: String,
    every: String,
    next_run_at: i64,
    is_active: bool,
}

/// Whoever sets it up needs what doing it by hand needs.
async fn may_schedule(headers: &HeaderMap, direction: &str, entity: &str) -> ApiResult<()> {
    let own = match direction {
        "import" => IMPORT,
        "export" => EXPORT,
        _ => return Err(bad("direction must be import or export.")),
    };
    may_exchange(headers, own, entity).await
}

async fn check_schedule(headers: &HeaderMap, s: &Schedule) -> ApiResult<()> {
    may_schedule(headers, &s.direction, &s.entity).await?;
    if s.name.trim().is_empty() || s.name.chars().count() > 100 || !["day", "week", "month"].contains(&s.every.as_str()) {
        return Err(bad("A name of at most 100 characters is required, and every day, week or month."));
    }
    if !(0..=4_102_444_800).contains(&s.next_run_at) {
        return Err(bad("The time is not valid."));
    }
    exchange::file(&s.file).map(drop)
}

async fn stored_schedule(headers: &HeaderMap, id: i64) -> ApiResult<(String, String)> {
    let row: Option<(String, String, String)> =
        sqlx::query_as("SELECT direction, entity, file FROM exchange_schedules WHERE id = $1").bind(id).fetch_optional(pool()?).await?;
    let (direction, entity, file) = row.ok_or_else(|| ApiError::not_found("This schedule does not exist."))?;
    may_schedule(headers, &direction, &entity).await?;
    Ok((direction, file))
}

pub async fn schedules(headers: HeaderMap) -> ApiResult<Json<Value>> {
    allowed(&headers, &[IMPORT, EXPORT]).await?;
    type Row = (i64, String, String, String, String, String, i64, Option<i64>, i64);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, name, direction, entity, file, every, next_run_at, last_run_at, is_active FROM exchange_schedules ORDER BY id",
    )
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|r| {
        let there = exchange::file(&r.4).is_ok_and(|p| p.is_file());
        json!({
            "id": r.0, "name": r.1, "direction": r.2, "entity": r.3, "file": r.4, "every": r.5, "next_run_at": r.6,
            "last_run_at": r.7, "is_active": r.8 == 1, "has_file": there,
        })
    }).collect()))
}

pub async fn create_schedule(headers: HeaderMap, Json(s): Json<Schedule>) -> ApiResult<Json<i64>> {
    check_schedule(&headers, &s).await?;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO exchange_schedules (name, direction, entity, file, every, next_run_at, is_active) VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    )
    .bind(s.name.trim())
    .bind(s.direction)
    .bind(s.entity)
    .bind(s.file)
    .bind(s.every)
    .bind(s.next_run_at)
    .bind(i64::from(s.is_active))
    .fetch_one(pool()?)
    .await?;
    Ok(Json(id))
}

pub async fn update_schedule(headers: HeaderMap, Path(id): Path<i64>, Json(s): Json<Schedule>) -> ApiResult<Json<bool>> {
    stored_schedule(&headers, id).await?;
    check_schedule(&headers, &s).await?;
    let done = sqlx::query(
        "UPDATE exchange_schedules SET name = $1, direction = $2, entity = $3, file = $4, every = $5, next_run_at = $6, is_active = $7 WHERE id = $8",
    )
    .bind(s.name.trim())
    .bind(s.direction)
    .bind(s.entity)
    .bind(s.file)
    .bind(s.every)
    .bind(s.next_run_at)
    .bind(i64::from(s.is_active))
    .bind(id)
    .execute(pool()?)
    .await?;
    found(done.rows_affected())
}

pub async fn delete_schedule(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    stored_schedule(&headers, id).await?;
    found(sqlx::query("DELETE FROM exchange_schedules WHERE id = $1").bind(id).execute(pool()?).await?.rows_affected())
}

/// POST /admin/system/schedules/{id}/run - now, besides its set times.
pub async fn run_schedule(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    stored_schedule(&headers, id).await?;
    Ok(Json(exchange::run_schedule(id, &username(&headers).await?).await?))
}

/// GET /admin/system/schedules/{id}/export - the file it wrote last.
pub async fn schedule_file(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Response> {
    let (direction, name) = stored_schedule(&headers, id).await?;
    if direction != "export" {
        return Err(bad("Only exported files can be downloaded."));
    }
    let text = tokio::fs::read_to_string(exchange::file(&name)?).await;
    Ok(download(&name, text.map_err(|_| ApiError::not_found("The file has not been written yet."))?))
}

// --- tools ---

/// GET /admin/system/cache
pub async fn caches(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, CACHE).await?;
    let (entries, seconds) = cache::state();
    Ok(Json(json!([
        { "code": "magento_catalog", "entries": entries, "enabled": seconds > 0, "seconds": seconds },
        { "code": "themes", "entries": crate::services::theme::cached(), "enabled": true, "seconds": null },
    ])))
}

/// POST /admin/system/cache/{code}/flush - in this server process.
pub async fn flush_cache(headers: HeaderMap, Path(code): Path<String>) -> ApiResult<Json<bool>> {
    authorize(&headers, CACHE).await?;
    match code.as_str() {
        "magento_catalog" => cache::flush(),
        "themes" => crate::services::theme::flush(),
        _ => return Err(ApiError::not_found("There is no such cache.")),
    }
    Ok(Json(true))
}

const INDEXES: [&str; 4] = ["rule_prices", "search_words", "meilisearch", "opensearch"];

/// GET /admin/system/indexes
pub async fn indexes(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, INDEX).await?;
    operations::sweep().await?;
    let (prices, missing, documents, waiting): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM catalogrule_product_price), \
         (SELECT COUNT(*) FROM products p WHERE NOT EXISTS (SELECT 1 FROM product_search s WHERE s.product_id = p.id AND s.store_id = 0)), \
         (SELECT COUNT(*) FROM product_search), (SELECT COUNT(*) FROM catalog_index_queue)",
    )
    .fetch_one(pool()?)
    .await?;
    let last: Vec<Operation> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{OPERATION} WHERE id IN (SELECT MAX(id) FROM operations WHERE kind = 'index' GROUP BY entity)"
    )))
    .fetch_all(pool()?)
    .await?;
    let last: Vec<Value> = last.into_iter().map(operation_json).collect();
    let all: Vec<Value> = INDEXES
        .iter()
        .map(|code| {
            let (enabled, entries, waiting) = match *code {
                "rule_prices" => (true, Some(prices), 0),
                "search_words" => (true, Some(documents), missing),
                // Without the engine nobody empties its queue.
                "meilisearch" => (meili::configured(), None, if meili::configured() { waiting } else { 0 }),
                _ => (opensearch::configured(), None, 0),
            };
            json!({
                "code": code, "enabled": enabled, "entries": entries, "waiting": waiting,
                "last": last.iter().find(|o| o["entity"] == *code),
            })
        })
        .collect();
    Ok(Json(json!(all)))
}

async fn rebuild(code: String) -> ApiResult<Outcome> {
    let total = match code.as_str() {
        "rule_prices" => {
            price_rules::reindex(None).await?;
            sqlx::query_as::<_, (i64,)>("SELECT COUNT(*) FROM catalogrule_product_price").fetch_one(pool()?).await?.0
        }
        "search_words" => {
            let (mut after, mut total) = (0, 0);
            loop {
                // Some at a time, so that saving a product need not wait long.
                let (last, count): (Option<i64>, i64) = sqlx::query_as(
                    "SELECT MAX(p.id), COUNT(*) FROM (SELECT id, product_search_refresh(id)::TEXT FROM \
                     (SELECT id FROM products WHERE id > $1 ORDER BY id LIMIT 1000) n) p",
                )
                .bind(after)
                .fetch_one(pool()?)
                .await?;
                let Some(last) = last else { break total };
                after = last;
                total += count;
            }
        }
        "meilisearch" => meili::reindex().await?,
        _ => opensearch::reindex().await? as i64,
    };
    Ok(Outcome { total, updated: total, ..Outcome::default() })
}

async fn start_index(code: &str, who: &str) -> ApiResult<i64> {
    let task = Task { kind: "index", entity: code, label: "", username: who, check_only: false };
    operations::start(task, rebuild(code.to_string())).await
}

/// POST /admin/system/indexes/{code}
pub async fn reindex(headers: HeaderMap, Path(code): Path<String>) -> ApiResult<Json<i64>> {
    authorize(&headers, INDEX).await?;
    match code.as_str() {
        code if !INDEXES.contains(&code) => return Err(ApiError::not_found("There is no such index.")),
        "meilisearch" if !meili::configured() => return Err(bad("MEILISEARCH_URL is not set.")),
        "opensearch" if !opensearch::configured() => return Err(bad("OPENSEARCH_URL is not set.")),
        _ => {}
    }
    Ok(Json(start_index(&code, &username(&headers).await?).await?))
}

// --- action log ---

/// GET /admin/system/log?q=&status=failed
pub async fn action_log(headers: HeaderMap, Query(p): Query<Paged>) -> ApiResult<Json<Value>> {
    authorize(&headers, LOG).await?;
    let filter = "FROM admin_log WHERE ($1 = '' OR username = $1 OR strpos(path, $1) > 0 OR ip = $1) AND ($2 = '' OR succeeded = CASE $2 WHEN 'failed' THEN 0 ELSE 1 END)";
    type Row = (i64, i64, String, String, String, String, i64, i64, String);
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, created_at, username, method, path, resource, status, succeeded, ip {filter} ORDER BY id DESC LIMIT $3 OFFSET $4"
    )))
    .bind(p.q.trim())
    .bind(&p.status)
    .bind(p.size())
    .bind(p.offset())
    .fetch_all(pool()?)
    .await?;
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) {filter}")))
        .bind(p.q.trim())
        .bind(&p.status)
        .fetch_one(pool()?)
        .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| json!({
            "id": r.0, "created_at": r.1, "username": r.2, "method": r.3, "path": r.4, "resource": r.5,
            "what": acl::title(&r.5), "status": r.6, "succeeded": r.7 == 1, "ip": r.8,
        }))
        .collect();
    Ok(Json(json!({ "items": items, "total": total })))
}

/// GET /admin/system/log/archives
pub async fn archives(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, LOG).await?;
    let rows: Vec<(String, i64, i64)> =
        sqlx::query_as("SELECT month, entries, octet_length(content)::BIGINT FROM admin_log_archives ORDER BY month DESC").fetch_all(pool()?).await?;
    Ok(Json(rows.into_iter().map(|(month, entries, bytes)| json!({ "month": month, "entries": entries, "bytes": bytes })).collect()))
}

/// GET /admin/system/log/archives/{month}/export
pub async fn archive(headers: HeaderMap, Path(month): Path<String>) -> ApiResult<Response> {
    authorize(&headers, LOG).await?;
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT month, content FROM admin_log_archives WHERE month = $1").bind(month).fetch_optional(pool()?).await?;
    let (month, text) = row.ok_or_else(|| ApiError::not_found("There is no such archive."))?;
    Ok(download(&format!("action-log-{month}.csv"), text))
}

// --- events ---

/// GET /admin/system/events?status= - what the shop tells others.
pub async fn events(headers: HeaderMap, Query(p): Query<Paged>) -> ApiResult<Json<Value>> {
    authorize(&headers, EVENTS).await?;
    let filter = "WHERE ($1 = '' OR e.status = $1)";
    let rows: Vec<(i64, String, Option<String>, String, String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT e.id, e.event_type, p.sku, e.payload::TEXT, e.status, EXTRACT(EPOCH FROM e.created_at)::BIGINT \
         FROM outbox_events e LEFT JOIN products p ON p.id = e.aggregate_id {filter} ORDER BY e.id DESC LIMIT $2 OFFSET $3"
    )))
    .bind(&p.status)
    .bind(p.size())
    .bind(p.offset())
    .fetch_all(pool()?)
    .await?;
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM outbox_events e {filter}")))
        .bind(&p.status)
        .fetch_one(pool()?)
        .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| json!({ "id": r.0, "type": r.1, "sku": r.2, "payload": parsed(&r.3), "status": r.4, "created_at": r.5 }))
        .collect();
    Ok(Json(json!({ "items": items, "total": total })))
}

/// GET /admin/system/events/status
pub async fn event_status(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, EVENTS).await?;
    const COUNTS: &str = "COUNT(*) FILTER (WHERE status = 'pending'), COUNT(*) FILTER (WHERE status = 'processed'), \
        COUNT(*) FILTER (WHERE status = 'failed'), EXTRACT(EPOCH FROM MIN(created_at) FILTER (WHERE status = 'pending'))::BIGINT, \
        EXTRACT(EPOCH FROM MAX(created_at))::BIGINT";
    type Row = (String, String, i64, i64, i64, Option<i64>, Option<i64>);
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT 'out', event_type, {COUNTS} FROM outbox_events GROUP BY event_type \
         UNION ALL SELECT 'in', channel, {COUNTS} FROM channel_events GROUP BY channel ORDER BY 1, 2"
    )))
    .fetch_all(pool()?)
    .await?;
    Ok(Json(json!({
        "worker_running": worker_runs().await?,
        "items": rows.into_iter().map(|r| json!({
            "direction": r.0, "name": r.1, "pending": r.2, "processed": r.3, "failed": r.4, "oldest_pending_at": r.5, "last_at": r.6,
        })).collect::<Vec<_>>(),
    })))
}

/// The inventory worker holds this lock as long as it lives.
async fn worker_runs() -> ApiResult<bool> {
    let (yes,): (i64,) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM pg_locks l WHERE l.locktype = 'advisory' AND l.classid = 0 AND l.objid = 4 AND l.objsubid = 1 \
         AND l.granted AND l.database = (SELECT oid FROM pg_database WHERE datname = current_database()))::INT::BIGINT",
    )
    .fetch_one(pool()?)
    .await?;
    Ok(yes == 1)
}

/// GET /admin/system/events/providers - the marketplaces events go to and
/// come from. Says whether keys are set, never what they are.
pub async fn event_providers(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, EVENTS).await?;
    type Row = (String, i64, i64, i64, Option<i64>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT n.name, (SELECT COUNT(*) FROM channel_listings l WHERE l.channel = n.name), \
         (SELECT COUNT(*) FROM channel_listings l WHERE l.channel = n.name AND l.last_error IS NOT NULL), \
         (SELECT COUNT(*) FROM channel_events e WHERE e.channel = n.name), \
         (SELECT EXTRACT(EPOCH FROM MAX(e.created_at))::BIGINT FROM channel_events e WHERE e.channel = n.name) \
         FROM (VALUES ('shopee'), ('tiktok'), ('lazada')) n(name)",
    )
    .fetch_all(pool()?)
    .await?;
    let on: Vec<&str> = modules::channels::enabled().map(|c| c.name()).collect();
    Ok(Json(rows.into_iter().map(|r| {
        let keyed = !env(&format!("{}_REFRESH_TOKEN", r.0.to_uppercase())).is_empty();
        json!({
            "enabled": on.contains(&r.0.as_str()), "has_keys": keyed, "webhook": format!("/api/v1/channels/{}/webhook", r.0),
            "name": r.0, "listings": r.1, "sync_errors": r.2, "received": r.3, "last_received_at": r.4,
        })
    }).collect()))
}

/// GET /admin/system/webhooks?status= - what marketplaces sent here.
pub async fn webhooks(headers: HeaderMap, Query(p): Query<Paged>) -> ApiResult<Json<Value>> {
    authorize(&headers, EVENTS).await?;
    let filter = "FROM channel_events WHERE ($1 = '' OR status = $1) AND ($2 = '' OR external_order_id = $2 OR channel = $2)";
    type Row = (i64, String, String, String, i64, i64, Option<String>, i64);
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, channel, external_order_id, status, attempts, EXTRACT(EPOCH FROM next_attempt_at)::BIGINT, error, \
         EXTRACT(EPOCH FROM created_at)::BIGINT {filter} ORDER BY id DESC LIMIT $3 OFFSET $4"
    )))
    .bind(&p.status)
    .bind(p.q.trim())
    .bind(p.size())
    .bind(p.offset())
    .fetch_all(pool()?)
    .await?;
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) {filter}")))
        .bind(&p.status)
        .bind(p.q.trim())
        .fetch_one(pool()?)
        .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| json!({
            "id": r.0, "channel": r.1, "order": r.2, "status": r.3, "attempts": r.4, "next_attempt_at": r.5, "error": r.6, "created_at": r.7,
        }))
        .collect();
    Ok(Json(json!({ "items": items, "total": total })))
}

/// POST /admin/system/webhooks/{id}/retry
pub async fn retry_webhook(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, EVENTS).await?;
    channels::retry_event(id).await?;
    let (status,): (String,) = sqlx::query_as("SELECT status FROM channel_events WHERE id = $1").bind(id).fetch_one(pool()?).await?;
    Ok(Json(status == "processed"))
}

// --- notices ---

/// GET /admin/system/notices
pub async fn notices(headers: HeaderMap, Query(p): Query<Paged>) -> ApiResult<Json<Value>> {
    authorize(&headers, NOTICES).await?;
    type Row = (i64, i64, String, String, i64, i64, i64);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, severity, title, description, times, created_at, is_read FROM notices ORDER BY is_read, created_at DESC, id DESC LIMIT $1 OFFSET $2",
    )
    .bind(p.size())
    .bind(p.offset())
    .fetch_all(pool()?)
    .await?;
    let (total, unread): (i64, i64) =
        sqlx::query_as("SELECT COUNT(*), COUNT(*) FILTER (WHERE is_read = 0) FROM notices").fetch_one(pool()?).await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| json!({
            "id": r.0, "severity": r.1, "title": r.2, "description": r.3, "times": r.4, "created_at": r.5, "is_read": r.6 == 1,
        }))
        .collect();
    Ok(Json(json!({ "items": items, "total": total, "unread": unread })))
}

#[derive(Deserialize)]
pub struct Read {
    /// Without ids: all of them.
    ids: Option<Vec<i64>>,
}

/// POST /admin/system/notices/read
pub async fn read_notices(headers: HeaderMap, Json(r): Json<Read>) -> ApiResult<Json<bool>> {
    authorize(&headers, NOTICES).await?;
    sqlx::query("UPDATE notices SET is_read = 1 WHERE $1 = '' OR id IN (SELECT v::BIGINT FROM jsonb_array_elements_text(NULLIF($1, '')::JSONB) v)")
        .bind(r.ids.map(|ids| json!(ids).to_string()).unwrap_or_default())
        .execute(pool()?)
        .await?;
    Ok(Json(true))
}

pub async fn delete_notice(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, NOTICES).await?;
    found(sqlx::query("DELETE FROM notices WHERE id = $1").bind(id).execute(pool()?).await?.rows_affected())
}

// --- search ---

#[derive(Deserialize)]
pub struct Synonyms {
    #[serde(default)]
    store_id: i64,
    words: Vec<String>,
}

/// One word or phrase, without what separates them in a list.
fn phrase(text: &str) -> ApiResult<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    if text.contains(',') || text.chars().count() > 100 || !text.chars().any(char::is_alphanumeric) {
        return Err(bad("A word must have letters or digits, no comma, and at most 100 characters."));
    }
    Ok(text)
}

fn group(s: &Synonyms) -> ApiResult<String> {
    let mut words = s.words.iter().map(|w| phrase(w)).collect::<ApiResult<Vec<_>>>()?;
    words.sort();
    words.dedup();
    if !(2..=20).contains(&words.len()) {
        return Err(bad("A group needs 2 to 20 different words."));
    }
    Ok(words.join(","))
}

/// The words are stored already; an engine that is away gets them at the next
/// indexing.
async fn send_words() {
    if meili::configured() {
        if let Err(error) = meili::send_words().await {
            eprintln!("search words not sent: {}", error.1);
        }
    }
}

async fn known_store(id: i64) -> ApiResult<()> {
    let row: Option<(i64,)> = sqlx::query_as("SELECT id FROM stores WHERE id = $1").bind(id).fetch_optional(pool()?).await?;
    row.map(drop).ok_or_else(|| bad("There is no such store view."))
}

/// GET /admin/system/search - synonyms.
pub async fn search(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, SEARCH).await?;
    let synonyms: Vec<(i64, i64, String)> =
        sqlx::query_as("SELECT id, store_id, words FROM search_synonyms ORDER BY words").fetch_all(pool()?).await?;
    let stores: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM stores WHERE id > 0 ORDER BY id").fetch_all(pool()?).await?;
    let engine = if opensearch::configured() { "opensearch" } else if meili::configured() { "meilisearch" } else { "postgresql" };
    let named = |all: Vec<(i64, String)>| all.into_iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>();
    Ok(Json(json!({
        "engine": engine, "stores": named(stores),
        "synonyms": synonyms.into_iter().map(|(id, store, words)| json!({
            "id": id, "store_id": store, "words": words.split(',').collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })))
}

pub async fn create_synonyms(headers: HeaderMap, Json(s): Json<Synonyms>) -> ApiResult<Json<i64>> {
    authorize(&headers, SEARCH).await?;
    known_store(s.store_id).await?;
    let (id,): (i64,) = sqlx::query_as("INSERT INTO search_synonyms (store_id, words) VALUES ($1, $2) RETURNING id")
        .bind(s.store_id)
        .bind(group(&s)?)
        .fetch_one(pool()?)
        .await?;
    send_words().await;
    Ok(Json(id))
}

pub async fn update_synonyms(headers: HeaderMap, Path(id): Path<i64>, Json(s): Json<Synonyms>) -> ApiResult<Json<bool>> {
    authorize(&headers, SEARCH).await?;
    known_store(s.store_id).await?;
    let done = sqlx::query("UPDATE search_synonyms SET store_id = $1, words = $2 WHERE id = $3")
        .bind(s.store_id)
        .bind(group(&s)?)
        .bind(id)
        .execute(pool()?)
        .await?;
    send_words().await;
    found(done.rows_affected())
}

pub async fn delete_synonyms(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    authorize(&headers, SEARCH).await?;
    let done = sqlx::query("DELETE FROM search_synonyms WHERE id = $1").bind(id).execute(pool()?).await?;
    send_words().await;
    found(done.rows_affected())
}

// --- many products at once ---

#[derive(Deserialize)]
pub struct Many {
    ids: Vec<i64>,
    status: String,
}

/// POST /admin/system/products - sets the status of the chosen products.
pub async fn update_products(headers: HeaderMap, Json(m): Json<Many>) -> ApiResult<Json<i64>> {
    authorize(&headers, "Magento_Catalog::products").await?;
    if !["active", "draft", "archived"].contains(&m.status.as_str()) {
        return Err(bad("status must be draft, active or archived."));
    }
    if m.ids.is_empty() || m.ids.len() > 1000 {
        return Err(bad("Choose 1 to 1000 products."));
    }
    let who = username(&headers).await?;
    let task = Task { kind: "products", entity: "status", label: &m.status, username: &who, check_only: false };
    let status = m.status.clone();
    let work = async move {
        let changed: Vec<(String,)> = sqlx::query_as(
            "UPDATE products SET status = CASE $1 WHEN 'active' THEN 1 ELSE 2 END, disabled_as = CASE $1 WHEN 'active' THEN disabled_as ELSE $1 END, \
             updated_at = now() WHERE id IN (SELECT v::BIGINT FROM jsonb_array_elements_text($2::JSONB) v) RETURNING sku",
        )
        .bind(&status)
        .bind(json!(m.ids).to_string())
        .fetch_all(pool()?)
        .await?;
        for (sku,) in &changed {
            crate::controllers::catalog_controller::reindex_product(sku).await?;
        }
        meili::flush().await;
        Ok(Outcome { total: m.ids.len() as i64, updated: changed.len() as i64, ..Outcome::default() })
    };
    Ok(Json(operations::start(task, work).await?))
}

// --- support ---

/// GET /admin/system/report - what somebody asked for help wants to know. No
/// keys, passwords, addresses of servers or customers' data.
pub async fn report(headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&headers, REPORT).await?;
    let (version, size, connections, started): (String, i64, i64, i64) = sqlx::query_as(
        "SELECT current_setting('server_version'), pg_database_size(current_database()), \
         (SELECT COUNT(*) FROM pg_stat_activity WHERE datname = current_database()), EXTRACT(EPOCH FROM pg_postmaster_start_time())::BIGINT",
    )
    .fetch_one(pool()?)
    .await?;
    let tables: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT c.relname::TEXT, GREATEST(c.reltuples, 0)::BIGINT, pg_total_relation_size(c.oid) FROM pg_class c \
         WHERE c.relkind = 'r' AND c.relnamespace = 'public'::regnamespace ORDER BY 3 DESC LIMIT 15",
    )
    .fetch_all(pool()?)
    .await?;
    let counts: Vec<(String, i64)> = sqlx::query_as(
        "SELECT 'products', COUNT(*) FROM products UNION ALL SELECT 'categories', COUNT(*) FROM categories \
         UNION ALL SELECT 'customers', COUNT(*) FROM customers UNION ALL SELECT 'orders', COUNT(*) FROM sales_orders \
         UNION ALL SELECT 'stores', COUNT(*) FROM stores WHERE id > 0 UNION ALL SELECT 'admins', COUNT(*) FROM admin_users \
         UNION ALL SELECT 'search_queue', COUNT(*) FROM catalog_index_queue \
         UNION ALL SELECT 'events_pending', COUNT(*) FROM outbox_events WHERE status = 'pending' \
         UNION ALL SELECT 'webhooks_failed', COUNT(*) FROM channel_events WHERE status = 'failed'",
    )
    .fetch_all(pool()?)
    .await?;
    let set = |name: &str| !env(name).is_empty();
    let (scheduler,): (i64,) =
        sqlx::query_as("SELECT EXISTS (SELECT 1 FROM cron_tasks WHERE code = 'cart_holds' AND started_at > unixepoch() - 180)::INT::BIGINT")
            .fetch_one(pool()?)
            .await?;
    Ok(Json(json!({
        "created_at": token::now(),
        "application": {
            "version": env!("CARGO_PKG_VERSION"), "build": if cfg!(debug_assertions) { "debug" } else { "release" },
            "system": format!("{} {}", std::env::consts::OS, std::env::consts::ARCH), "modules": env("MODULES"), "mail": env("MAIL_DRIVER"),
        },
        "services": {
            "scheduler": scheduler == 1, "inventory_worker": worker_runs().await?, "redis_set": set("REDIS_URL"),
            "meilisearch_set": meili::configured(), "opensearch_set": opensearch::configured(), "magento_database_set": set("MAGENTO_DATABASE_URL"),
        },
        "database": { "version": version, "bytes": size, "connections": connections, "started_at": started },
        "counts": counts.into_iter().map(|(name, n)| (name, json!(n))).collect::<serde_json::Map<_, _>>(),
        "tables": tables.into_iter().map(|(name, rows, bytes)| json!({ "name": name, "rows": rows, "bytes": bytes })).collect::<Vec<_>>(),
    })))
}
