-- TaskFlow: интеграция с внешними трекерами (Контрольная работа 4, импорт issues из GitHub).
-- Миграция только добавляет таблицы. Предыдущая версия приложения их не использует,
-- поэтому обе версии работают с одной БД одновременно (требование blue-green, КР3).

-- Связь задачи TaskFlow с объектом во внешней системе: обеспечивает идемпотентность
-- повторного импорта (задача обновляется, а не дублируется) и ссылку на источник.
CREATE TABLE task_external_refs (
    task_id     UUID PRIMARY KEY REFERENCES tasks (id) ON DELETE CASCADE,
    project_id  UUID         NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    source      VARCHAR(20)  NOT NULL CHECK (source IN ('github')),
    external_id VARCHAR(200) NOT NULL,             -- owner/repo#номер
    url         TEXT         NOT NULL,
    remote_updated_at TIMESTAMPTZ NOT NULL,        -- updated_at из GitHub: пропуск неизменённых
    synced_at   TIMESTAMPTZ  NOT NULL DEFAULT now(),
    UNIQUE (project_id, source, external_id)
);

-- Состояние синхронизации репозитория: ETag первой страницы для условных запросов
-- (ответ 304 не расходует лимит GitHub API) и итог последнего импорта.
CREATE TABLE github_sync_state (
    project_id     UUID         NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    repo           VARCHAR(140) NOT NULL,
    state_filter   VARCHAR(6)   NOT NULL CHECK (state_filter IN ('open', 'closed', 'all')),
    etag           TEXT,
    last_synced_at TIMESTAMPTZ  NOT NULL DEFAULT now(),
    last_result    JSONB        NOT NULL DEFAULT '{}'::jsonb,
    PRIMARY KEY (project_id, repo, state_filter)
);

GRANT SELECT ON task_external_refs, github_sync_state TO taskflow_readonly;
