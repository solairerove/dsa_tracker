-- Slow удалён: превышение лимита времени — Reset. Для Hard — отдельный множитель Clean.
ALTER TABLE settings DROP COLUMN slow_multiplier;
ALTER TABLE settings ADD COLUMN clean_multiplier_hard NUMERIC NOT NULL DEFAULT 2.5;
