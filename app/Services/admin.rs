//! Admin accounts, their roles and tokens (Magento_User / Magento_Authorization).
use larust_support::auth::{hash_password, verify_password};
use larust_support::orm::{pool, sqlx};

use super::token::{digest, now};
use super::{acl, audit, emails, notices, store, totp, ApiError, ApiResult};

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
        // With a second step the count goes on until that is done as well, or
        // knowing the password would allow guessing codes for ever.
        sqlx::query("UPDATE admin_users SET failures = 0 WHERE id = $1 AND tfa_secret IS NULL").bind(id).execute(pool()?).await?;
        return Ok(Some(id));
    }
    wrong(id).await?;
    Ok(None)
}

/// Counts a wrong password or code, and locks the account after too many.
async fn wrong(id: i64) -> ApiResult<()> {
    let most = number("admin/security/lockout_failures", 6).await?;
    if most > 0 {
        let minutes = number("admin/security/lockout_threshold", 30).await?;
        let (locked, username): (i64, String) = sqlx::query_as(
            "UPDATE admin_users SET locked_until = CASE WHEN failures + 1 >= $1 THEN $2 ELSE locked_until END, \
             failures = CASE WHEN failures + 1 >= $1 THEN 0 ELSE failures + 1 END WHERE id = $3 RETURNING (locked_until > unixepoch())::INT::BIGINT, username::TEXT",
        )
        .bind(most)
        .bind(now() + minutes * 60)
        .bind(id)
        .fetch_one(pool()?)
        .await?;
        if locked == 1 {
            let text = format!("Khóa {minutes} phút sau {most} lần nhập sai mật khẩu hoặc mã xác thực.");
            notices::add(notices::CRITICAL, &format!("Tài khoản {username} bị tạm khóa"), &text).await;
        }
    }
    Ok(())
}

/// Before accounts and keys are changed, the one who does it proves again who
/// they are: a screen left open is not enough.
pub async fn confirm(account: &Account, password: String) -> ApiResult<()> {
    match check_password(&account.username, password).await? {
        Some(id) if id == account.id => {
            // This person has passed the second step already.
            sqlx::query("UPDATE admin_users SET failures = 0 WHERE id = $1").bind(id).execute(pool()?).await?;
            Ok(())
        }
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

/// What is left to do after the right password.
#[derive(Clone, Copy, PartialEq)]
pub enum Next {
    Nothing,
    /// A code from the app.
    Code,
    /// The shop wants a second step, and this account has none yet.
    SetUp,
}

pub async fn is_forced() -> ApiResult<bool> {
    Ok(setting("twofactorauth/general/force").await?.as_deref() == Some("1"))
}

/// The first step of signing in. (account, what comes next)
pub async fn first_step(username: &str, password: String) -> ApiResult<(i64, Next)> {
    let found = check_password(username, password).await?;
    // Only names that exist: people also type their password there.
    let known: Option<(String, i64)> = sqlx::query_as("SELECT username::TEXT, (tfa_secret IS NOT NULL)::INT::BIGINT FROM admin_users WHERE username = $1")
        .bind(username.trim())
        .fetch_optional(pool()?)
        .await?;
    let next = match &known {
        Some((_, 1)) => Next::Code,
        _ if is_forced().await? => Next::SetUp,
        _ => Next::Nothing,
    };
    if let Some((name, _)) = &known {
        // Half a sign-in is not one yet.
        if found.is_none() || next == Next::Nothing {
            audit::sign_in(name, found.is_some());
        }
    }
    Ok((found.ok_or_else(|| ApiError::unauthorized(DENIED))?, next))
}

/// The second step: a code from the account's app, good for one use.
pub async fn check_code(id: i64, typed: &str) -> ApiResult<bool> {
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT username::TEXT, tfa_secret FROM admin_users WHERE id = $1 AND is_active = 1 AND locked_until <= $2 AND tfa_secret IS NOT NULL",
    )
    .bind(id)
    .bind(now())
    .fetch_optional(pool()?)
    .await?;
    let Some((name, secret)) = row else { return Ok(false) };
    if let Some(step) = totp::step_of(&secret, typed) {
        let used = sqlx::query("UPDATE admin_users SET tfa_last_step = $1, failures = 0 WHERE id = $2 AND tfa_last_step < $1 AND locked_until <= $3")
            .bind(step)
            .bind(id)
            .bind(now())
            .execute(pool()?)
            .await?;
        if used.rows_affected() == 1 {
            audit::sign_in(&name, true);
            return Ok(true);
        }
    }
    wrong(id).await?;
    audit::sign_in(&name, false);
    Ok(false)
}

/// Turns the second step on with the first code of the app. Whoever was
/// signed in without it has to sign in again, except `keep`.
pub async fn set_up(id: i64, secret: &str, typed: &str, keep: &str) -> ApiResult<bool> {
    let Some(step) = totp::step_of(secret, typed) else { return Ok(false) };
    let mut tx = pool()?.begin().await?;
    let row: Option<(String,)> = sqlx::query_as(
        "UPDATE admin_users SET tfa_secret = $1, tfa_new_secret = NULL, tfa_last_step = $2, failures = 0 \
         WHERE id = $3 AND is_active = 1 AND tfa_secret IS NULL RETURNING username::TEXT",
    )
    .bind(secret)
    .bind(step)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((name,)) = row else { return Ok(false) };
    sqlx::query("DELETE FROM admin_tokens WHERE admin_id = $1 AND token_hash <> $2").bind(id).bind(keep).execute(&mut *tx).await?;
    tx.commit().await?;
    notices::add(notices::MINOR, &format!("Tài khoản {name} đã bật xác thực 2 lớp"), "Từ giờ đăng nhập cần thêm mã trên điện thoại.").await;
    Ok(true)
}

/// Takes the second step off an account, for someone who lost their phone.
pub async fn reset_two_factor(username: &str) -> ApiResult<bool> {
    let done = sqlx::query("UPDATE admin_users SET tfa_secret = NULL, tfa_new_secret = NULL WHERE username = $1")
        .bind(username.trim())
        .execute(pool()?)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// For the REST API, in one request.
pub async fn issue_token(username: &str, password: String, code: Option<&str>) -> ApiResult<String> {
    let (id, next) = first_step(username, password).await?;
    let more = "Two-factor authentication is on: send the code of your app as `otp`.";
    match (next, code) {
        (Next::Nothing, _) => {}
        (Next::SetUp, _) => return Err(ApiError::unauthorized("Set up two-factor authentication first, by signing in at /admin/login.")),
        (Next::Code, None) => return Err(ApiError::unauthorized(more)),
        (Next::Code, Some(code)) if check_code(id, code).await? => {}
        (Next::Code, Some(_)) => return Err(ApiError::unauthorized("The code is not right, or was used already.")),
    }
    open(id).await
}

/// A token for an account that has shown who it is.
pub async fn open(id: i64) -> ApiResult<String> {
    let known = sqlx::query("UPDATE admin_users SET last_login_at = $1, logins = logins + 1 WHERE id = $2 AND is_active = 1")
        .bind(now())
        .bind(id)
        .execute(pool()?)
        .await?;
    if known.rows_affected() == 0 {
        return Err(ApiError::unauthorized(DENIED));
    }
    let hours = number("oauth/access_token_lifetime/admin", 4).await?;
    let token = random_token().await?;
    sqlx::query("INSERT INTO admin_tokens (token_hash, admin_id, expires_at) VALUES ($1, $2, $3)")
        .bind(digest(&token))
        .bind(id)
        .bind(now() + hours * 3600)
        .execute(pool()?)
        .await?;
    Ok(token)
}

async fn random_token() -> ApiResult<String> {
    let (token,): (String,) = sqlx::query_as("SELECT random_hex(32)").fetch_one(pool()?).await?;
    Ok(token)
}

// --- a forgotten password ---

const RESET_SECONDS: i64 = 2 * 3600;

/// Mails a link to choose a new password. Whether there is such an account is
/// not told.
pub async fn forgot_password(email: &str) -> ApiResult<()> {
    let found: Option<(i64, String)> = sqlx::query_as("SELECT id, email::TEXT FROM admin_users WHERE email = $1 AND is_active = 1")
        .bind(email.trim())
        .fetch_optional(pool()?)
        .await?;
    let Some((id, email)) = found else { return Ok(()) };
    let token = random_token().await?;
    // At most one mail a minute for each account.
    let issued = sqlx::query(
        "INSERT INTO admin_password_resets (admin_id, token_hash, expires_at) VALUES ($1, $2, $3) \
         ON CONFLICT (admin_id) DO UPDATE SET token_hash = excluded.token_hash, expires_at = excluded.expires_at \
         WHERE admin_password_resets.expires_at <= excluded.expires_at - 60",
    )
    .bind(id)
    .bind(digest(&token))
    .bind(now() + RESET_SECONDS)
    .execute(pool()?)
    .await?;
    if issued.rows_affected() > 0 {
        let link = format!("{}/admin/reset?token={token}", store::current().await?.base_url());
        emails::send(&email, emails::PasswordReset { token, link, hours: RESET_SECONDS / 3600 }).await;
    }
    Ok(())
}

/// Sets the password with the key from the mail, once. A second step stays on.
pub async fn reset_password(token: &str, password: String) -> ApiResult<()> {
    let invalid = || ApiError::bad_request("The password token is expired or invalid.");
    let found: Option<(i64, String)> = sqlx::query_as(
        "SELECT u.id, u.username::TEXT FROM admin_password_resets r JOIN admin_users u ON u.id = r.admin_id \
         WHERE r.token_hash = $1 AND r.expires_at > $2 AND u.is_active = 1",
    )
    .bind(digest(token))
    .bind(now())
    .fetch_optional(pool()?)
    .await?;
    let (id, name) = found.ok_or_else(invalid)?;
    check_new_password(Some(id), &password).await?;
    let hash = hashed(password).await?;
    let mut tx = pool()?.begin().await?;
    let used = sqlx::query("DELETE FROM admin_password_resets WHERE admin_id = $1 AND token_hash = $2")
        .bind(id)
        .bind(digest(token))
        .execute(&mut *tx)
        .await?;
    if used.rows_affected() == 0 {
        return Err(invalid());
    }
    set_password(&mut tx, id, &hash, "").await?;
    tx.commit().await?;
    audit::note(&name, "password-reset");
    Ok(())
}

/// Keeps the old password from being chosen again and ends the sessions
/// opened with it, except the one of `keep`.
pub async fn set_password(tx: &mut sqlx::Transaction<'static, sqlx::Any>, id: i64, hash: &str, keep: &str) -> ApiResult<()> {
    for (sql, text) in [
        ("INSERT INTO admin_passwords (admin_id, password_hash) SELECT id, password_hash FROM admin_users WHERE id = $1 AND $2::TEXT IS NOT NULL", ""),
        ("UPDATE admin_users SET password_hash = $2, failures = 0, locked_until = 0 WHERE id = $1", hash),
        ("DELETE FROM admin_tokens WHERE admin_id = $1 AND token_hash <> $2", keep),
    ] {
        sqlx::query(sql).bind(id).bind(text).execute(&mut **tx).await?;
    }
    Ok(())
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
