// Demo catalog. Safe to run twice.
use larust_support::orm::{pool, sqlx};

pub async fn run() -> Result<(), larust_core::AppError> {
    for statement in [
        "INSERT OR IGNORE INTO categories (id, parent_id, name, position) VALUES \
         (1, NULL, 'Root Catalog', 0), (2, 1, 'Default Category', 1), (3, 2, 'Gear', 1)",
        "INSERT OR IGNORE INTO products (sku, name, price_cents, qty) VALUES \
         ('24-MB01', 'Joust Duffle Bag', 3400, 100), ('24-MB04', 'Strive Shoulder Pack', 3200, 50)",
        "INSERT OR IGNORE INTO sales_rules (name, coupon_code, simple_action, amount) \
         VALUES ('20% off', 'H20', 'by_percent', 2000)",
    ] {
        sqlx::query(statement)
            .execute(pool()?)
            .await
            .map_err(|e| larust_core::AppError::Internal(Box::new(e)))?;
    }
    Ok(())
}
