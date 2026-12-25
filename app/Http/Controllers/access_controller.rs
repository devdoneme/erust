//! Who may do what: admin accounts, roles, and integrations with other
//! systems. Nobody can hand out more than they have themselves, and changes
//! need the password of whoever makes them.
use larust_http::axum::extract::Path;
use larust_http::axum::http::{HeaderMap, Method, StatusCode, Uri};
use larust_http::axum::response::{IntoResponse, Response};
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use crate::middleware::admin::{allowed, bearer, Caller};
use crate::services::token::{digest, now};
use crate::services::{acl, admin, oauth, store, totp, ApiError, ApiResult};

const USERS: &str = "Magento_User::acl_users";
const ROLES: &str = "Magento_User::acl_roles";
const INTEGRATIONS: &str = "Magento_Integration::integrations";

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::bad_request(message)
}

fn no_more_than_own(who: &Caller, resources: &str) -> ApiResult<()> {
    if acl::covers(who.resources(), resources) {
        return Ok(());
    }
    Err(ApiError(StatusCode::FORBIDDEN, "You cannot give or change more access than you have yourself.".into()))
}

/// Someone who may change access here, and has shown their password.
async fn trusted(headers: &HeaderMap, resource: &str, password: Option<String>) -> ApiResult<Caller> {
    let who = allowed(headers, &[resource]).await?;
    match &who {
        Caller::Server => {}
        Caller::Account(account) => admin::confirm(account, password.unwrap_or_default()).await?,
        // Keys that leaked must not be able to make themselves new ones.
        Caller::Integration(_) => return Err(ApiError(StatusCode::FORBIDDEN, "Integrations cannot change who has access.".into())),
    }
    Ok(who)
}

fn own_id(who: &Caller) -> i64 {
    if let Caller::Account(a) = who { a.id } else { 0 }
}

/// Changes to accounts and roles are made one at a time, so that two at once
/// cannot remove the last administrators.
async fn begin() -> ApiResult<(sqlx::Transaction<'static, sqlx::Any>, i64)> {
    let mut tx = pool()?.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(7288001)::TEXT").execute(&mut *tx).await?;
    let before = administrators(&mut tx).await?;
    Ok((tx, before))
}

/// Active accounts that may do everything.
async fn administrators(tx: &mut sqlx::Transaction<'static, sqlx::Any>) -> ApiResult<i64> {
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM admin_users u JOIN admin_roles r ON r.id = u.role_id WHERE u.is_active = 1 AND r.resources = $1",
    )
    .bind(admin::ALL)
    .fetch_one(&mut **tx)
    .await?;
    Ok(count)
}

/// Commits, unless this took away the last of them.
async fn commit(mut tx: sqlx::Transaction<'static, sqlx::Any>, before: i64) -> ApiResult<()> {
    if before > 0 && administrators(&mut tx).await? == 0 {
        return Err(bad("At least one active account with all resources has to remain."));
    }
    Ok(tx.commit().await?)
}

/// GET /admin/acl
pub async fn resources(headers: HeaderMap) -> ApiResult<Json<Value>> {
    allowed(&headers, &[ROLES, INTEGRATIONS]).await?;
    Ok(Json(acl::tree().clone()))
}

#[derive(Deserialize)]
pub struct Confirmation {
    current_password: Option<String>,
}

// --- roles ---

/// GET /admin/roles
pub async fn roles(headers: HeaderMap) -> ApiResult<Json<Value>> {
    allowed(&headers, &[ROLES, USERS]).await?;
    let rows: Vec<(i64, String, String, i64)> = sqlx::query_as(
        "SELECT r.id, r.name, r.resources, (SELECT COUNT(*) FROM admin_users u WHERE u.role_id = r.id) FROM admin_roles r ORDER BY r.name",
    )
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(id, name, resources, users)| {
        json!({ "id": id, "name": name, "resources": acl::list(&resources), "users": users })
    }).collect()))
}

#[derive(Deserialize)]
pub struct Role {
    name: String,
    resources: Vec<String>,
    current_password: Option<String>,
}

fn role_values(who: &Caller, role: &Role) -> ApiResult<(String, String)> {
    let name = role.name.trim();
    if name.is_empty() || name.chars().count() > 50 {
        return Err(bad("The role name must have 1 to 50 characters."));
    }
    let resources = acl::checked(&role.resources)?;
    if resources.is_empty() {
        return Err(bad("Choose at least one resource."));
    }
    no_more_than_own(who, &resources)?;
    Ok((name.into(), resources))
}

fn name_taken(error: sqlx::Error, what: &str) -> ApiError {
    if error.as_database_error().is_some_and(|e| e.is_unique_violation()) {
        return bad(what);
    }
    error.into()
}

const ROLE_TAKEN: &str = "A role with this name already exists.";

pub async fn create_role(headers: HeaderMap, Json(mut role): Json<Role>) -> ApiResult<Json<i64>> {
    let who = trusted(&headers, ROLES, role.current_password.take()).await?;
    let (name, resources) = role_values(&who, &role)?;
    let (id,): (i64,) = sqlx::query_as("INSERT INTO admin_roles (name, resources) VALUES ($1, $2) RETURNING id")
        .bind(name)
        .bind(resources)
        .fetch_one(pool()?)
        .await
        .map_err(|e| name_taken(e, ROLE_TAKEN))?;
    Ok(Json(id))
}

async fn role_resources(id: i64) -> ApiResult<String> {
    let row: Option<(String,)> = sqlx::query_as("SELECT resources FROM admin_roles WHERE id = $1").bind(id).fetch_optional(pool()?).await?;
    row.map(|(r,)| r).ok_or_else(|| ApiError::not_found("This role no longer exists."))
}

/// PUT /admin/roles/{id} - for its accounts at once, without signing in again.
pub async fn update_role(headers: HeaderMap, Path(id): Path<i64>, Json(mut role): Json<Role>) -> ApiResult<Json<bool>> {
    let who = trusted(&headers, ROLES, role.current_password.take()).await?;
    let (name, resources) = role_values(&who, &role)?;
    let (mut tx, before) = begin().await?;
    no_more_than_own(&who, &role_resources(id).await?)?;
    sqlx::query("UPDATE admin_roles SET name = $1, resources = $2 WHERE id = $3")
        .bind(name)
        .bind(resources)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|e| name_taken(e, ROLE_TAKEN))?;
    commit(tx, before).await?;
    Ok(Json(true))
}

pub async fn delete_role(headers: HeaderMap, Path(id): Path<i64>, Json(body): Json<Confirmation>) -> ApiResult<Json<bool>> {
    let who = trusted(&headers, ROLES, body.current_password).await?;
    let (mut tx, before) = begin().await?;
    no_more_than_own(&who, &role_resources(id).await?)?;
    let (users,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM admin_users WHERE role_id = $1").bind(id).fetch_one(&mut *tx).await?;
    if users > 0 {
        return Err(bad("This role is still in use. Give its users another role first."));
    }
    sqlx::query("DELETE FROM admin_roles WHERE id = $1").bind(id).execute(&mut *tx).await?;
    commit(tx, before).await?;
    Ok(Json(true))
}

// --- accounts ---

/// GET /admin/users
pub async fn users(headers: HeaderMap) -> ApiResult<Json<Value>> {
    let who = allowed(&headers, &[USERS]).await?;
    type Row = (i64, String, String, String, Option<String>, i64, i64, String, i64, Option<i64>, i64, i64, i64);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT u.id, u.username, u.firstname, u.lastname, u.email, u.is_active, u.role_id, r.name, u.locked_until, u.last_login_at, u.created_at, \
         (SELECT COUNT(*) FROM admin_tokens t WHERE t.admin_id = u.id AND t.expires_at > $1), \
         (u.tfa_secret IS NOT NULL)::INT::BIGINT FROM admin_users u JOIN admin_roles r ON r.id = u.role_id ORDER BY u.username",
    )
    .bind(now())
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(id, username, firstname, lastname, email, active, role_id, role, locked, login, created, sessions, two_factor)| json!({
        "id": id, "username": username, "firstname": firstname, "lastname": lastname, "email": email, "is_active": active == 1,
        "role_id": role_id, "role": role, "locked_until": (locked > now()).then_some(locked), "last_login_at": login,
        "created_at": created, "sessions": sessions, "is_self": id == own_id(&who), "two_factor": two_factor == 1,
    })).collect()))
}

#[derive(Deserialize)]
pub struct User {
    username: String,
    firstname: String,
    lastname: String,
    email: String,
    /// Empty keeps the one there is.
    #[serde(default)]
    password: String,
    is_active: bool,
    role_id: i64,
    current_password: Option<String>,
}

const USER_TAKEN: &str = "A user with the same user name or email already exists.";

fn check_person(firstname: &str, lastname: &str, email: &str) -> ApiResult<()> {
    let fine = |t: &str| !t.trim().is_empty() && t.chars().count() <= 32;
    if !fine(firstname) || !fine(lastname) {
        return Err(bad("First name and last name must have 1 to 32 characters."));
    }
    if !is_email(email) {
        return Err(bad("Please enter a valid email address."));
    }
    Ok(())
}

fn is_email(email: &str) -> bool {
    let parts: Vec<&str> = email.split('@').collect();
    email.len() <= 128 && parts.len() == 2 && !parts[0].is_empty() && parts[1].contains('.')
        && !email.chars().any(|c| c.is_whitespace() || c.is_control() || "<>\",;".contains(c))
}

async fn check_user(who: &Caller, user: &User) -> ApiResult<()> {
    let name = user.username.trim();
    if name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control) {
        return Err(bad("The user name must have 1 to 40 characters."));
    }
    check_person(&user.firstname, &user.lastname, &user.email)?;
    no_more_than_own(who, &role_resources(user.role_id).await?)
}

pub async fn create_user(headers: HeaderMap, Json(mut user): Json<User>) -> ApiResult<Json<i64>> {
    let who = trusted(&headers, USERS, user.current_password.take()).await?;
    check_user(&who, &user).await?;
    admin::check_new_password(None, &user.password).await?;
    let hash = admin::hashed(std::mem::take(&mut user.password)).await?;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO admin_users (username, firstname, lastname, email, password_hash, is_active, role_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    )
    .bind(user.username.trim())
    .bind(user.firstname.trim())
    .bind(user.lastname.trim())
    .bind(user.email.trim())
    .bind(hash)
    .bind(i64::from(user.is_active))
    .bind(user.role_id)
    .fetch_one(pool()?)
    .await
    .map_err(|e| name_taken(e, USER_TAKEN))?;
    Ok(Json(id))
}

/// The account's present resources: whoever has less must not change it.
async fn user_resources(id: i64) -> ApiResult<String> {
    let row: Option<(String,)> =
        sqlx::query_as("SELECT r.resources FROM admin_users u JOIN admin_roles r ON r.id = u.role_id WHERE u.id = $1")
            .bind(id)
            .fetch_optional(pool()?)
            .await?;
    row.map(|(r,)| r).ok_or_else(|| ApiError::not_found("This user no longer exists."))
}

pub async fn update_user(headers: HeaderMap, Path(id): Path<i64>, Json(mut user): Json<User>) -> ApiResult<Json<bool>> {
    let who = trusted(&headers, USERS, user.current_password.take()).await?;
    no_more_than_own(&who, &user_resources(id).await?)?;
    check_user(&who, &user).await?;
    if id == own_id(&who) && !user.is_active {
        return Err(bad("You cannot deactivate your own account."));
    }
    let hash = if user.password.is_empty() {
        None
    } else {
        admin::check_new_password(Some(id), &user.password).await?;
        Some(admin::hashed(std::mem::take(&mut user.password)).await?)
    };
    let (mut tx, before) = begin().await?;
    sqlx::query(
        "UPDATE admin_users SET username = $1, firstname = $2, lastname = $3, email = $4, is_active = $5, role_id = $6 WHERE id = $7",
    )
    .bind(user.username.trim())
    .bind(user.firstname.trim())
    .bind(user.lastname.trim())
    .bind(user.email.trim())
    .bind(i64::from(user.is_active))
    .bind(user.role_id)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|e| name_taken(e, USER_TAKEN))?;
    if let Some(hash) = hash {
        admin::set_password(&mut tx, id, &hash, &digest(bearer(&headers))).await?;
    }
    if !user.is_active {
        sqlx::query("DELETE FROM admin_tokens WHERE admin_id = $1").bind(id).execute(&mut *tx).await?;
    }
    commit(tx, before).await?;
    Ok(Json(true))
}

pub async fn delete_user(headers: HeaderMap, Path(id): Path<i64>, Json(body): Json<Confirmation>) -> ApiResult<Json<bool>> {
    let who = trusted(&headers, USERS, body.current_password).await?;
    if id == own_id(&who) {
        return Err(bad("You cannot delete your own account."));
    }
    no_more_than_own(&who, &user_resources(id).await?)?;
    let (mut tx, before) = begin().await?;
    sqlx::query("DELETE FROM admin_users WHERE id = $1").bind(id).execute(&mut *tx).await?;
    commit(tx, before).await?;
    Ok(Json(true))
}

/// POST /admin/users/{id}/unlock - after too many wrong passwords.
pub async fn unlock(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    on_user(&headers, id, "UPDATE admin_users SET failures = 0, locked_until = 0 WHERE id = $1").await
}

/// POST /admin/users/{id}/reset-two-factor - the phone is lost.
pub async fn reset_two_factor(headers: HeaderMap, Path(id): Path<i64>, Json(body): Json<Confirmation>) -> ApiResult<Json<bool>> {
    trusted(&headers, USERS, body.current_password).await?;
    on_user(&headers, id, "UPDATE admin_users SET tfa_secret = NULL, tfa_new_secret = NULL WHERE id = $1").await
}

/// POST /admin/users/{id}/sign-out - everywhere (Magento's "Force Sign-In").
pub async fn sign_out(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    on_user(&headers, id, "DELETE FROM admin_tokens WHERE admin_id = $1").await
}

async fn on_user(headers: &HeaderMap, id: i64, sql: &'static str) -> ApiResult<Json<bool>> {
    let who = allowed(headers, &[USERS]).await?;
    if matches!(who, Caller::Integration(_)) {
        return Err(ApiError(StatusCode::FORBIDDEN, "Integrations cannot change who has access.".into()));
    }
    no_more_than_own(&who, &user_resources(id).await?)?;
    sqlx::query(sql).bind(id).execute(pool()?).await?;
    Ok(Json(true))
}

// --- one's own account, whatever the role ---

async fn myself(headers: &HeaderMap) -> ApiResult<admin::Account> {
    admin::account(bearer(headers)).await?.ok_or_else(|| ApiError::unauthorized("Please sign in again."))
}

pub async fn account(headers: HeaderMap) -> ApiResult<Json<Value>> {
    let me = myself(&headers).await?;
    let (firstname, lastname, email, role, two_factor): (String, String, Option<String>, String, i64) = sqlx::query_as(
        "SELECT u.firstname, u.lastname, u.email, r.name, (u.tfa_secret IS NOT NULL)::INT::BIGINT FROM admin_users u JOIN admin_roles r ON r.id = u.role_id WHERE u.id = $1",
    )
    .bind(me.id)
    .fetch_one(pool()?)
    .await?;
    Ok(Json(json!({ "username": me.username, "firstname": firstname, "lastname": lastname, "email": email, "role": role,
        "two_factor": two_factor == 1, "two_factor_forced": admin::is_forced().await? })))
}

#[derive(Deserialize)]
pub struct Profile {
    firstname: String,
    lastname: String,
    email: String,
    #[serde(default)]
    password: String,
    current_password: String,
}

pub async fn save_account(headers: HeaderMap, Json(p): Json<Profile>) -> ApiResult<Json<bool>> {
    let me = myself(&headers).await?;
    admin::confirm(&me, p.current_password).await?;
    check_person(&p.firstname, &p.lastname, &p.email)?;
    let hash = if p.password.is_empty() {
        None
    } else {
        admin::check_new_password(Some(me.id), &p.password).await?;
        Some(admin::hashed(p.password).await?)
    };
    let mut tx = pool()?.begin().await?;
    sqlx::query("UPDATE admin_users SET firstname = $1, lastname = $2, email = $3 WHERE id = $4")
        .bind(p.firstname.trim())
        .bind(p.lastname.trim())
        .bind(p.email.trim())
        .bind(me.id)
        .execute(&mut *tx)
        .await
        .map_err(|e| name_taken(e, USER_TAKEN))?;
    if let Some(hash) = hash {
        admin::set_password(&mut tx, me.id, &hash, &digest(bearer(&headers))).await?;
    }
    tx.commit().await?;
    Ok(Json(true))
}

/// POST /admin/account/two-factor - a new secret for the app. It counts once
/// a code has shown that the app has it.
pub async fn new_two_factor(headers: HeaderMap, Json(body): Json<Confirmation>) -> ApiResult<Json<Value>> {
    let me = myself(&headers).await?;
    admin::confirm(&me, body.current_password.unwrap_or_default()).await?;
    let secret = totp::secret();
    let changed = sqlx::query("UPDATE admin_users SET tfa_new_secret = $1 WHERE id = $2 AND tfa_secret IS NULL")
        .bind(&secret)
        .bind(me.id)
        .execute(pool()?)
        .await?;
    if changed.rows_affected() == 0 {
        return Err(bad("Two-factor authentication is on already."));
    }
    let store = store::current().await?;
    let shop = store.config("general/store_information/name").unwrap_or("erust");
    Ok(Json(json!({ "secret": secret, "picture": totp::picture(&secret, &me.username, shop) })))
}

#[derive(Deserialize)]
pub struct Code {
    code: String,
    current_password: Option<String>,
}

const WRONG_CODE: &str = "The code is not right. Check the time on your phone and enter a new one.";

/// PUT /admin/account/two-factor
pub async fn save_two_factor(headers: HeaderMap, Json(body): Json<Code>) -> ApiResult<Json<bool>> {
    let me = myself(&headers).await?;
    let (secret,): (Option<String>,) =
        sqlx::query_as("SELECT tfa_new_secret FROM admin_users WHERE id = $1").bind(me.id).fetch_one(pool()?).await?;
    let secret = secret.ok_or_else(|| bad("Start setting up two-factor authentication again."))?;
    if !admin::set_up(me.id, &secret, &body.code, &digest(bearer(&headers))).await? {
        return Err(bad(WRONG_CODE));
    }
    Ok(Json(true))
}

/// DELETE /admin/account/two-factor - with the password and a code.
pub async fn delete_two_factor(headers: HeaderMap, Json(body): Json<Code>) -> ApiResult<Json<bool>> {
    let me = myself(&headers).await?;
    if admin::is_forced().await? {
        return Err(bad("This shop requires two-factor authentication."));
    }
    admin::confirm(&me, body.current_password.unwrap_or_default()).await?;
    if !admin::check_code(me.id, &body.code).await? {
        return Err(bad(WRONG_CODE));
    }
    admin::reset_two_factor(&me.username).await?;
    Ok(Json(true))
}

/// PUT /admin/account/layout - what Ant Design Pro's settings drawer offers,
/// kept with the account. It opens nothing, so no password is asked for.
pub async fn save_layout(headers: HeaderMap, Json(layout): Json<Value>) -> ApiResult<Json<bool>> {
    let me = myself(&headers).await?;
    let given = layout.as_object().ok_or_else(|| bad("The layout must be an object."))?;
    let one_of = |value: &Value, all: &[&str]| value.as_str().is_some_and(|v| all.contains(&v));
    for (name, value) in given {
        let good = match name.as_str() {
            "navTheme" => one_of(value, &["light", "realDark"]),
            "layout" => one_of(value, &["side", "top", "mix"]),
            "siderMenuType" => one_of(value, &["sub", "group"]),
            "contentWidth" => one_of(value, &["Fluid", "Fixed"]),
            "colorPrimary" => value.as_str().and_then(|v| v.strip_prefix('#')).is_some_and(|v| v.len() == 6 && v.bytes().all(|b| b.is_ascii_hexdigit())),
            "fixedHeader" | "fixSiderbar" | "splitMenus" | "colorWeak" | "header" | "footer" | "menu" | "menuHeader" => value.is_boolean(),
            _ => false,
        };
        if !good {
            return Err(bad(format!("{name:?} is not a valid layout setting.")));
        }
    }
    sqlx::query("UPDATE admin_users SET layout = $1::JSONB WHERE id = $2").bind(layout.to_string()).bind(me.id).execute(pool()?).await?;
    Ok(Json(true))
}

// --- integrations ---

/// GET /admin/integrations - without their keys.
pub async fn integrations(headers: HeaderMap) -> ApiResult<Json<Value>> {
    allowed(&headers, &[INTEGRATIONS]).await?;
    type Row = (i64, String, String, String, String, String, i64, Option<String>, i64, i64);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, name, email, endpoint, identity_link_url, resources, is_active, token_type, created_at, updated_at FROM integrations ORDER BY name",
    )
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(id, name, email, endpoint, link, resources, active, token, created, updated)| json!({
        "id": id, "name": name, "email": email, "endpoint": endpoint, "identity_link_url": link, "resources": acl::list(&resources),
        "status": if active == 1 { "active" } else if token.is_some() { "waiting" } else { "inactive" },
        "created_at": created, "updated_at": updated,
    })).collect()))
}

#[derive(Deserialize)]
pub struct Integration {
    name: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    endpoint: String,
    #[serde(default)]
    identity_link_url: String,
    resources: Vec<String>,
    current_password: Option<String>,
}

const INTEGRATION_TAKEN: &str = "An integration with this name already exists.";

/// Secrets are sent there, so not in the clear, except on this computer.
/// Not into the server's own network either: an address that is private,
/// loopback or link-local (such as the cloud metadata service) is refused,
/// unless it is this computer.
fn is_endpoint(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else { return false };
    let host = url.host_str().unwrap_or_default();
    let local = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    if !local && internal_host(host) {
        return false;
    }
    (url.scheme() == "https" || (url.scheme() == "http" && local)) && url.username().is_empty() && url.password().is_none()
}

/// A literal private, loopback, link-local or unspecified address, or a name
/// that only resolves inside a network. Names on the internet are not resolved
/// here, so a public name that points inward is not caught.
fn internal_host(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified(),
        Ok(std::net::IpAddr::V6(ip)) => {
            let first = ip.segments()[0];
            ip.is_loopback() || ip.is_unspecified() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
        Err(_) => {
            let name = bare.to_ascii_lowercase();
            name == "localhost" || name.ends_with(".local") || name.ends_with(".internal") || name.ends_with(".localdomain")
        }
    }
}

#[cfg(test)]
mod endpoint_tests {
    use super::is_endpoint;

    #[test]
    fn callbacks_stay_out_of_the_server_network() {
        assert!(is_endpoint("https://hooks.example.com/erust"));
        assert!(is_endpoint("http://localhost:8080/erust"));
        assert!(!is_endpoint("https://169.254.169.254/latest/meta-data"));
        assert!(!is_endpoint("https://10.0.0.5/hook"));
        assert!(!is_endpoint("https://192.168.1.9/hook"));
        assert!(!is_endpoint("https://[fd00::1]/hook"));
        assert!(!is_endpoint("https://printer.internal/hook"));
        assert!(!is_endpoint("http://example.com/hook"));
    }
}

fn check_integration(who: &Caller, i: &Integration) -> ApiResult<String> {
    if i.name.trim().is_empty() || i.name.chars().count() > 255 {
        return Err(bad("The integration needs a name of at most 255 characters."));
    }
    if !i.email.is_empty() && !is_email(&i.email) {
        return Err(bad("Please enter a valid email address."));
    }
    for url in [&i.endpoint, &i.identity_link_url] {
        if !url.is_empty() && (url.len() > 255 || !is_endpoint(url)) {
            return Err(bad("The callback and identity link URLs must start with https://."));
        }
    }
    if i.endpoint.is_empty() != i.identity_link_url.is_empty() {
        return Err(bad("Enter both the callback URL and the identity link URL, or neither."));
    }
    let resources = acl::checked(&i.resources)?;
    if resources.is_empty() {
        return Err(bad("Choose at least one resource."));
    }
    no_more_than_own(who, &resources)?;
    Ok(resources)
}

pub async fn create_integration(headers: HeaderMap, Json(mut i): Json<Integration>) -> ApiResult<Json<i64>> {
    let who = trusted(&headers, INTEGRATIONS, i.current_password.take()).await?;
    let resources = check_integration(&who, &i)?;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO integrations (name, email, endpoint, identity_link_url, resources) VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(i.name.trim())
    .bind(i.email)
    .bind(i.endpoint)
    .bind(i.identity_link_url)
    .bind(resources)
    .fetch_one(pool()?)
    .await
    .map_err(|e| name_taken(e, INTEGRATION_TAKEN))?;
    Ok(Json(id))
}

/// (endpoint, link, resources)
async fn existing(who: &Caller, id: i64) -> ApiResult<(String, String)> {
    let row: Option<(String, String, String)> = sqlx::query_as("SELECT endpoint, identity_link_url, resources FROM integrations WHERE id = $1")
        .bind(id)
        .fetch_optional(pool()?)
        .await?;
    let (endpoint, link, resources) = row.ok_or_else(|| ApiError::not_found("This integration no longer exists."))?;
    no_more_than_own(who, &resources)?;
    Ok((endpoint, link))
}

/// PUT /admin/integrations/{id} - its keys stay; its access changes at once.
pub async fn update_integration(headers: HeaderMap, Path(id): Path<i64>, Json(mut i): Json<Integration>) -> ApiResult<Json<bool>> {
    let who = trusted(&headers, INTEGRATIONS, i.current_password.take()).await?;
    existing(&who, id).await?;
    let resources = check_integration(&who, &i)?;
    sqlx::query(
        "UPDATE integrations SET name = $1, email = $2, endpoint = $3, identity_link_url = $4, resources = $5, updated_at = $6 WHERE id = $7",
    )
    .bind(i.name.trim())
    .bind(i.email)
    .bind(i.endpoint)
    .bind(i.identity_link_url)
    .bind(resources)
    .bind(now())
    .bind(id)
    .execute(pool()?)
    .await
    .map_err(|e| name_taken(e, INTEGRATION_TAKEN))?;
    Ok(Json(true))
}

pub async fn delete_integration(headers: HeaderMap, Path(id): Path<i64>, Json(body): Json<Confirmation>) -> ApiResult<Json<bool>> {
    let who = trusted(&headers, INTEGRATIONS, body.current_password).await?;
    existing(&who, id).await?;
    sqlx::query("DELETE FROM integrations WHERE id = $1").bind(id).execute(pool()?).await?;
    Ok(Json(true))
}

async fn keys(id: i64) -> ApiResult<Response> {
    type Row = (Option<String>, Option<String>, Option<String>, Option<String>, i64);
    let (key, secret, token, token_secret, active): Row =
        sqlx::query_as("SELECT consumer_key, consumer_secret, token, token_secret, is_active FROM integrations WHERE id = $1")
            .bind(id)
            .fetch_one(pool()?)
            .await?;
    if active != 1 {
        return Err(bad("The integration is not active."));
    }
    let body = json!({ "consumer_key": key, "consumer_secret": secret, "access_token": token, "access_token_secret": token_secret });
    Ok(([("cache-control", "no-store")], Json(body)).into_response())
}

/// POST /admin/integrations/{id}/activate - also to replace its keys. One
/// with an endpoint is sent them; the others' are in the answer.
pub async fn activate(headers: HeaderMap, Path(id): Path<i64>, Json(body): Json<Confirmation>) -> ApiResult<Response> {
    let who = trusted(&headers, INTEGRATIONS, body.current_password).await?;
    let (endpoint, link) = existing(&who, id).await?;
    if endpoint.is_empty() {
        oauth::new_keys(id, false).await?;
        return keys(id).await;
    }
    let store = store::current().await?;
    oauth::new_keys(id, true).await?;
    if let Err(error) = oauth::send_keys(id, &endpoint, &store.base_url()).await {
        oauth::forget_keys(id).await?;
        return Err(error);
    }
    Ok(Json(json!({ "identity_link_url": link })).into_response())
}

pub async fn deactivate(headers: HeaderMap, Path(id): Path<i64>, Json(body): Json<Confirmation>) -> ApiResult<Json<bool>> {
    let who = trusted(&headers, INTEGRATIONS, body.current_password).await?;
    existing(&who, id).await?;
    oauth::forget_keys(id).await?;
    Ok(Json(true))
}

/// POST /admin/integrations/{id}/keys - to see them again.
pub async fn show_keys(headers: HeaderMap, Path(id): Path<i64>, Json(body): Json<Confirmation>) -> ApiResult<Response> {
    let who = trusted(&headers, INTEGRATIONS, body.current_password).await?;
    existing(&who, id).await?;
    keys(id).await
}

/// As OAuth 1.0a has it: a form, not JSON.
fn answered(result: ApiResult<(String, String)>) -> Response {
    let kind = [("content-type", "application/x-www-form-urlencoded"), ("cache-control", "no-store")];
    match result {
        Ok((token, secret)) => (kind, format!("oauth_token={token}&oauth_token_secret={secret}")).into_response(),
        Err(ApiError(status, why)) => (status, kind, format!("oauth_problem={}", oauth::encode(&why))).into_response(),
    }
}

pub async fn request_token(method: Method, uri: Uri, headers: HeaderMap) -> Response {
    answered(oauth::request_token(&method, &uri, &headers).await)
}

pub async fn access_token(method: Method, uri: Uri, headers: HeaderMap) -> Response {
    answered(oauth::access_token(&method, &uri, &headers).await)
}
