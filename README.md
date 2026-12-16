# TaskFlow

Сервис управления задачами команды с канбан-доской. Сквозной учебный проект по дисциплине
«Создание программного обеспечения» (РТУ МИРЭА): практические занятия № 1–16, контрольные работы № 3–4.

**Репозиторий:** https://github.com/nnveter/taskflow

**Стек:** Rust 1.94 · Axum 0.8 · SQLx 0.9 · PostgreSQL 17 · nginx · Docker Compose · Prometheus ·
HTML/CSS/JS без фреймворков · тесты: cargo test, Playwright, k6.

| Документ | О чём |
|---|---|
| [docs/USER_GUIDE.md](docs/USER_GUIDE.md) | функционал: роли, доска, задачи, импорт из GitHub, сообщения об ошибках |
| [docs/CODE.md](docs/CODE.md) | документация по коду: архитектура, модули, модель данных, соглашения, как добавить функцию |
| [docs/openapi.yaml](docs/openapi.yaml) | спецификация REST API (Swagger UI в приложении: `/docs.html`) |
| `cargo doc --no-deps --open` | справочник по модулям и функциям из комментариев в коде |

## Возможности

- регистрация и вход (Argon2id + JWT), роли в проекте: владелец, менеджер, участник, наблюдатель;
- проекты, участники, задачи с приоритетом, исполнителем и сроком, комментарии, метки;
- канбан-доска с перетаскиванием, полнотекстовый поиск с русской морфологией, фильтры;
- статистика проекта и журнал активности;
- импорт и синхронизация задач из issues GitHub: без дубликатов, кэш по ETag, учёт лимитов API;
- метрики Prometheus и оповещения, резервное копирование;
- blue-green деплой без простоя: два цвета по 2 реплики за nginx, мгновенный откат.

## Запуск

### Что нужно

- Docker Desktop (Windows/macOS) или Docker Engine с плагином Compose (Linux);
- `git`, `openssl` (есть в Git Bash на Windows), Python 3 — для демо-данных;
- на Windows команды выполняются в **Git Bash**.

Rust для запуска не нужен: приложение собирается внутри Docker.

### Пять шагов

```sh
git clone https://github.com/nnveter/taskflow.git && cd taskflow

# 1. Секреты: пароль БД и ключ подписи JWT (не короче 32 символов)
cp .env.example .env
sed -i "s/^POSTGRES_PASSWORD=.*/POSTGRES_PASSWORD=$(openssl rand -hex 16)/; \
        s/^JWT_SECRET=.*/JWT_SECRET=$(openssl rand -hex 32)/" .env

# 2. TLS-сертификат для localhost (самоподписанный; можно mkcert — тогда браузер не предупреждает)
MSYS_NO_PATHCONV=1 openssl req -x509 -newkey rsa:2048 -nodes -days 365 -subj "/CN=localhost" \
  -keyout deploy/nginx/certs/server.key -out deploy/nginx/certs/server.crt

# 3. База данных
docker compose up -d db

# 4. Первый деплой: сборка образа (3–5 мин в первый раз), запуск приложения и nginx
./scripts/deploy.sh

# 5. Демо-данные (необязательно)
python scripts/seed.py
```

Откройте **https://localhost:8443**. При самоподписанном сертификате браузер выдаст
предупреждение — подтвердите переход. Демо-вход: `salnikov@taskflow.local` / `Demo12345`.

| Адрес | Что это |
|---|---|
| https://localhost:8443 | приложение |
| https://localhost:8443/docs.html | документация API (Swagger UI) |
| https://localhost:8443/health | состояние: версия, активный цвет, реплика |
| http://127.0.0.1:9090 | Prometheus (после `docker compose --profile monitoring up -d`) |

**Настройки в `.env`:**
- `HTTP_PORT`, `HTTPS_PORT` — порты стенда, если 8080 или 8443 заняты. Адреса выше меняются соответственно;
- `GITHUB_TOKEN` — необязательный токен GitHub только для чтения. Без него импорт ограничен 60
  запросами в час.

**Остановка:** `docker compose down`. Данные БД остаются в томе. Удаление вместе с данными:
`docker compose down -v`.

### Типичные проблемы

| Симптом | Решение |
|---|---|
| `port is already allocated` | порт занят: задайте в `.env` другие `HTTP_PORT` и `HTTPS_PORT` |
| Windows: `bind: An attempt was made to access a socket…` | порт зарезервирован Windows (Hyper-V/WSL). Посмотрите занятые диапазоны: `netsh int ipv4 show excludedportrange protocol=tcp`. Задайте порты вне них, например `HTTP_PORT=9080`, `HTTPS_PORT=9443` |
| `set POSTGRES_PASSWORD in .env` | не выполнен шаг 1 |
| nginx не стартует: `cannot load certificate` | не выполнен шаг 2 |
| `deploy.sh`: реплики не стали healthy | `docker compose logs app-blue app-green` — обычно неверный `DATABASE_URL` или короткий `JWT_SECRET` |

## Разработка и проверки

```sh
# тестовая БД
docker run -d --name taskflow-testdb -e POSTGRES_PASSWORD=test -e POSTGRES_DB=taskflow_test \
  -p 127.0.0.1:55432:5432 postgres:17-alpine
export TEST_DATABASE_URL=postgres://postgres:test@127.0.0.1:55432/taskflow_test

cargo test --all-targets        # 38 модульных и интеграционных тестов (с мок-сервером GitHub)
./scripts/ci-local.sh           # fmt, clippy, тесты, cargo audit, сборка образа — как в CI

# сквозные тесты интерфейса на запущенном стенде
pip install playwright pytest && python -m playwright install chromium
python -m pytest tests/e2e -v   # 15 тестов; другой порт: E2E_BASE_URL=https://localhost:9443
```

Нагрузка (k6 в Docker, в сети стенда):

```sh
# API напрямую в реплику активного цвета
docker run --rm --network taskflow_frontend -v ./tests/load:/scripts \
  -e BASE_URL=http://app-blue:8080 grafana/k6 run /scripts/k6-api.js
# непрерывная нагрузка через nginx на время деплоя — проверка отсутствия простоя
docker run --rm --network taskflow_frontend -v ./tests/load:/scripts \
  -e DURATION=90s grafana/k6 run /scripts/k6-deploy.js
```

CI (GitHub Actions, `.github/workflows/ci.yml`) на каждый push и pull request выполняет
форматирование, clippy, тесты на PostgreSQL и `cargo audit`. Публикация образа в ghcr.io и деплой
на сервер включаются переменной репозитория `DEPLOY_ENABLED=true` и секретами `DEPLOY_HOST`,
`DEPLOY_USER`, `DEPLOY_KEY`.

## Эксплуатация

| Команда | Назначение |
|---|---|
| `deploy/provision.sh` | первичная настройка VPS: SSH, ufw, fail2ban, Docker, Let's Encrypt, cron |
| `./scripts/deploy.sh` | обновление без простоя. Порядок: бэкап → сборка (или `--image <образ>`) → запуск неактивного цвета → healthcheck и смоук-тест → переключение nginx → остановка старого цвета |
| `./scripts/deploy.sh rollback` | возврат трафика на предыдущий цвет за несколько секунд |
| `./scripts/deploy.sh status` | активный цвет и состояние реплик |
| `./scripts/backup.sh` | сжатый дамп БД с ротацией (7 копий) |
| `./scripts/restore.sh <файл>` | восстановление из дампа |

## Структура

```
src/            сервер: config, auth, validation, models, github, metrics, routes/*
migrations/     SQL-миграции 0001–0005 (только добавляющие — expand/contract)
frontend/       клиент: index.html, app.js, styles.css, Swagger UI
tests/          api.rs, github_import.rs, e2e/ (Playwright), load/ (k6)
deploy/         nginx, Prometheus, provision.sh
scripts/        deploy, backup, restore, seed, ci-local
docs/           CODE.md, USER_GUIDE.md, openapi.yaml, результаты замеров
```
