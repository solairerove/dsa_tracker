//! Тесты импорта JSON с БД. Нужен Postgres:
//! `docker compose up -d && cargo test -- --include-ignored`

mod common;

use dsa_tracker::import::{ImportData, PlanError, apply_import, parse_json, plan_import};
use dsa_tracker::repo::{load_problem_states, load_settings};
use sqlx::PgPool;

const OLD_EXPORT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/old_export.json"
));

/// Строку настроек создаёт приложение при старте, не миграция.
async fn init(pool: &PgPool) {
    sqlx::query!("INSERT INTO settings (id) VALUES (1) ON CONFLICT (id) DO NOTHING")
        .execute(pool)
        .await
        .unwrap();
}

fn parse(json: &str) -> ImportData {
    parse_json(json.as_bytes()).unwrap_or_else(|e| panic!("{e:?}"))
}

async fn count(pool: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn imported_schedule_matches_fixture(pool: PgPool) {
    init(&pool).await;
    let data = common::fixture();
    let plan = apply_import(&pool, &data, false).await.unwrap();
    assert_eq!(plan.new_attempts, data.attempts.len());
    assert_eq!(plan.duplicates, 0);

    let want = common::load_snapshot();
    let settings = load_settings(&pool).await.unwrap();
    let states = load_problem_states(&pool, &settings).await.unwrap();
    assert_eq!(states.len(), want.len());

    let mut total = 0;
    for st in &states {
        let want = &want[&st.number];
        assert_eq!(st.attempts.len(), want.len(), "#{}", st.number);
        for ((a, step), snap) in st.attempts.iter().zip(&st.steps).zip(want) {
            total += 1;
            assert_eq!(
                (
                    a.solved_on.to_string(),
                    format!("{:?}", step.grade),
                    step.prev,
                    step.interval,
                    step.due.to_string()
                ),
                (
                    snap.date.clone(),
                    snap.grade.clone(),
                    snap.prev,
                    snap.interval,
                    snap.due.clone()
                ),
                "#{}",
                st.number
            );
        }
    }
    assert_eq!(total, data.attempts.len());
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn reimport_adds_nothing(pool: PgPool) {
    init(&pool).await;
    let data = common::fixture();
    apply_import(&pool, &data, false).await.unwrap();
    let attempts = count(&pool, "attempts").await;

    let preview = plan_import(&pool, &data, false).await.unwrap();
    assert_eq!(preview.new_attempts, 0);
    assert_eq!(preview.new_problems, 0);
    assert!(preview.new_patterns.is_empty());
    assert_eq!(preview.duplicates, data.attempts.len());

    let plan = apply_import(&pool, &data, false).await.unwrap();
    assert_eq!(plan.new_attempts, 0);
    assert_eq!(plan.duplicates, data.attempts.len());
    assert_eq!(count(&pool, "attempts").await, attempts);
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn unknown_pattern_goes_to_end(pool: PgPool) {
    init(&pool).await;
    let max: i32 = sqlx::query_scalar("SELECT max(sort_order) FROM patterns")
        .fetch_one(&pool)
        .await
        .unwrap();
    let data = parse(
        r#"{"patterns":[{"id":7,"name":"Brand New"},{"id":8,"name":"Other New"},{"id":9,"name":"Sorting"}],
            "problems":[{"number":1,"title":"Two Sum","difficulty":"Easy","pattern_id":7},
                        {"number":2,"title":"X","difficulty":"Hard","pattern_id":8}],
            "attempts":[{"problem":1,"solved_on":"2026-08-03","minutes":4,"help":"None"},
                        {"problem":2,"solved_on":"2026-08-04","minutes":40,"help":"Notes"}]}"#,
    );
    let plan = apply_import(&pool, &data, false).await.unwrap();
    assert_eq!(plan.new_patterns, ["Brand New", "Other New"]);
    let order: Vec<(String, i32)> = sqlx::query_as(
        "SELECT name, sort_order FROM patterns WHERE sort_order > $1 ORDER BY sort_order",
    )
    .bind(max)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        order,
        [
            ("Brand New".to_string(), max + 1),
            ("Other New".to_string(), max + 2)
        ]
    );
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn broken_json_is_error_and_writes_nothing(pool: PgPool) {
    init(&pool).await;
    for bad in [&b"{\"attempts\": [{"[..], b"not json at all", b"[]", b""] {
        let errs = parse_json(bad).unwrap_err();
        assert!(!errs.is_empty());
        assert!(errs.iter().all(|e| !e.is_empty()));
    }
    let bad_date = br#"{"patterns":[{"id":1,"name":"A"}],
        "problems":[{"number":1,"title":"T","difficulty":"Easy","pattern_id":1}],
        "attempts":[{"problem":1,"solved_on":"31.31.2026","minutes":1,"help":"None"}]}"#;
    assert_eq!(parse_json(bad_date).unwrap_err().len(), 1);
    assert_eq!(count(&pool, "attempts").await, 0);
    assert_eq!(count(&pool, "problems").await, 0);
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn invalid_data_rolls_back_everything(pool: PgPool) {
    init(&pool).await;
    // Попытка задачи #99, которой нет ни в файле, ни в базе: ничего не пишется,
    // включая новый паттерн из того же файла.
    let data = parse(
        r#"{"patterns":[{"id":1,"name":"Brand New"}],
            "problems":[{"number":1,"title":"T","difficulty":"Easy","pattern_id":1}],
            "attempts":[{"problem":1,"solved_on":"2026-08-03","minutes":4,"help":"None"},
                        {"problem":99,"solved_on":"2026-08-04","minutes":4,"help":"None"}]}"#,
    );
    let err = apply_import(&pool, &data, false).await.unwrap_err();
    assert!(
        matches!(err, PlanError::Invalid(ref e) if e[0].contains("#99")),
        "{err:?}"
    );
    assert_eq!(count(&pool, "attempts").await, 0);
    assert_eq!(count(&pool, "problems").await, 0);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM patterns WHERE name = 'Brand New'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn identical_attempts_within_file_are_kept(pool: PgPool) {
    init(&pool).await;
    let data = parse(
        r#"{"patterns":[{"id":1,"name":"Sorting"}],
            "problems":[{"number":1,"title":"T","difficulty":"Easy","pattern_id":1}],
            "attempts":[{"problem":1,"solved_on":"2026-08-03","minutes":4,"help":"None"},
                        {"problem":1,"solved_on":"2026-08-03","minutes":4,"help":"None"}]}"#,
    );
    assert_eq!(
        apply_import(&pool, &data, false)
            .await
            .unwrap()
            .new_attempts,
        2
    );
    assert_eq!(
        apply_import(&pool, &data, false).await.unwrap().duplicates,
        2
    );
}

/// Старый экспорт: id паттернов файла (901–903) не совпадают с БД, `slow_multiplier` лишний,
/// нет format_version / mode / sprint_*. Две попытки задачи #11 в один день идут в порядке
/// id файла (40, затем 41), хотя в массиве стоят наоборот.
#[sqlx::test]
#[ignore = "needs Postgres"]
async fn old_export_imports_with_file_pattern_ids_and_same_day_order(pool: PgPool) {
    init(&pool).await;
    let data = parse_json(OLD_EXPORT).unwrap();
    assert!(data.legacy);
    let plan = apply_import(&pool, &data, false).await.unwrap();
    assert_eq!(plan.new_attempts, 4);
    assert_eq!(plan.new_problems, 3);
    assert_eq!(plan.new_patterns, ["Legacy Only Pattern"]);

    let pattern_of = |n: i32| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT pt.name FROM problems p JOIN patterns pt ON pt.id = p.pattern_id WHERE p.number = $1",
            )
            .bind(n)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(pattern_of(11).await, "Two pointers");
    assert_eq!(pattern_of(104).await, "Tree DFS");
    assert_eq!(pattern_of(200).await, "Legacy Only Pattern");

    // Порядок внутри дня: сначала Clean 9 мин (id 40) → 3, затем Solution (id 41) → 2.
    let settings = load_settings(&pool).await.unwrap();
    let states = load_problem_states(&pool, &settings).await.unwrap();
    let p11 = states.iter().find(|s| s.number == 11).unwrap();
    assert_eq!(
        p11.attempts.iter().map(|a| a.minutes).collect::<Vec<_>>(),
        [9, 20]
    );
    assert_eq!(
        p11.steps.iter().map(|s| s.interval).collect::<Vec<_>>(),
        [3, 2]
    );
}

/// Две попытки одной задачи в один день: расписание после импорта то же, что до экспорта.
#[sqlx::test]
#[ignore = "needs Postgres"]
async fn same_day_attempts_keep_schedule(pool: PgPool) {
    init(&pool).await;
    let data = parse(
        r#"{"format_version":2,
            "patterns":[{"id":1,"name":"Sorting"}],
            "problems":[{"number":1,"title":"T","difficulty":"Easy","pattern_id":1}],
            "attempts":[{"id":11,"problem":1,"solved_on":"2026-08-03","minutes":20,"help":"Solution"},
                        {"id":12,"problem":1,"solved_on":"2026-08-03","minutes":4,"help":"None"}]}"#,
    );
    apply_import(&pool, &data, false).await.unwrap();
    let settings = load_settings(&pool).await.unwrap();
    let states = load_problem_states(&pool, &settings).await.unwrap();
    // Solution → 2; затем Clean при prev 2 → round(2 × 3.5) = 7.
    assert_eq!(
        states[0]
            .steps
            .iter()
            .map(|s| s.interval)
            .collect::<Vec<_>>(),
        [2, 7]
    );
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn restore_settings_is_optional_and_legacy_gets_migration_rule(pool: PgPool) {
    init(&pool).await;
    let data = parse_json(OLD_EXPORT).unwrap();
    let before = load_settings(&pool).await.unwrap();

    // Без галочки настройки не трогаются.
    apply_import(&pool, &data, false).await.unwrap();
    assert_eq!(load_settings(&pool).await.unwrap(), before);

    // С галочкой: старый бэкап (60/8/2) не возвращает старый потолок.
    let plan = apply_import(&pool, &data, true).await.unwrap();
    assert!(plan.settings_restored);
    let s = load_settings(&pool).await.unwrap();
    assert_eq!(s.schedule.max_interval, 180);
    assert_eq!((s.max_repeats_per_day, s.new_per_day), (5, 1));
    // Отсутствующие ключи (режим, профиль Подготовки) — по умолчанию.
    assert_eq!(s.mode.as_str(), "learn");
    assert_eq!(s.sprint.max_interval, 45);
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn migration_updates_only_old_defaults(pool: PgPool) {
    // sqlx::test уже применил миграции; повторяем UPDATE-часть на строках с разными значениями.
    init(&pool).await;
    let sql = include_str!("../migrations/0005_modes.sql");
    let updates: Vec<&str> = sql
        .lines()
        .filter(|l| l.starts_with("UPDATE settings"))
        .collect();
    assert_eq!(updates.len(), 3);
    // Старые дефолты → новые.
    sqlx::query("UPDATE settings SET max_interval = 60, max_repeats_per_day = 8, new_per_day = 2")
        .execute(&pool)
        .await
        .unwrap();
    for u in &updates {
        sqlx::query(sqlx::AssertSqlSafe(u.to_string()))
            .execute(&pool)
            .await
            .unwrap();
    }
    let s = load_settings(&pool).await.unwrap();
    assert_eq!(
        (
            s.schedule.max_interval,
            s.max_repeats_per_day,
            s.new_per_day
        ),
        (180, 5, 1)
    );
    // Изменённые пользователем (в т.ч. по отдельности) не трогаются.
    sqlx::query("UPDATE settings SET max_interval = 90, max_repeats_per_day = 8, new_per_day = 3")
        .execute(&pool)
        .await
        .unwrap();
    for u in &updates {
        sqlx::query(sqlx::AssertSqlSafe(u.to_string()))
            .execute(&pool)
            .await
            .unwrap();
    }
    let s = load_settings(&pool).await.unwrap();
    assert_eq!(
        (
            s.schedule.max_interval,
            s.max_repeats_per_day,
            s.new_per_day
        ),
        (90, 5, 3)
    );
}

/// Файл с одной задачей #1; `extra` — дополнительные ключи задачи.
fn one_problem(version: u32, extra: &str, attempts: &str) -> String {
    format!(
        r#"{{"format_version":{version},"patterns":[{{"id":1,"name":"A"}}],
            "problems":[{{"number":1,"title":"T","difficulty":"Easy","pattern_id":1{extra}}}],
            "attempts":[{attempts}]}}"#
    )
}

const ATTEMPT: &str = r#"{"problem":1,"solved_on":"2026-08-03","minutes":1,"help":"None"}"#;

async fn kind(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT kind FROM problems WHERE number = 1")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn missing_kind_keeps_existing_one(pool: PgPool) {
    init(&pool).await;
    let waiting = parse(&one_problem(3, r#","kind":"control""#, ""));
    apply_import(&pool, &waiting, false).await.unwrap();
    assert_eq!(kind(&pool).await, "control");
    // Файл версии 2 про тип не знает: ни без попыток, ни с ними он его не сбрасывает.
    for attempts in ["", ATTEMPT] {
        let old = parse(&one_problem(2, "", attempts));
        apply_import(&pool, &old, false).await.unwrap();
        assert_eq!(kind(&pool).await, "control");
    }
    // Явный тип берётся из файла.
    let explicit = parse(&one_problem(3, r#","kind":"list""#, ""));
    apply_import(&pool, &explicit, false).await.unwrap();
    assert_eq!(kind(&pool).await, "list");
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn list_problem_without_attempts_is_rejected(pool: PgPool) {
    init(&pool).await;
    for extra in ["", r#","kind":"list""#] {
        let data = parse(&one_problem(3, extra, ""));
        for result in [
            plan_import(&pool, &data, false).await,
            apply_import(&pool, &data, false).await,
        ] {
            let Err(PlanError::Invalid(errors)) = result else {
                panic!("{result:?}");
            };
            assert!(errors[0].contains("задача #1"), "{errors:?}");
        }
    }
    assert_eq!(count(&pool, "problems").await, 0);
}

#[test]
fn unknown_kind_is_an_error() {
    let e = parse_json(one_problem(3, r#","kind":"exam""#, ATTEMPT).as_bytes()).unwrap_err();
    assert!(e[0].contains("неизвестный тип"), "{e:?}");
}
