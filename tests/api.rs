//! Интеграционные тесты HTTP API на реальной PostgreSQL.
//! Требуют переменную TEST_DATABASE_URL; без неё тесты пропускаются.

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use taskflow::{AppState, build_app, config::Config};
use tower::ServiceExt;
use uuid::Uuid;

async fn test_app() -> Option<Router> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = sqlx::PgPool::connect(&url).await.expect("connect test db");
    sqlx::migrate!("./migrations").run(&pool).await.expect("migrate");
    let config = Config {
        database_url: url,
        jwt_secret: "integration-test-secret-integration-test".into(),
        jwt_ttl_hours: 1,
        bind_addr: String::new(),
        db_max_connections: 5,
        stats_cache_ttl_secs: 30,
        github_api_url: "http://127.0.0.1:9".into(),
        github_token: None,
    };
    Some(build_app(AppState::new(pool, config)))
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
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

async fn register(app: &Router, name: &str) -> (String, String, String) {
    let email = format!("{}-{}@test.ru", name, Uuid::new_v4().simple());
    let (status, body) = call(
        app,
        Method::POST,
        "/api/v1/auth/register",
        None,
        Some(json!({ "email": email, "full_name": name, "password": "Passw0rd!" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let token = body["data"]["token"].as_str().unwrap().to_owned();
    let id = body["data"]["user"]["id"].as_str().unwrap().to_owned();
    (token, id, email)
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

#[tokio::test]
async fn health_reports_database_up() {
    let app = app_or_skip!();
    let (status, body) = call(&app, Method::GET, "/health", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["database"], "up");
}

#[tokio::test]
async fn register_login_and_me() {
    let app = app_or_skip!();
    let (_, id, email) = register(&app, "Анна").await;

    let (status, body) = call(
        &app,
        Method::POST,
        "/api/v1/auth/login",
        None,
        Some(json!({ "email": email.to_uppercase(), "password": "Passw0rd!" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token = body["data"]["token"].as_str().unwrap();
    assert!(
        body["data"]["user"].get("password_hash").is_none(),
        "хэш пароля не должен уходить клиенту"
    );

    let (status, me) = call(&app, Method::GET, "/api/v1/auth/me", Some(token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["data"]["id"], id);
}

#[tokio::test]
async fn duplicate_email_and_bad_password_are_rejected() {
    let app = app_or_skip!();
    let (_, _, email) = register(&app, "Борис").await;
    let (status, body) = call(
        &app,
        Method::POST,
        "/api/v1/auth/register",
        None,
        Some(json!({ "email": email, "full_name": "Борис", "password": "Passw0rd!" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "conflict");

    let (status, _) = call(
        &app,
        Method::POST,
        "/api/v1/auth/login",
        None,
        Some(json!({ "email": email, "password": "wrong-pass1" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn protected_routes_require_token() {
    let app = app_or_skip!();
    let (status, _) = call(&app, Method::GET, "/api/v1/projects", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(&app, Method::GET, "/api/v1/projects", Some("garbage"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn task_lifecycle_with_stats_search_and_comments() {
    let app = app_or_skip!();
    let (token, user_id, _) = register(&app, "Вера").await;
    let t = Some(token.as_str());

    let (status, project) = call(
        &app,
        Method::POST,
        "/api/v1/projects",
        t,
        Some(json!({ "name": "Сайт кафе" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let pid = project["data"]["id"].as_str().unwrap();

    let (status, task) = call(
        &app,
        Method::POST,
        &format!("/api/v1/projects/{pid}/tasks"),
        t,
        Some(json!({ "title": "Сверстать главную страницу", "priority": "high", "assignee_id": user_id })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{task}");
    let tid = task["data"]["id"].as_str().unwrap();
    assert_eq!(task["data"]["assignee_name"], "Вера");

    call(
        &app,
        Method::POST,
        &format!("/api/v1/projects/{pid}/tasks"),
        t,
        Some(json!({ "title": "Настроить базу данных" })),
    )
    .await;

    // Полнотекстовый поиск с русской морфологией: «страницы» находит «страницу»
    let (_, found) = call(
        &app,
        Method::GET,
        &format!("/api/v1/projects/{pid}/tasks?q=страницы"),
        t,
        None,
    )
    .await;
    assert_eq!(found["meta"]["total"], 1);

    let (status, updated) = call(
        &app,
        Method::PATCH,
        &format!("/api/v1/tasks/{tid}"),
        t,
        Some(json!({ "status": "done", "assignee_id": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["data"]["status"], "done");
    assert!(updated["data"]["assignee_id"].is_null());

    let (_, stats) = call(
        &app,
        Method::GET,
        &format!("/api/v1/projects/{pid}/stats"),
        t,
        None,
    )
    .await;
    assert_eq!(stats["data"]["stats"]["done"], 1);
    assert_eq!(stats["data"]["stats"]["todo"], 1);
    let (_, cached) = call(
        &app,
        Method::GET,
        &format!("/api/v1/projects/{pid}/stats"),
        t,
        None,
    )
    .await;
    assert_eq!(cached["data"]["cached"], true);

    let (status, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/tasks/{tid}/comments"),
        t,
        Some(json!({ "body": "Готово, проверьте" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (_, comments) = call(
        &app,
        Method::GET,
        &format!("/api/v1/tasks/{tid}/comments"),
        t,
        None,
    )
    .await;
    assert_eq!(comments["data"].as_array().unwrap().len(), 1);

    let (_, activity) = call(
        &app,
        Method::GET,
        &format!("/api/v1/projects/{pid}/activity"),
        t,
        None,
    )
    .await;
    assert!(activity["data"].as_array().unwrap().len() >= 4);

    let (status, _) = call(&app, Method::DELETE, &format!("/api/v1/tasks/{tid}"), t, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn outsiders_cannot_see_projects_and_viewers_cannot_write() {
    let app = app_or_skip!();
    let (owner, _, _) = register(&app, "Глеб").await;
    let (viewer, _, viewer_email) = register(&app, "Дина").await;
    let (outsider, _, _) = register(&app, "Егор").await;

    let (_, project) = call(
        &app,
        Method::POST,
        "/api/v1/projects",
        Some(&owner),
        Some(json!({ "name": "Закрытый" })),
    )
    .await;
    let pid = project["data"]["id"].as_str().unwrap();

    let (status, _) = call(
        &app,
        Method::GET,
        &format!("/api/v1/projects/{pid}"),
        Some(&outsider),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "чужой проект не должен раскрываться"
    );

    let (status, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/projects/{pid}/members"),
        Some(&owner),
        Some(json!({ "email": viewer_email, "role": "viewer" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _) = call(
        &app,
        Method::GET,
        &format!("/api/v1/projects/{pid}/tasks"),
        Some(&viewer),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &app,
        Method::POST,
        &format!("/api/v1/projects/{pid}/tasks"),
        Some(&viewer),
        Some(json!({ "title": "Попытка записи" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = call(
        &app,
        Method::DELETE,
        &format!("/api/v1/projects/{pid}"),
        Some(&viewer),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn validation_errors_return_422() {
    let app = app_or_skip!();
    let (token, _, _) = register(&app, "Жанна").await;
    let (status, body) = call(
        &app,
        Method::POST,
        "/api/v1/projects",
        Some(&token),
        Some(json!({ "name": "   " })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "validation_error");

    let (status, _) = call(
        &app,
        Method::POST,
        "/api/v1/auth/register",
        None,
        Some(json!({ "email": "not-an-email", "full_name": "X", "password": "123" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn metrics_endpoint_exposes_prometheus_format() {
    let app = app_or_skip!();
    call(&app, Method::GET, "/health", None, None).await;
    let res = app
        .clone()
        .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let text = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(text.contains("taskflow_http_requests_total"));
    assert!(text.contains("taskflow_db_pool_connections"));
}

#[tokio::test]
async fn malformed_input_uses_unified_error_envelope() {
    let app = app_or_skip!();
    let (token, _, _) = register(&app, "Зоя").await;
    let (_, project) = call(
        &app,
        Method::POST,
        "/api/v1/projects",
        Some(&token),
        Some(json!({ "name": "П" })),
    )
    .await;
    let pid = project["data"]["id"].as_str().unwrap();

    let (status, body) = call(
        &app,
        Method::POST,
        &format!("/api/v1/projects/{pid}/tasks"),
        Some(&token),
        Some(json!({ "title": 123 })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "validation_error");

    let (status, body) = call(&app, Method::GET, "/api/v1/tasks/not-a-uuid", Some(&token), None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["success"], false);

    let (status, body) = call(
        &app,
        Method::GET,
        &format!("/api/v1/projects/{pid}/tasks?status=bogus"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "validation_error");
}

#[tokio::test]
async fn project_management_members_and_archive() {
    let app = app_or_skip!();
    let (owner, _, _) = register(&app, "Ирина").await;
    let (manager, _, manager_email) = register(&app, "Кирилл").await;
    let (_, member_id, member_email) = register(&app, "Лев").await;

    let (_, project) = call(
        &app,
        Method::POST,
        "/api/v1/projects",
        Some(&owner),
        Some(json!({ "name": "Портал", "description": "Черновик" })),
    )
    .await;
    let pid = project["data"]["id"].as_str().unwrap();
    let members_uri = format!("/api/v1/projects/{pid}/members");

    let (status, _) = call(
        &app,
        Method::POST,
        &members_uri,
        Some(&owner),
        Some(json!({ "email": manager_email, "role": "manager" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Менеджер не может назначить роль, равную своей
    let (status, _) = call(
        &app,
        Method::POST,
        &members_uri,
        Some(&manager),
        Some(json!({ "email": member_email, "role": "manager" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &app,
        Method::POST,
        &members_uri,
        Some(&manager),
        Some(json!({ "email": member_email })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Повторное добавление и неизвестный пользователь
    let (status, _) = call(
        &app,
        Method::POST,
        &members_uri,
        Some(&owner),
        Some(json!({ "email": member_email })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = call(
        &app,
        Method::POST,
        &members_uri,
        Some(&owner),
        Some(json!({ "email": "nobody@nowhere.ru" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        Method::POST,
        &members_uri,
        Some(&owner),
        Some(json!({ "email": member_email, "role": "owner" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (_, members) = call(&app, Method::GET, &members_uri, Some(&owner), None).await;
    assert_eq!(members["data"].as_array().unwrap().len(), 3);

    // Менеджер редактирует и архивирует проект
    let (status, updated) = call(
        &app,
        Method::PATCH,
        &format!("/api/v1/projects/{pid}"),
        Some(&manager),
        Some(json!({ "name": "Портал кафедры", "is_archived": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["data"]["name"], "Портал кафедры");
    assert_eq!(updated["data"]["description"], "Черновик");
    assert_eq!(updated["data"]["is_archived"], true);

    let (_, list) = call(&app, Method::GET, "/api/v1/projects", Some(&manager), None).await;
    assert!(list["data"].as_array().unwrap().iter().any(|p| p["id"] == pid));

    // Исключение участника; владельца исключить нельзя
    let (status, _) = call(
        &app,
        Method::DELETE,
        &format!("{members_uri}/{member_id}"),
        Some(&manager),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(
        &app,
        Method::DELETE,
        &format!("{members_uri}/{member_id}"),
        Some(&manager),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (_, activity) = call(
        &app,
        Method::GET,
        &format!("/api/v1/projects/{pid}/activity"),
        Some(&owner),
        None,
    )
    .await;
    let actions: Vec<&str> = activity["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["action"].as_str())
        .collect();
    assert!(actions.contains(&"member.removed"));
    assert!(actions.contains(&"project.updated"));

    // Удалить проект может только владелец
    let (status, _) = call(
        &app,
        Method::DELETE,
        &format!("/api/v1/projects/{pid}"),
        Some(&manager),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &app,
        Method::DELETE,
        &format!("/api/v1/projects/{pid}"),
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(
        &app,
        Method::GET,
        &format!("/api/v1/projects/{pid}"),
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Регрессия (найдена в КР4): проект с задачами не удалялся — каскадное удаление задач
/// запускало триггер статистики, который вставлял строку project_stats для удаляемого проекта.
#[tokio::test]
async fn project_with_tasks_can_be_deleted() {
    let app = app_or_skip!();
    let (owner, _, _) = register(&app, "Олег").await;
    let (_, project) = call(
        &app,
        Method::POST,
        "/api/v1/projects",
        Some(&owner),
        Some(json!({ "name": "Временный" })),
    )
    .await;
    let pid = project["data"]["id"].as_str().unwrap();
    for title in ["Первая", "Вторая"] {
        let (status, _) = call(
            &app,
            Method::POST,
            &format!("/api/v1/projects/{pid}/tasks"),
            Some(&owner),
            Some(json!({ "title": title })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }
    let (status, body) = call(
        &app,
        Method::DELETE,
        &format!("/api/v1/projects/{pid}"),
        Some(&owner),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}
