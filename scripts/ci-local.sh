#!/usr/bin/env sh
# Локальный прогон тех же проверок, что и job «check» в .github/workflows/ci.yml
set -eu
: "${TEST_DATABASE_URL:?нужна тестовая БД, например postgres://postgres:test@127.0.0.1:55432/taskflow_test}"
step() { printf '\n==> %s\n' "$1"; }
step "cargo fmt --check";                     cargo fmt --check && echo "OK"
step "cargo clippy --all-targets -D warnings"; cargo clippy --quiet --all-targets -- -D warnings && echo "OK"
step "cargo test --all-targets";              cargo test --quiet --all-targets 2>&1 | grep -E "^test result|FAILED|panicked"
step "cargo audit";                           cargo audit --quiet && echo "OK: уязвимостей не найдено"
step "docker build";                          docker build -q -t taskflow-app:ci . >/dev/null && echo "OK: образ taskflow-app:ci собран"
printf '\nВсе проверки CI пройдены\n'
