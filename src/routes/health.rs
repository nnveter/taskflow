//! Служебные эндпоинты: `/health` (живость, цвет и реплика для blue-green) и `/metrics`.

use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
};
use serde_json::json;

use crate::state::AppState;

/// Проверка живости: приложение отвечает и БД доступна.
pub async fn health(State(state): State<AppState>) -> impl IntoResponse {
    let db_ok = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&state.pool)
        .await
        .is_ok();
    let status = if db_ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let body = json!({
        "status": if db_ok { "ok" } else { "degraded" },
        "database": if db_ok { "up" } else { "down" },
        "version": env!("CARGO_PKG_VERSION"),
        // Для blue-green: какой цвет и какая реплика ответили (видно переключение и балансировку)
        "color": std::env::var("APP_COLOR").unwrap_or_else(|_| "local".into()),
        "instance": std::env::var("HOSTNAME").unwrap_or_default(),
    });
    (status, Json(body))
}

pub async fn metrics(State(state): State<AppState>) -> impl IntoResponse {
    let body = state.metrics.render(state.pool.size(), state.pool.num_idle());
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], body)
}
