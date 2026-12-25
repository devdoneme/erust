//! 100,000 SKUs with 15 attributes. Takes a minute, so it only runs when asked:
//! `ERUST_MEILISEARCH_TEST_URL=http://127.0.0.1:57700 cargo test --test catalog_speed_test -- --ignored --nocapture`
mod support;

use std::time::{Duration, Instant};

use erust::services::{catalog, meili};
use larust_support::orm::{pool, sqlx};

#[tokio::test]
#[ignore]
async fn filters_100_000_skus_within_30_ms() {
    support::database("catalog_speed").await;
    erust::connect_database().await.unwrap();
    larust_support::orm::migrate(&erust::paths().migrations()).await.unwrap();
    erust::seeders::run().await.unwrap();
    let started = Instant::now();
    // Every value of an attribute is about as common as any other.
    sqlx::raw_sql(
        "INSERT INTO products (sku, name, price_cents, category_id, specs, variant_options) \
         SELECT 'SKU-' || n, 'Product ' || n, 1000 + n % 90000, 3, \
            (SELECT jsonb_object_agg('a' || k, 'v' || (hashint8(n * 31 + k) & 2147483647) % (k + 4)) FROM generate_series(1, 13) k), \
            jsonb_build_object('size', (ARRAY['S','M','L','XL'])[1 + n % 4], 'color', 'c' || (hashint8(n) & 2147483647) % 12) \
         FROM generate_series(1, 100000) n; ANALYZE",
    ).execute(pool().unwrap()).await.unwrap();
    println!("100000 SKUs written in {:?}", started.elapsed());

    let pairs = |i: usize| -> Vec<(String, String)> {
        [("filter[specs.a5]", format!("v{}", i % 9)), ("filter[specs.a9]", format!("v{}", i % 13)),
         ("filter[options.color]", format!("c{}", i % 12)), ("page", (1 + i % 3).to_string()), ("page_size", "20".into())]
            .into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    };
    let mut engines = vec!["postgresql"];
    if let Ok(url) = std::env::var("ERUST_MEILISEARCH_TEST_URL") {
        std::env::set_var("MEILISEARCH_URL", url);
        std::env::set_var("MEILISEARCH_PREFIX", "speed");
        engines.push("meilisearch");
    }
    let mut totals = Vec::new();
    for engine in engines {
        if engine == "postgresql" {
            std::env::set_var("ERUST_KEEP", std::env::var("MEILISEARCH_URL").unwrap_or_default());
            std::env::remove_var("MEILISEARCH_URL");
        } else {
            std::env::set_var("MEILISEARCH_URL", std::env::var("ERUST_KEEP").unwrap());
            let started = Instant::now();
            meili::reindex().await.unwrap_or_else(|e| panic!("{}", e.1));
            println!("sent to Meilisearch in {:?}", started.elapsed());
            let everything = catalog::query(&[]).unwrap();
            // Meilisearch counts at most 10,000 hits; the last SKU arrives last.
            let last = catalog::query(&[("q".into(), "SKU-100000".into())]).unwrap();
            while started.elapsed() < Duration::from_secs(240) {
                let done = catalog::search(&last).await.unwrap_or_else(|e| panic!("{}", e.1));
                if done["engine"] == "meilisearch" && done["items"][0]["sku"] == "SKU-100000" { break; }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            println!("searchable after {:?}", started.elapsed());
            assert_eq!(catalog::search(&everything).await.unwrap_or_else(|e| panic!("{}", e.1))["engine"], "meilisearch");
        }
        let (mut times, mut found) = (Vec::new(), Vec::new());
        for i in 0..200 {
            let query = catalog::query(&pairs(i)).unwrap_or_else(|e| panic!("{}", e.1));
            let started = Instant::now();
            let result = catalog::search(&query).await.unwrap_or_else(|e| panic!("{}", e.1));
            times.push(started.elapsed());
            assert_eq!(result["engine"], engine);
            found.push(result["total"].as_i64().unwrap());
        }
        times.sort();
        println!("{engine}: median {:?}, 95% within {:?}, slowest {:?}, about {} found", times[100], times[190], times[199], found[0]);
        assert!(times[190] < Duration::from_millis(30), "{engine}: 95% within {:?}", times[190]);
        totals.push(found);
    }
    assert!(totals.windows(2).all(|t| t[0] == t[1]), "both engines count the same");
}
