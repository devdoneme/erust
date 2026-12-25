// Demo catalog. Safe to run twice.
use larust_support::orm::{pool, sqlx};

pub async fn run() -> Result<(), larust_core::AppError> {
    for statement in [
        "INSERT INTO categories (id, parent_id, name, position) VALUES \
         (1, NULL, 'Root Catalog', 0), (2, 1, 'Default Category', 1), (3, 2, 'Gear', 1) ON CONFLICT DO NOTHING",
        "SELECT setval(pg_get_serial_sequence('categories', 'id'), (SELECT MAX(id) FROM categories))",
        "INSERT INTO products (sku, name, price_cents) VALUES \
         ('24-MB01', 'Joust Duffle Bag', 3400), ('24-MB04', 'Strive Shoulder Pack', 3200) ON CONFLICT DO NOTHING",
        "WITH added AS (INSERT INTO inventory_levels (variant_id, location_id, on_hand) \
         SELECT id, 0, CASE sku WHEN '24-MB01' THEN 100 ELSE 50 END FROM products WHERE sku IN ('24-MB01', '24-MB04') \
         ON CONFLICT DO NOTHING RETURNING variant_id, on_hand) \
         INSERT INTO inventory_ledger (variant_id, location_id, delta_on_hand, balance_after, reason, reference_id) \
         SELECT variant_id, 0, on_hand, on_hand, 'stock_in', 'demo' FROM added",
        "INSERT INTO sales_rules (name, coupon_code, simple_action, amount) \
         VALUES ('20% off', 'H20', 'by_percent', 2000) ON CONFLICT DO NOTHING",
    ] {
        sqlx::query(statement)
            .execute(pool()?)
            .await
            .map_err(|e| larust_core::AppError::Internal(Box::new(e)))?;
    }
    Ok(())
}
