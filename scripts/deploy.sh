#!/usr/bin/env sh
# Blue-green деплой TaskFlow без простоя.
#
#   ./scripts/deploy.sh                 собрать текущий код и выкатить на неактивный цвет
#   ./scripts/deploy.sh --image IMAGE   выкатить готовый образ (например, из ghcr.io)
#   ./scripts/deploy.sh rollback        вернуть трафик на предыдущий цвет
#   ./scripts/deploy.sh status          показать активный цвет и реплики
#
# Порядок: бэкап БД → сборка → запуск нового цвета (2 реплики) → ожидание healthy →
# смоук-тест из сети nginx → переключение upstream + nginx reload → контроль →
# выдержка на завершение запросов → остановка старого цвета (остаётся для отката).
# Если новый цвет не прошёл проверки, он останавливается, а трафик так и идёт
# на старый цвет. Пользователи сбой не замечают.
set -eu
cd "$(dirname "$0")/.."

UPSTREAM_DIR=deploy/nginx/upstream
UPSTREAM_FILE="$UPSTREAM_DIR/active.conf"
HEALTH_TIMEOUT="${HEALTH_TIMEOUT:-90}"   # с, ожидание готовности нового цвета
DRAIN_SECONDS="${DRAIN_SECONDS:-10}"     # с, выдержка перед остановкой старого цвета
HTTPS_PORT=$(sed -n 's/^HTTPS_PORT=//p' .env 2>/dev/null | tr -d '\r')
PUBLIC_HEALTH="${PUBLIC_HEALTH:-https://localhost:${HTTPS_PORT:-8443}/health}"

log() { printf '%s ==> %s\n' "$(date +%H:%M:%S)" "$*"; }
err() { printf '%s !!! %s\n' "$(date +%H:%M:%S)" "$*" >&2; }

active_color() { sed -n 's/^# active_color=//p' "$UPSTREAM_FILE" 2>/dev/null || true; }
other() { [ "$1" = blue ] && echo green || echo blue; }

write_upstream() { # атомарная замена файла: запись во временный файл + rename
  tmp="$UPSTREAM_DIR/.active.conf.tmp"
  cat > "$tmp" <<CONF
# Сгенерировано scripts/deploy.sh — не редактировать вручную
# active_color=$1
upstream taskflow_app {
    zone taskflow_app 64k;
    server app-$1:8080 max_fails=2 fail_timeout=5s;
    keepalive 16;
}
CONF
  mv -f "$tmp" "$UPSTREAM_FILE"
}

reload_nginx() {
  docker compose exec -T nginx nginx -t -q && docker compose exec -T nginx nginx -s reload 2>/dev/null
}

wait_healthy() { # все реплики цвета $1 должны стать healthy
  deadline=$(( $(date +%s) + HEALTH_TIMEOUT ))
  while [ "$(date +%s)" -lt "$deadline" ]; do
    ids=$(docker compose ps -q "app-$1")
    total=0; healthy=0
    for id in $ids; do
      total=$((total + 1))
      [ "$(docker inspect -f '{{.State.Health.Status}}' "$id" 2>/dev/null)" = healthy ] && healthy=$((healthy + 1))
    done
    if [ "$total" -gt 0 ] && [ "$healthy" -eq "$total" ]; then
      log "app-$1: готово реплик $healthy/$total"
      return 0
    fi
    sleep 1
  done
  err "app-$1: реплики не стали healthy за ${HEALTH_TIMEOUT} с"
  return 1
}

nginx_running() { [ -n "$(docker compose ps -q --status running nginx)" ]; }

smoke_test() { # запрос к новому цвету изнутри сети nginx — до переключения трафика
  if nginx_running; then
    docker compose exec -T nginx wget -qO- "http://app-$1:8080/health"
  else
    docker compose exec -T "app-$1" curl -fsS http://127.0.0.1:8080/health
  fi
}

switch_to() {
  log "Переключение upstream: app-$2 → app-$1"
  write_upstream "$1"
  if ! nginx_running; then # первый запуск стенда: nginx стартует сразу с новым цветом
    if ! out=$(docker compose up -d nginx 2>&1); then
      err "nginx не запустился:"
      printf '%s
' "$out" | tail -2 >&2
      return 1
    fi
    sleep 2
  elif ! reload_nginx; then
    err "nginx отклонил конфигурацию, возвращаем app-$2"
    write_upstream "$2"; reload_nginx; return 1
  fi
  # reload асинхронный: мастер nginx запускает новые рабочие процессы, а старые
  # дообслуживают свои соединения. Ждём, пока на новые запросы ответит новый цвет
  served=""
  for _ in $(seq 1 20); do
    served=$(curl -ksS "$PUBLIC_HEALTH" | sed -n 's/.*"color":"\([a-z]*\)".*/\1/p')
    [ "$served" = "$1" ] && break
    sleep 0.5
  done
  if [ "$served" != "$1" ]; then
    err "после переключения отвечает цвет '$served', ожидался '$1' — возвращаем app-$2"
    write_upstream "$2"; reload_nginx; return 1
  fi
  log "Трафик обслуживает app-$1 ($(curl -ksS "$PUBLIC_HEALTH"))"
}

status() {
  log "Активный цвет: $(active_color)"
  docker compose ps app-blue app-green --format 'table {{.Name}}\t{{.Image}}\t{{.Status}}'
}

case "${1:-deploy}" in
  status) status; exit 0 ;;
  rollback)
    CUR=$(active_color); PREV=$(other "$CUR")
    log "Откат: app-$CUR → app-$PREV"
    docker compose up -d --no-deps "app-$PREV"
    if ! wait_healthy "$PREV"; then
      docker compose logs --no-log-prefix --tail 2 "app-$PREV" >&2 || true
      docker compose stop "app-$PREV" >/dev/null 2>&1
      err "Откат невозможен: app-$PREV не запускается. Трафик остаётся на app-$CUR"
      exit 1
    fi
    switch_to "$PREV" "$CUR" || { docker compose stop "app-$PREV" >/dev/null 2>&1; exit 1; }
    sleep "$DRAIN_SECONDS"; docker compose stop "app-$CUR"
    log "Откат выполнен"; exit 0 ;;
esac

IMAGE=""
[ "${1:-}" = "--image" ] && IMAGE="${2:?укажите образ}"

CUR=$(active_color); [ -n "$CUR" ] || CUR=green
NEW=$(other "$CUR")
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
log "Активный цвет: $CUR, новая версия будет развёрнута на $NEW"

log "Резервная копия БД перед обновлением"
./scripts/backup.sh

# Неактивный цвет — это ещё и цель отката. Его образ сохраняется, чтобы при
# неудачном деплое вернуть цвет в прежнее состояние, а не оставить дефектный релиз
if docker image inspect "taskflow-app:$NEW" >/dev/null 2>&1; then
  docker tag "taskflow-app:$NEW" "taskflow-app:$NEW-prev"
fi

restore_new_color() {
  docker compose stop "app-$NEW" >/dev/null 2>&1
  if docker image inspect "taskflow-app:$NEW-prev" >/dev/null 2>&1; then
    docker tag "taskflow-app:$NEW-prev" "taskflow-app:$NEW"
    docker compose create --force-recreate "app-$NEW" >/dev/null 2>&1
    log "app-$NEW возвращён к прежнему образу (цель отката сохранена)"
  fi
}

if [ -n "$IMAGE" ]; then
  log "Используется готовый образ $IMAGE"
  docker tag "$IMAGE" "taskflow-app:$NEW"
else
  TAG="$VERSION-$(date +%Y%m%d%H%M%S)"
  log "Сборка образа taskflow-app:$TAG"
  docker build -q -t "taskflow-app:$TAG" . >/dev/null
  docker tag "taskflow-app:$TAG" "taskflow-app:$NEW"
fi

log "Запуск app-$NEW (2 реплики; миграции применяются при старте)"
docker compose up -d --no-deps --force-recreate "app-$NEW"

if ! wait_healthy "$NEW" || ! smoke_test "$NEW"; then
  err "Новая версия не прошла проверки — app-$NEW остановлен, трафик остаётся на app-$CUR"
  docker compose logs --no-log-prefix --tail 2 "app-$NEW" >&2 || true
  restore_new_color
  exit 1
fi
echo

switch_to "$NEW" "$CUR" || { restore_new_color; exit 1; }

log "Выдержка ${DRAIN_SECONDS} с: старые соединения завершают запросы"
sleep "$DRAIN_SECONDS"
if [ -n "$(docker compose ps -q "app-$CUR")" ]; then
  docker compose stop "app-$CUR" >/dev/null
  log "app-$CUR остановлен (контейнеры сохранены для быстрого отката: deploy.sh rollback)"
fi
log "Деплой успешен: активен app-$NEW"
