//! Customer address book and password reset (Magento_Customer).
use larust_http::axum::extract::Path;
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::auth::hash_password;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use crate::controllers::cart_controller as cart;
use crate::controllers::customer_controller::customer_id;
use crate::services::emails::{self, PasswordReset};
use crate::services::token::{digest, now};
use crate::services::{store, tax, ApiError, ApiResult};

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
    #[serde(default)]
    postcode: String,
    country_id: String,
    region: Option<String>,
    telephone: String,
    #[serde(default)]
    default_shipping: bool,
}

impl Address {
    /// The street in one text, and the region's name.
    async fn checked(&self) -> ApiResult<(String, String)> {
        let street = self.street.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
        let postcode = if cart::NO_POSTCODE.contains(&self.country_id.as_str()) { &self.city } else { &self.postcode };
        let required = [&self.firstname, &self.lastname, &street, &self.city, postcode, &self.country_id, &self.telephone];
        if required.iter().any(|v| v.trim().is_empty() || v.len() > 500) || self.postcode.len() > 20 {
            return Err(ApiError::bad_request("The address is incomplete."));
        }
        if crate::services::exchange::country(&self.country_id).is_none() {
            return Err(ApiError::bad_request("The country is not known."));
        }
        let (_, region) = tax::address_region(&self.country_id, None, self.region.as_deref()).await?;
        Ok((street, region))
    }
}

const MOST: i64 = 100;

/// Adds an address, or changes the customer's own `id`.
async fn save(customer: i64, id: Option<i64>, a: Address) -> ApiResult<i64> {
    let (street, region) = a.checked().await?;
    let mut tx = pool()?.begin().await?;
    // One change at a time for each customer: only one address is the default.
    sqlx::query("SELECT id FROM customers WHERE id = $1 FOR UPDATE").bind(customer).execute(&mut *tx).await?;
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM customer_addresses WHERE customer_id = $1").bind(customer).fetch_one(&mut *tx).await?;
    if id.is_none() && count >= MOST {
        return Err(ApiError::bad_request(format!("At most {MOST} addresses can be saved.")));
    }
    let default = a.default_shipping || (id.is_none() && count == 0);
    if default {
        sqlx::query("UPDATE customer_addresses SET is_default = 0 WHERE customer_id = $1 AND is_default = 1")
            .bind(customer)
            .execute(&mut *tx)
            .await?;
    }
    // Unticking the default leaves none, as in Magento.
    let query = match id {
        None => "INSERT INTO customer_addresses (customer_id, firstname, lastname, street, city, postcode, country_id, telephone, region, is_default) \
                 SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $10 WHERE $11 = 0 RETURNING id",
        Some(_) => "UPDATE customer_addresses SET firstname = $2, lastname = $3, street = $4, city = $5, postcode = $6, country_id = $7, \
                    telephone = $8, region = $9, is_default = $10 WHERE customer_id = $1 AND id = $11 RETURNING id",
    };
    let saved: Option<(i64,)> = sqlx::query_as(query)
        .bind(customer)
        .bind(a.firstname.trim())
        .bind(a.lastname.trim())
        .bind(street)
        .bind(a.city.trim())
        .bind(a.postcode.trim())
        .bind(a.country_id)
        .bind(a.telephone.trim())
        .bind(region)
        .bind(i64::from(default))
        .bind(id.unwrap_or(0))
        .fetch_optional(&mut *tx)
        .await?;
    let (id,) = saved.ok_or_else(missing)?;
    tx.commit().await?;
    Ok(id)
}

fn missing() -> ApiError {
    ApiError::not_found("The address doesn't exist.")
}

pub async fn add(headers: HeaderMap, Json(body): Json<SaveAddress>) -> ApiResult<Json<i64>> {
    let customer = customer_id(&headers).await?;
    Ok(Json(save(customer, None, body.address).await?))
}

/// PUT /V1/customers/me/addresses/{id}
pub async fn update(headers: HeaderMap, Path(id): Path<i64>, Json(body): Json<SaveAddress>) -> ApiResult<Json<i64>> {
    let customer = customer_id(&headers).await?;
    Ok(Json(save(customer, Some(id), body.address).await?))
}

type Row = (i64, String, String, String, String, String, String, String, String, i64);

pub async fn list(headers: HeaderMap) -> ApiResult<Json<Value>> {
    let customer = customer_id(&headers).await?;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, firstname, lastname, street, city, postcode, country_id, region, telephone, is_default \
         FROM customer_addresses WHERE customer_id = $1 ORDER BY is_default DESC, id",
    )
    .bind(customer)
    .fetch_all(pool()?)
    .await?;
    Ok(Json(rows.into_iter().map(|(id, firstname, lastname, street, city, postcode, country_id, region, telephone, default)| {
        json!({ "id": id, "firstname": firstname, "lastname": lastname,
            "street": street.split('\n').collect::<Vec<_>>(), "city": city,
            "postcode": postcode, "country_id": country_id, "region": region, "telephone": telephone, "default_shipping": default == 1 })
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
        return Err(missing());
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
        let store = store::current().await?;
        let link = reqwest::Url::parse_with_params(&format!("{}/account/reset", store.base_url()), [("token", token.as_str()), ("email", email.as_str())])
            .map(String::from)
            .unwrap_or_default();
        emails::send(&email, PasswordReset { token, link, hours: RESET_SECONDS / 3600 }).await;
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
