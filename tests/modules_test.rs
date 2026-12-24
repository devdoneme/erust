use erust::services::checkout::{totals, Line};
use erust::{modules, services::cache};
use larust_support::serde_json::json;

fn line(price_cents: i64, qty: i64) -> Line {
    Line { item_id: 1, product_id: 1, sku: "A".into(), name: "A".into(), price_cents, qty, type_id: "simple".into(), available: 1 }
}

// One test: the settings are process-wide environment variables.
#[test]
fn modules_and_cache_follow_configuration() {
    std::env::remove_var("MODULES");
    assert_eq!(totals(&[line(6_000, 2)], 0, 0, 1_000).shipping, 1_000);
    assert!(erust::services::checkout::check_line("A", 999).is_ok());

    std::env::set_var("MODULES", "free_shipping, max_qty");
    modules::validate().unwrap();
    let free = totals(&[line(6_000, 2)], 0, 0, 1_000);
    assert_eq!((free.shipping, free.grand_total), (0, 12_000));
    assert_eq!(totals(&[line(1_000, 1)], 0, 0, 500).shipping, 500);
    assert!(erust::services::checkout::check_line("A", 10).is_ok());
    assert!(erust::services::checkout::check_line("A", 11).is_err());

    std::env::set_var("MODULES", "free_shiping");
    assert!(modules::validate().is_err());

    std::env::remove_var("MAGENTO_CACHE_SECONDS");
    cache::put("k".into(), &json!(1));
    assert!(cache::get("k").is_none(), "off by default");
    std::env::set_var("MAGENTO_CACHE_SECONDS", "60");
    cache::put("k".into(), &json!(1));
    assert_eq!(cache::get("k"), Some(json!(1)));
    cache::flush();
    assert!(cache::get("k").is_none());
}
