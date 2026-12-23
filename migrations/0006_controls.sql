-- Контрольные задачи (SPEC §5б): 'control' не участвует в ротации, по нему оценивается топик.
ALTER TABLE problems
  ADD COLUMN kind TEXT NOT NULL DEFAULT 'list' CHECK (kind IN ('list', 'control'));
