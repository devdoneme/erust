//! Admin accounts, their roles and tokens (Magento_User / Magento_Authorization).
use larust_support::auth::{hash_password, verify_password};
use larust_support::orm::{pool, sqlx};

use super::token::{digest, now};
use super::{acl, audit, notices, ApiError, ApiResult};

pub const ALL: &str = "Magento_Backend::all";

const DENIED: &str = "The account sign-in was incorrect or your account is disabled temporarily.";
/// The current password and this many before it cannot be chosen again.
const REMEMBERED: i64 = 4;

/// A signed-in account.
pub struct Account {
    pub id: i64,
    pub username: String,
    pub resources: String,
}

pub async fn hashed(password: String) -> ApiResult<String> {
    Ok(tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|_| ApiError::bad_request("Could not process the password."))??)
}

async fn matches(hash: String, password: String) -> ApiResult<bool> {
    Ok(tokio::task::spawn_blocking(move || verify_password(&hash, &password))
        .await
        .map_err(|_| ApiError::bad_request("Could not process the password."))??)
}

/// Creates the admin, or resets the password and resources of an existing one.
/// From the command line; the admin's own screens are in `access_controller`.
pub async fn save(username: &str, password: String, resources: &str) -> ApiResult<()> {
    if username.trim().is_empty() || !(8..=256).contains(&password.len()) {
        return Err(ApiError::bad_request("A username and a password of 8 to 256 characters are required."));
    }
    let hash = hashed(password).await?;
    let resources = acl::normal(resources.split(','));
    let name = if resources == ALL { "Administrators".to_string() } else { format!("Role of {}", username.trim()) };
    let mut tx = pool()?.begin().await?;
    // A role with just these resources, whoever made it, else one of its own.
    let same: Option<(i64,)> = sqlx::query_as("SELECT id FROM admin_roles WHERE resources = $1 ORDER BY id LIMIT 1")
        .bind(&resources)
        .fetch_optional(&mut *tx)
        .await?;
    let role = match same {
        Some((id,)) => id,
        None => {
            let (id,): (i64,) = sqlx::query_as(
                "INSERT INTO admin_roles (name, resources) SELECT CASE WHEN EXISTS (SELECT 1 FROM admin_roles WHERE name = $1) \
                 THEN $1 || ' ' || left(md5($2), 8) ELSE $1 END, $2 RETURNING id",
            )
            .bind(name)
            .bind(&resources)
            .fetch_one(&mut *tx)
            .await?;
            id
        }
    };
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO admin_users (username, password_hash, role_id) VALUES ($1, $2, $3) \
         ON CONFLICT (username) DO UPDATE SET password_hash = excluded.password_hash, role_id = excluded.role_id, \
         is_active = 1, failures = 0, locked_until = 0 RETURNING id",
    )
    .bind(username.trim())
    .bind(hash)
    .bind(role)
    .fetch_one(&mut *tx)
    .await?;
    // A password or role change ends existing sessions.
    sqlx::query("DELETE FROM admin_tokens WHERE admin_id = $1").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Security settings are for the whole installation.
pub async fn setting(path: &str) -> ApiResult<Option<String>> {
    let row: Option<(String,)> = sqlx::query_as("SELECT value FROM core_config_data WHERE scope = 'default' AND scope_id = 0 AND path = $1")
        .bind(path)
        .fetch_optional(pool()?)
        .await?;
    Ok(row.map(|(value,)| value))
}

async fn number(path: &str, default: i64) -> ApiResult<i64> {
    Ok(setting(path).await?.and_then(|v| v.parse().ok()).unwrap_or(default))
}

/// Whether the password is right. Wrong ones are counted, and too many of them
/// lock the account for a while (six and 30 minutes unless set otherwise).
async fn check_password(username: &str, password: String) -> ApiResult<Option<i64>> {
    let found: Option<(i64, String)> = sqlx::query_as(
        "SELECT id, password_hash FROM admin_users WHERE username = $1 AND is_active = 1 AND locked_until <= $2",
    )
    .bind(username.trim())
    .bind(now())
    .fetch_optional(pool()?)
    .await?;
    let Some((id, hash)) = found else { return Ok(None) };
    if matches(hash, password).await? {
        sqlx::query("UPDATE admin_users SET failures = 0 WHERE id = $1").bind(id).execute(pool()?).await?;
        return Ok(Some(id));
    }
    let most = number("admin/security/lockout_failures", 6).await?;
    if most > 0 {
        let minutes = number("admin/security/lockout_threshold", 30).await?;
        let (locked,): (i64,) = sqlx::query_as(
            "UPDATE admin_users SET locked_until = CASE WHEN failures + 1 >= $1 THEN $2 ELSE locked_until END, \
             failures = CASE WHEN failures + 1 >= $1 THEN 0 ELSE failures + 1 END WHERE id = $3 RETURNING (locked_until > unixepoch())::INT::BIGINT",
        )
        .bind(most)
        .bind(now() + minutes * 60)
        .bind(id)
        .fetch_one(pool()?)
        .await?;
        if locked == 1 {
            let text = format!("Khóa {minutes} phút sau {most} lần nhập sai mật khẩu.");
            notices::add(notices::CRITICAL, &format!("Tài khoản {} bị tạm khóa", username.trim()), &text).await;
        }
    }
    Ok(None)
}

/// Before accounts and keys are changed, the one who does it proves again who
/// they are: a screen left open is not enough.
pub async fn confirm(account: &Account, password: String) -> ApiResult<()> {
    match check_password(&account.username, password).await? {
        Some(id) if id == account.id => Ok(()),
        _ => Err(ApiError::bad_request("The password entered for the current user is invalid. Verify the password and try again.")),
    }
}

/// Refuses weak passwords and, for an existing account, its last ones.
pub async fn check_new_password(id: Option<i64>, password: &str) -> ApiResult<()> {
    let has = |test: fn(&char) -> bool| password.chars().any(|c| test(&c));
    if !(8..=256).contains(&password.len()) || !has(|c| c.is_alphabetic()) || !has(|c| c.is_numeric()) {
        return Err(ApiError::bad_request("The password must be 8 to 256 characters with both letters and numbers."));
    }
    let Some(id) = id else { return Ok(()) };
    let used: Vec<(String,)> = sqlx::query_as(
        "SELECT password_hash FROM admin_users WHERE id = $1 \
         UNION ALL (SELECT password_hash FROM admin_passwords WHERE admin_id = $1 ORDER BY id DESC LIMIT $2)",
    )
    .bind(id)
    .bind(REMEMBERED)
    .fetch_all(pool()?)
    .await?;
    for (hash,) in used {
        if matches(hash, password.to_string()).await? {
            return Err(ApiError::bad_request("Sorry, but this password has already been used. Please create another."));
        }
    }
    Ok(())
}

pub async fn issue_token(username: &str, password: String) -> ApiResult<String> {
    let found = check_password(username, password).await?;
    // Only names that exist: people also type their password there.
    let known: Option<(String,)> =
        sqlx::query_as("SELECT username::TEXT FROM admin_users WHERE username = $1").bind(username.trim()).fetch_optional(pool()?).await?;
    if let Some((name,)) = &known {
        audit::sign_in(name, found.is_some());
    }
    let id = found.ok_or_else(|| ApiError::unauthorized(DENIED))?;
    sqlx::query("UPDATE admin_users SET last_login_at = $1, logins = logins + 1 WHERE id = $2")
        .bind(now())
        .bind(id)
        .execute(pool()?)
        .await?;
    let hours = number("oauth/access_token_lifetime/admin", 4).await?;
    let (token,): (String,) = sqlx::query_as("SELECT random_hex(32)")
        .fetch_one(pool()?)
        .await?;
    sqlx::query("INSERT INTO admin_tokens (token_hash, admin_id, expires_at) VALUES ($1, $2, $3)")
        .bind(digest(&token))
        .bind(id)
        .bind(now() + hours * 3600)
        .execute(pool()?)
        .await?;
    Ok(token)
}

pub async fn revoke(token: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM admin_tokens WHERE token_hash = $1").bind(digest(token)).execute(pool()?).await?;
    Ok(())
}

/// The account a token is for, if both are still good.
pub async fn account(token: &str) -> ApiResult<Option<Account>> {
    // Without a connected database there are no admin accounts to match.
    let Ok(pool) = pool() else { return Ok(None) };
    let row: Option<(i64, String, String)> = sqlx::query_as(
        "SELECT u.id, u.username, r.resources FROM admin_tokens t JOIN admin_users u ON u.id = t.admin_id \
         JOIN admin_roles r ON r.id = u.role_id WHERE t.token_hash = $1 AND t.expires_at > $2 AND u.is_active = 1",
    )
    .bind(digest(token))
    .bind(now())
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(id, username, resources)| Account { id, username, resources }))
}

/// What the account chose for its screens, as JSON.
pub async fn layout(token: &str) -> ApiResult<String> {
    let row: Option<(String,)> =
        sqlx::query_as("SELECT u.layout::TEXT FROM admin_tokens t JOIN admin_users u ON u.id = t.admin_id WHERE t.token_hash = $1")
            .bind(digest(token))
            .fetch_optional(pool()?)
            .await?;
    Ok(row.map_or_else(|| "{}".into(), |(layout,)| layout))
}

pub async fn resources(token: &str) -> ApiResult<Option<String>> {
    Ok(account(token).await?.map(|a| a.resources))
}
