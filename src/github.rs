//! Клиент GitHub REST API для импорта issues в TaskFlow.
//!
//! Что учитывает клиент:
//! - таймауты: соединение 3 с, каждый запрос 5 с, весь импорт — бюджет `FETCH_BUDGET`;
//! - повторы только для временных сбоев (сеть, таймаут, 5xx): до 2 повторов
//!   с экспоненциальной задержкой. 4xx не повторяются;
//! - лимиты GitHub (403/429 при `x-ratelimit-remaining: 0`): клиент получает
//!   понятную ошибку с временем сброса лимита, повторы не выполняются;
//! - условные запросы: ETag первой страницы (`If-None-Match`). Ответ 304
//!   не расходует лимит. Сортировка `updated desc` гарантирует, что любое
//!   изменение issue меняет первую страницу, а значит и её ETag;
//! - постраничная загрузка (по 100 записей) с верхней границей `MAX_ISSUES`.

use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use reqwest::{StatusCode, header};
use serde::Deserialize;

use crate::{metrics::Metrics, models::TaskPriority};

pub const MAX_ISSUES: usize = 300;
const PER_PAGE: usize = 100;
const MAX_RETRIES: u32 = 2;
const FETCH_BUDGET: Duration = Duration::from_secs(7);

#[derive(Debug, Clone, Deserialize)]
pub struct Label {
    pub name: String,
    #[serde(default)]
    pub color: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Issue {
    pub number: i64,
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
    pub state: String,
    pub html_url: String,
    #[serde(default)]
    pub labels: Vec<Label>,
    pub updated_at: DateTime<Utc>,
    /// Есть только у pull request — их импорт пропускает.
    #[serde(default)]
    pub pull_request: Option<serde_json::Value>,
}

#[derive(Debug)]
pub enum Fetched {
    /// Репозиторий не изменился с прошлого импорта (HTTP 304).
    NotModified,
    Issues {
        items: Vec<Issue>,
        etag: Option<String>,
        truncated: bool,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum GitHubError {
    #[error("репозиторий не найден или недоступен без токена")]
    NotFound,
    #[error("GitHub отклонил токен доступа")]
    Unauthorized,
    #[error("исчерпан лимит запросов к GitHub API")]
    RateLimited { reset_at: Option<DateTime<Utc>> },
    #[error("GitHub не ответил за отведённое время")]
    Timeout,
    #[error("ошибка GitHub API: {0}")]
    Upstream(String),
}

pub struct GitHubClient {
    http: reqwest::Client,
    base_url: String,
    token: Option<String>,
}

impl GitHubClient {
    pub fn new(base_url: &str, token: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(concat!("TaskFlow/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(5))
            .pool_idle_timeout(Duration::from_secs(30))
            .build()
            .expect("HTTP-клиент с корректной конфигурацией");
        Self {
            http,
            base_url: base_url.trim_end_matches('/').to_owned(),
            token,
        }
    }

    /// Загружает issues репозитория `owner/name` (уже проверенного `validate_repo`).
    pub async fn fetch_issues(
        &self,
        repo: &str,
        state: &str,
        etag: Option<&str>,
        metrics: &Metrics,
    ) -> Result<Fetched, GitHubError> {
        let deadline = Instant::now() + FETCH_BUDGET;
        let mut items = Vec::new();
        let mut first_etag = None;
        for page in 1.. {
            let url = format!(
                "{}/repos/{repo}/issues?state={state}&sort=updated&direction=desc&per_page={PER_PAGE}&page={page}",
                self.base_url
            );
            let conditional = if page == 1 { etag } else { None };
            let res = self.get_with_retry(&url, conditional, deadline, metrics).await?;
            if res.status() == StatusCode::NOT_MODIFIED {
                metrics.github_request("not_modified");
                return Ok(Fetched::NotModified);
            }
            if page == 1 {
                first_etag = res
                    .headers()
                    .get(header::ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
            }
            let batch: Vec<Issue> = res
                .json()
                .await
                .map_err(|e| GitHubError::Upstream(format!("неожиданный формат ответа: {e}")))?;
            metrics.github_request("ok");
            let last_page = batch.len() < PER_PAGE;
            items.extend(batch);
            if items.len() >= MAX_ISSUES {
                items.truncate(MAX_ISSUES);
                return Ok(Fetched::Issues {
                    items,
                    etag: first_etag,
                    truncated: !last_page,
                });
            }
            if last_page {
                break;
            }
        }
        Ok(Fetched::Issues {
            items,
            etag: first_etag,
            truncated: false,
        })
    }

    async fn get_with_retry(
        &self,
        url: &str,
        etag: Option<&str>,
        deadline: Instant,
        metrics: &Metrics,
    ) -> Result<reqwest::Response, GitHubError> {
        let mut attempt = 0;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                metrics.github_request("error");
                return Err(GitHubError::Timeout);
            }
            let mut req = self
                .http
                .get(url)
                .timeout(remaining.min(Duration::from_secs(5)))
                .header(header::ACCEPT, "application/vnd.github+json")
                .header("X-GitHub-Api-Version", "2022-11-28");
            if let Some(token) = &self.token {
                req = req.bearer_auth(token);
            }
            if let Some(etag) = etag {
                req = req.header(header::IF_NONE_MATCH, etag);
            }

            let outcome = match req.send().await {
                Ok(res) => classify(res, metrics),
                Err(e) if e.is_timeout() => Err(Retry::Yes(GitHubError::Timeout)),
                Err(e) => Err(Retry::Yes(GitHubError::Upstream(format!(
                    "сетевая ошибка: {}",
                    e.without_url()
                )))),
            };
            match outcome {
                Ok(res) => return Ok(res),
                Err(Retry::No(err)) => {
                    metrics.github_request(if matches!(err, GitHubError::RateLimited { .. }) {
                        "rate_limited"
                    } else {
                        "error"
                    });
                    return Err(err);
                }
                Err(Retry::Yes(err)) if attempt >= MAX_RETRIES => {
                    metrics.github_request("error");
                    return Err(err);
                }
                Err(Retry::Yes(err)) => {
                    attempt += 1;
                    let backoff = Duration::from_millis(200 * 2u64.pow(attempt - 1));
                    tracing::warn!(attempt, error = %err, ?backoff, "повтор запроса к GitHub");
                    metrics.github_request("retry");
                    tokio::time::sleep(backoff).await;
                }
            }
        }
    }
}

enum Retry {
    Yes(GitHubError),
    No(GitHubError),
}

fn header_i64(res: &reqwest::Response, name: &str) -> Option<i64> {
    res.headers().get(name)?.to_str().ok()?.parse().ok()
}

fn classify(res: reqwest::Response, metrics: &Metrics) -> Result<reqwest::Response, Retry> {
    if let Some(left) = header_i64(&res, "x-ratelimit-remaining") {
        metrics.set_github_rate_remaining(left);
    }
    let status = res.status();
    match status {
        s if s.is_success() || s == StatusCode::NOT_MODIFIED => Ok(res),
        StatusCode::NOT_FOUND => Err(Retry::No(GitHubError::NotFound)),
        StatusCode::UNAUTHORIZED => Err(Retry::No(GitHubError::Unauthorized)),
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
            if status == StatusCode::TOO_MANY_REQUESTS
                || header_i64(&res, "x-ratelimit-remaining") == Some(0) =>
        {
            let reset_at =
                header_i64(&res, "x-ratelimit-reset").and_then(|ts| DateTime::from_timestamp(ts, 0));
            Err(Retry::No(GitHubError::RateLimited { reset_at }))
        }
        StatusCode::FORBIDDEN => Err(Retry::No(GitHubError::NotFound)),
        s if s.is_server_error() => Err(Retry::Yes(GitHubError::Upstream(format!("HTTP {s}")))),
        s => Err(Retry::No(GitHubError::Upstream(format!("HTTP {s}")))),
    }
}

/// Проверяет формат `owner/name` по правилам имён GitHub. Строка подставляется
/// в путь URL, поэтому строгая проверка исключает `..`, `?`, `#`, `/`
/// и подмену хоста (SSRF).
pub fn validate_repo(input: &str) -> Option<String> {
    let trimmed = input.trim().trim_start_matches("https://github.com/");
    let trimmed = trimmed.trim_end_matches('/').trim_end_matches(".git");
    let (owner, name) = trimmed.split_once('/')?;
    let owner_ok = (1..=39).contains(&owner.len())
        && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !owner.starts_with('-');
    let name_ok = (1..=100).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && name != "."
        && name != "..";
    (owner_ok && name_ok).then(|| format!("{owner}/{name}"))
}

/// Приоритет задачи по меткам issue (используется только при создании задачи).
pub fn priority_from_labels(labels: &[Label]) -> TaskPriority {
    let names: Vec<String> = labels.iter().map(|l| l.name.to_lowercase()).collect();
    let has = |keys: &[&str]| names.iter().any(|n| keys.iter().any(|k| n.contains(k)));
    if has(&["critical", "blocker", "p0", "security"]) {
        TaskPriority::Critical
    } else if has(&["bug", "high", "p1", "regression"]) {
        TaskPriority::High
    } else if has(&["low", "p3", "documentation", "good first issue", "question"]) {
        TaskPriority::Low
    } else {
        TaskPriority::Medium
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_validation_accepts_names_and_urls() {
        assert_eq!(validate_repo("rust-lang/rust").as_deref(), Some("rust-lang/rust"));
        assert_eq!(
            validate_repo(" https://github.com/tokio-rs/axum.git ").as_deref(),
            Some("tokio-rs/axum")
        );
        assert_eq!(validate_repo("a/b.c_d-e").as_deref(), Some("a/b.c_d-e"));
    }

    #[test]
    fn repo_validation_rejects_injection() {
        for bad in [
            "",
            "rust",
            "/x",
            "x/",
            "a/../b",
            "a/..",
            "a b/c",
            "a/b?state=all",
            "a/b#1",
            "evil.com/x",
            "-a/b",
            "https://evil.com/a/b",
            "a/b/c",
        ] {
            assert!(validate_repo(bad).is_none(), "{bad} должен быть отклонён");
        }
    }

    #[test]
    fn labels_map_to_priority() {
        let l = |n: &str| Label {
            name: n.into(),
            color: String::new(),
        };
        assert_eq!(priority_from_labels(&[l("Bug")]), TaskPriority::High);
        assert_eq!(
            priority_from_labels(&[l("bug"), l("P0-blocker")]),
            TaskPriority::Critical
        );
        assert_eq!(priority_from_labels(&[l("documentation")]), TaskPriority::Low);
        assert_eq!(priority_from_labels(&[l("enhancement")]), TaskPriority::Medium);
        assert_eq!(priority_from_labels(&[]), TaskPriority::Medium);
    }
}
