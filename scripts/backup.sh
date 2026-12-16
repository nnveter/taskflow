#!/usr/bin/env sh
# Резервное копирование БД TaskFlow: сжатый дамп + ротация (хранится KEEP последних копий).
# Пример cron: 0 3 * * * cd /opt/taskflow && ./scripts/backup.sh
set -eu
KEEP="${KEEP:-7}"
STAMP="$(date +%Y%m%d_%H%M%S)"
FILE="taskflow_${STAMP}.sql.gz"

docker compose exec -T db sh -c "pg_dump -U taskflow -d taskflow --no-owner --clean --if-exists | gzip > /backups/${FILE}"
echo "Создана копия deploy/backups/${FILE} ($(du -h "deploy/backups/${FILE}" | cut -f1))"

# Ротация: удаляем всё, кроме KEEP последних
ls -1t deploy/backups/taskflow_*.sql.gz | tail -n +"$((KEEP + 1))" | xargs -r rm -f
echo "Хранится копий: $(ls -1 deploy/backups/taskflow_*.sql.gz | wc -l)"
