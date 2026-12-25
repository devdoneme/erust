//! Stock per shop: receiving, writing off, moving and counting goods.
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use super::{ApiError, ApiResult};

type Tx<'a> = sqlx::Transaction<'a, sqlx::Any>;

/// What the web shop and the marketplaces sell from.
pub const WEB: i64 = 0;
const MAX: i64 = 1_000_000_000;

pub async fn location(code: &str) -> ApiResult<i64> {
    sqlx::query_as::<_, (i64,)>("SELECT id FROM locations WHERE code = $1")
        .bind(code)
        .fetch_optional(pool()?)
        .await?
        .map(|(id,)| id)
        .ok_or_else(|| ApiError::not_found(format!("No stock location {code}.")))
}

pub async fn locations() -> ApiResult<Vec<Value>> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT code, name FROM locations ORDER BY id").fetch_all(pool()?).await?;
    Ok(rows.into_iter().map(|(code, name)| json!({ "code": code, "name": name })).collect())
}

/// Locks everything about these products, always in the same order, so two
/// orders with the same goods wait for each other instead of deadlocking.
/// Anything that changes more than one level calls this first.
pub async fn lock(tx: &mut Tx<'_>, variants: &[i64]) -> ApiResult<()> {
    sqlx::query(
        "SELECT variant_id FROM inventory_levels WHERE variant_id IN \
         (SELECT v::BIGINT FROM jsonb_array_elements_text($1::JSONB) v) ORDER BY variant_id, location_id FOR UPDATE",
    )
    .bind(json!(variants).to_string())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn ledger(
    tx: &mut Tx<'_>, location: i64, variant: i64, (delta, balance): (i64, i64), reason: &str, reference: &str,
) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO inventory_ledger (variant_id, location_id, delta_on_hand, balance_after, reason, reference_id) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(variant)
    .bind(location)
    .bind(delta)
    .bind(balance)
    .bind(reason)
    .bind(reference)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Puts units into a location. `reason` is one of the ledger's.
pub async fn add(
    tx: &mut Tx<'_>, location: i64, variant: i64, qty: i64, reason: &str, reference: &str,
) -> ApiResult<()> {
    if qty == 0 {
        return Ok(());
    }
    let (balance,): (i64,) = sqlx::query_as(
        "INSERT INTO inventory_levels (location_id, variant_id, on_hand) VALUES ($1, $2, $3) \
         ON CONFLICT (variant_id, location_id) DO UPDATE SET on_hand = inventory_levels.on_hand + excluded.on_hand, \
         updated_at = now() RETURNING on_hand",
    )
    .bind(location)
    .bind(variant)
    .bind(qty)
    .fetch_one(&mut **tx)
    .await?;
    ledger(tx, location, variant, (qty, balance), reason, reference).await?;
    cover(tx, location, variant).await
}

/// Takes units out that nothing else is waiting for; `false` when there are
/// not enough. The safety stock is no obstacle: this is for goods in hand.
pub async fn take(
    tx: &mut Tx<'_>, location: i64, variant: i64, qty: i64, reason: &str, reference: &str,
) -> ApiResult<bool> {
    let left: Option<(i64,)> = sqlx::query_as(
        "UPDATE inventory_levels SET on_hand = on_hand - $1, updated_at = now() \
         WHERE location_id = $2 AND variant_id = $3 AND on_hand - committed - reserved >= $1 RETURNING on_hand",
    )
    .bind(qty)
    .bind(location)
    .bind(variant)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((balance,)) = left else { return Ok(false) };
    ledger(tx, location, variant, (-qty, balance), reason, reference).await?;
    Ok(true)
}

/// Makes `qty` what can be sold online, as product forms and imports want it.
pub async fn set_online(tx: &mut Tx<'_>, variant: i64, qty: i64) -> ApiResult<()> {
    if !(0..=MAX).contains(&qty) {
        return Err(ApiError::bad_request("The stock quantity is out of range."));
    }
    lock(tx, &[variant]).await?;
    let (sellable,): (i64,) = sqlx::query_as(
        "SELECT COALESCE((SELECT on_hand - committed - reserved - safety_stock FROM inventory_levels \
         WHERE variant_id = $1 AND location_id = 0), 0)",
    )
    .bind(variant)
    .fetch_one(&mut **tx)
    .await?;
    match qty - sellable {
        more if more > 0 => add(tx, WEB, variant, more, "adjustment", "catalog").await,
        less if less < 0 && sellable > 0 => {
            take(tx, WEB, variant, -less, "adjustment", "catalog").await?;
            Ok(())
        }
        _ => Ok(()),
    }
}

pub async fn set_safety(sku: &str, location_code: &str, qty: i64) -> ApiResult<()> {
    if !(0..=MAX).contains(&qty) {
        return Err(ApiError::bad_request("The stock quantity is out of range."));
    }
    let place = location(location_code).await?;
    let mut tx = pool()?.begin().await?;
    let id = product(&mut tx, sku).await?;
    sqlx::query(
        "INSERT INTO inventory_levels (variant_id, location_id, safety_stock) VALUES ($1, $2, $3) \
         ON CONFLICT (variant_id, location_id) DO UPDATE SET safety_stock = excluded.safety_stock, updated_at = now()",
    )
    .bind(id)
    .bind(place)
    .bind(qty)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn levels(sku: &str) -> ApiResult<Vec<Value>> {
    let rows: Vec<(String, i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT l.code, i.on_hand, i.committed, i.reserved, i.safety_stock FROM inventory_levels i \
         JOIN locations l ON l.id = i.location_id JOIN products p ON p.id = i.variant_id WHERE p.sku = $1 ORDER BY l.id",
    )
    .bind(sku)
    .fetch_all(pool()?)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(code, on_hand, committed, reserved, safety)| json!({
            "location": code, "on_hand": on_hand, "committed": committed, "reserved": reserved, "safety_stock": safety,
            "available_pos": on_hand - committed - reserved,
            "available_online": (on_hand - committed - reserved - safety).max(0),
        }))
        .collect())
}

#[derive(Deserialize)]
pub struct Item {
    sku: String,
    qty: i64,
}

#[derive(Deserialize)]
pub struct Move {
    /// Location codes. Without `from` goods are received, without `to` written off.
    from: Option<String>,
    to: Option<String>,
    items: Vec<Item>,
    reason: String,
}

#[derive(Deserialize)]
pub struct Count {
    location: String,
    /// The quantities that are really there.
    items: Vec<Item>,
    reason: String,
}

/// Only simple products: a bundle has no stock and nothing virtual is in a shop.
async fn product(tx: &mut Tx<'_>, sku: &str) -> ApiResult<i64> {
    sqlx::query_as::<_, (i64,)>("SELECT id FROM products WHERE sku = $1 AND type_id = 'simple'")
        .bind(sku.trim())
        .fetch_optional(&mut **tx)
        .await?
        .map(|(id,)| id)
        .ok_or_else(|| ApiError::not_found(format!("No product with SKU {sku}.")))
}

fn check(items: &[Item], reason: &str, least: i64) -> ApiResult<()> {
    if items.is_empty() || items.iter().any(|i| !(least..=MAX).contains(&i.qty)) {
        return Err(ApiError::bad_request("Enter a valid quantity for every product."));
    }
    if reason.trim().is_empty() || reason.len() > 500 {
        return Err(ApiError::bad_request("A reason is required."));
    }
    Ok(())
}

/// Finds and locks what is to be moved: (product, wanted).
async fn begin(items: &[Item]) -> ApiResult<(Tx<'static>, Vec<(i64, &Item)>)> {
    let mut tx = pool()?.begin().await?;
    let mut found = Vec::new();
    for item in items {
        found.push((product(&mut tx, &item.sku).await?, item));
    }
    found.sort_by_key(|(id, _)| *id);
    lock(&mut tx, &found.iter().map(|(id, _)| *id).collect::<Vec<_>>()).await?;
    Ok((tx, found))
}

async fn log(
    tx: &mut Tx<'_>,
    product: i64,
    (from, to): (Option<i64>, Option<i64>),
    qty: i64,
    reason: &str,
    username: &str,
) -> ApiResult<String> {
    let (id,): (i64,) = sqlx::query_as("INSERT INTO stock_moves (product_id, from_id, to_id, qty, reason, username) VALUES ($1, $2, $3, $4, $5, $6) RETURNING id")
        .bind(product)
        .bind(from)
        .bind(to)
        .bind(qty)
        .bind(reason.trim())
        .bind(username)
        .fetch_one(&mut **tx)
        .await?;
    Ok(format!("move:{id}"))
}

/// All items or none.
pub async fn transfer(wanted: &Move, username: &str) -> ApiResult<()> {
    check(&wanted.items, &wanted.reason, 1)?;
    let mut ends = [None, None];
    for (end, code) in ends.iter_mut().zip([&wanted.from, &wanted.to]) {
        if let Some(code) = code {
            *end = Some(location(code).await?);
        }
    }
    let [from, to] = ends;
    if from == to {
        return Err(ApiError::bad_request("Choose two different places."));
    }
    let reason = if from.is_some() && to.is_some() { "adjustment" } else { "stock_in" };
    let (mut tx, found) = begin(&wanted.items).await?;
    for (id, item) in found {
        let reference = log(&mut tx, id, (from, to), item.qty, &wanted.reason, username).await?;
        if let Some(from) = from {
            if !take(&mut tx, from, id, item.qty, "adjustment", &reference).await? {
                return Err(ApiError::bad_request(format!("There are not {} of {} there.", item.qty, item.sku)));
            }
        }
        if let Some(to) = to {
            add(&mut tx, to, id, item.qty, reason, &reference).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

/// Sets what is really there. The product has to be locked.
pub async fn set_counted(
    tx: &mut Tx<'_>, place: i64, (id, sku): (i64, &str), qty: i64, reason: &str, username: &str,
) -> ApiResult<()> {
    let (had,): (i64,) = sqlx::query_as(
        "SELECT COALESCE((SELECT on_hand FROM inventory_levels WHERE variant_id = $1 AND location_id = $2), 0)",
    )
    .bind(id)
    .bind(place)
    .fetch_one(&mut **tx)
    .await?;
    let more = qty - had;
    if more > 0 {
        let reference = log(tx, id, (None, Some(place)), more, reason, username).await?;
        add(tx, place, id, more, "adjustment", &reference).await?;
    } else if more < 0 {
        let reference = log(tx, id, (Some(place), None), -more, reason, username).await?;
        if !take(tx, place, id, -more, "adjustment", &reference).await? {
            return Err(ApiError::bad_request(format!("More of {sku} is set aside for orders.")));
        }
    }
    Ok(())
}

/// Sets what was counted, goods set aside for orders included, and records
/// the differences.
pub async fn count(wanted: &Count, username: &str) -> ApiResult<()> {
    check(&wanted.items, &wanted.reason, 0)?;
    let place = location(&wanted.location).await?;
    let (mut tx, found) = begin(&wanted.items).await?;
    for (id, item) in found {
        set_counted(&mut tx, place, (id, &item.sku), item.qty, &wanted.reason, username).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Every simple product matching `q`, with what is in each location and how
/// much of that is set aside for orders.
pub async fn list(q: &str) -> ApiResult<Vec<Value>> {
    let q = q.trim();
    let products: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT id, sku, name FROM products WHERE type_id = 'simple' AND ($1 = '' \
         OR strpos(lower(name), lower($1)) > 0 OR strpos(lower(sku), lower($1)) > 0 OR barcode = $1) \
         ORDER BY name, id LIMIT 100",
    )
    .bind(q)
    .fetch_all(pool()?)
    .await?;
    let mut found = Vec::new();
    for (id, sku, name) in products {
        let places: Vec<(String, i64, i64)> = sqlx::query_as(
            "SELECT s.code, COALESCE(l.on_hand, 0), COALESCE(l.committed + l.reserved, 0) FROM locations s \
             LEFT JOIN inventory_levels l ON l.location_id = s.id AND l.variant_id = $1 ORDER BY s.id",
        )
        .bind(id)
        .fetch_all(pool()?)
        .await?;
        let map = |pick: fn(&(String, i64, i64)) -> i64| -> Value {
            places.iter().map(|p| (p.0.clone(), json!(pick(p)))).collect::<larust_support::serde_json::Map<_, _>>().into()
        };
        found.push(json!({ "sku": sku, "name": name, "qty": map(|p| p.1), "held": map(|p| p.2) }));
    }
    Ok(found)
}

pub async fn moves() -> ApiResult<Vec<Value>> {
    let rows: Vec<(String, String, Option<String>, Option<String>, i64, String, String, i64)> = sqlx::query_as(
        "SELECT p.sku, p.name, f.code, t.code, m.qty, m.reason, m.username, m.created_at FROM stock_moves m \
         JOIN products p ON p.id = m.product_id LEFT JOIN locations f ON f.id = m.from_id \
         LEFT JOIN locations t ON t.id = m.to_id ORDER BY m.id DESC LIMIT 100",
    )
    .fetch_all(pool()?)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(sku, name, from, to, qty, reason, username, at)| json!({
            "sku": sku, "name": name, "from": from, "to": to, "qty": qty, "reason": reason,
            "username": username, "created_at": at,
        }))
        .collect())
}

// --- goods set aside ---

const HOLD_MINUTES: i64 = 15;

/// Product ids and quantities, added up and in locking order.
fn summed(wanted: &[(i64, i64)]) -> std::collections::BTreeMap<i64, i64> {
    let mut sums = std::collections::BTreeMap::new();
    for (variant, qty) in wanted {
        *sums.entry(*variant).or_insert(0) += qty;
    }
    sums
}

/// Gives back what a cart holds and locks that and `also`.
pub async fn release_cart(tx: &mut Tx<'_>, cart: &str, also: &[i64]) -> ApiResult<()> {
    let held: Vec<(i64, i64)> = sqlx::query_as(
        "UPDATE inventory_reservations r SET status = 'released', open_quantity = 0, updated_at = now() \
         FROM (SELECT id, open_quantity FROM inventory_reservations WHERE channel = 'web' AND external_order_id = $1 \
            AND status = 'pending' FOR UPDATE) old WHERE r.id = old.id RETURNING r.variant_id, old.open_quantity",
    )
    .bind(format!("cart:{cart}"))
    .fetch_all(&mut **tx)
    .await?;
    let mut variants: Vec<i64> = held.iter().map(|h| h.0).chain(also.iter().copied()).collect();
    variants.sort_unstable();
    variants.dedup();
    if variants.is_empty() {
        return Ok(());
    }
    lock(tx, &variants).await?;
    unreserve(tx, held).await
}

async fn unreserve(tx: &mut Tx<'_>, held: Vec<(i64, i64)>) -> ApiResult<()> {
    for (variant, qty) in summed(&held) {
        sqlx::query("UPDATE inventory_levels SET reserved = reserved - $1, updated_at = now() WHERE variant_id = $2 AND location_id = 0")
            .bind(qty)
            .bind(variant)
            .execute(&mut **tx)
            .await?;
        cover(tx, WEB, variant).await?;
    }
    Ok(())
}

/// Holds a cart's goods for 15 minutes while the shopper pays, instead of what
/// it held before. Returns a product there is not enough of, if any.
pub async fn hold_cart(tx: &mut Tx<'_>, cart: &str, wanted: &[(i64, i64)]) -> ApiResult<Option<i64>> {
    let wanted = summed(wanted);
    release_cart(tx, cart, &wanted.keys().copied().collect::<Vec<_>>()).await?;
    for (variant, qty) in wanted {
        let done = sqlx::query(
            "UPDATE inventory_levels SET reserved = reserved + $1, updated_at = now() WHERE variant_id = $2 \
             AND location_id = 0 AND on_hand - committed - reserved - safety_stock >= $1",
        )
        .bind(qty)
        .bind(variant)
        .execute(&mut **tx)
        .await?;
        if done.rows_affected() == 0 {
            return Ok(Some(variant));
        }
        sqlx::query(
            "INSERT INTO inventory_reservations (idempotency_key, variant_id, location_id, channel, external_order_id, \
             quantity, open_quantity, status, expires_at) \
             VALUES ($1, $2, 0, 'web', $3, $4, $4, 'pending', now() + $5 * INTERVAL '1 minute') \
             ON CONFLICT (idempotency_key) DO UPDATE SET quantity = excluded.quantity, open_quantity = excluded.open_quantity, \
             status = 'pending', expires_at = excluded.expires_at, updated_at = now()",
        )
        .bind(format!("web:{cart}:{variant}"))
        .bind(variant)
        .bind(format!("cart:{cart}"))
        .bind(qty)
        .bind(HOLD_MINUTES)
        .execute(&mut **tx)
        .await?;
    }
    Ok(None)
}

/// Ends holds that ran out. Safe to run anywhere, any number of times at once.
pub async fn expire_holds() -> ApiResult<usize> {
    let mut total = 0;
    loop {
        let mut tx = pool()?.begin().await?;
        let held: Vec<(i64, i64)> = sqlx::query_as(
            "UPDATE inventory_reservations r SET status = 'expired', open_quantity = 0, updated_at = now() \
             FROM (SELECT id, open_quantity FROM inventory_reservations WHERE status = 'pending' AND expires_at <= now() \
                ORDER BY expires_at LIMIT 200 FOR UPDATE SKIP LOCKED) old \
             WHERE r.id = old.id RETURNING r.variant_id, old.open_quantity",
        )
        .fetch_all(&mut *tx)
        .await?;
        if held.is_empty() {
            return Ok(total);
        }
        total += held.len();
        lock(&mut tx, &summed(&held).into_keys().collect::<Vec<_>>()).await?;
        unreserve(&mut tx, held).await?;
        tx.commit().await?;
    }
}

/// Takes goods for an order that is shipped later: `false` when there are not
/// enough. They stay on hand until `ship`.
pub async fn commit(tx: &mut Tx<'_>, location: i64, variant: i64, qty: i64) -> ApiResult<bool> {
    let done = sqlx::query(
        "UPDATE inventory_levels SET committed = committed + $1, updated_at = now() WHERE variant_id = $2 \
         AND location_id = $3 AND on_hand - committed - reserved - safety_stock >= $1",
    )
    .bind(qty)
    .bind(variant)
    .bind(location)
    .execute(&mut **tx)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Notes which order line committed goods belong to.
pub async fn record(
    tx: &mut Tx<'_>, (order, item): (i64, i64), location: i64, variant: i64, qty: i64,
) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO inventory_reservations (idempotency_key, variant_id, location_id, channel, external_order_id, \
         order_item_id, quantity, open_quantity, status) VALUES ($1, $2, $3, 'web', $4, $5, $6, $6, 'confirmed')",
    )
    .bind(format!("order:{item}:{variant}"))
    .bind(variant)
    .bind(location)
    .bind(order.to_string())
    .bind(item)
    .bind(qty)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Order lines as (item, units, units ordered) leave: they were shipped, or
/// with `shipped` false they are for sale again. The order row is locked.
pub async fn close(tx: &mut Tx<'_>, order: i64, lines: &[(i64, i64, i64)], shipped: bool) -> ApiResult<()> {
    let mut parts = Vec::new();
    for (item, units, ordered) in lines.iter().filter(|l| l.1 > 0) {
        let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
            "SELECT id::TEXT, variant_id, location_id, quantity FROM inventory_reservations \
             WHERE order_item_id = $1 AND status = 'confirmed'",
        )
        .bind(item)
        .fetch_all(&mut **tx)
        .await?;
        parts.extend(rows.into_iter().map(|(id, variant, place, qty)| (variant, place, id, qty * units / ordered)));
    }
    parts.sort();
    lock(tx, &parts.iter().map(|p| p.0).collect::<Vec<_>>()).await?;
    for (variant, place, id, qty) in parts {
        let status = if shipped { "fulfilled" } else { "released" };
        sqlx::query(
            "UPDATE inventory_reservations SET open_quantity = open_quantity - $1, updated_at = now(), \
             status = CASE WHEN open_quantity = $1 THEN $2 ELSE status END WHERE id = $3::UUID",
        )
        .bind(qty)
        .bind(status)
        .bind(id)
        .execute(&mut **tx)
        .await?;
        uncommit(tx, place, variant, qty, shipped, &format!("order:{order}")).await?;
    }
    Ok(())
}

async fn uncommit(
    tx: &mut Tx<'_>, location: i64, variant: i64, qty: i64, shipped: bool, reference: &str,
) -> ApiResult<()> {
    if qty == 0 {
        return Ok(());
    }
    let (balance,): (i64,) = sqlx::query_as(
        "UPDATE inventory_levels SET committed = committed - $1, on_hand = on_hand - $2, updated_at = now() \
         WHERE variant_id = $3 AND location_id = $4 RETURNING on_hand",
    )
    .bind(qty)
    .bind(if shipped { qty } else { 0 })
    .bind(variant)
    .bind(location)
    .fetch_one(&mut **tx)
    .await?;
    if shipped {
        ledger(tx, location, variant, (-qty, balance), "order_shipped", reference).await
    } else {
        cover(tx, location, variant).await
    }
}

/// Goods that became free go to the oldest marketplace orders that were sold
/// without being there. Marketplaces sell from the web stock only.
async fn cover(tx: &mut Tx<'_>, location: i64, variant: i64) -> ApiResult<()> {
    if location != WEB {
        return Ok(());
    }
    let missing: Vec<(String, i64, String, String)> = sqlx::query_as(
        "SELECT id::TEXT, oversold, channel, external_order_id FROM inventory_reservations \
         WHERE variant_id = $1 AND oversold > 0 AND status = 'confirmed' ORDER BY created_at, id",
    )
    .bind(variant)
    .fetch_all(&mut **tx)
    .await?;
    for (id, oversold, channel, order) in missing {
        let (free,): (i64,) = sqlx::query_as(
            "SELECT on_hand - committed - reserved FROM inventory_levels WHERE variant_id = $1 AND location_id = 0",
        )
        .bind(variant)
        .fetch_one(&mut **tx)
        .await?;
        let qty = oversold.min(free);
        if qty <= 0 {
            break;
        }
        sqlx::query("UPDATE inventory_levels SET committed = committed + $1, updated_at = now() WHERE variant_id = $2 AND location_id = 0")
            .bind(qty)
            .bind(variant)
            .execute(&mut **tx)
            .await?;
        sqlx::query(
            "UPDATE inventory_reservations SET open_quantity = open_quantity + $1, oversold = oversold - $1, \
             updated_at = now() WHERE id = $2::UUID",
        )
        .bind(qty)
        .bind(id)
        .execute(&mut **tx)
        .await?;
        if qty == oversold {
            resolve(tx, variant, &channel, &order).await?;
        }
    }
    Ok(())
}

async fn resolve(tx: &mut Tx<'_>, variant: i64, channel: &str, order: &str) -> ApiResult<()> {
    sqlx::query(
        "UPDATE inventory_alerts SET resolved_at = now() WHERE variant_id = $1 AND channel = $2 \
         AND external_order_id = $3 AND resolved_at IS NULL",
    )
    .bind(variant)
    .bind(channel)
    .bind(order)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

// --- marketplace orders ---

/// Commits what a marketplace has sold. That cannot be refused any more: what
/// is not there is recorded as oversold, with an alert. The same order again
/// changes nothing, or gives back what was taken out of it.
pub async fn sold_elsewhere(tx: &mut Tx<'_>, channel: &str, order: &str, lines: &[(i64, i64)]) -> ApiResult<()> {
    let mut wanted = summed(lines);
    let known: Vec<(i64,)> =
        sqlx::query_as("SELECT variant_id FROM inventory_reservations WHERE channel = $1 AND external_order_id = $2")
            .bind(channel)
            .bind(order)
            .fetch_all(&mut **tx)
            .await?;
    for (variant,) in known {
        wanted.entry(variant).or_insert(0);
    }
    lock(tx, &wanted.keys().copied().collect::<Vec<_>>()).await?;
    for (variant, qty) in wanted {
        let key = format!("{channel}:{order}:{variant}");
        let known: Option<(i64, i64)> =
            sqlx::query_as("SELECT open_quantity, oversold FROM inventory_reservations WHERE idempotency_key = $1")
                .bind(&key)
                .fetch_optional(&mut **tx)
                .await?;
        if let Some((open, oversold)) = known {
            let mut less = (open + oversold - qty).max(0);
            if less > 0 {
                let missing = less.min(oversold);
                less -= missing;
                sqlx::query(
                    "UPDATE inventory_reservations SET oversold = oversold - $1, open_quantity = open_quantity - $2, \
                     status = CASE WHEN oversold + open_quantity = $1 + $2 THEN 'released' ELSE status END, \
                     updated_at = now() WHERE idempotency_key = $3",
                )
                .bind(missing)
                .bind(less)
                .bind(&key)
                .execute(&mut **tx)
                .await?;
                if missing > 0 && missing == oversold {
                    resolve(tx, variant, channel, order).await?;
                }
                uncommit(tx, WEB, variant, less, false, "").await?;
            }
            continue;
        }
        let (free,): (i64,) = sqlx::query_as(
            "SELECT COALESCE((SELECT on_hand - committed - reserved FROM inventory_levels WHERE variant_id = $1 AND location_id = 0), 0)",
        )
        .bind(variant)
        .fetch_one(&mut **tx)
        .await?;
        // Even the safety stock: it is there for exactly this.
        let there = qty.min(free);
        sqlx::query("UPDATE inventory_levels SET committed = committed + $1, updated_at = now() WHERE variant_id = $2 AND location_id = 0 AND $1 > 0")
            .bind(there)
            .bind(variant)
            .execute(&mut **tx)
            .await?;
        sqlx::query(
            "INSERT INTO inventory_reservations (idempotency_key, variant_id, location_id, channel, external_order_id, \
             quantity, open_quantity, oversold, status) VALUES ($1, $2, 0, $3, $4, $5, $6, $7, 'confirmed')",
        )
        .bind(key)
        .bind(variant)
        .bind(channel)
        .bind(order)
        .bind(qty)
        .bind(there)
        .bind(qty - there)
        .execute(&mut **tx)
        .await?;
        if there < qty {
            sqlx::query(
                "INSERT INTO inventory_alerts (kind, variant_id, channel, external_order_id, quantity) \
                 VALUES ('OVERSOLD_ALERT', $1, $2, $3, $4) ON CONFLICT DO NOTHING",
            )
            .bind(variant)
            .bind(channel)
            .bind(order)
            .bind(qty - there)
            .execute(&mut **tx)
            .await?;
            eprintln!("OVERSOLD_ALERT: {channel} order {order} needs {} more of product {variant}", qty - there);
        }
    }
    Ok(())
}

/// The marketplace order was shipped or cancelled.
pub async fn close_elsewhere(tx: &mut Tx<'_>, channel: &str, order: &str, shipped: bool) -> ApiResult<()> {
    const OPEN: &str = "SELECT id::TEXT, variant_id, open_quantity FROM inventory_reservations \
        WHERE channel = $1 AND external_order_id = $2 AND status = 'confirmed' ORDER BY variant_id";
    let find = || sqlx::query_as::<_, (String, i64, i64)>(OPEN).bind(channel.to_string()).bind(order.to_string());
    let variants: Vec<i64> = find().fetch_all(&mut **tx).await?.into_iter().map(|r| r.1).collect();
    lock(tx, &variants).await?;
    // Read again: goods that arrived meanwhile may have covered more.
    for (id, variant, qty) in find().fetch_all(&mut **tx).await? {
        sqlx::query(
            "UPDATE inventory_reservations SET status = $1, open_quantity = 0, oversold = 0, updated_at = now() WHERE id = $2::UUID",
        )
        .bind(if shipped { "fulfilled" } else { "released" })
        .bind(id)
        .execute(&mut **tx)
        .await?;
        resolve(tx, variant, channel, order).await?;
        uncommit(tx, WEB, variant, qty, shipped, &format!("{channel}:{order}")).await?;
    }
    Ok(())
}
