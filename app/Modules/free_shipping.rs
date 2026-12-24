//! Magento_OfflineShipping's free shipping, above `FREE_SHIPPING_CENTS`.
use super::{setting, Module};
use crate::services::checkout::Totals;

pub struct FreeShipping;

impl Module for FreeShipping {
    fn name(&self) -> &'static str {
        "free_shipping"
    }

    fn collect_totals(&self, totals: &mut Totals) {
        if totals.subtotal - totals.discount >= setting("FREE_SHIPPING_CENTS", 10_000) {
            totals.grand_total -= totals.shipping;
            totals.shipping = 0;
        }
    }
}
