#!/usr/bin/env sh
# Восстановление БД из резервной копии: ./scripts/restore.sh deploy/backups/taskflow_YYYYmmdd_HHMMSS.sql.gz
set -eu
[ $# -eq 1 ] || { echo "Использование: $0 <файл.sql.gz>"; exit 1; }
[ -f "$1" ] || { echo "Файл $1 не найден"; exit 1; }
gunzip -c "$1" | docker compose exec -T db psql -U taskflow -d taskflow -v ON_ERROR_STOP=1 -q > /dev/null
echo "БД восстановлена из $1"

# Дамп с --clean пересоздаёт таблицы, а соединения пула приложения хранят
# подготовленные запросы к старым объектам («cached plan must not change result type»).
# Перезапуск приложения сбрасывает пул соединений.
HTTPS_PORT=$(sed -n 's/^HTTPS_PORT=//p' .env 2>/dev/null | tr -d '\r')
COLOR=$(sed -n 's/^# active_color=//p' deploy/nginx/upstream/active.conf)
docker compose restart "app-$COLOR"
for _ in $(seq 1 30); do
  if curl -ksf "https://localhost:${HTTPS_PORT:-8443}/health" >/dev/null 2>&1; then
    echo "Приложение (app-$COLOR) перезапущено и готово к работе"; exit 0
  fi
  sleep 2
done
echo "Приложение не поднялось после восстановления" >&2
exit 1
