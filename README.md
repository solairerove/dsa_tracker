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

Тесты не требуют БД.

### Запросы sqlx и `.sqlx`

Макросы `sqlx::query!` проверяются по БД на этапе компиляции. Для сборки без БД (Docker,
Railway) в репозитории лежит `.sqlx/`. После изменения запросов или миграций:

```sh
cargo install sqlx-cli --no-default-features --features rustls,postgres   # один раз
sqlx migrate run                 # с DATABASE_URL из .env
cargo sqlx prepare               # обновить .sqlx/, закоммитить
```

Сборка без БД: `SQLX_OFFLINE=true cargo build`. Образ: `docker build .`.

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

Через [Railway CLI](https://docs.railway.com/guides/cli) и `pg_dump` (версия клиента не ниже
версии сервера):

```sh
railway login && railway link        # выбрать проект
railway run --service Postgres -- sh -c 'pg_dump --format=custom "$DATABASE_PUBLIC_URL"' \
  > dsa_$(date +%F).dump
```

Если локального `pg_dump` нужной версии нет — через Docker:

```sh
railway run --service Postgres -- sh -c \
  'docker run --rm postgres:17 pg_dump --format=custom "$DATABASE_PUBLIC_URL"' > dsa_$(date +%F).dump
```

Восстановление: `pg_restore --clean --no-owner -d "$DATABASE_URL" dsa_YYYY-MM-DD.dump`.
