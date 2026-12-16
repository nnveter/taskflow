//! Интеграционные тесты импорта из GitHub (КР4). Используются реальная PostgreSQL
//! (TEST_DATABASE_URL) и локальный мок-сервер GitHub REST API. Мок имитирует
//! пагинацию, ETag/304, лимит запросов, временный сбой 502 и pull request в выдаче.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{
    Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use taskflow::{AppState, build_app, config::Config};
use tower::ServiceExt;
use uuid::Uuid;

// ---------- мок GitHub ----------

#[derive(Default)]
struct Mock {
    /// репозиторий → (версия данных, issues)
    repos: Mutex<HashMap<String, (u32, Vec<Value>)>>,
    requests: AtomicUsize,
    flaky_failures_left: AtomicUsize,
}

fn gh_issue(number: i64, title: &str, state: &str, labels: &[&str], pr: bool) -> Value {
    let mut v = json!({
        "number": number,
        "title": title,
        "body": format!("Описание issue {number}"),
        "state": state,
        "html_url": format!("https://github.com/acme/repo/issues/{number}"),
        "labels": labels.iter().map(|l| json!({ "name": l, "color": "d73a4a" })).collect::<Vec<_>>(),
        "updated_at": "2026-11-01T10:00:00Z",
    });
    if pr {
        v["pull_request"] = json!({ "url": "https://api.github.com/..." });
    }
    v
}

async fn mock_issues(
    State(mock): State<Arc<Mock>>,
    Path((owner, name)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    mock.requests.fetch_add(1, Ordering::SeqCst);
    let repo = format!("{owner}/{name}");
    if repo == "acme/limited" {
        return (
            StatusCode::FORBIDDEN,
            [
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", "1798200000"),
            ],
            "{\"message\":\"API rate limit exceeded\"}",
        )
            .into_response();
    }
    if repo == "acme/flaky" && mock.flaky_failures_left.load(Ordering::SeqCst) > 0 {
        mock.flaky_failures_left.fetch_sub(1, Ordering::SeqCst);
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let repos = mock.repos.lock().unwrap();
    let Some((version, issues)) = repos.get(&repo) else {
        return (StatusCode::NOT_FOUND, "{\"message\":\"Not Found\"}").into_response();
    };
    let page: usize = q.get("page").and_then(|p| p.parse().ok()).unwrap_or(1);
    let per_page: usize = q.get("per_page").and_then(|p| p.parse().ok()).unwrap_or(30);
    let etag = format!("\"{repo}-v{version}-p{page}\"");
    if headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) == Some(etag.as_str()) {
        return StatusCode::NOT_MODIFIED.into_response();
    }
    let chunk: Vec<&Value> = issues.iter().skip((page - 1) * per_page).take(per_page).collect();
    (
        [
            (header::ETAG.as_str(), etag.as_str()),
            ("x-ratelimit-remaining", "4999"),
        ],
        axum::Json(chunk),
    )
        .into_response()
}

async fn start_mock() -> (String, Arc<Mock>) {
    let mock = Arc::new(Mock::default());
    {
        let mut repos = mock.repos.lock().unwrap();
        repos.insert(
            "acme/tracker".into(),
            (
                1,
                vec![
                    gh_issue(1, "Ошибка входа через SSO", "open", &["bug"], false),
                    gh_issue(2, "Документация API", "open", &["documentation"], false),
                    gh_issue(3, "PR: исправление входа", "open", &[], true),
                ],
            ),
        );
        let big = (1..=230)
            .map(|n| gh_issue(n, &format!("Задача {n}"), "open", &[], false))
            .collect();
        repos.insert("acme/big".into(), (1, big));
        repos.insert(
            "acme/flaky".into(),
            (1, vec![gh_issue(1, "Стабильность", "open", &[], false)]),
        );
    }
    let app = Router::new()
        .route("/repos/{owner}/{name}/issues", get(mock_issues))
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, mock)
}

// ---------- приложение ----------

async fn test_app() -> Option<(Router, Arc<Mock>)> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = sqlx::PgPool::connect(&url).await.expect("connect test db");
    sqlx::migrate!("./migrations").run(&pool).await.expect("migrate");
    let (github_url, mock) = start_mock().await;
    let config = Config {
        database_url: url,
        jwt_secret: "integration-test-secret-integration-test".into(),
        jwt_ttl_hours: 1,
        bind_addr: String::new(),
        db_max_connections: 5,
        stats_cache_ttl_secs: 30,
        github_api_url: github_url,
        github_token: None,
    };
    Some((build_app(AppState::new(pool, config)), mock))
}

macro_rules! app_or_skip {
    () => {
        match test_app().await {
            Some(app) => app,
            None => {
                eprintln!("TEST_DATABASE_URL не задан — тест пропущен");
                return;
            }
        }
    };
}

async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let req = match body {
        Some(b) => req
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Регистрирует владельца, создаёт проект; возвращает (токен, id проекта).
async fn owner_with_project(app: &Router) -> (String, String) {
    let email = format!("gh-{}@test.ru", Uuid::new_v4().simple());
    let (_, body) = call(
        app,
        Method::POST,
        "/api/v1/auth/register",
        None,
        Some(json!({ "email": email, "full_name": "Импортёр", "password": "Passw0rd!" })),
    )
    .await;
    let token = body["data"]["token"].as_str().unwrap().to_owned();
    let (_, project) = call(
        app,
        Method::POST,
        "/api/v1/projects",
        Some(&token),
        Some(json!({ "name": "GitHub" })),
    )
    .await;
    (token, project["data"]["id"].as_str().unwrap().to_owned())
}

async fn import(app: &Router, token: &str, pid: &str, body: Value) -> (StatusCode, Value) {
    let uri = format!("/api/v1/projects/{pid}/integrations/github/import");
    call(app, Method::POST, &uri, Some(token), Some(body)).await
}

// ---------- тесты ----------

#[tokio::test]
async fn import_creates_tasks_and_resync_is_idempotent() {
    let (app, mock) = app_or_skip!();
    let (token, pid) = owner_with_project(&app).await;

    let (status, body) = import(
        &app,
        &token,
        &pid,
        json!({ "repo": "https://github.com/acme/tracker" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let s = &body["data"];
    assert_eq!(s["repo"], "acme/tracker");
    assert_eq!(s["created"], 2);
    assert_eq!(s["skipped_pull_requests"], 1, "pull request не импортируется");

    let (_, tasks) = call(
        &app,
        Method::GET,
        &format!("/api/v1/projects/{pid}/tasks"),
        Some(&token),
        None,
    )
    .await;
    let tasks = tasks["data"].as_array().unwrap();
    assert_eq!(tasks.len(), 2);
    let bug = tasks
        .iter()
        .find(|t| t["title"] == "Ошибка входа через SSO")
        .unwrap();
    assert_eq!(bug["priority"], "high", "метка bug → высокий приоритет");
    assert_eq!(bug["status"], "todo");
    assert_eq!(bug["external_url"], "https://github.com/acme/repo/issues/1");
    assert!(
        bug["description"]
            .as_str()
            .unwrap()
            .contains("Импортировано из GitHub")
    );

    // Повтор без изменений: условный запрос, GitHub отвечает 304, задачи не дублируются
    let (_, body) = import(&app, &token, &pid, json!({ "repo": "acme/tracker" })).await;
    assert_eq!(body["data"]["not_modified"], true);
    assert_eq!(body["data"]["created"], 0);

    // Issue закрыли в GitHub → после синхронизации задача в статусе «Готово»
    {
        let mut repos = mock.repos.lock().unwrap();
        let (version, issues) = repos.get_mut("acme/tracker").unwrap();
        *version += 1;
        issues[0]["state"] = json!("closed");
        issues[0]["updated_at"] = json!("2026-11-02T09:00:00Z");
    }
    let (_, body) = import(&app, &token, &pid, json!({ "repo": "acme/tracker" })).await;
    assert_eq!(body["data"]["updated"], 1, "{body}");
    assert_eq!(body["data"]["unchanged"], 1);
    let (_, tasks) = call(
        &app,
        Method::GET,
        &format!("/api/v1/projects/{pid}/tasks?status=done"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(tasks["meta"]["total"], 1);

    // Состояние синхронизации доступно участникам проекта
    let (_, state) = call(
        &app,
        Method::GET,
        &format!("/api/v1/projects/{pid}/integrations/github"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(state["data"][0]["repo"], "acme/tracker");
    assert_eq!(state["data"][0]["last_result"]["updated"], 1);
}

#[tokio::test]
async fn import_follows_pagination() {
    let (app, mock) = app_or_skip!();
    let (token, pid) = owner_with_project(&app).await;
    let before = mock.requests.load(Ordering::SeqCst);
    let (status, body) = import(&app, &token, &pid, json!({ "repo": "acme/big", "state": "all" })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["created"], 230);
    assert_eq!(body["data"]["truncated"], false);
    assert_eq!(
        mock.requests.load(Ordering::SeqCst) - before,
        3,
        "230 issues = 3 страницы по 100"
    );
}

#[tokio::test]
async fn transient_upstream_failure_is_retried() {
    let (app, mock) = app_or_skip!();
    let (token, pid) = owner_with_project(&app).await;
    mock.flaky_failures_left.store(1, Ordering::SeqCst);
    let (status, body) = import(&app, &token, &pid, json!({ "repo": "acme/flaky" })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["created"], 1);
    let (_, metrics) = {
        let req = Request::get("/metrics").body(Body::empty()).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        ((), String::from_utf8(bytes.to_vec()).unwrap())
    };
    assert!(
        metrics.contains("taskflow_github_requests_total{result=\"retry\"} 1"),
        "{metrics}"
    );
}

#[tokio::test]
async fn upstream_errors_and_validation_are_reported() {
    let (app, _) = app_or_skip!();
    let (token, pid) = owner_with_project(&app).await;

    let (status, body) = import(&app, &token, &pid, json!({ "repo": "acme/limited" })).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["error"]["code"], "rate_limited");

    let (status, body) = import(&app, &token, &pid, json!({ "repo": "acme/missing" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");

    for bad in ["acme", "../../etc/passwd", "acme/x?state=all", "evil.com/acme"] {
        let (status, _) = import(&app, &token, &pid, json!({ "repo": bad })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    let (status, _) = import(
        &app,
        &token,
        &pid,
        json!({ "repo": "acme/tracker", "state": "merged" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn only_managers_can_import() {
    let (app, _) = app_or_skip!();
    let (owner, pid) = owner_with_project(&app).await;
    let email = format!("member-{}@test.ru", Uuid::new_v4().simple());
    let (_, body) = call(
        &app,
        Method::POST,
        "/api/v1/auth/register",
        None,
        Some(json!({ "email": email, "full_name": "Участник", "password": "Passw0rd!" })),
    )
    .await;
    let member = body["data"]["token"].as_str().unwrap().to_owned();
    call(
        &app,
        Method::POST,
        &format!("/api/v1/projects/{pid}/members"),
        Some(&owner),
        Some(json!({ "email": email, "role": "member" })),
    )
    .await;

    let (status, _) = import(&app, &member, &pid, json!({ "repo": "acme/tracker" })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/projects/{pid}/integrations/github/import"),
        None,
        Some(json!({ "repo": "acme/tracker" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
