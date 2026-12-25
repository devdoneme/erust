use larust_http::axum::Json;
use serde::Deserialize;

use crate::services::{admin, ApiResult};

#[derive(Deserialize)]
pub struct Credentials {
    username: String,
    password: String,
    /// From the account's app, when it has two-factor authentication.
    otp: Option<String>,
}

/// POST /V1/integration/admin/token, and Magento's
/// /V1/tfa/provider/google/authenticate
pub async fn token(Json(body): Json<Credentials>) -> ApiResult<Json<String>> {
    Ok(Json(admin::issue_token(&body.username, body.password, body.otp.as_deref()).await?))
}
