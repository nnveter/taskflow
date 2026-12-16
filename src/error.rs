//! Единый тип ошибок API [`AppError`] и его преобразование в HTTP-ответ
//! формата `{ success: false, data: null, error: { code, message } }`.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

/// Единый тип ошибок API. Внутренние детали логируются, но не отдаются клиенту.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("{0}")]
    Validation(String),
    #[error("требуется аутентификация")]
    Unauthorized,
    #[error("недостаточно прав")]
    Forbidden,
    #[error("не найдено: {0}")]
    NotFound(&'static str),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    RateLimited(String),
    #[error("{0}")]
    BadGateway(String),
    #[error("{0}")]
    GatewayTimeout(String),
    #[error("внутренняя ошибка сервера")]
    Internal(String),
}

impl AppError {
    fn status_and_code(&self) -> (StatusCode, &'static str) {
        match self {
            Self::Validation(_) => (StatusCode::UNPROCESSABLE_ENTITY, "validation_error"),
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            Self::Forbidden => (StatusCode::FORBIDDEN, "forbidden"),
            Self::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
            Self::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            Self::RateLimited(_) => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            Self::BadGateway(_) => (StatusCode::BAD_GATEWAY, "upstream_error"),
            Self::GatewayTimeout(_) => (StatusCode::GATEWAY_TIMEOUT, "upstream_timeout"),
            Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal_error"),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, code) = self.status_and_code();
        if let Self::Internal(detail) = &self {
            tracing::error!(%detail, "internal error");
        }
        let body =
            json!({ "success": false, "data": null, "error": { "code": code, "message": self.to_string() } });
        (status, Json(body)).into_response()
    }
}

impl From<sqlx::Error> for AppError {
    fn from(err: sqlx::Error) -> Self {
        match &err {
            sqlx::Error::RowNotFound => Self::NotFound("ресурс"),
            sqlx::Error::Database(db) if db.is_unique_violation() => {
                Self::Conflict("запись с такими данными уже существует".into())
            }
            sqlx::Error::Database(db) if db.is_foreign_key_violation() => {
                Self::Validation("ссылка на несуществующий объект".into())
            }
            sqlx::Error::Database(db) if db.is_check_violation() => {
                Self::Validation("данные не прошли проверку ограничений БД".into())
            }
            _ => Self::Internal(err.to_string()),
        }
    }
}

pub type AppResult<T> = Result<T, AppError>;
