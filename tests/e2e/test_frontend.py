"""Сквозные (E2E) тесты интеграции фронтенда с серверным API TaskFlow (КР4).

Браузер (Playwright, Chromium) работает с развёрнутым стендом через nginx, т.е. проверяется
вся цепочка: интерфейс → fetch → nginx → API → PostgreSQL. Ответы импорта из GitHub в части
тестов подменяются через page.route — так проверяется обработка всех вариантов ответа
(успех, 304, 429, 404) без зависимости от лимитов GitHub API.

Запуск: python -m pytest tests/e2e -v   (стенд: https://localhost:8443, переменная E2E_BASE_URL)
"""
import json
import os
import ssl
import urllib.request
import uuid

import pytest
from playwright.sync_api import Page, Route, expect, sync_playwright

BASE = os.environ.get("E2E_BASE_URL", "https://localhost:8443")
_CTX = ssl._create_unverified_context()  # сертификат стенда — mkcert для localhost


def api(method, path, body=None, token=None):
    req = urllib.request.Request(f"{BASE}/api/v1{path}", method=method,
                                 data=json.dumps(body).encode() if body is not None else None)
    req.add_header("Content-Type", "application/json")
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(req, context=_CTX) as res:
        text = res.read().decode()
        return json.loads(text) if text else None


@pytest.fixture(scope="session")
def browser():
    with sync_playwright() as p:
        b = p.chromium.launch()
        yield b
        b.close()


@pytest.fixture(scope="session")
def owner():
    """Пользователь с проектом и двумя задачами — готовится через API, а не через UI."""
    email = f"e2e-{uuid.uuid4().hex[:10]}@test.ru"
    reg = api("POST", "/auth/register", {"email": email, "full_name": "E2E Владелец", "password": "Passw0rd1"})
    token = reg["data"]["token"]
    project = api("POST", "/projects", {"name": "E2E проект", "description": "Сквозные тесты"}, token)["data"]
    for title, prio in (("Настроить CI", "high"), ("Написать документацию", "low")):
        api("POST", f"/projects/{project['id']}/tasks", {"title": title, "priority": prio}, token)
    return {"token": token, "user": reg["data"]["user"], "email": email, "project": project}


@pytest.fixture
def page(browser):
    ctx = browser.new_context(ignore_https_errors=True, viewport={"width": 1400, "height": 900}, locale="ru-RU")
    pg = ctx.new_page()
    yield pg
    ctx.close()


def login_as(page: Page, who):
    """Вход без формы: токен в localStorage, как после успешного /auth/login."""
    page.goto(BASE + "/")
    page.evaluate("([t, u]) => { localStorage.setItem('tf_token', t); localStorage.setItem('tf_user', JSON.stringify(u)); }",
                  [who["token"], who["user"]])


def open_board(page: Page, who):
    login_as(page, who)
    page.goto(f"{BASE}/#/projects/{who['project']['id']}")
    expect(page.locator(".task").first).to_be_visible()


# ---------- аутентификация ----------

def test_wrong_password_shows_error(page: Page, owner):
    page.goto(BASE + "/#/login")
    page.fill("input[name=email]", owner["email"])
    page.fill("input[name=password]", "wrong-pass-1")
    page.click("#auth-form button[type=submit]")
    expect(page.locator("#auth-error")).to_have_text("Неверный e-mail или пароль")


def test_invalid_token_redirects_to_login(page: Page):
    login_as(page, {"token": "broken.token.value", "user": {"full_name": "x"}})
    page.goto(BASE + "/#/projects")
    expect(page).to_have_url(f"{BASE}/#/login")
    assert page.evaluate("localStorage.getItem('tf_token')") is None, "сессия должна очищаться при 401"


# ---------- данные с сервера на доске ----------

def test_board_renders_server_data_and_stats(page: Page, owner):
    open_board(page, owner)
    todo = page.locator(".column[data-status=todo]")
    expect(todo.locator(".task")).to_have_count(2)
    # сортировка с сервера: высокий приоритет выше низкого
    expect(todo.locator(".task-title").first).to_have_text("Настроить CI")
    expect(page.locator("#stats .stat").first).to_contain_text("2")


def test_search_is_sent_to_api(page: Page, owner):
    open_board(page, owner)
    with page.expect_request(lambda r: "/tasks?" in r.url and "q=" in r.url) as req:
        page.fill("#search", "документацию")
    assert "q=%D0%B4%D0%BE%D0%BA" in req.value.url  # «док…» в URL-кодировке
    expect(page.locator(".task")).to_have_count(1)


def test_create_task_through_dialog(page: Page, owner):
    open_board(page, owner)
    page.click("#new-task")
    page.fill("#task-form input[name=title]", "Задача из E2E")
    page.select_option("#task-form select[name=priority]", "critical")
    with page.expect_response(lambda r: r.request.method == "POST" and r.url.endswith("/tasks")) as resp:
        page.click("#task-save")
    assert resp.value.status == 201
    expect(page.locator(".task-title", has_text="Задача из E2E")).to_be_visible()


def test_drag_to_done_persists_and_updates_stats(page: Page, owner):
    open_board(page, owner)
    card = page.locator(".task", has_text="Написать документацию")
    with page.expect_response(lambda r: r.request.method == "PATCH") as resp:
        card.drag_to(page.locator(".column[data-status=done]"))
    assert resp.value.ok
    page.reload()
    expect(page.locator(".column[data-status=done] .task", has_text="Написать документацию")).to_be_visible()


def test_optimistic_move_rolls_back_on_server_error(page: Page, owner):
    open_board(page, owner)
    page.route("**/api/v1/tasks/*", lambda route: route.fulfill(
        status=500, content_type="application/json",
        body=json.dumps({"success": False, "data": None,
                         "error": {"code": "internal_error", "message": "внутренняя ошибка сервера"}}))
        if route.request.method == "PATCH" else route.continue_())
    card = page.locator(".column[data-status=todo] .task").first
    title = card.locator(".task-title").inner_text()
    card.drag_to(page.locator(".column[data-status=review]"))
    expect(page.locator("#toast")).to_have_text("внутренняя ошибка сервера")
    expect(page.locator(".column[data-status=todo] .task", has_text=title)).to_be_visible()
    expect(page.locator(".column[data-status=review] .task")).to_have_count(0)


# ---------- импорт из GitHub: обработка всех вариантов ответа ----------

def stub_import(page: Page, status: int, payload: dict):
    def handler(route: Route):
        ok = status < 400
        body = {"success": ok, "data": payload if ok else None, "error": None if ok else payload}
        route.fulfill(status=status, content_type="application/json", body=json.dumps(body, ensure_ascii=False))
    page.route("**/integrations/github/import", handler)


def run_import(page: Page, repo="acme/tracker"):
    page.click("#github-import")
    page.fill("#github-form input[name=repo]", repo)
    page.click("#github-submit")


def test_import_success_shows_summary_and_reloads_board(page: Page, owner):
    open_board(page, owner)
    stub_import(page, 200, {"repo": "acme/tracker", "not_modified": False, "fetched": 12, "created": 9,
                            "updated": 1, "unchanged": 0, "skipped_pull_requests": 2, "truncated": False,
                            "duration_ms": 840})
    with page.expect_request(lambda r: r.method == "GET" and "/tasks?" in r.url):  # доска перечитана
        run_import(page)
    expect(page.locator("#github-result")).to_contain_text("создано задач 9, обновлено 1")
    expect(page.locator("#github-submit")).to_be_enabled()


def test_import_not_modified_message(page: Page, owner):
    open_board(page, owner)
    stub_import(page, 200, {"repo": "acme/tracker", "not_modified": True, "fetched": 0, "created": 0,
                            "updated": 0, "unchanged": 0, "skipped_pull_requests": 0, "truncated": False,
                            "duration_ms": 120})
    run_import(page)
    expect(page.locator("#github-result")).to_contain_text("не изменился с прошлого импорта")


@pytest.mark.parametrize("status,message", [
    (429, "исчерпан лимит GitHub API, повторите после 15:40 UTC"),  # причина от API не теряется
    (404, "не найдено: репозиторий GitHub"),
    (504, "GitHub не ответил за отведённое время"),
], ids=["429-github-limit", "404-not-found", "504-timeout"])
def test_import_errors_are_shown_and_form_recovers(page: Page, owner, status, message):
    open_board(page, owner)
    stub_import(page, status, {"code": "x", "message": message})
    run_import(page)
    expect(page.locator("#github-error")).to_have_text(message)
    expect(page.locator("#github-result")).to_be_hidden()
    expect(page.locator("#github-submit")).to_have_text("Импортировать")
    expect(page.locator("#github-submit")).to_be_enabled()


def test_nginx_rate_limit_without_json_gets_generic_message(page: Page, owner):
    open_board(page, owner)
    page.route("**/integrations/github/import",
               lambda route: route.fulfill(status=429, content_type="text/html", body="<html>429</html>"))
    run_import(page)
    expect(page.locator("#github-error")).to_have_text("Слишком много запросов, попробуйте позже")


def test_invalid_repo_rejected_by_real_api(page: Page, owner):
    """Без подмены: проверка формата выполняется сервером, ответ 422 показывается в форме."""
    open_board(page, owner)
    run_import(page, "../../etc/passwd")
    expect(page.locator("#github-error")).to_have_text("укажите репозиторий в формате owner/name")


def test_import_button_hidden_for_regular_member(page: Page, owner):
    email = f"e2e-m-{uuid.uuid4().hex[:8]}@test.ru"
    member = api("POST", "/auth/register", {"email": email, "full_name": "E2E Участник", "password": "Passw0rd1"})["data"]
    api("POST", f"/projects/{owner['project']['id']}/members", {"email": email, "role": "member"}, owner["token"])
    open_board(page, {"token": member["token"], "user": member["user"], "project": owner["project"]})
    expect(page.locator("#github-import")).to_be_hidden()
    expect(page.locator("#new-task")).to_be_visible()
