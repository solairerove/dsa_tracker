-- Режимы: Обучение (learn, поля settings без префикса) и Подготовка (sprint, поля sprint_*).
ALTER TABLE settings
  ADD COLUMN mode TEXT NOT NULL DEFAULT 'learn' CHECK (mode IN ('learn', 'sprint')),
  ADD COLUMN sprint_max_interval INT NOT NULL DEFAULT 45,
  ADD COLUMN sprint_clean_multiplier NUMERIC NOT NULL DEFAULT 2.5,
  ADD COLUMN sprint_clean_multiplier_hard NUMERIC NOT NULL DEFAULT 2.0,
  ADD COLUMN sprint_max_repeats_per_day INT NOT NULL DEFAULT 10,
  ADD COLUMN sprint_new_per_day INT NOT NULL DEFAULT 0;

-- Новые дефолты профиля Обучения; текущие значения обновляются, только если равны старым дефолтам.
ALTER TABLE settings ALTER COLUMN max_interval SET DEFAULT 180;
ALTER TABLE settings ALTER COLUMN max_repeats_per_day SET DEFAULT 5;
ALTER TABLE settings ALTER COLUMN new_per_day SET DEFAULT 1;
UPDATE settings SET max_interval = 180 WHERE max_interval = 60;
UPDATE settings SET max_repeats_per_day = 5 WHERE max_repeats_per_day = 8;
UPDATE settings SET new_per_day = 1 WHERE new_per_day = 2;

-- Режим, в котором записана попытка. Только для истории; в расписании не участвует.
ALTER TABLE attempts
  ADD COLUMN mode TEXT NOT NULL DEFAULT 'learn' CHECK (mode IN ('learn', 'sprint'));
