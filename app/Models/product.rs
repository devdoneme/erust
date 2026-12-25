use larust_support::orm::sqlx;
use larust_support::serde_json::{json, Value};

use crate::services::store::Store;

#[derive(sqlx::FromRow)]
pub struct Product {
    pub id: i64,
    pub sku: String,
    pub name: String,
    pub price_cents: i64,
    pub status: i64,
    pub type_id: String,
    pub qty: i64,
    /// What a shopper pays after special price and catalog rules.
    pub final_cents: i64,
}

pub const TYPES: [&str; 6] = ["simple", "configurable", "bundle", "grouped", "virtual", "downloadable"];

/// Never shipped.
pub fn is_virtual(type_id: &str) -> bool {
    type_id == "virtual" || type_id == "downloadable"
}

/// Money is stored as integer cents and only becomes a decimal in JSON.
pub fn money(cents: i64) -> f64 {
    cents as f64 / 100.0
}

/// Follows a `FROM`-less `SELECT`; the row source is `store_products`, aliased `p`.
pub const COLUMNS: &str = "p.id, p.sku, p.name, p.price_cents, p.status, p.type_id, p.qty, p.final_cents";

impl Product {
    /// `price` is in the base currency, `price_info` in the shopper's.
    pub fn to_magento(&self, store: &Store) -> Value {
        json!({
            "id": self.id,
            "sku": self.sku,
            "name": self.name,
            "price": money(self.price_cents),
            "price_info": {
                "regular_price": money(store.convert(self.price_cents)),
                "final_price": money(store.convert(self.final_cents)),
                "currency_code": store.currency,
            },
            "status": self.status,
            "type_id": self.type_id,
            "extension_attributes": {
                "stock_item": { "qty": self.qty, "is_in_stock": self.qty > 0 }
            }
        })
    }
}
