//! Work that takes longer than a request (Magento_AsynchronousOperations):
//! imports, indexing and changes to many products. Each is a row that tells
//! how it went.
use std::future::Future;
use std::time::Duration;

use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::json;

use super::{notices, ApiError, ApiResult};

#[derive(Default, Debug)]
pub struct Outcome {
    pub total: i64,
    pub created: i64,
    pub updated: i64,
    /// What is wrong, line by line. Then nothing was changed.
    pub errors: Vec<String>,
}

pub struct Task<'a> {
    pub kind: &'a str,
    pub entity: &'a str,
    /// The file's name, or what else tells it apart.
    pub label: &'a str,
    pub username: &'a str,
    pub check_only: bool,
}

/// Work whose server was stopped is marked as failed.
pub async fn sweep() -> ApiResult<()> {
    sqlx::query(
        "UPDATE operations SET status = 'failed', finished_at = unixepoch(), errors = '[\"Interrupted: the server was stopped.\"]'::JSONB \
         WHERE status = 'running' AND alive_at < unixepoch() - 120",
    )
    .execute(pool()?)
    .await?;
    Ok(())
}

async fn begin(task: &Task<'_>) -> ApiResult<i64> {
    sweep().await?;
    let made: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO operations (kind, entity, label, username, check_only) VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING RETURNING id",
    )
    .bind(task.kind)
    .bind(task.entity)
    .bind(task.label.chars().take(200).collect::<String>())
    .bind(task.username)
    .bind(i64::from(task.check_only))
    .fetch_optional(pool()?)
    .await?;
    made.map(|(id,)| id).ok_or_else(|| ApiError::bad_request("The same work is still running. Wait until it is done."))
}

async fn carry_out(id: i64, name: String, check_only: bool, work: impl Future<Output = ApiResult<Outcome>> + Send + 'static) -> bool {
    // A task of its own, so that a panic in it is an answer too.
    let mut running = tokio::spawn(work);
    let result = loop {
        tokio::select! {
            done = &mut running => break done.unwrap_or_else(|_| Err(ApiError::bad_request("It stopped because of a programming error."))),
            _ = tokio::time::sleep(Duration::from_secs(30)) => {
                if let Ok(pool) = pool() {
                    let _ = sqlx::query("UPDATE operations SET alive_at = unixepoch() WHERE id = $1").bind(id).execute(pool).await;
                }
            }
        }
    };
    let outcome = result.unwrap_or_else(|error| Outcome { errors: vec![error.1], ..Outcome::default() });
    let failed = !outcome.errors.is_empty();
    let saved = async {
        sqlx::query(
            "UPDATE operations SET status = $1, total = $2, created = $3, updated = $4, errors = $5::JSONB, finished_at = unixepoch() WHERE id = $6",
        )
        .bind(if failed { "failed" } else { "done" })
        .bind(outcome.total)
        .bind(outcome.created)
        .bind(outcome.updated)
        .bind(json!(outcome.errors.iter().take(100).collect::<Vec<_>>()).to_string())
        .bind(id)
        .execute(pool()?)
        .await?;
        ApiResult::Ok(())
    };
    if let Err(error) = saved.await {
        eprintln!("operation {id}: {}", error.1);
    }
    // Whoever checks a file is looking at the answer already.
    if failed && !check_only {
        notices::add(notices::MAJOR, &format!("Tác vụ bị lỗi: {name}"), &outcome.errors.join("\n")).await;
    }
    !failed
}

/// Starts the work and returns its number at once.
pub async fn start(task: Task<'_>, work: impl Future<Output = ApiResult<Outcome>> + Send + 'static) -> ApiResult<i64> {
    let id = begin(&task).await?;
    tokio::spawn(carry_out(id, format!("{} {}", task.kind, task.entity), task.check_only, work));
    Ok(id)
}

/// The same, but waits for the end. Returns whether it went well.
pub async fn finish(task: Task<'_>, work: impl Future<Output = ApiResult<Outcome>> + Send + 'static) -> ApiResult<bool> {
    let id = begin(&task).await?;
    Ok(carry_out(id, format!("{} {}", task.kind, task.entity), task.check_only, work).await)
}
