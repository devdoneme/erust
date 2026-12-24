//! Scheduled clean-up (Magento_Quote and Magento_Security cron jobs).
use larust_support::orm::{pool, sqlx};

/// Magento's default quote lifetime.
const CART_LIFETIME_SECONDS: i64 = 30 * 24 * 3600;

pub async fn clean() -> Result<(), larust_support::AppError> {
    if let Err(error) = super::price_rules::reindex(None).await {
        eprintln!("catalog rule prices not reindexed: {}", error.1);
    }
    run().await.map_err(|e| larust_support::AppError::Internal(Box::new(e)))
}

async fn run() -> Result<(), sqlx::Error> {
    let pool = pool().map_err(|e| sqlx::Error::Configuration(e.into()))?;
    let mut tx = pool.begin().await?;
    for statement in [
        "DELETE FROM customer_tokens WHERE expires_at <= unixepoch()",
        "DELETE FROM admin_tokens WHERE expires_at <= unixepoch()",
    ] {
        sqlx::query(statement).execute(&mut *tx).await?;
    }
    // Ordered carts stay: their order refers to them.
    for statement in [
        "DELETE FROM quote_items WHERE quote_id IN \
         (SELECT id FROM quotes WHERE is_active = 1 AND updated_at < unixepoch() - ?)",
        "DELETE FROM quotes WHERE is_active = 1 AND updated_at < unixepoch() - ?",
    ] {
        sqlx::query(statement).bind(CART_LIFETIME_SECONDS).execute(&mut *tx).await?;
    }
    tx.commit().await
}
