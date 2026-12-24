//! Caps the quantity of one product per cart (`MAX_QTY_PER_LINE`).
use super::{setting, Module};

pub struct MaxQty;

impl Module for MaxQty {
    fn name(&self) -> &'static str {
        "max_qty"
    }

    fn check_line(&self, sku: &str, qty: i64) -> Result<(), String> {
        let max = setting("MAX_QTY_PER_LINE", 10);
        if qty > max {
            return Err(format!("The most you may purchase of {sku} is {max}."));
        }
        Ok(())
    }
}
