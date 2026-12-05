-- Схема из SPEC §4 (дословно).

CREATE TYPE difficulty AS ENUM ('Easy', 'Medium', 'Hard');
CREATE TYPE help_kind  AS ENUM ('None', 'Notes', 'Solution');

CREATE TABLE patterns (
  id         SERIAL PRIMARY KEY,
  name       TEXT NOT NULL UNIQUE,
  sort_order INT  NOT NULL
);

CREATE TABLE problems (
  number     INT PRIMARY KEY,              -- номер задачи на LeetCode
  title      TEXT NOT NULL,
  difficulty difficulty NOT NULL,
  pattern_id INT NOT NULL REFERENCES patterns(id),
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE attempts (
  id         BIGSERIAL PRIMARY KEY,
  problem    INT  NOT NULL REFERENCES problems(number) ON DELETE CASCADE,
  solved_on  DATE NOT NULL,                -- локальная дата пользователя
  minutes    INT  NOT NULL CHECK (minutes >= 0),
  help       help_kind NOT NULL,
  note       TEXT,                         -- «Trigger → tool», необязательно
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX ON attempts (problem, solved_on, id);

CREATE TABLE settings (                    -- ровно одна строка, id = 1
  id                 INT PRIMARY KEY CHECK (id = 1),
  limit_easy         INT     NOT NULL DEFAULT 15,
  limit_medium       INT     NOT NULL DEFAULT 25,
  limit_hard         INT     NOT NULL DEFAULT 30,
  min_interval       INT     NOT NULL DEFAULT 3,
  reset_interval     INT     NOT NULL DEFAULT 2,
  clean_multiplier   NUMERIC NOT NULL DEFAULT 3.5,
  max_interval       INT     NOT NULL DEFAULT 60,
  slow_multiplier    NUMERIC NOT NULL DEFAULT 1.5,
  notes_divider      NUMERIC NOT NULL DEFAULT 3.5,
  max_repeats_per_day INT    NOT NULL DEFAULT 8,
  new_per_day        INT     NOT NULL DEFAULT 2,
  soon_days          INT     NOT NULL DEFAULT 2,
  goal_total         INT     NOT NULL DEFAULT 250,
  timezone           TEXT    NOT NULL DEFAULT 'UTC'
);

-- Паттерны по умолчанию (SPEC, приложение B), в этом порядке.
INSERT INTO patterns (name, sort_order) VALUES
  ('Arrays & hashing', 1),
  ('Sorting', 2),
  ('Two pointers', 3),
  ('Sliding window', 4),
  ('Prefix sum', 5),
  ('Binary search', 6),
  ('Stack / monotonic stack', 7),
  ('Linked list', 8),
  ('Tree DFS', 9),
  ('Tree BFS', 10),
  ('BST', 11),
  ('Heap / Top-K', 12),
  ('Backtracking', 13),
  ('Graph DFS/BFS', 14),
  ('Topological sort', 15),
  ('Union-Find', 16),
  ('Shortest path', 17),
  ('Intervals', 18),
  ('Greedy', 19),
  ('DP 1D', 20),
  ('DP 2D', 21),
  ('Bit manipulation', 22),
  ('Math', 23),
  ('Matrix / simulation', 24),
  ('Trie', 25);
