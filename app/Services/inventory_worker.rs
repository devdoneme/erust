//! `cargo run -- inventory:work`: ends holds that ran out, retries marketplace
//! orders, and tells marketplaces what is left.
//!
//! outbox_events -> Redis stream -> one call per marketplace and variant.
//! Events of a variant are collected for a moment and the stock is read only
//! then, so a rush of orders makes one or two calls with the final number. An
//! event stays in the stream until its number was sent, also over a restart.
use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use larust_support::config_env::env;
use larust_support::orm::{pool, sqlx};
use redis::streams::StreamReadReply;
use tokio::time::{sleep, Instant};

use super::{channels, stock, ApiError, ApiResult};

const WINDOW: Duration = Duration::from_millis(1500);
const GROUP: &str = "sync";
/// Calls to marketplaces at the same time.
const PARALLEL: usize = 8;

fn failed(error: redis::RedisError) -> ApiError {
    ApiError::bad_request(format!("Redis: {}", error.category()))
}

/// Runs until something it cannot do without is gone. A second worker waits.
pub async fn run() -> ApiResult<()> {
    // Not given back to the pool, where it would keep the lock.
    let mut lock = pool()?.acquire().await?.detach();
    let mut told = false;
    loop {
        let (mine,): (i64,) = sqlx::query_as("SELECT pg_try_advisory_lock(4)::INT").fetch_one(&mut lock).await?;
        if mine == 1 {
            break;
        }
        if !told {
            println!("Another worker is running; waiting for it to stop.");
            told = true;
        }
        sleep(Duration::from_secs(5)).await;
    }
    println!("Inventory worker started.");
    // The lock is gone with its connection, and then so must this be.
    let alive = async {
        loop {
            sleep(Duration::from_secs(5)).await;
            if let Err(error) = sqlx::query("SELECT 1").execute(&mut lock).await {
                return ApiResult::<()>::Err(error.into());
            }
        }
    };
    let holds = every(30, || async { stock::expire_holds().await.map(|_| ()) });
    let events = every(5, || async { channels::retry_events().await.map(|_| ()) });
    let again = every(600, channels::requeue_failed);
    tokio::select! {
        ended = alive => ended,
        _ = holds => Ok(()),
        _ = events => Ok(()),
        _ = again => Ok(()),
        _ = marketplaces() => Ok(()),
    }
}

async fn every<F: Future<Output = ApiResult<()>>>(seconds: u64, work: impl Fn() -> F) {
    loop {
        if let Err(error) = work().await {
            eprintln!("inventory worker: {}", error.1);
        }
        sleep(Duration::from_secs(seconds)).await;
    }
}

async fn marketplaces() {
    let url = env("REDIS_URL");
    if url.is_empty() {
        println!("REDIS_URL is not set: marketplaces are not told about stock.");
        return std::future::pending().await;
    }
    let prefix = Some(env("REDIS_PREFIX")).filter(|p| !p.is_empty()).unwrap_or_else(|| "erust".into());
    let stream = format!("{prefix}:stock");
    loop {
        let result = async {
            let client = redis::Client::open(url.as_str()).map_err(failed)?;
            tokio::try_join!(relay(&client, &stream), consume(&client, &stream)).map(|_| ())
        };
        if let Err(error) = result.await {
            eprintln!("inventory worker: {}", error.1);
        }
        sleep(Duration::from_secs(2)).await;
    }
}

/// Moves events from the database to the stream. After a crash in between an
/// event is sent twice, which only costs a call.
async fn relay(client: &redis::Client, stream: &str) -> ApiResult<()> {
    let mut redis = client.get_multiplexed_async_connection().await.map_err(failed)?;
    loop {
        let mut tx = pool()?.begin().await?;
        let events: Vec<(i64, i64, String)> = sqlx::query_as(
            "UPDATE outbox_events o SET status = 'processed' FROM (SELECT id FROM outbox_events WHERE status = 'pending' \
             ORDER BY id LIMIT 500 FOR UPDATE SKIP LOCKED) due WHERE o.id = due.id RETURNING o.id, o.aggregate_id, o.event_type",
        )
        .fetch_all(&mut *tx)
        .await?;
        if events.is_empty() {
            drop(tx);
            sleep(Duration::from_millis(200)).await;
            continue;
        }
        let mut batch = redis::pipe();
        for (_, variant, kind) in &events {
            batch.cmd("XADD").arg(stream).arg("*").arg("variant").arg(variant).arg("kind").arg(kind).ignore();
        }
        batch.query_async::<()>(&mut redis).await.map_err(failed)?;
        tx.commit().await?;
    }
}

struct Waiting {
    due: Instant,
    price: bool,
    /// Only the listings that failed.
    retry: bool,
    tries: u32,
    ids: Vec<String>,
}

async fn consume(client: &redis::Client, stream: &str) -> ApiResult<()> {
    let mut redis = client.get_multiplexed_async_connection().await.map_err(failed)?;
    let made: Result<(), _> =
        redis::cmd("XGROUP").arg("CREATE").arg(stream).arg(GROUP).arg("0").arg("MKSTREAM").query_async(&mut redis).await;
    if let Err(error) = made {
        if error.code() != Some("BUSYGROUP") {
            return Err(failed(error));
        }
    }
    let mut waiting: HashMap<i64, Waiting> = HashMap::new();
    // First what an earlier worker has read but not finished.
    let mut after = "0".to_string();
    loop {
        let read: StreamReadReply = redis::cmd("XREADGROUP")
            .arg("GROUP").arg(GROUP).arg("worker").arg("COUNT").arg(1000).arg("BLOCK").arg(100)
            .arg("STREAMS").arg(stream).arg(&after)
            .query_async::<Option<StreamReadReply>>(&mut redis).await.map_err(failed)?.unwrap_or_default();
        let entries: Vec<_> = read.keys.into_iter().flat_map(|k| k.ids).collect();
        if after != ">" {
            after = entries.last().map_or_else(|| ">".into(), |e| e.id.clone());
        }
        for entry in entries {
            let variant = entry.get::<i64>("variant").unwrap_or(0);
            let price = entry.get::<String>("kind").as_deref() == Some("PRICE_CHANGED");
            let slot = waiting.entry(variant).or_insert_with(|| Waiting {
                due: Instant::now() + WINDOW, price, retry: false, tries: 0, ids: Vec::new(),
            });
            if slot.retry {
                // Something new: everybody has to hear it, and soon.
                (slot.retry, slot.due) = (false, slot.due.min(Instant::now() + WINDOW));
            }
            slot.price |= price;
            slot.ids.push(entry.id);
        }

        let now = Instant::now();
        let due: Vec<i64> = waiting.iter().filter(|(_, w)| w.due <= now).map(|(v, _)| *v).take(PARALLEL).collect();
        let mut calls = tokio::task::JoinSet::new();
        for variant in due {
            if let Some(work) = waiting.remove(&variant) {
                calls.spawn(async move {
                    let result = channels::sync(variant, work.price, work.retry).await;
                    (variant, work, result)
                });
            }
        }
        while let Some(done) = calls.join_next().await {
            let Ok((variant, mut work, result)) = done else { continue };
            let fine = result.unwrap_or_else(|error| {
                eprintln!("product {variant} not synced: {}", error.1);
                false
            });
            work.tries += 1;
            if !fine && work.tries < 6 {
                work.due = Instant::now() + Duration::from_secs(1 << work.tries);
                work.retry = true;
                waiting.insert(variant, work);
                continue;
            }
            // Done, or left to the ten-minute round, which finds last_error.
            let mut batch = redis::pipe();
            batch.cmd("XACK").arg(stream).arg(GROUP).arg(&work.ids).ignore();
            batch.cmd("XDEL").arg(stream).arg(&work.ids).ignore();
            batch.query_async::<()>(&mut redis).await.map_err(failed)?;
        }
    }
}
