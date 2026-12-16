-- TaskFlow 0.2.4: исправление удаления проекта, в котором есть задачи.
-- При DELETE FROM projects задачи удаляются каскадно, и триггер статистики вызывал
-- project_stats_apply(..., -1). Функция сначала вставляла строку project_stats для
-- уже удалённого проекта, и операция падала с нарушением внешнего ключа.
-- Строку статистики нужно создавать только при увеличении счётчика. Если при
-- уменьшении строки нет, обновлять нечего. Функция заменяется без изменения схемы,
-- поэтому предыдущая версия приложения с ней совместима.
CREATE OR REPLACE FUNCTION project_stats_apply(p UUID, s task_status, delta INTEGER) RETURNS void AS $$
BEGIN
    IF delta > 0 THEN
        INSERT INTO project_stats (project_id) VALUES (p) ON CONFLICT DO NOTHING;
    END IF;
    EXECUTE format('UPDATE project_stats SET %I = %I + $1 WHERE project_id = $2', s, s)
        USING delta, p;
END;
$$ LANGUAGE plpgsql;
