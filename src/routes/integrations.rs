//! Интеграция с GitHub: импорт и повторная синхронизация issues репозитория в задачи проекта.

use std::collections::{HashMap, HashSet};

use axum::{extract::State, response::IntoResponse};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{log_activity, ok, project_role, require_role};
use crate::{
    auth::AuthUser,
    error::{AppError, AppResult},
    extract::{Json, Path},
    github::{self, Fetched, GitHubError, Issue},
    models::{ProjectRole, TaskStatus},
    state::AppState,
};

const DEFAULT_LABEL_COLOR: &str = "#6b7280";

#[derive(Deserialize)]
pub struct ImportRequest {
    repo: String,
    #[serde(default = "default_state")]
    state: String,
    /// Игнорировать сохранённый ETag и перечитать репозиторий полностью.
    #[serde(default)]
    force: bool,
}

fn default_state() -> String {
    "open".into()
}

#[derive(Debug, Default, Serialize)]
pub struct ImportSummary {
    repo: String,
    not_modified: bool,
    fetched: usize,
    created: usize,
    updated: usize,
    unchanged: usize,
    skipped_pull_requests: usize,
    truncated: bool,
    duration_ms: u128,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct SyncState {
    repo: String,
    state_filter: String,
    last_synced_at: DateTime<Utc>,
    last_result: serde_json::Value,
}

impl From<GitHubError> for AppError {
    fn from(err: GitHubError) -> Self {
        match err {
            GitHubError::NotFound => Self::NotFound("репозиторий GitHub"),
            GitHubError::RateLimited { reset_at } => Self::RateLimited(match reset_at {
                Some(t) => format!(
                    "исчерпан лимит GitHub API, повторите после {} UTC",
                    t.format("%H:%M")
                ),
                None => "исчерпан лимит GitHub API, повторите позже".into(),
            }),
            GitHubError::Unauthorized => {
                Self::BadGateway("GitHub отклонил токен доступа сервера (GITHUB_TOKEN)".into())
            }
            GitHubError::Timeout => Self::GatewayTimeout(err.to_string()),
            GitHubError::Upstream(_) => Self::BadGateway(err.to_string()),
        }
    }
}

/// POST /projects/{id}/integrations/github/import
pub async fn github_import(
    State(state): State<AppState>,
    user: AuthUser,
    Path(project_id): Path<Uuid>,
    Json(req): Json<ImportRequest>,
) -> AppResult<impl IntoResponse> {
    require_role(&state.pool, project_id, &user, ProjectRole::Manager).await?;
    let repo = github::validate_repo(&req.repo)
        .ok_or_else(|| AppError::Validation("укажите репозиторий в формате owner/name".into()))?;
    if !matches!(req.state.as_str(), "open" | "closed" | "all") {
        return Err(AppError::Validation(
            "state: допустимо open, closed или all".into(),
        ));
    }
    let started = std::time::Instant::now();

    let etag: Option<String> = if req.force {
        None
    } else {
        sqlx::query_scalar(
            "SELECT etag FROM github_sync_state WHERE project_id = $1 AND repo = $2 AND state_filter = $3",
        )
        .bind(project_id)
        .bind(&repo)
        .bind(&req.state)
        .fetch_optional(&state.pool)
        .await?
        .flatten()
    };

    // Сетевой запрос выполняется вне транзакции: соединение с БД не удерживается,
    // пока ждём GitHub
    let fetched = state
        .github
        .fetch_issues(&repo, &req.state, etag.as_deref(), &state.metrics)
        .await?;

    let mut summary = ImportSummary {
        repo: repo.clone(),
        ..Default::default()
    };
    let mut tx = state.pool.begin().await?;
    // Параллельные импорты одного репозитория в один проект выполняются по очереди
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("github-import:{project_id}:{repo}"))
        .execute(&mut *tx)
        .await?;
    let new_etag = match fetched {
        Fetched::NotModified => {
            summary.not_modified = true;
            etag
        }
        Fetched::Issues {
            items,
            etag,
            truncated,
        } => {
            summary.fetched = items.len();
            summary.truncated = truncated;
            apply_issues(&mut tx, project_id, user.id, &repo, items, &mut summary).await?;
            etag
        }
    };
    summary.duration_ms = started.elapsed().as_millis();
    sqlx::query(
        "INSERT INTO github_sync_state (project_id, repo, state_filter, etag, last_synced_at, last_result)
         VALUES ($1, $2, $3, $4, now(), $5)
         ON CONFLICT (project_id, repo, state_filter)
         DO UPDATE SET etag = EXCLUDED.etag, last_synced_at = now(), last_result = EXCLUDED.last_result",
    )
    .bind(project_id)
    .bind(&repo)
    .bind(&req.state)
    .bind(new_etag)
    .bind(json!(summary))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    if summary.created + summary.updated > 0 {
        state.stats_cache.invalidate(&project_id);
    }
    log_activity(
        &state.pool,
        project_id,
        user.id,
        "github.imported",
        None,
        json!({ "repo": repo, "created": summary.created, "updated": summary.updated }),
    )
    .await?;
    tracing::info!(%project_id, repo = %summary.repo, created = summary.created,
        updated = summary.updated, not_modified = summary.not_modified, "импорт из GitHub");
    Ok(ok(summary))
}

/// GET /projects/{id}/integrations/github — подключённые репозитории и итоги синхронизаций.
pub async fn github_state(
    State(state): State<AppState>,
    user: AuthUser,
    Path(project_id): Path<Uuid>,
) -> AppResult<impl IntoResponse> {
    project_role(&state.pool, project_id, &user).await?;
    let items: Vec<SyncState> = sqlx::query_as(
        "SELECT repo, state_filter, last_synced_at, last_result FROM github_sync_state
         WHERE project_id = $1 ORDER BY last_synced_at DESC",
    )
    .bind(project_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(ok(items))
}

fn truncate(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn task_title(issue: &Issue) -> String {
    let title = truncate(issue.title.trim(), 200);
    if title.is_empty() {
        format!("Issue #{}", issue.number)
    } else {
        title
    }
}

/// Удаляет HTML-комментарии `<!-- … -->`: в них шаблоны issue на GitHub хранят
/// подсказки автору, которые на странице issue не отображаются.
fn strip_html_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start..].find("-->") {
            Some(end) => rest = &rest[start + end + 3..],
            None => return out, // незакрытый комментарий — до конца текста
        }
    }
    out.push_str(rest);
    out
}

fn task_description(issue: &Issue) -> String {
    let cleaned = strip_html_comments(issue.body.as_deref().unwrap_or(""));
    let body = truncate(cleaned.trim(), 9_000);
    let source = format!("Импортировано из GitHub: {}", issue.html_url);
    if body.is_empty() {
        source
    } else {
        format!("{body}\n\n{source}")
    }
}

/// Статус задачи после синхронизации: закрытая issue → «Готово»; переоткрытая issue
/// возвращает задачу из «Готово» в «К выполнению». Статусы в работе/на проверке,
/// выставленные в TaskFlow, импорт не трогает.
fn synced_status(issue: &Issue, current: Option<TaskStatus>) -> TaskStatus {
    match (issue.state.as_str(), current) {
        ("closed", _) => TaskStatus::Done,
        (_, Some(TaskStatus::Done)) | (_, None) => TaskStatus::Todo,
        (_, Some(other)) => other,
    }
}

fn label_color(raw: &str) -> String {
    if raw.len() == 6 && raw.chars().all(|c| c.is_ascii_hexdigit()) {
        format!("#{}", raw.to_lowercase())
    } else {
        DEFAULT_LABEL_COLOR.into()
    }
}

async fn apply_issues(
    tx: &mut Transaction<'_, Postgres>,
    project_id: Uuid,
    user_id: Uuid,
    repo: &str,
    issues: Vec<Issue>,
    summary: &mut ImportSummary,
) -> AppResult<()> {
    let (issues, prs): (Vec<Issue>, Vec<Issue>) = issues.into_iter().partition(|i| i.pull_request.is_none());
    summary.skipped_pull_requests = prs.len();

    // Метки: одна вставка на все уникальные имена (UNNEST), а не запрос на каждую
    let mut seen = HashSet::new();
    let (names, colors): (Vec<String>, Vec<String>) = issues
        .iter()
        .flat_map(|i| &i.labels)
        .map(|l| (truncate(l.name.trim(), 40), label_color(&l.color)))
        .filter(|(n, _)| !n.is_empty() && seen.insert(n.to_lowercase()))
        .unzip();
    let label_ids: HashMap<String, Uuid> = sqlx::query_as::<_, (Uuid, String)>(
        "INSERT INTO labels (project_id, name, color)
         SELECT $1, n, c FROM UNNEST($2::text[], $3::text[]) AS t(n, c)
         ON CONFLICT (project_id, name) DO UPDATE SET color = EXCLUDED.color
         RETURNING id, name",
    )
    .bind(project_id)
    .bind(&names)
    .bind(&colors)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|(id, name)| (name.to_lowercase(), id))
    .collect();

    // Уже импортированные issues этого репозитория: одна выборка вместо запроса на каждую
    let existing: HashMap<String, (Uuid, DateTime<Utc>, TaskStatus)> =
        sqlx::query_as::<_, (String, Uuid, DateTime<Utc>, TaskStatus)>(
            "SELECT x.external_id, x.task_id, x.remote_updated_at, t.status
             FROM task_external_refs x JOIN tasks t ON t.id = x.task_id
             WHERE x.project_id = $1 AND x.source = 'github' AND split_part(x.external_id, '#', 1) = $2",
        )
        .bind(project_id)
        .bind(repo)
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(|(ext, task, updated, status)| (ext, (task, updated, status)))
        .collect();

    for issue in &issues {
        let external_id = format!("{repo}#{}", issue.number);
        let task_id = match existing.get(&external_id) {
            Some((_, remote_updated, _)) if *remote_updated >= issue.updated_at => {
                summary.unchanged += 1;
                continue;
            }
            Some((task_id, _, status)) => {
                sqlx::query("UPDATE tasks SET title = $2, description = $3, status = $4 WHERE id = $1")
                    .bind(task_id)
                    .bind(task_title(issue))
                    .bind(task_description(issue))
                    .bind(synced_status(issue, Some(*status)))
                    .execute(&mut **tx)
                    .await?;
                sqlx::query(
                    "UPDATE task_external_refs SET url = $2, remote_updated_at = $3, synced_at = now()
                     WHERE task_id = $1",
                )
                .bind(task_id)
                .bind(&issue.html_url)
                .bind(issue.updated_at)
                .execute(&mut **tx)
                .await?;
                sqlx::query("DELETE FROM task_labels WHERE task_id = $1")
                    .bind(task_id)
                    .execute(&mut **tx)
                    .await?;
                summary.updated += 1;
                *task_id
            }
            None => {
                let task_id: Uuid = sqlx::query_scalar(
                    "INSERT INTO tasks (project_id, title, description, status, priority, created_by)
                     VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
                )
                .bind(project_id)
                .bind(task_title(issue))
                .bind(task_description(issue))
                .bind(synced_status(issue, None))
                .bind(github::priority_from_labels(&issue.labels))
                .bind(user_id)
                .fetch_one(&mut **tx)
                .await?;
                sqlx::query(
                    "INSERT INTO task_external_refs (task_id, project_id, source, external_id, url, remote_updated_at)
                     VALUES ($1, $2, 'github', $3, $4, $5)",
                )
                .bind(task_id)
                .bind(project_id)
                .bind(&external_id)
                .bind(&issue.html_url)
                .bind(issue.updated_at)
                .execute(&mut **tx)
                .await?;
                summary.created += 1;
                task_id
            }
        };
        let ids: Vec<Uuid> = issue
            .labels
            .iter()
            .filter_map(|l| label_ids.get(&truncate(l.name.trim(), 40).to_lowercase()))
            .copied()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if !ids.is_empty() {
            sqlx::query(
                "INSERT INTO task_labels (task_id, label_id) SELECT $1, UNNEST($2::uuid[]) ON CONFLICT DO NOTHING",
            )
            .bind(task_id)
            .bind(&ids)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(state: &str) -> Issue {
        Issue {
            number: 7,
            title: "  ".into(),
            body: None,
            state: state.into(),
            html_url: "https://github.com/a/b/issues/7".into(),
            labels: vec![],
            updated_at: Utc::now(),
            pull_request: None,
        }
    }

    #[test]
    fn status_sync_rules() {
        assert_eq!(
            synced_status(&issue("closed"), Some(TaskStatus::InProgress)),
            TaskStatus::Done
        );
        assert_eq!(
            synced_status(&issue("open"), Some(TaskStatus::Done)),
            TaskStatus::Todo
        );
        assert_eq!(
            synced_status(&issue("open"), Some(TaskStatus::Review)),
            TaskStatus::Review
        );
        assert_eq!(synced_status(&issue("open"), None), TaskStatus::Todo);
    }

    #[test]
    fn empty_title_and_body_get_fallbacks() {
        let i = issue("open");
        assert_eq!(task_title(&i), "Issue #7");
        assert_eq!(
            task_description(&i),
            "Импортировано из GitHub: https://github.com/a/b/issues/7"
        );
    }

    #[test]
    fn issue_template_comments_are_removed() {
        assert_eq!(
            strip_html_comments("<!--\nПодсказка\n-->Шаги: 1<!-- x --> 2"),
            "Шаги: 1 2"
        );
        assert_eq!(strip_html_comments("текст <!-- без конца"), "текст ");
        assert_eq!(strip_html_comments("без комментариев"), "без комментариев");
    }

    #[test]
    fn label_colors_are_validated() {
        assert_eq!(label_color("D73A4A"), "#d73a4a");
        assert_eq!(label_color("zzz"), DEFAULT_LABEL_COLOR);
    }
}
