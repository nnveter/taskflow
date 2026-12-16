//! HTTP-маршруты API `/api/v1`, общий конверт ответа и проверка ролей в проекте.

mod auth;
mod health;
mod integrations;
mod projects;
mod tasks;

use axum::{
    Json, Router,
    routing::{delete, get, post},
};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    auth::AuthUser,
    error::{AppError, AppResult},
    models::{PageMeta, ProjectRole},
    state::AppState,
};

/// Единый конверт ответа: `{ success, data, error, meta? }`.
pub fn ok<T: Serialize>(data: T) -> Json<Value> {
    Json(json!({ "success": true, "data": data, "error": null }))
}

pub fn ok_page<T: Serialize>(data: T, meta: PageMeta) -> Json<Value> {
    Json(json!({ "success": true, "data": data, "error": null, "meta": meta }))
}

/// Роль пользователя в проекте. Если пользователь не участник — 404, чтобы не раскрывать
/// существование чужих проектов. Администратор системы имеет права владельца.
pub async fn project_role(pool: &PgPool, project_id: Uuid, user: &AuthUser) -> AppResult<ProjectRole> {
    let exists: Option<bool> = sqlx::query_scalar("SELECT true FROM projects WHERE id = $1")
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
    if exists.is_none() {
        return Err(AppError::NotFound("проект"));
    }
    if user.is_admin {
        return Ok(ProjectRole::Owner);
    }
    sqlx::query_scalar("SELECT role FROM project_members WHERE project_id = $1 AND user_id = $2")
        .bind(project_id)
        .bind(user.id)
        .fetch_optional(pool)
        .await?
        .ok_or(AppError::NotFound("проект"))
}

pub async fn require_role(
    pool: &PgPool,
    project_id: Uuid,
    user: &AuthUser,
    min: ProjectRole,
) -> AppResult<ProjectRole> {
    let role = project_role(pool, project_id, user).await?;
    if role >= min {
        Ok(role)
    } else {
        Err(AppError::Forbidden)
    }
}

pub async fn log_activity(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    action: &str,
    entity_id: Option<Uuid>,
    payload: Value,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO activity_log (project_id, user_id, action, entity_id, payload)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(project_id)
    .bind(user_id)
    .bind(action)
    .bind(entity_id)
    .bind(payload)
    .execute(pool)
    .await?;
    Ok(())
}

pub fn router() -> Router<AppState> {
    let api = Router::new()
        .route("/auth/register", post(auth::register))
        .route("/auth/login", post(auth::login))
        .route("/auth/me", get(auth::me))
        .route("/projects", get(projects::list).post(projects::create))
        .route(
            "/projects/{id}",
            get(projects::get_one)
                .patch(projects::update)
                .delete(projects::remove),
        )
        .route(
            "/projects/{id}/members",
            get(projects::members).post(projects::add_member),
        )
        .route(
            "/projects/{id}/members/{user_id}",
            delete(projects::remove_member),
        )
        .route("/projects/{id}/stats", get(projects::stats))
        .route("/projects/{id}/activity", get(projects::activity))
        .route("/projects/{id}/tasks", get(tasks::list).post(tasks::create))
        .route(
            "/projects/{id}/integrations/github",
            get(integrations::github_state),
        )
        .route(
            "/projects/{id}/integrations/github/import",
            post(integrations::github_import),
        )
        .route(
            "/tasks/{id}",
            get(tasks::get_one).patch(tasks::update).delete(tasks::remove),
        )
        .route(
            "/tasks/{id}/comments",
            get(tasks::comments).post(tasks::add_comment),
        );

    Router::new()
        .nest("/api/v1", api)
        .route("/health", get(health::health))
        .route("/metrics", get(health::metrics))
        .fallback(|| async { AppError::NotFound("маршрут") })
}
