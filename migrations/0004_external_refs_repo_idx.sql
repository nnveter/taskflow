-- TaskFlow 0.2.2: индекс под выборку уже импортированных issues репозитория
-- (WHERE project_id = $1 AND source = 'github' AND split_part(external_id, '#', 1) = $2).
-- Миграция только добавляет объект: версия 0.2.1 продолжает работать с этой схемой,
-- что проверено откатом 0.2.2 → 0.2.1 (КР3).
CREATE INDEX task_external_refs_repo_idx
    ON task_external_refs (project_id, source, split_part(external_id, '#', 1));
