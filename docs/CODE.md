# TaskFlow — документация по коду

Документ для разработчика: как устроен проект, где что лежит и как его расширять. Справочник по
отдельным функциям и типам генерируется из комментариев в коде:

```sh
cargo doc --no-deps --open
```

## 1. Архитектура

```
Браузер (SPA, frontend/) ──HTTPS──▶ nginx ──HTTP──▶ app-blue ×2  ─┐
                                      │  (или app-green ×2)         ├──▶ PostgreSQL 17
                                      │                             │
                                      └─ статика, TLS, limit_req    └──▶ GitHub REST API
Prometheus ── dns_sd ──▶ /metrics всех реплик
```

- **Модульный монолит** на Rust: один бинарник `taskflow` (Axum 0.8 + Tokio). Модули выделены по
  предметным областям.
- **Клиент** — одностраничное приложение на HTML/CSS/JS без сборщика, обслуживается nginx.
- **nginx** завершает TLS, отдаёт статику, ограничивает частоту запросов и распределяет их по
  репликам активного цвета (blue-green, см. раздел 7).
- **PostgreSQL** — единственное хранилище. Схема задаётся миграциями SQLx и применяется
  приложением при старте.

## 2. Структура репозитория

| Путь | Содержимое |
|---|---|
| `src/main.rs` | точка входа: логирование, конфигурация, пул БД, миграции, сервер, graceful shutdown |
| `src/lib.rs` | `build_app()` — маршрутизатор со всеми middleware; экспорт модулей для тестов |
| `src/config.rs` | конфигурация из переменных окружения |
| `src/state.rs` | `AppState`: пул БД, конфигурация, кэш статистики, метрики, клиент GitHub |
| `src/error.rs` | `AppError` → HTTP-статус и JSON-конверт ошибки |
| `src/extract.rs` | обёртки `Json`, `Path`, `Query`: ошибки разбора в едином формате |
| `src/auth.rs` | Argon2id, JWT (HS256), экстрактор `AuthUser` |
| `src/validation.rs` | проверка длины полей, e-mail, политики паролей |
| `src/models.rs` | модели и ENUM-типы БД (`TaskStatus`, `TaskPriority`, `ProjectRole`) |
| `src/cache.rs` | `TtlCache` — кэш с временем жизни записей |
| `src/metrics.rs` | метрики Prometheus и middleware `track` |
| `src/github.rs` | клиент GitHub API: повторы, лимиты, ETag, пагинация, проверка `owner/name` |
| `src/routes/` | обработчики: `auth`, `projects`, `tasks`, `integrations` (GitHub), `health` |
| `migrations/` | SQL-миграции 0001–0005 |
| `frontend/` | `index.html` (шаблоны и диалоги), `app.js`, `styles.css`, Swagger UI |
| `tests/api.rs` | интеграционные тесты REST API на PostgreSQL |
| `tests/github_import.rs` | тесты импорта с мок-сервером GitHub |
| `tests/e2e/` | сквозные тесты интерфейса (Playwright) |
| `tests/load/` | сценарии k6: нагрузка на API, проверка деплоя без простоя |
| `deploy/` | nginx, Prometheus и правила оповещений, `provision.sh` для VPS |
| `scripts/` | деплой, бэкап/восстановление, наполнение демо-данными, локальный CI |
| `docs/` | OpenAPI, эта документация, руководство пользователя, результаты замеров |

## 3. Обработка запроса

Middleware `build_app()` (`src/lib.rs`) в порядке прохождения запроса:

1. `SetRequestIdLayer` / `PropagateRequestIdLayer` — заголовок `x-request-id` (его же пишет в журнал nginx);
2. `TraceLayer` — структурированный JSON-лог запроса;
3. `TimeoutLayer` — 10 с, затем ответ 408;
4. `RequestBodyLimitLayer` — тело не больше 64 КБ;
5. `metrics::track` — счётчики и гистограмма для `/metrics`;
6. маршрут → обработчик.

Типичный обработчик (`src/routes/tasks.rs`):

```rust
pub async fn create(
    State(state): State<AppState>,   // пул, кэш, метрики
    user: AuthUser,                  // 401, если нет валидного JWT
    Path(project_id): Path<Uuid>,    // 422 при неверном UUID
    Json(req): Json<CreateTask>,     // 422 при неверном JSON
) -> AppResult<impl IntoResponse> {
    require_role(&state.pool, project_id, &user, ProjectRole::Member).await?; // 404/403
    let title = validation::text("Заголовок", &req.title, 1, 200)?;          // 422
    // … SQL через sqlx с привязкой параметров …
    Ok((StatusCode::CREATED, ok(task)))   // { success: true, data: …, error: null }
}
```

**Соглашения:**
- все ответы API — конверт `{ success, data, error, meta? }` (функции `ok`, `ok_page`);
- ошибки возвращаются через `?` и тип `AppError`, без ручной сборки ответов;
- внутренние детали ошибок пишутся в журнал, но клиенту не отдаются;
- SQL-запросы только с привязанными параметрами. Динамические фильтры строятся через
  `QueryBuilder::push_bind`. `format!` допускается только для констант и помечается `AssertSqlSafe`.

## 4. Модель данных

| Таблица | Назначение |
|---|---|
| `users` | пользователи; уникальный индекс по `lower(email)` |
| `projects`, `project_members` | проекты и роли участников (`owner`/`manager`/`member`/`viewer`) |
| `tasks` | задачи; `search_tsv` — генерируемый столбец полнотекстового поиска (русская морфология, GIN) |
| `comments` | комментарии к задачам |
| `labels`, `task_labels` | метки проекта и их связь с задачами |
| `activity_log` | журнал событий проекта (JSONB `payload`) |
| `project_stats` | счётчики задач по статусам; поддерживаются триггером, дашборд не делает `COUNT` |
| `task_external_refs` | связь задачи с issue GitHub (`owner/repo#N`): идемпотентный импорт и ссылка на источник |
| `github_sync_state` | ETag и итог последней синхронизации репозитория |

Миграции:

| № | Что делает |
|---|---|
| 0001 | базовая схема |
| 0002 | метки, журнал, поиск, денормализованная статистика, роль только для чтения |
| 0003 | таблицы интеграции с GitHub |
| 0004 | индекс по выражению для выборки уже импортированных issues |
| 0005 | исправление триггера статистики при удалении проекта |

**Правило миграций (expand/contract).** Миграция только добавляет объекты. Удаление устаревших
переносится в следующий релиз. Причина — blue-green: старая версия приложения какое-то время
работает с новой схемой. Поэтому приложение запускает мигратор с `set_ignore_missing(true)` и не
падает, если в БД есть миграции новее его самого.

## 5. Аутентификация и права

- Пароль хранится как хэш Argon2id. Вход выдаёт JWT HS256 со сроком `JWT_TTL_HOURS`.
- Экстрактор `AuthUser` проверяет подпись и срок токена. Заблокированный пользователь (`is_active = false`) не может войти. Уже выданный ему токен действует до истечения срока: это ограничение stateless-JWT.
- `project_role()` / `require_role()` (`src/routes/mod.rs`) определяют роль в проекте. Если
  пользователь не участник, возвращается 404. Роли упорядочены (`Viewer < Member < Manager <
  Owner`), поэтому проверка прав сводится к сравнению.

## 6. Импорт из GitHub

Код — в `src/github.rs` (клиент) и `src/routes/integrations.rs` (обработчик).

1. Проверка роли (менеджер и выше) и формата `owner/name` (`validate_repo`). Это защищает от
   подмены пути и хоста (SSRF).
2. Чтение сохранённого ETag из `github_sync_state`.
3. `GitHubClient::fetch_issues`: `GET /repos/{repo}/issues?sort=updated&direction=desc&per_page=100`,
   `If-None-Match` для первой страницы. 304 означает, что изменений нет и лимит не расходуется.
   Загружается не больше 300 записей; на весь импорт отводится 7 с, на один запрос — 5 с.
4. Повторы только для временных сбоев (сеть, таймаут, 5xx): 2 раза с задержкой 200 и 400 мс.
   Исчерпание лимита (`x-ratelimit-remaining: 0`) превращается в ответ 429 с временем сброса.
5. Запись в одной транзакции с `pg_advisory_xact_lock`. Сетевой запрос выполняется до её начала,
   чтобы не держать соединение с БД. Метки вставляются одним `UNNEST`, существующие связи читаются
   одним запросом.
6. Правила статусов — `synced_status`: закрытая issue → «Готово»; переоткрытая возвращает задачу
   из «Готово»; статусы «В работе» и «На проверке» импорт не трогает.

Метрики: `taskflow_github_requests_total{result=ok|not_modified|retry|rate_limited|error}`,
`taskflow_github_rate_limit_remaining`.

## 7. Клиент (frontend/app.js)

- `api(path, {method, body})` — единственная точка обращения к серверу. Добавляет JWT, разбирает
  конверт и бросает `ApiError` с текстом сервера. При 401 очищает сессию и ведёт на вход. Для 429
  от nginx (ответ без JSON) выдаёт общее сообщение.
- Состояние: `session` (токен и профиль в `localStorage`), `board` (проект, роль, участники,
  задачи), маршрут в `location.hash`.
- Узлы DOM создаются через `el()`, текст — через `createTextNode`. `innerHTML` не используется:
  данные пользователей и GitHub не могут внедрить разметку.
- Перенос карточки — оптимистичное обновление с откатом при ошибке. Независимые запросы
  выполняются параллельно (`Promise.all`), поиск — с задержкой 300 мс.

## 8. Развёртывание

- `docker-compose.yml`: `db`, `app-blue` и `app-green` (по 2 реплики, общий YAML-якорь `x-app`),
  `nginx`, `prometheus` (профиль `monitoring`).
- Активный цвет задан в `deploy/nginx/upstream/active.conf`, файл генерирует `scripts/deploy.sh`.
  Подробный алгоритм и замеры под нагрузкой — в отчёте КР3; кратко — в
  [README](../README.md#эксплуатация).
- `/health` возвращает версию, цвет и идентификатор реплики. По этим данным проверяется
  переключение.

## 9. Тестирование

| Набор | Команда | Что нужно |
|---|---|---|
| модульные + интеграционные (38) | `cargo test --all-targets` | `TEST_DATABASE_URL` (тесты без БД пропускаются) |
| E2E (15) | `python -m pytest tests/e2e -v` | запущенный стенд, `pip install playwright pytest`, `playwright install chromium` |
| нагрузка | `grafana/k6` со сценариями из `tests/load/` | запущенный стенд |
| всё как в CI | `./scripts/ci-local.sh` | Docker, cargo-audit |

## 10. Как добавить функцию

1. Миграция `migrations/000N_<что>.sql` — только добавление объектов (раздел 4).
2. Модель в `src/models.rs` и обработчик в `src/routes/<область>.rs`: проверка роли, валидация,
   SQL с привязкой параметров, `log_activity` для значимых действий.
3. Маршрут в `router()` (`src/routes/mod.rs`) и описание в `docs/openapi.yaml`.
4. Клиент: вызов через `api()`, отображение через `el()`.
5. Тесты: интеграционный в `tests/`, при изменении интерфейса — E2E в `tests/e2e/`.
6. Проверки: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
7. Выкатка: `./scripts/deploy.sh`.
