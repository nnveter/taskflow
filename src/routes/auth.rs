//! Регистрация, вход и профиль текущего пользователя.

use axum::{extract::State, http::StatusCode, response::IntoResponse};
use serde::Deserialize;
use serde_json::json;

use super::ok;
use crate::{
    auth::{self, AuthUser},
    error::{AppError, AppResult},
    extract::Json,
    models::User,
    state::AppState,
    validation,
};

const USER_COLUMNS: &str = "id, email, full_name, password_hash, role::text AS role, created_at";

#[derive(Deserialize)]
pub struct RegisterRequest {
    email: String,
    full_name: String,
    password: String,
}

#[derive(Deserialize)]
pub struct LoginRequest {
    email: String,
    password: String,
}

pub async fn register(
    State(state): State<AppState>,
    Json(req): Json<RegisterRequest>,
) -> AppResult<impl IntoResponse> {
    let email = validation::email(&req.email)?;
    let full_name = validation::text("ФИО", &req.full_name, 2, 120)?;
    validation::password(&req.password)?;
    let hash = auth::hash_password(&req.password)?;

    let user: User = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO users (email, full_name, password_hash) VALUES ($1, $2, $3) RETURNING {USER_COLUMNS}"
    )))
    .bind(&email)
    .bind(&full_name)
    .bind(&hash)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| match AppError::from(e) {
        AppError::Conflict(_) => AppError::Conflict("пользователь с таким e-mail уже существует".into()),
        other => other,
    })?;

    tracing::info!(user_id = %user.id, "user registered");
    let token = auth::issue_token(
        user.id,
        &user.role,
        &state.config.jwt_secret,
        state.config.jwt_ttl_hours,
    )?;
    Ok((StatusCode::CREATED, ok(json!({ "token": token, "user": user }))))
}

pub async fn login(
    State(state): State<AppState>,
    Json(req): Json<LoginRequest>,
) -> AppResult<impl IntoResponse> {
    let email = validation::email(&req.email).map_err(|_| AppError::Unauthorized)?;
    let user: Option<User> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {USER_COLUMNS} FROM users WHERE lower(email) = $1 AND is_active"
    )))
    .bind(&email)
    .fetch_optional(&state.pool)
    .await?;

    // Одинаковый ответ для «нет пользователя» и «неверный пароль» — защита от перебора e-mail
    let user = user
        .filter(|u| auth::verify_password(&req.password, &u.password_hash))
        .ok_or_else(|| {
            tracing::warn!(%email, "failed login attempt");
            AppError::Unauthorized
        })?;

    let token = auth::issue_token(
        user.id,
        &user.role,
        &state.config.jwt_secret,
        state.config.jwt_ttl_hours,
    )?;
    Ok(ok(json!({ "token": token, "user": user })))
}

pub async fn me(State(state): State<AppState>, user: AuthUser) -> AppResult<impl IntoResponse> {
    let me: User = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {USER_COLUMNS} FROM users WHERE id = $1"
    )))
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(AppError::Unauthorized)?;
    Ok(ok(me))
}
