use larust_http::axum::http::StatusCode;
use larust_http::axum::response::{IntoResponse, Response};
use larust_http::axum::Json;
use larust_support::orm::sqlx;
use larust_support::serde_json::json;

/// Renders errors the way Magento's REST API does: `{"message": "..."}`.
#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub String);

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, message.into())
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self(StatusCode::NOT_FOUND, message.into())
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self(StatusCode::UNAUTHORIZED, message.into())
    }

    fn internal(source: impl std::fmt::Display) -> Self {
        eprintln!("internal error: {source}");
        Self(StatusCode::INTERNAL_SERVER_ERROR, "Internal Error.".into())
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        if error.as_database_error().is_some_and(|e| e.is_unique_violation()) {
            return Self::bad_request("A record with the same unique value already exists.");
        }
        Self::internal(error)
    }
}

impl From<larust_support::AppError> for ApiError {
    fn from(error: larust_support::AppError) -> Self {
        Self::internal(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "message": self.1 }))).into_response()
    }
}
