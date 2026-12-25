//! erust's counterpart of Magento modules and plugins. A module implements the
//! hooks it needs and is enabled by name in `MODULES` (like app/etc/config.php).
//! Modules are compiled in: there is no runtime loading or interception.
pub mod channels;
mod free_shipping;
mod max_qty;
mod order_log;

use crate::services::checkout::Totals;

pub trait Module: Sync {
    fn name(&self) -> &'static str;

    /// Refuse a cart line. Checked when adding and again when ordering.
    fn check_line(&self, _sku: &str, _qty: i64) -> Result<(), String> {
        Ok(())
    }

    /// Adjust totals; keep `grand_total` consistent with the other fields.
    fn collect_totals(&self, _totals: &mut Totals) {}

    /// Runs after the order is committed, so it cannot undo it.
    fn order_placed(&self, _order_id: i64) {}
}

/// Every module in the code base, in the order their hooks run.
const ALL: &[&dyn Module] = &[&free_shipping::FreeShipping, &max_qty::MaxQty, &order_log::OrderLog];

fn names() -> Vec<String> {
    larust_support::config_env::env("MODULES")
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn enabled() -> impl Iterator<Item = &'static dyn Module> {
    let names = names();
    ALL.iter().copied().filter(move |m| names.iter().any(|n| n == m.name()))
}

/// A misspelt module name should stop the boot, not silently do nothing.
pub fn validate() -> Result<(), larust_support::AppError> {
    match names().iter().find(|n| !ALL.iter().any(|m| m.name() == n.as_str()) && !channels::is_known(n)) {
        Some(unknown) => Err(larust_support::AppError::Config(
            format!("unknown module in MODULES: {unknown}").into(),
        )),
        None => Ok(()),
    }
}

pub(crate) fn setting(key: &str, default: i64) -> i64 {
    larust_support::config_env::env(key).parse().unwrap_or(default)
}
