"""Наполняет TaskFlow демонстрационными данными через публичный API.

Использование: python scripts/seed.py [BASE_URL]
"""
import json
import ssl
import sys
import urllib.error
import urllib.request
from datetime import date, timedelta

def _https_port():
    """HTTPS_PORT из окружения или .env (по умолчанию 8443)."""
    import os
    from pathlib import Path
    env = Path(__file__).resolve().parent.parent / ".env"
    for line in env.read_text(encoding="utf-8").splitlines() if env.exists() else []:
        if line.startswith("HTTPS_PORT=") and line.split("=", 1)[1].strip():
            return line.split("=", 1)[1].strip()
    return os.environ.get("HTTPS_PORT", "8443")


BASE = (sys.argv[1] if len(sys.argv) > 1 else f"https://localhost:{_https_port()}") + "/api/v1"
PASSWORD = "Demo12345"
CTX = ssl.create_default_context()
CTX.check_hostname = False
CTX.verify_mode = ssl.CERT_NONE  # самоподписанный сертификат локального стенда

USERS = [
    ("salnikov@taskflow.local", "Сальников Илья"),
    ("petrova@taskflow.local", "Петрова Анна"),
    ("kuznetsov@taskflow.local", "Кузнецов Дмитрий"),
    ("orlova@taskflow.local", "Орлова Мария"),
    ("smirnov@taskflow.local", "Смирнов Павел"),
]
MEMBER_ROLES = ["manager", "member", "member", "viewer"]


def call(method, path, token=None, body=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(BASE + path, data=data, method=method)
    req.add_header("Content-Type", "application/json")
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(req, context=CTX) as res:
            raw = res.read()
            return json.loads(raw) if raw else None
    except urllib.error.HTTPError as err:
        raise RuntimeError(f"{method} {path}: {err.code} {err.read().decode()}") from err


def auth(email, name):
    try:
        res = call("POST", "/auth/register", body={"email": email, "full_name": name, "password": PASSWORD})
    except RuntimeError as err:
        if "409" not in str(err):
            raise
        res = call("POST", "/auth/login", body={"email": email, "password": PASSWORD})
    return res["data"]["token"], res["data"]["user"]["id"]


def main():
    accounts = [auth(email, name) for email, name in USERS]
    owner_token = accounts[0][0]
    ids = [uid for _, uid in accounts]
    today = date.today()

    project = call("POST", "/projects", owner_token, {
        "name": "Интернет-магазин «Книжная лавка»",
        "description": "Разработка веб-приложения книжного магазина: каталог, корзина, оплата, личный кабинет",
    })["data"]
    pid = project["id"]
    for (email, _), role in zip(USERS[1:], MEMBER_ROLES):
        call("POST", f"/projects/{pid}/members", owner_token, {"email": email, "role": role})

    tasks = [
        ("Согласовать требования с заказчиком", "done", "high", 1, -10),
        ("Спроектировать схему базы данных", "done", "high", 2, -6),
        ("Настроить CI/CD пайплайн", "done", "medium", 0, -3),
        ("Реализовать API каталога книг", "review", "high", 2, 2),
        ("Сверстать страницу карточки товара", "in_progress", "medium", 1, 4),
        ("Интеграция с платёжным шлюзом", "in_progress", "critical", 2, 1),
        ("Написать интеграционные тесты корзины", "todo", "medium", 3, 7),
        ("Подготовить нагрузочное тестирование", "todo", "low", 3, 12),
        ("Исправить ошибку пагинации в поиске", "todo", "critical", 1, -1),
        ("Настроить мониторинг и алерты", "todo", "high", 0, 9),
        ("Оптимизировать изображения обложек", "todo", "low", None, None),
    ]
    for title, status, priority, who, due in tasks:
        body = {"title": title, "priority": priority,
                "description": f"Задача проекта: {title.lower()}.",
                "assignee_id": ids[who] if who is not None else None,
                "due_date": (today + timedelta(days=due)).isoformat() if due is not None else None}
        task = call("POST", f"/projects/{pid}/tasks", owner_token, body)["data"]
        if status != "todo":
            call("PATCH", f"/tasks/{task['id']}", owner_token, {"status": status})
        if title.startswith("Интеграция"):
            call("POST", f"/tasks/{task['id']}/comments", accounts[2][0], {"body": "Получил тестовые ключи от банка, начинаю интеграцию."})
            call("POST", f"/tasks/{task['id']}/comments", owner_token, {"body": "Отлично! Не забудь про обработку возвратов."})

    second = call("POST", "/projects", owner_token, {
        "name": "Мобильное приложение доставки", "description": "MVP приложения для курьерской службы"})["data"]
    for title in ["Исследование конкурентов", "Прототип экранов в Figma", "Выбор технологического стека"]:
        call("POST", f"/projects/{second['id']}/tasks", owner_token, {"title": title})
    call("POST", "/projects", owner_token, {"name": "Внутренний портал кафедры", "description": "Портал для публикации расписания и новостей"})

    print(f"Готово. Вход: {USERS[0][0]} / {PASSWORD}; проект {pid}")


if __name__ == "__main__":
    main()
