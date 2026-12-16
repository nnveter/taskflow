-- TaskFlow: расширение данных проекта (Практическое занятие №10)
-- Метки задач, журнал активности, полнотекстовый поиск, денормализованная статистика.

CREATE TABLE labels (
    id         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id UUID        NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    name       VARCHAR(40) NOT NULL,
    color      CHAR(7)     NOT NULL DEFAULT '#6b7280' CHECK (color ~ '^#[0-9a-fA-F]{6}$'),
    UNIQUE (project_id, name)
);

CREATE TABLE task_labels (
    task_id  UUID NOT NULL REFERENCES tasks (id) ON DELETE CASCADE,
    label_id UUID NOT NULL REFERENCES labels (id) ON DELETE CASCADE,
    PRIMARY KEY (task_id, label_id)
);
CREATE INDEX task_labels_label_idx ON task_labels (label_id);

CREATE TABLE activity_log (
    id         BIGSERIAL PRIMARY KEY,
    project_id UUID        NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    user_id    UUID        REFERENCES users (id) ON DELETE SET NULL,
    action     VARCHAR(40) NOT NULL,
    entity_id  UUID,
    payload    JSONB       NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX activity_project_time_idx ON activity_log (project_id, created_at DESC);

-- Полнотекстовый поиск по задачам (русская морфология)
ALTER TABLE tasks ADD COLUMN search_tsv tsvector
    GENERATED ALWAYS AS (
        setweight(to_tsvector('russian', coalesce(title, '')), 'A') ||
        setweight(to_tsvector('russian', coalesce(description, '')), 'B')
    ) STORED;
CREATE INDEX tasks_search_idx ON tasks USING GIN (search_tsv);

-- Денормализация: счётчики задач по статусам в отдельной таблице,
-- поддерживаются триггером — дашборд не делает COUNT по всей таблице tasks.
CREATE TABLE project_stats (
    project_id  UUID PRIMARY KEY REFERENCES projects (id) ON DELETE CASCADE,
    todo        INTEGER NOT NULL DEFAULT 0,
    in_progress INTEGER NOT NULL DEFAULT 0,
    review      INTEGER NOT NULL DEFAULT 0,
    done        INTEGER NOT NULL DEFAULT 0
);

CREATE FUNCTION project_stats_apply(p UUID, s task_status, delta INTEGER) RETURNS void AS $$
BEGIN
    INSERT INTO project_stats (project_id) VALUES (p) ON CONFLICT DO NOTHING;
    EXECUTE format('UPDATE project_stats SET %I = %I + $1 WHERE project_id = $2', s, s)
        USING delta, p;
END;
$$ LANGUAGE plpgsql;

CREATE FUNCTION tasks_stats_trigger() RETURNS trigger AS $$
BEGIN
    IF TG_OP IN ('UPDATE', 'DELETE') THEN
        PERFORM project_stats_apply(OLD.project_id, OLD.status, -1);
    END IF;
    IF TG_OP IN ('INSERT', 'UPDATE') THEN
        PERFORM project_stats_apply(NEW.project_id, NEW.status, 1);
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER tasks_stats AFTER INSERT OR DELETE OR UPDATE OF status, project_id ON tasks
    FOR EACH ROW EXECUTE FUNCTION tasks_stats_trigger();

-- Роль только для чтения (для аналитики/бэкапов) — принцип наименьших привилегий
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'taskflow_readonly') THEN
        CREATE ROLE taskflow_readonly NOLOGIN;
    END IF;
END $$;
GRANT SELECT ON ALL TABLES IN SCHEMA public TO taskflow_readonly;
REVOKE SELECT ON users FROM taskflow_readonly;
GRANT SELECT (id, email, full_name, role, created_at) ON users TO taskflow_readonly;
