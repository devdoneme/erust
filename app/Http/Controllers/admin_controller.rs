use larust_http::axum::Json;
use serde::Deserialize;

use crate::services::{admin, ApiResult};

#[derive(Deserialize)]
pub struct Credentials {
    username: String,
    password: String,
}

/// POST /V1/integration/admin/token
pub async fn token(Json(body): Json<Credentials>) -> ApiResult<Json<String>> {
    Ok(Json(admin::issue_token(&body.username, body.password).await?))
}
