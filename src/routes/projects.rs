//! Проекты: CRUD, участники и роли, статистика (с кэшем), журнал активности.

use axum::{extract::State, http::StatusCode, response::IntoResponse};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::{log_activity, ok, project_role, require_role};
use crate::{
    auth::AuthUser,
    error::{AppError, AppResult},
    extract::{Json, Path},
    models::{Activity, Member, Project, ProjectRole, ProjectStats},
    state::AppState,
    validation,
};

const PROJECT_COLUMNS: &str =
    "p.id, p.name, p.description, p.owner_id, p.is_archived, p.created_at, p.updated_at";

#[derive(Deserialize)]
pub struct CreateProject {
    name: String,
    #[serde(default)]
    description: String,
}

#[derive(Deserialize)]
pub struct UpdateProject {
    name: Option<String>,
    description: Option<String>,
    is_archived: Option<bool>,
}

#[derive(Deserialize)]
pub struct AddMember {
    email: String,
    #[serde(default = "default_member_role")]
    role: ProjectRole,
}

fn default_member_role() -> ProjectRole {
    ProjectRole::Member
}

pub async fn list(State(state): State<AppState>, user: AuthUser) -> AppResult<impl IntoResponse> {
    let projects: Vec<Project> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PROJECT_COLUMNS} FROM projects p
         WHERE $2 OR EXISTS (SELECT 1 FROM project_members m WHERE m.project_id = p.id AND m.user_id = $1)
         ORDER BY p.is_archived, p.updated_at DESC"
    )))
    .bind(user.id)
    .bind(user.is_admin)
    .fetch_all(&state.pool)
    .await?;
    Ok(ok(projects))
}

pub async fn create(
    State(state): State<AppState>,
    user: AuthUser,
    Json(req): Json<CreateProject>,
) -> AppResult<impl IntoResponse> {
    let name = validation::text("Название", &req.name, 1, 120)?;
    let description = validation::text("Описание", &req.description, 0, 5000)?;

    // Проект и членство владельца создаются атомарно
    let mut tx = state.pool.begin().await?;
    let project: Project = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO projects AS p (name, description, owner_id) VALUES ($1, $2, $3)
         RETURNING {PROJECT_COLUMNS}"
    )))
    .bind(&name)
    .bind(&description)
    .bind(user.id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO project_members (project_id, user_id, role) VALUES ($1, $2, 'owner')")
        .bind(project.id)
        .bind(user.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    log_activity(
        &state.pool,
        project.id,
        user.id,
        "project.created",
        Some(project.id),
        json!({ "name": name }),
    )
    .await?;
    Ok((StatusCode::CREATED, ok(project)))
}

pub async fn get_one(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> AppResult<impl IntoResponse> {
    let role = project_role(&state.pool, id, &user).await?;
    let project: Project = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PROJECT_COLUMNS} FROM projects p WHERE p.id = $1"
    )))
    .bind(id)
    .fetch_one(&state.pool)
    .await?;
    Ok(ok(json!({ "project": project, "my_role": role })))
}

pub async fn update(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateProject>,
) -> AppResult<impl IntoResponse> {
    require_role(&state.pool, id, &user, ProjectRole::Manager).await?;
    let name = req
        .name
        .as_deref()
        .map(|n| validation::text("Название", n, 1, 120))
        .transpose()?;
    let description = req
        .description
        .as_deref()
        .map(|d| validation::text("Описание", d, 0, 5000))
        .transpose()?;

    let project: Project = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE projects AS p SET
            name = COALESCE($2, p.name),
            description = COALESCE($3, p.description),
            is_archived = COALESCE($4, p.is_archived)
         WHERE p.id = $1 RETURNING {PROJECT_COLUMNS}"
    )))
    .bind(id)
    .bind(name)
    .bind(description)
    .bind(req.is_archived)
    .fetch_one(&state.pool)
    .await?;
    log_activity(&state.pool, id, user.id, "project.updated", Some(id), json!({})).await?;
    Ok(ok(project))
}

pub async fn remove(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> AppResult<impl IntoResponse> {
    require_role(&state.pool, id, &user, ProjectRole::Owner).await?;
    sqlx::query("DELETE FROM projects WHERE id = $1")
        .bind(id)
        .execute(&state.pool)
        .await?;
    state.stats_cache.invalidate(&id);
    tracing::info!(project_id = %id, user_id = %user.id, "project deleted");
    Ok(StatusCode::NO_CONTENT)
}

pub async fn members(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> AppResult<impl IntoResponse> {
    project_role(&state.pool, id, &user).await?;
    let members: Vec<Member> = sqlx::query_as(
        "SELECT u.id AS user_id, u.email, u.full_name, m.role, m.joined_at
         FROM project_members m JOIN users u ON u.id = m.user_id
         WHERE m.project_id = $1 ORDER BY m.role DESC, u.full_name",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;
    Ok(ok(members))
}

pub async fn add_member(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(req): Json<AddMember>,
) -> AppResult<impl IntoResponse> {
    let my_role = require_role(&state.pool, id, &user, ProjectRole::Manager).await?;
    if req.role >= my_role && my_role != ProjectRole::Owner {
        return Err(AppError::Forbidden);
    }
    if req.role == ProjectRole::Owner {
        return Err(AppError::Validation(
            "у проекта может быть только один владелец".into(),
        ));
    }
    let email = validation::email(&req.email)?;
    let target: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE lower(email) = $1")
        .bind(&email)
        .fetch_optional(&state.pool)
        .await?
        .ok_or(AppError::NotFound("пользователь"))?;

    sqlx::query("INSERT INTO project_members (project_id, user_id, role) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(target)
        .bind(req.role)
        .execute(&state.pool)
        .await
        .map_err(|e| match AppError::from(e) {
            AppError::Conflict(_) => AppError::Conflict("пользователь уже участник проекта".into()),
            other => other,
        })?;
    log_activity(
        &state.pool,
        id,
        user.id,
        "member.added",
        Some(target),
        json!({ "email": email }),
    )
    .await?;
    Ok(StatusCode::CREATED)
}

pub async fn remove_member(
    State(state): State<AppState>,
    user: AuthUser,
    Path((id, member_id)): Path<(Uuid, Uuid)>,
) -> AppResult<impl IntoResponse> {
    require_role(&state.pool, id, &user, ProjectRole::Manager).await?;
    let removed =
        sqlx::query("DELETE FROM project_members WHERE project_id = $1 AND user_id = $2 AND role <> 'owner'")
            .bind(id)
            .bind(member_id)
            .execute(&state.pool)
            .await?;
    if removed.rows_affected() == 0 {
        return Err(AppError::NotFound("участник"));
    }
    log_activity(
        &state.pool,
        id,
        user.id,
        "member.removed",
        Some(member_id),
        json!({}),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Статистика берётся из денормализованной таблицы project_stats и кэшируется в памяти.
pub async fn stats(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> AppResult<impl IntoResponse> {
    project_role(&state.pool, id, &user).await?;
    if let Some(cached) = state.stats_cache.get(&id) {
        return Ok(ok(json!({ "stats": cached, "cached": true })));
    }
    let stats: ProjectStats = sqlx::query_as(
        "SELECT COALESCE(s.todo, 0) AS todo, COALESCE(s.in_progress, 0) AS in_progress,
                COALESCE(s.review, 0) AS review, COALESCE(s.done, 0) AS done,
                (SELECT count(*) FROM tasks t
                  WHERE t.project_id = $1 AND t.status <> 'done' AND t.due_date < CURRENT_DATE) AS overdue
         FROM (SELECT $1::uuid AS project_id) p
         LEFT JOIN project_stats s ON s.project_id = p.project_id",
    )
    .bind(id)
    .fetch_one(&state.pool)
    .await?;
    state.stats_cache.insert(id, stats.clone());
    Ok(ok(json!({ "stats": stats, "cached": false })))
}

pub async fn activity(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> AppResult<impl IntoResponse> {
    project_role(&state.pool, id, &user).await?;
    let items: Vec<Activity> = sqlx::query_as(
        "SELECT a.id, u.full_name AS user_name, a.action, a.entity_id, a.payload, a.created_at
         FROM activity_log a LEFT JOIN users u ON u.id = a.user_id
         WHERE a.project_id = $1 ORDER BY a.created_at DESC LIMIT 50",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;
    Ok(ok(items))
}
