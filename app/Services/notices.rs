//! The admin's inbox: what went wrong while nobody was looking.
use larust_support::orm::{pool, sqlx};

pub const CRITICAL: i64 = 1;
pub const MAJOR: i64 = 2;
pub const MINOR: i64 = 3;

/// Adds a notice, or counts on when the same one is still unread. A failure is
/// only logged: a notice is never worth failing the work for.
pub async fn add(severity: i64, title: &str, description: &str) {
    let saved = async {
        sqlx::query(
            "INSERT INTO notices (severity, title, description) VALUES ($1, $2, $3) ON CONFLICT (title) WHERE is_read = 0 \
             DO UPDATE SET times = notices.times + 1, description = excluded.description, created_at = excluded.created_at",
        )
        .bind(severity)
        .bind(title)
        .bind(description.chars().take(2000).collect::<String>())
        .execute(pool()?)
        .await?;
        super::ApiResult::Ok(())
    };
    if let Err(error) = saved.await {
        eprintln!("notice {title:?} not stored: {}", error.1);
    }
}
