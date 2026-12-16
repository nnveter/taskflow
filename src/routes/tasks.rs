//! Задачи: список с фильтрами, полнотекстовым поиском и пагинацией, CRUD, комментарии.

use axum::{extract::State, http::StatusCode, response::IntoResponse};
use chrono::NaiveDate;
use serde::{Deserialize, Deserializer};
use serde_json::json;
use sqlx::{PgPool, Postgres, QueryBuilder};
use uuid::Uuid;

use super::{log_activity, ok, ok_page, project_role, require_role};
use crate::{
    auth::AuthUser,
    error::{AppError, AppResult},
    extract::{Json, Path, Query},
    models::{Comment, PageMeta, ProjectRole, Task, TaskPriority, TaskStatus},
    state::AppState,
    validation,
};

const TASK_SELECT: &str = "SELECT t.id, t.project_id, t.title, t.description, t.status, t.priority,
        t.assignee_id, u.full_name AS assignee_name, t.created_by, t.due_date, x.url AS external_url,
        t.created_at, t.updated_at
    FROM tasks t LEFT JOIN users u ON u.id = t.assignee_id
    LEFT JOIN task_external_refs x ON x.task_id = t.id";

const MAX_PER_PAGE: i64 = 100;

/// Отличает «поле не передано» (None) от «передан null» (Some(None)) в PATCH-запросах.
fn double_option<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Deserialize)]
pub struct ListQuery {
    status: Option<TaskStatus>,
    priority: Option<TaskPriority>,
    assignee_id: Option<Uuid>,
    q: Option<String>,
    #[serde(default = "default_page")]
    page: i64,
    #[serde(default = "default_per_page")]
    per_page: i64,
}

fn default_page() -> i64 {
    1
}
fn default_per_page() -> i64 {
    50
}

#[derive(Deserialize)]
pub struct CreateTask {
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default = "default_priority")]
    priority: TaskPriority,
    assignee_id: Option<Uuid>,
    due_date: Option<NaiveDate>,
}

fn default_priority() -> TaskPriority {
    TaskPriority::Medium
}

#[derive(Deserialize)]
pub struct UpdateTask {
    title: Option<String>,
    description: Option<String>,
    status: Option<TaskStatus>,
    priority: Option<TaskPriority>,
    #[serde(default, deserialize_with = "double_option")]
    assignee_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "double_option")]
    due_date: Option<Option<NaiveDate>>,
}

#[derive(Deserialize)]
pub struct CreateComment {
    body: String,
}

fn push_filters(qb: &mut QueryBuilder<Postgres>, project_id: Uuid, q: &ListQuery) {
    qb.push(" WHERE t.project_id = ").push_bind(project_id);
    if let Some(status) = q.status {
        qb.push(" AND t.status = ").push_bind(status);
    }
    if let Some(priority) = q.priority {
        qb.push(" AND t.priority = ").push_bind(priority);
    }
    if let Some(assignee) = q.assignee_id {
        qb.push(" AND t.assignee_id = ").push_bind(assignee);
    }
    if let Some(text) = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        qb.push(" AND t.search_tsv @@ websearch_to_tsquery('russian', ")
            .push_bind(text.to_owned())
            .push(")");
    }
}

async fn ensure_assignee_is_member(pool: &PgPool, project_id: Uuid, assignee: Option<Uuid>) -> AppResult<()> {
    let Some(assignee) = assignee else { return Ok(()) };
    let is_member: Option<bool> =
        sqlx::query_scalar("SELECT true FROM project_members WHERE project_id = $1 AND user_id = $2")
            .bind(project_id)
            .bind(assignee)
            .fetch_optional(pool)
            .await?;
    is_member
        .map(|_| ())
        .ok_or_else(|| AppError::Validation("исполнитель должен быть участником проекта".into()))
}

async fn load_task(pool: &PgPool, id: Uuid) -> AppResult<Task> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("{TASK_SELECT} WHERE t.id = $1")))
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or(AppError::NotFound("задача"))
}

/// Загружает задачу и проверяет, что пользователь имеет к ней доступ с ролью не ниже `min`.
async fn task_with_role(
    pool: &PgPool,
    id: Uuid,
    user: &AuthUser,
    min: ProjectRole,
) -> AppResult<(Task, ProjectRole)> {
    let task = load_task(pool, id).await?;
    let role = project_role(pool, task.project_id, user)
        .await
        .map_err(|_| AppError::NotFound("задача"))?;
    if role < min {
        return Err(AppError::Forbidden);
    }
    Ok((task, role))
}

pub async fn list(
    State(state): State<AppState>,
    user: AuthUser,
    Path(project_id): Path<Uuid>,
    Query(q): Query<ListQuery>,
) -> AppResult<impl IntoResponse> {
    project_role(&state.pool, project_id, &user).await?;
    let per_page = q.per_page.clamp(1, MAX_PER_PAGE);
    let page = q.page.max(1);

    let mut count_qb = QueryBuilder::new("SELECT count(*) FROM tasks t");
    push_filters(&mut count_qb, project_id, &q);
    let total: i64 = count_qb.build_query_scalar().fetch_one(&state.pool).await?;

    let mut qb = QueryBuilder::new(TASK_SELECT);
    push_filters(&mut qb, project_id, &q);
    qb.push(
        " ORDER BY CASE t.priority WHEN 'critical' THEN 0 WHEN 'high' THEN 1 WHEN 'medium' THEN 2 ELSE 3 END,
          t.due_date NULLS LAST, t.created_at DESC LIMIT ",
    )
    .push_bind(per_page)
    .push(" OFFSET ")
    .push_bind((page - 1) * per_page);
    let tasks: Vec<Task> = qb.build_query_as().fetch_all(&state.pool).await?;

    Ok(ok_page(
        tasks,
        PageMeta {
            total,
            page,
            per_page,
        },
    ))
}

pub async fn create(
    State(state): State<AppState>,
    user: AuthUser,
    Path(project_id): Path<Uuid>,
    Json(req): Json<CreateTask>,
) -> AppResult<impl IntoResponse> {
    require_role(&state.pool, project_id, &user, ProjectRole::Member).await?;
    let title = validation::text("Заголовок", &req.title, 1, 200)?;
    let description = validation::text("Описание", &req.description, 0, 10_000)?;
    ensure_assignee_is_member(&state.pool, project_id, req.assignee_id).await?;

    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO tasks (project_id, title, description, priority, assignee_id, due_date, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    )
    .bind(project_id)
    .bind(&title)
    .bind(&description)
    .bind(req.priority)
    .bind(req.assignee_id)
    .bind(req.due_date)
    .bind(user.id)
    .fetch_one(&state.pool)
    .await?;

    state.stats_cache.invalidate(&project_id);
    log_activity(
        &state.pool,
        project_id,
        user.id,
        "task.created",
        Some(id),
        json!({ "title": title }),
    )
    .await?;
    Ok((StatusCode::CREATED, ok(load_task(&state.pool, id).await?)))
}

pub async fn get_one(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> AppResult<impl IntoResponse> {
    let (task, _) = task_with_role(&state.pool, id, &user, ProjectRole::Viewer).await?;
    Ok(ok(task))
}

pub async fn update(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateTask>,
) -> AppResult<impl IntoResponse> {
    let (task, _) = task_with_role(&state.pool, id, &user, ProjectRole::Member).await?;
    let title = req
        .title
        .as_deref()
        .map(|t| validation::text("Заголовок", t, 1, 200))
        .transpose()?;
    let description = req
        .description
        .as_deref()
        .map(|d| validation::text("Описание", d, 0, 10_000))
        .transpose()?;
    if let Some(assignee) = req.assignee_id {
        ensure_assignee_is_member(&state.pool, task.project_id, assignee).await?;
    }

    sqlx::query(
        "UPDATE tasks SET
            title = COALESCE($2, title),
            description = COALESCE($3, description),
            status = COALESCE($4, status),
            priority = COALESCE($5, priority),
            assignee_id = CASE WHEN $6 THEN $7 ELSE assignee_id END,
            due_date = CASE WHEN $8 THEN $9 ELSE due_date END
         WHERE id = $1",
    )
    .bind(id)
    .bind(title)
    .bind(description)
    .bind(req.status)
    .bind(req.priority)
    .bind(req.assignee_id.is_some())
    .bind(req.assignee_id.flatten())
    .bind(req.due_date.is_some())
    .bind(req.due_date.flatten())
    .execute(&state.pool)
    .await?;

    let updated = load_task(&state.pool, id).await?;
    if updated.status != task.status {
        state.stats_cache.invalidate(&task.project_id);
        let payload = json!({ "from": task.status, "to": updated.status, "title": updated.title });
        log_activity(
            &state.pool,
            task.project_id,
            user.id,
            "task.status_changed",
            Some(id),
            payload,
        )
        .await?;
    } else {
        log_activity(
            &state.pool,
            task.project_id,
            user.id,
            "task.updated",
            Some(id),
            json!({ "title": updated.title }),
        )
        .await?;
    }
    Ok(ok(updated))
}

pub async fn remove(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> AppResult<impl IntoResponse> {
    let (task, role) = task_with_role(&state.pool, id, &user, ProjectRole::Member).await?;
    // Удалить задачу может её автор или менеджер проекта
    if role < ProjectRole::Manager && task.created_by != user.id {
        return Err(AppError::Forbidden);
    }
    sqlx::query("DELETE FROM tasks WHERE id = $1")
        .bind(id)
        .execute(&state.pool)
        .await?;
    state.stats_cache.invalidate(&task.project_id);
    log_activity(
        &state.pool,
        task.project_id,
        user.id,
        "task.deleted",
        Some(id),
        json!({ "title": task.title }),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn comments(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> AppResult<impl IntoResponse> {
    task_with_role(&state.pool, id, &user, ProjectRole::Viewer).await?;
    let items: Vec<Comment> = sqlx::query_as(
        "SELECT c.id, c.task_id, c.author_id, u.full_name AS author_name, c.body, c.created_at
         FROM comments c JOIN users u ON u.id = c.author_id
         WHERE c.task_id = $1 ORDER BY c.created_at",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;
    Ok(ok(items))
}

pub async fn add_comment(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<Uuid>,
    Json(req): Json<CreateComment>,
) -> AppResult<impl IntoResponse> {
    let (task, _) = task_with_role(&state.pool, id, &user, ProjectRole::Member).await?;
    let body = validation::text("Комментарий", &req.body, 1, 5000)?;
    let comment: Comment = sqlx::query_as(
        "WITH c AS (INSERT INTO comments (task_id, author_id, body) VALUES ($1, $2, $3) RETURNING *)
         SELECT c.id, c.task_id, c.author_id, u.full_name AS author_name, c.body, c.created_at
         FROM c JOIN users u ON u.id = c.author_id",
    )
    .bind(id)
    .bind(user.id)
    .bind(&body)
    .fetch_one(&state.pool)
    .await?;
    log_activity(
        &state.pool,
        task.project_id,
        user.id,
        "comment.added",
        Some(id),
        json!({ "title": task.title }),
    )
    .await?;
    Ok((StatusCode::CREATED, ok(comment)))
}
