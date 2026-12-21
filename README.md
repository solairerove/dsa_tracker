# dsa_tracker

Персональный трекер LeetCode с интервальным повторением. Rust (axum + sqlx + Postgres),
askama + htmx, один бинарник. Спецификация — [`SPEC.md`](SPEC.md).

## Локальный запуск

Нужны Rust (stable) и Docker.

```sh
docker compose up -d --wait          # Postgres 17 на localhost:5432 (dsa/dsa/dsa)
cp .env.example .env                 # и поправить APP_PASSWORD, SESSION_SECRET
sed -i '' "s/^SESSION_SECRET=.*/SESSION_SECRET=$(openssl rand -hex 32)/" .env   # macOS
set -a; . ./.env; set +a
cargo run
```

Открыть <http://localhost:8080> → страница входа. Миграции применяются при старте сами,
строка настроек создаётся с `timezone = APP_TZ`.

> Cookie сессии ставится с `Secure`. Chrome и Firefox принимают её на `http://localhost`,
> Safari — нет: локально проверяйте в Chrome/Firefox.

Проверки перед коммитом:

```sh
cargo fmt && cargo clippy -- -D warnings && cargo test
```

Тесты не требуют БД; тесты с БД — `docker compose up -d --wait && cargo test -- --include-ignored`.

### Запросы sqlx и `.sqlx`

Макросы `sqlx::query!` проверяются по БД на этапе компиляции. Для сборки без БД (Docker,
Railway) в репозитории лежит `.sqlx/`. После изменения запросов или миграций:

```sh
cargo install sqlx-cli --no-default-features --features rustls,postgres   # один раз
sqlx migrate run                 # с DATABASE_URL из .env
cargo sqlx prepare               # обновить .sqlx/, закоммитить
```

Сборка без БД: `SQLX_OFFLINE=true cargo build`. Образ: `docker build .`.

### Проверка вёрстки (скриншоты)

Только для локальной разработки: Python и Playwright в образ и сборку не попадают.

```sh
python3 -m venv tools/.venv                               # один раз
tools/.venv/bin/pip install -r tools/requirements.txt
tools/.venv/bin/playwright install webkit chromium
# в другом терминале должно работать приложение (cargo run)
tools/.venv/bin/python tools/screenshots.py               # --problem 560, --width 360, --base http://localhost:8080
```

С `uv`: `uv venv tools/.venv && uv pip install -p tools/.venv -r tools/requirements.txt`.

Снимает экраны в WebKit (iPhone 13) и Chromium (360px) в `tools/screenshots/<движок>-<экран>.png`
и печатает страницы с горизонтальной прокруткой (тогда код выхода 1). Пароль берётся из
`APP_PASSWORD` или `.env`; данные не меняются.

## Переменные окружения

| Переменная | Обязательна | Описание |
|---|---|---|
| `DATABASE_URL` | да | строка подключения к Postgres |
| `PORT` | нет (8080) | слушаем `0.0.0.0:$PORT`; Railway задаёт сам |
| `APP_PASSWORD` | да | пароль входа |
| `SESSION_SECRET` | да | ключ подписи cookie, ≥ 32 байт (`openssl rand -hex 32`). Смена разлогинивает всех |
| `APP_TZ` | нет (`UTC`) | часовой пояс IANA по умолчанию, напр. `Asia/Ho_Chi_Minh`. Неизвестный — ошибка при старте. Используется только при первом создании настроек, дальше меняется в «Настройках» |
| `RUST_LOG` | нет | уровень логов, по умолчанию `info,sqlx=warn` |

## Деплой на Railway

1. Репозиторий на GitHub → **New Project → Deploy from GitHub repo**. Railway соберёт
   образ по `Dockerfile`.
2. В проект добавить **PostgreSQL**. В переменные сервиса приложения:
   `DATABASE_URL = ${{Postgres.DATABASE_URL}}` (ссылка на переменную Postgres-сервиса).
3. Задать `APP_PASSWORD`, `SESSION_SECRET` (`openssl rand -hex 32`), `APP_TZ`.
   `PORT` не задавать — Railway выставит его сам.
4. Миграции применяются при старте (`sqlx::migrate!()`), отдельный шаг не нужен.
5. Settings → **Healthcheck Path**: `/healthz`. Settings → Networking → **Generate Domain**.

## Бэкап

### Простой бэкап — `/export.json`

«Настройки» → «Резервная копия» (или <https://ваш-домен/export.json>) отдаёт
`dsa_tracker_YYYY-MM-DD.json`: паттерны, задачи (со slug), попытки (с режимом) и настройки
(включая режим и профиль «Подготовки»). Восстановление — «Настройки» → «Резервная копия» →
загрузить файл → превью («добавится N попыток, M новых задач, K дублей пропущено, новые
паттерны») → «Импортировать». Дубли пропускаются, повторный импорт своего бэкапа даёт 0 новых.
Чекбокс «Также восстановить настройки» по умолчанию выключен; старые экспорты (без
`format_version`) тоже принимаются.

### Полный бэкап — `pg_dump` через Railway CLI

Нужен [Railway CLI](https://docs.railway.com/guides/cli) и `pg_dump` не ниже версии сервера (17).

```sh
railway login && railway link        # выбрать проект и окружение
railway connect Postgres             # psql-оболочка к базе, чтобы быстро посмотреть данные
```

Дамп — через публичный URL базы:

```sh
railway run --service Postgres -- sh -c 'pg_dump --format=custom "$DATABASE_PUBLIC_URL"' \
  > dsa_$(date +%F).dump
```

Если локального `pg_dump` нужной версии нет — через Docker:

```sh
railway run --service Postgres -- sh -c \
  'docker run --rm postgres:17 pg_dump --format=custom "$DATABASE_PUBLIC_URL"' > dsa_$(date +%F).dump
```

### Восстановление

В пустую или существующую базу (`--clean` пересоздаёт объекты из дампа):

```sh
# локально (docker compose up -d --wait)
pg_restore --clean --if-exists --no-owner -d postgres://dsa:dsa@localhost:5432/dsa dsa_YYYY-MM-DD.dump

# в Railway
railway run --service Postgres -- sh -c \
  'pg_restore --clean --if-exists --no-owner -d "$DATABASE_PUBLIC_URL" dsa_YYYY-MM-DD.dump'
```

Из JSON: `docker compose up -d`, запустить приложение (миграции создадут схему и паттерны),
«Настройки» → «Резервная копия» → выбрать `dsa_tracker_….json`.
