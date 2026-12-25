//! Admin accounts, their tokens and ACL resources (Magento_User / Magento_Authorization).
use larust_support::auth::{hash_password, verify_password};
use larust_support::orm::{pool, sqlx};

use super::token::{digest, now};
use super::ApiError;
use super::ApiResult;

pub const ALL: &str = "Magento_Backend::all";
/// Magento's default admin token lifetime is 4 hours.
const TOKEN_SECONDS: i64 = 4 * 3600;

const DENIED: &str = "The account sign-in was incorrect or your account is disabled temporarily.";

/// Creates the admin, or resets the password and resources of an existing one.
pub async fn save(username: &str, password: String, resources: &str) -> ApiResult<()> {
    if username.trim().is_empty() || !(8..=256).contains(&password.len()) {
        return Err(ApiError::bad_request("A username and a password of 8 to 256 characters are required."));
    }
    let hash = tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|_| ApiError::bad_request("Could not process the password."))??;
    let mut tx = pool()?.begin().await?;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO admin_users (username, password_hash, resources) VALUES ($1, $2, $3) \
         ON CONFLICT (username) DO UPDATE SET password_hash = excluded.password_hash, \
         resources = excluded.resources, failures = 0, locked_until = 0 RETURNING id",
    )
    .bind(username.trim())
    .bind(hash)
    .bind(resources)
    .fetch_one(&mut *tx)
    .await?;
    // A password or role change ends existing sessions.
    sqlx::query("DELETE FROM admin_tokens WHERE admin_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn issue_token(username: &str, password: String) -> ApiResult<String> {
    let denied = || ApiError::unauthorized(DENIED);
    let (id, hash): (i64, String) = sqlx::query_as(
        "SELECT id, password_hash FROM admin_users WHERE username = $1 AND locked_until <= $2",
    )
    .bind(username.trim())
    .bind(now())
    .fetch_optional(pool()?)
    .await?
    .ok_or_else(denied)?;

    let valid = tokio::task::spawn_blocking(move || verify_password(&hash, &password))
        .await
        .map_err(|_| denied())??;
    if !valid {
        // Six failures lock the account for 30 minutes.
        sqlx::query(
            "UPDATE admin_users SET \
             locked_until = CASE WHEN failures >= 5 THEN $1 ELSE locked_until END, \
             failures = CASE WHEN failures >= 5 THEN 0 ELSE failures + 1 END WHERE id = $2",
        )
        .bind(now() + 1800)
        .bind(id)
        .execute(pool()?)
        .await?;
        return Err(denied());
    }

    sqlx::query("UPDATE admin_users SET failures = 0 WHERE id = $1")
        .bind(id)
        .execute(pool()?)
        .await?;
    let (token,): (String,) = sqlx::query_as("SELECT random_hex(32)")
        .fetch_one(pool()?)
        .await?;
    sqlx::query("INSERT INTO admin_tokens (token_hash, admin_id, expires_at) VALUES ($1, $2, $3)")
        .bind(digest(&token))
        .bind(id)
        .bind(now() + TOKEN_SECONDS)
        .execute(pool()?)
        .await?;
    Ok(token)
}

pub async fn revoke(token: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM admin_tokens WHERE token_hash = $1").bind(digest(token)).execute(pool()?).await?;
    Ok(())
}

/// The resources of the admin owning this token, if it is still valid.
pub async fn resources(token: &str) -> ApiResult<Option<String>> {
    // Without a connected database there are no admin accounts to match.
    let Ok(pool) = pool() else { return Ok(None) };
    Ok(sqlx::query_as::<_, (String,)>(
        "SELECT u.resources FROM admin_tokens t JOIN admin_users u ON u.id = t.admin_id \
         WHERE t.token_hash = $1 AND t.expires_at > $2",
    )
    .bind(digest(token))
    .bind(now())
    .fetch_optional(pool)
    .await?
    .map(|(resources,)| resources))
}

pub async fn username(token: &str) -> ApiResult<Option<String>> {
    Ok(sqlx::query_as::<_, (String,)>(
        "SELECT u.username FROM admin_tokens t JOIN admin_users u ON u.id = t.admin_id \
         WHERE t.token_hash = $1 AND t.expires_at > $2",
    )
    .bind(digest(token))
    .bind(now())
    .fetch_optional(pool()?)
    .await?
    .map(|(name,)| name))
}
