//! Scheduled clean-up (Magento_Quote and Magento_Security cron jobs).
use larust_support::orm::{pool, sqlx};

/// Magento's default quote lifetime.
const CART_LIFETIME_SECONDS: i64 = 30 * 24 * 3600;

pub async fn clean() -> Result<(), larust_support::AppError> {
    if let Err(error) = super::price_rules::reindex(None).await {
        eprintln!("catalog rule prices not reindexed: {}", error.1);
    }
    if let Err(error) = alerts().await {
        eprintln!("product alerts not sent: {}", error.1);
    }
    run().await.map_err(|e| larust_support::AppError::Internal(Box::new(e)))
}

async fn run() -> Result<(), sqlx::Error> {
    let pool = pool().map_err(|e| sqlx::Error::Configuration(e.into()))?;
    let mut tx = pool.begin().await?;
    for statement in [
        "DELETE FROM customer_tokens WHERE expires_at <= unixepoch()",
        "DELETE FROM admin_tokens WHERE expires_at <= unixepoch()",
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
pub async fn alerts() -> super::ApiResult<()> {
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
