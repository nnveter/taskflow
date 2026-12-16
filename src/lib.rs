//! TaskFlow — сервис управления задачами команды (канбан-доска).
//!
//! Библиотечная часть приложения: [`build_app`] собирает HTTP-маршрутизатор Axum со всеми
//! middleware, [`AppState`] хранит пул PostgreSQL, конфигурацию, кэш, метрики и клиент GitHub.
//! Бинарник (`main.rs`) только читает конфигурацию, применяет миграции и запускает сервер.

pub mod auth;
pub mod cache;
pub mod config;
pub mod error;
pub mod extract;
pub mod github;
pub mod metrics;
pub mod models;
pub mod routes;
pub mod state;
pub mod validation;

use std::time::Duration;

use axum::{Router, http::StatusCode};
use tower_http::{
    limit::RequestBodyLimitLayer,
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    timeout::TimeoutLayer,
    trace::TraceLayer,
};

pub use state::AppState;

const MAX_BODY_BYTES: usize = 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Собирает приложение со всеми middleware: метрики, трассировка, request-id,
/// ограничение размера тела запроса и таймаут.
pub fn build_app(state: AppState) -> Router {
    routes::router()
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            metrics::track,
        ))
        .layer(RequestBodyLimitLayer::new(MAX_BODY_BYTES))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .layer(TraceLayer::new_for_http())
        .layer(PropagateRequestIdLayer::x_request_id())
        .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
        .with_state(state)
}
