//! Scheduled clean-up (Magento_Quote and Magento_Security cron jobs).
use larust_support::orm::{pool, sqlx};

use super::{ApiError, ApiResult};

/// Magento's default quote lifetime.
const CART_LIFETIME_SECONDS: i64 = 30 * 24 * 3600;

/// Each scheduled task: its code, and how often it runs, in seconds.
pub const TASKS: [(&str, i64); 8] = [
    ("search_queue", 60),
    ("cart_holds", 60),
    ("exchanges", 60),
    ("operations", 60),
    ("rule_prices", 3600),
    ("product_alerts", 3600),
    ("clean_up", 3600),
    ("log_archive", 3600),
];

async fn work(code: &str) -> ApiResult<()> {
    match code {
        "search_queue" if super::meili::configured() => super::meili::send_waiting().await.map(drop),
        "search_queue" => Ok(()),
        // Also without the inventory worker carts must not hold goods forever.
        "cart_holds" => super::stock::expire_holds().await.map(drop),
        "exchanges" => super::exchange::run_due().await,
        "operations" => super::operations::sweep().await,
        "rule_prices" => super::price_rules::reindex(None).await,
        "product_alerts" => alerts().await,
        "clean_up" => Ok(run().await?),
        "log_archive" => super::audit::archive().await,
        _ => Err(ApiError::not_found("There is no such task.")),
    }
}

/// Runs a task and keeps how it went.
pub async fn perform(code: &str) -> ApiResult<()> {
    if !TASKS.iter().any(|t| t.0 == code) {
        return Err(ApiError::not_found("There is no such task."));
    }
    sqlx::query(
        "INSERT INTO cron_tasks (code, status, started_at, runs) VALUES ($1, 'running', unixepoch(), 1) ON CONFLICT (code) \
         DO UPDATE SET status = 'running', started_at = unixepoch(), finished_at = NULL, runs = cron_tasks.runs + 1",
    )
    .bind(code)
    .execute(pool()?)
    .await?;
    let result = work(code).await;
    let message = result.as_ref().err().map(|e| e.1.clone()).unwrap_or_default();
    sqlx::query(
        "UPDATE cron_tasks SET status = CASE WHEN $1 = '' THEN 'done' ELSE 'failed' END, message = $1, finished_at = unixepoch(), \
         failures = failures + CASE WHEN $1 = '' THEN 0 ELSE 1 END, \
         last_failed_at = CASE WHEN $1 = '' THEN last_failed_at ELSE unixepoch() END WHERE code = $2",
    )
    .bind(&message)
    .bind(code)
    .execute(pool()?)
    .await?;
    if !message.is_empty() {
        super::notices::add(super::notices::MAJOR, &format!("Tác vụ định kỳ bị lỗi: {code}"), &message).await;
    }
    result
}

/// Those that run this often. One that fails does not stop the others.
async fn all(seconds: i64) {
    for (code, _) in TASKS.iter().filter(|t| t.1 == seconds) {
        if let Err(error) = perform(code).await {
            eprintln!("scheduled task {code}: {}", error.1);
        }
    }
}

pub async fn minute() {
    all(60).await;
}

pub async fn clean() -> Result<(), larust_support::AppError> {
    all(3600).await;
    Ok(())
}

async fn run() -> Result<(), sqlx::Error> {
    let pool = pool().map_err(|e| sqlx::Error::Configuration(e.into()))?;
    let mut tx = pool.begin().await?;
    for statement in [
        "DELETE FROM customer_tokens WHERE expires_at <= unixepoch()",
        "DELETE FROM admin_tokens WHERE expires_at <= unixepoch()",
        "DELETE FROM captcha_log WHERE updated_at <= unixepoch() - 86400",
        "DELETE FROM admin_password_resets WHERE expires_at <= unixepoch()",
        "DELETE FROM operations WHERE started_at < unixepoch() - 180 * 86400",
        "DELETE FROM notices WHERE is_read = 1 AND created_at < unixepoch() - 90 * 86400",
        "DELETE FROM oauth_nonces WHERE timestamp < unixepoch() - 1800",
        "DELETE FROM outbox_events WHERE status = 'processed' AND created_at < now() - INTERVAL '7 days'",
        "DELETE FROM channel_events WHERE status = 'processed' AND created_at < now() - INTERVAL '30 days'",
        "DELETE FROM inventory_reservations WHERE status IN ('released', 'expired') AND channel = 'web' \
         AND order_item_id IS NULL AND updated_at < now() - INTERVAL '7 days'",
    ] {
        sqlx::query(statement).execute(&mut *tx).await?;
    }
    for statement in [
        "DELETE FROM compare_items WHERE list_id IN \
         (SELECT id FROM compare_lists WHERE customer_id IS NULL AND updated_at < unixepoch() - $1)",
        "DELETE FROM compare_lists WHERE customer_id IS NULL AND updated_at < unixepoch() - $1",
    ] {
        sqlx::query(statement).bind(CART_LIFETIME_SECONDS).execute(&mut *tx).await?;
    }
    // Ordered carts stay: their order refers to them.
    for statement in [
        "DELETE FROM gift_messages WHERE quote_id IN \
         (SELECT id FROM quotes WHERE is_active = 1 AND updated_at < unixepoch() - $1)",
        "DELETE FROM quote_items WHERE quote_id IN \
         (SELECT id FROM quotes WHERE is_active = 1 AND updated_at < unixepoch() - $1)",
        "DELETE FROM quotes WHERE is_active = 1 AND updated_at < unixepoch() - $1",
    ] {
        sqlx::query(statement).bind(CART_LIFETIME_SECONDS).execute(&mut *tx).await?;
    }
    tx.commit().await
}

type Alert = (i64, i64, i64, String, String, String, i64, String);

/// Magento_ProductAlert: mails and removes the alerts that came true. Removing
/// first means two workers cannot mail the same alert twice.
pub async fn alerts() -> ApiResult<()> {
    let due: Vec<Alert> = sqlx::query_as(
        "SELECT a.customer_id, a.product_id, a.website_id, a.kind, u.email, p.name, p.final_cents, s.code \
         FROM product_alerts a JOIN customers u ON u.id = a.customer_id JOIN websites w ON w.id = a.website_id \
         JOIN store_groups g ON g.id = w.default_group_id JOIN stores s ON s.id = g.default_store_id AND s.is_active = 1 \
         JOIN store_products p ON p.id = a.product_id AND p.store_id = s.id AND p.status = 1 \
         WHERE (a.kind = 'stock' AND p.qty > 0) OR (a.kind = 'price' AND p.final_cents < a.price_cents) LIMIT 1000",
    )
    .fetch_all(pool()?)
    .await?;
    for (customer, product, website, kind, email, name, cents, code) in due {
        let removed = sqlx::query(
            "DELETE FROM product_alerts WHERE customer_id = $1 AND product_id = $2 AND website_id = $3 AND kind = $4",
        )
        .bind(customer)
        .bind(product)
        .bind(website)
        .bind(&kind)
        .execute(pool()?)
        .await?;
        if removed.rows_affected() == 0 {
            continue;
        }
        let store = super::store::named(&code).await?;
        let subject = if kind == "stock" { "A product is back in stock" } else { "A product costs less now" };
        let price = store.format(store.convert(cents));
        super::emails::send(&email, super::emails::ProductNotice { subject, name, price }).await;
    }
    Ok(())
}
