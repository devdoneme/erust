//! Customer address book and password reset (Magento_Customer).
use larust_http::axum::extract::Path;
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::auth::hash_password;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use crate::controllers::customer_controller::customer_id;
use crate::services::emails::{self, PasswordReset};
use crate::services::token::{digest, now};
use crate::services::{tax, ApiError, ApiResult};

const RESET_SECONDS: i64 = 2 * 3600;

#[derive(Deserialize)]
pub struct SaveAddress {
    address: Address,
}

#[derive(Deserialize)]
struct Address {
    firstname: String,
    lastname: String,
    street: Vec<String>,
    city: String,
    postcode: String,
    country_id: String,
    region: Option<String>,
    telephone: String,
}

pub async fn add(headers: HeaderMap, Json(body): Json<SaveAddress>) -> ApiResult<Json<i64>> {
    let customer = customer_id(&headers).await?;
    let a = body.address;
    let street = a.street.join("\n");
    let required = [&a.firstname, &a.lastname, &street, &a.city, &a.postcode, &a.country_id, &a.telephone];
    if required.iter().any(|v| v.trim().is_empty() || v.len() > 500) {
        return Err(ApiError::bad_request("The address is incomplete."));
    }
    let (_, region) = tax::address_region(&a.country_id, None, a.region.as_deref()).await?;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO customer_addresses (customer_id, firstname, lastname, street, city, postcode, \
         country_id, telephone, region) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
    )
    .bind(customer)
    .bind(a.firstname)
    .bind(a.lastname)
    .bind(street)
    .bind(a.city)
    .bind(a.postcode)
    .bind(a.country_id)
    .bind(a.telephone)
    .bind(region)
    .fetch_one(pool()?)
    .await?;
    Ok(Json(id))
}

type Row = (i64, String, String, String, String, String, String, String, String);

pub async fn list(headers: HeaderMap) -> ApiResult<Json<Value>> {
    let customer = customer_id(&headers).await?;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, firstname, lastname, street, city, postcode, country_id, region, telephone \
         FROM customer_addresses WHERE customer_id = $1 ORDER BY id",
    )
    .bind(customer)
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(id, firstname, lastname, street, city, postcode, country_id, region, telephone)| {
        json!({ "id": id, "firstname": firstname, "lastname": lastname,
            "street": street.split('\n').collect::<Vec<_>>(), "city": city,
            "postcode": postcode, "country_id": country_id, "region": region, "telephone": telephone })
    }).collect()))
}

/// Only the owner's address matches, so another customer's id answers 404.
pub async fn remove(headers: HeaderMap, Path(id): Path<i64>) -> ApiResult<Json<bool>> {
    let customer = customer_id(&headers).await?;
    let done = sqlx::query("DELETE FROM customer_addresses WHERE id = $1 AND customer_id = $2")
        .bind(id)
        .bind(customer)
        .execute(pool()?)
        .await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::not_found("The address doesn't exist."));
    }
    Ok(Json(true))
}

#[derive(Deserialize)]
pub struct ForgotPassword {
    email: String,
}

/// PUT /V1/customers/password - always true, so accounts cannot be probed.
pub async fn forgot_password(Json(body): Json<ForgotPassword>) -> ApiResult<Json<bool>> {
    let found: Option<(i64, String)> = sqlx::query_as("SELECT id, email FROM customers WHERE email = $1")
        .bind(body.email.trim())
        .fetch_optional(pool()?)
        .await?;
    let Some((id, email)) = found else { return Ok(Json(true)) };
    let (token,): (String,) = sqlx::query_as("SELECT random_hex(32)")
        .fetch_one(pool()?)
        .await?;
    // At most one mail a minute per account.
    let issued = sqlx::query(
        "INSERT INTO password_resets (customer_id, token_hash, expires_at) VALUES ($1, $2, $3) \
         ON CONFLICT (customer_id) DO UPDATE SET token_hash = excluded.token_hash, \
         expires_at = excluded.expires_at WHERE password_resets.expires_at <= excluded.expires_at - 60",
    )
    .bind(id)
    .bind(digest(&token))
    .bind(now() + RESET_SECONDS)
    .execute(pool()?)
    .await?;
    if issued.rows_affected() > 0 {
        emails::send(&email, PasswordReset { token }).await;
    }
    Ok(Json(true))
}

#[derive(Deserialize)]
pub struct ResetPassword {
    email: String,
    #[serde(rename = "resetToken")]
    reset_token: String,
    #[serde(rename = "newPassword")]
    new_password: String,
}

/// POST /V1/customers/resetPassword - single use; ends all sessions.
pub async fn reset_password(Json(body): Json<ResetPassword>) -> ApiResult<Json<bool>> {
    let ResetPassword { email, reset_token, new_password } = body;
    if !(8..=256).contains(&new_password.len()) {
        return Err(ApiError::bad_request("The password must be 8 to 256 characters."));
    }
    let hash = tokio::task::spawn_blocking(move || hash_password(&new_password))
        .await
        .map_err(|_| ApiError::bad_request("Could not process the password."))??;

    let mut tx = pool()?.begin().await?;
    let used: Option<(i64,)> = sqlx::query_as(
        "DELETE FROM password_resets WHERE token_hash = $1 AND expires_at > $2 \
         AND customer_id = (SELECT id FROM customers WHERE email = $3) RETURNING customer_id",
    )
    .bind(digest(&reset_token))
    .bind(now())
    .bind(email.trim())
    .fetch_optional(&mut *tx)
    .await?;
    let (id,) = used.ok_or_else(|| ApiError::bad_request("The password token is expired or invalid."))?;
    sqlx::query("UPDATE customers SET password_hash = $1, failures = 0, locked_until = 0 WHERE id = $2")
        .bind(hash)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM customer_tokens WHERE customer_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(true))
}
