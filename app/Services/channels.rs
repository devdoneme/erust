//! Marketplaces and the stock: their orders take from it, and they are told
//! what is left. What is particular to one of them is in `modules::channels`.
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{stock, ApiError, ApiResult};
use crate::models::product::money;
use crate::modules::channels::{self, Channel, Listing, Order, State};

/// Waiting time before another attempt, in seconds; after the last one the
/// event is kept as failed.
const RETRIES: [i64; 9] = [15, 30, 60, 300, 900, 1800, 3600, 7200, 14400];

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

// --- tokens ---

async fn token(channel: &dyn Channel) -> ApiResult<String> {
    let name = channel.name();
    let given = larust_support::config_env::env(&format!("{}_REFRESH_TOKEN", name.to_uppercase()));
    if given.is_empty() {
        return Err(ApiError::bad_request(format!("{}_REFRESH_TOKEN is not set.", name.to_uppercase())));
    }
    let seed = hash(given.as_bytes());
    const KNOWN: &str = "SELECT access_token, refresh_token, (expires_at < unixepoch() + 300)::INT FROM channel_tokens \
        WHERE channel = $1 AND seed = $2";
    let known: Option<(String, String, i64)> =
        sqlx::query_as(KNOWN).bind(name).bind(&seed).fetch_optional(pool()?).await?;
    if let Some((access, _, 0)) = known {
        return Ok(access);
    }
    // A refresh token works once: only one process may use it.
    let mut tx = pool()?.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(3, hashtext($1))::TEXT").bind(name).execute(&mut *tx).await?;
    let known: Option<(String, String, i64)> =
        sqlx::query_as(KNOWN).bind(name).bind(&seed).fetch_optional(&mut *tx).await?;
    let refresh = match known {
        Some((access, _, 0)) => return Ok(access),
        Some((_, refresh, _)) => refresh,
        None => given,
    };
    let new = channel.refresh(&refresh).await?;
    if new.access.is_empty() || new.refresh.is_empty() {
        return Err(ApiError::bad_request(format!("{name}: no token in the answer")));
    }
    sqlx::query(
        "INSERT INTO channel_tokens (channel, seed, access_token, refresh_token, expires_at) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (channel) DO UPDATE SET seed = excluded.seed, access_token = excluded.access_token, \
         refresh_token = excluded.refresh_token, expires_at = excluded.expires_at",
    )
    .bind(name)
    .bind(seed)
    .bind(&new.access)
    .bind(new.refresh)
    .bind(new.expires_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(new.access)
}

// --- their orders ---

/// Stores a message and tries to deal with it at once. Marketplaces want an
/// answer within seconds, so what fails is left to the worker.
pub async fn receive(name: &str, authorization: &str, body: &[u8]) -> ApiResult<()> {
    let channel = channels::named(name)?;
    if !channel.verify(authorization, body) {
        return Err(ApiError::unauthorized("The signature is not valid."));
    }
    let message: Value =
        larust_support::serde_json::from_slice(body).map_err(|_| ApiError::bad_request("The message is not JSON."))?;
    let Some(order) = channel.order_id(&message) else { return Ok(()) };
    let new: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO channel_events (channel, external_order_id, body_hash) VALUES ($1, $2, $3) \
         ON CONFLICT DO NOTHING RETURNING id",
    )
    .bind(name)
    .bind(order)
    .bind(hash(body))
    .fetch_optional(pool()?)
    .await?;
    if let Some((id,)) = new {
        // On its own task: running out of time here must not stop it halfway.
        let work = tokio::spawn(process(id));
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), work).await;
    }
    Ok(())
}

/// Handles one stored event. Errors are kept with it.
async fn process(id: i64) {
    if let Err(error) = try_process(id).await {
        eprintln!("marketplace event {id}: {}", error.1);
        let saved = async {
            let now: Option<(String, String, String)> = sqlx::query_as(
                "UPDATE channel_events SET error = $1, status = CASE WHEN attempts > $2 THEN 'failed' ELSE status END \
                 WHERE id = $3 AND status = 'pending' RETURNING status, channel || ' ' || external_order_id, error",
            )
            .bind(error.1)
            .bind(RETRIES.len() as i64)
            .bind(id)
            .fetch_optional(pool()?)
            .await?;
            if let Some((_, order, error)) = now.filter(|(status, ..)| status == "failed") {
                super::notices::add(super::notices::CRITICAL, &format!("Không nhận được đơn từ sàn: {order}"), &error).await;
            }
            ApiResult::Ok(())
        };
        if let Err(error) = saved.await {
            eprintln!("marketplace event {id}: {}", error.1);
        }
    }
}

async fn try_process(id: i64) -> ApiResult<()> {
    // Counting first: an event that stops the process is not tried forever.
    let claimed: Option<(String, String, i64)> = sqlx::query_as(
        "UPDATE channel_events SET attempts = attempts + 1, \
         next_attempt_at = now() + (($1::JSONB ->> LEAST(attempts, $2)::INT)::INT * INTERVAL '1 second') \
         WHERE id = $3 AND status = 'pending' AND next_attempt_at <= now() RETURNING channel, external_order_id, attempts",
    )
    .bind(json!(RETRIES).to_string())
    .bind(RETRIES.len() as i64 - 1)
    .bind(id)
    .fetch_optional(pool()?)
    .await?;
    let Some((name, external, _)) = claimed else { return Ok(()) };
    let channel = channels::named(&name)?;
    let order = channel.order(&token(channel).await?, &external).await?;
    apply(&name, &external, &order).await?;
    sqlx::query("UPDATE channel_events SET status = 'processed', error = NULL WHERE id = $1")
        .bind(id)
        .execute(pool()?)
        .await?;
    Ok(())
}

/// Another round of attempts, starting now.
pub async fn retry_event(id: i64) -> ApiResult<()> {
    let found = sqlx::query("UPDATE channel_events SET status = 'pending', attempts = 0, next_attempt_at = now() WHERE id = $1 AND status <> 'processed'")
        .bind(id)
        .execute(pool()?)
        .await?;
    if found.rows_affected() == 0 {
        return Err(ApiError::not_found("There is no such event that is not done yet."));
    }
    process(id).await;
    Ok(())
}

/// Tries again what is due. Returns how many events there were.
pub async fn retry_events() -> ApiResult<usize> {
    let due: Vec<(i64,)> = sqlx::query_as(
        "SELECT id FROM channel_events WHERE status = 'pending' AND next_attempt_at <= now() ORDER BY id LIMIT 100",
    )
    .fetch_all(pool()?)
    .await?;
    for (id,) in &due {
        process(*id).await;
    }
    Ok(due.len())
}

/// Brings the stock in line with an order as the marketplace has it now.
async fn apply(channel: &str, external: &str, order: &Order) -> ApiResult<()> {
    let mut tx = pool()?.begin().await?;
    sqlx::query(
        "INSERT INTO channel_orders (channel, external_order_id, state, external_status) VALUES ($1, $2, 'open', '') \
         ON CONFLICT DO NOTHING",
    )
    .bind(channel)
    .bind(external)
    .execute(&mut *tx)
    .await?;
    let (before,): (String,) =
        sqlx::query_as("SELECT state FROM channel_orders WHERE channel = $1 AND external_order_id = $2 FOR UPDATE")
            .bind(channel)
            .bind(external)
            .fetch_one(&mut *tx)
            .await?;
    let before = [State::Open, State::Shipped, State::Cancelled].into_iter().find(|s| s.name() == before);
    // An answer that was overtaken by a newer one.
    if before.is_some_and(|b| order.state < b) {
        return Ok(());
    }
    let (mut lines, mut unknown) = (Vec::new(), Vec::new());
    for line in &order.lines {
        let variant: Option<(i64,)> = sqlx::query_as(
            "SELECT variant_id FROM channel_listings WHERE channel = $1 AND external_item_id = $2 AND external_sku_id = $3",
        )
        .bind(channel)
        .bind(&line.item)
        .bind(&line.sku)
        .fetch_optional(&mut *tx)
        .await?;
        match variant {
            Some((variant,)) => lines.push((variant, line.qty)),
            None => unknown.push(json!({ "item": line.item, "sku": line.sku, "qty": line.qty })),
        }
    }
    if before == Some(State::Open) {
        if order.state != State::Cancelled {
            stock::sold_elsewhere(&mut tx, channel, external, &lines).await?;
        }
        if order.state != State::Open {
            stock::close_elsewhere(&mut tx, channel, external, order.state == State::Shipped).await?;
        }
    }
    if !unknown.is_empty() {
        eprintln!("{channel} order {external} has products that are not listed here");
    }
    sqlx::query(
        "UPDATE channel_orders SET state = $1, external_status = $2, unknown_lines = $3::JSONB, updated_at = now() \
         WHERE channel = $4 AND external_order_id = $5",
    )
    .bind(order.state.name())
    .bind(&order.status)
    .bind(json!(unknown).to_string())
    .bind(channel)
    .bind(external)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

// --- telling them ---

/// Sends what is left of a variant to every marketplace that lists it, and the
/// price if `price`. With `failed` only where it went wrong before. Returns
/// whether all went well.
pub async fn sync(variant: i64, price: bool, failed: bool) -> ApiResult<bool> {
    type Row = (i64, String, String, String, Option<i64>);
    let listings: Vec<Row> = sqlx::query_as(
        "SELECT id, channel, external_item_id, external_sku_id, channel_price_cents FROM channel_listings \
         WHERE variant_id = $1 AND sync_enabled AND ($2 = 0 OR last_error IS NOT NULL) ORDER BY id",
    )
    .bind(variant)
    .bind(i64::from(failed))
    .fetch_all(pool()?)
    .await?;
    let mut fine = true;
    for (id, name, item, sku, cents) in listings {
        // Listed, but the module is switched off.
        let Ok(channel) = channels::named(&name) else { continue };
        let listing = Listing { item, sku };
        let sent = async {
            let token = token(channel).await?;
            if let Some(cents) = cents.filter(|_| price) {
                channel.set_price(&token, &listing, cents).await?;
            }
            // Read last, right before it is sent.
            let (qty,): (i64,) = sqlx::query_as("SELECT online_qty($1)").bind(variant).fetch_one(pool()?).await?;
            channel.set_stock(&token, &listing, qty).await?;
            ApiResult::Ok(qty)
        };
        let result = sent.await;
        if let Err(error) = &result {
            eprintln!("product {variant} not synced: {}", error.1);
            fine = false;
        }
        let (qty, error) = result.map_or_else(|e| (None, Some(e.1)), |qty| (Some(qty), None));
        sqlx::query(
            "UPDATE channel_listings SET last_error = $1, last_synced_qty = COALESCE($2, last_synced_qty), \
             last_synced_at = CASE WHEN $1::TEXT IS NULL THEN now() ELSE last_synced_at END WHERE id = $3",
        )
        .bind(error)
        .bind(qty)
        .bind(id)
        .execute(pool()?)
        .await?;
    }
    Ok(fine)
}

/// Queues again what could not be sent, price included.
pub async fn requeue_failed() -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO outbox_events (aggregate_type, aggregate_id, event_type, payload) \
         SELECT DISTINCT 'variant', variant_id, 'PRICE_CHANGED', jsonb_build_object('variant_id', variant_id) \
         FROM channel_listings WHERE last_error IS NOT NULL AND sync_enabled",
    )
    .execute(pool()?)
    .await?;
    Ok(())
}

// --- listings ---

#[derive(Deserialize)]
pub struct SaveListing {
    sku: String,
    channel: String,
    external_item_id: String,
    #[serde(default)]
    external_sku_id: String,
    /// In the marketplace's currency; without it the price is not touched there.
    channel_price: Option<f64>,
    sync_enabled: Option<bool>,
}

pub async fn save_listing(l: &SaveListing) -> ApiResult<Value> {
    // Ids go into addresses and XML; marketplaces only have numbers.
    let number = |t: &str| !t.is_empty() && t.len() <= 30 && t.bytes().all(|b| b.is_ascii_digit());
    if !channels::is_known(&l.channel) {
        return Err(ApiError::bad_request("channel must be shopee, tiktok or lazada."));
    }
    let sku = if l.external_sku_id == "0" { "" } else { l.external_sku_id.as_str() };
    let needs_sku = l.channel != "shopee";
    if !number(&l.external_item_id) || !(number(sku) || sku.is_empty() && !needs_sku) {
        return Err(ApiError::bad_request("external_item_id and external_sku_id must be the marketplace's numbers."));
    }
    let cents = match l.channel_price {
        Some(p) if !(0.01..=10_000_000_000.0).contains(&p) => return Err(ApiError::bad_request("The price is out of range.")),
        p => p.map(|p| (p * 100.0).round() as i64),
    };
    let saved: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO channel_listings (variant_id, channel, external_item_id, external_sku_id, channel_price_cents, sync_enabled) \
         SELECT id, $1, $2, $3, $4, $5 = 1 FROM products WHERE sku = $6 AND type_id = 'simple' \
         ON CONFLICT (variant_id, channel) DO UPDATE SET external_item_id = excluded.external_item_id, \
         external_sku_id = excluded.external_sku_id, channel_price_cents = excluded.channel_price_cents, \
         sync_enabled = excluded.sync_enabled RETURNING id",
    )
    .bind(&l.channel)
    .bind(&l.external_item_id)
    .bind(sku)
    .bind(cents)
    .bind(i64::from(l.sync_enabled.unwrap_or(true)))
    .bind(l.sku.trim())
    .fetch_optional(pool()?)
    .await?;
    let (id,) = saved.ok_or_else(|| ApiError::not_found(format!("No product with SKU {}.", l.sku)))?;
    Ok(json!({ "id": id }))
}

pub async fn listings() -> ApiResult<Vec<Value>> {
    type Row = (String, String, String, String, Option<i64>, i64, Option<i64>, Option<i64>, Option<String>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT p.sku, c.channel, c.external_item_id, c.external_sku_id, c.channel_price_cents, c.sync_enabled::INT, \
         c.last_synced_qty, EXTRACT(EPOCH FROM c.last_synced_at)::BIGINT, c.last_error \
         FROM channel_listings c JOIN products p ON p.id = c.variant_id ORDER BY p.sku, c.channel LIMIT 1000",
    )
    .fetch_all(pool()?)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| json!({
            "sku": r.0, "channel": r.1, "external_item_id": r.2, "external_sku_id": r.3, "channel_price": r.4.map(money),
            "sync_enabled": r.5 == 1, "last_synced_qty": r.6, "last_synced_at": r.7, "last_error": r.8,
        }))
        .collect())
}

pub async fn orders() -> ApiResult<Vec<Value>> {
    type Row = (String, String, String, String, String, i64, String);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT o.channel, o.external_order_id, o.state, o.external_status, o.unknown_lines::TEXT, \
         EXTRACT(EPOCH FROM o.created_at)::BIGINT, COALESCE((SELECT jsonb_agg(jsonb_build_object('sku', p.sku, \
            'qty', r.quantity, 'oversold', r.oversold, 'status', r.status) ORDER BY p.sku) \
            FROM inventory_reservations r JOIN products p ON p.id = r.variant_id \
            WHERE r.channel = o.channel AND r.external_order_id = o.external_order_id), '[]')::TEXT \
         FROM channel_orders o ORDER BY o.created_at DESC, o.external_order_id LIMIT 200",
    )
    .fetch_all(pool()?)
    .await?;
    let read = |text: &str| larust_support::serde_json::from_str::<Value>(text).unwrap_or_default();
    Ok(rows
        .into_iter()
        .map(|r| json!({
            "channel": r.0, "order": r.1, "state": r.2, "status": r.3, "unknown_lines": read(&r.4),
            "created_at": r.5, "lines": read(&r.6),
        }))
        .collect())
}

pub async fn alerts() -> ApiResult<Vec<Value>> {
    let rows: Vec<(String, String, String, String, i64, i64)> = sqlx::query_as(
        "SELECT a.kind, p.sku, a.channel, a.external_order_id, a.quantity, EXTRACT(EPOCH FROM a.created_at)::BIGINT \
         FROM inventory_alerts a JOIN products p ON p.id = a.variant_id WHERE a.resolved_at IS NULL ORDER BY a.id DESC LIMIT 200",
    )
    .fetch_all(pool()?)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| json!({ "kind": r.0, "sku": r.1, "channel": r.2, "order": r.3, "quantity": r.4, "created_at": r.5 }))
        .collect())
}
