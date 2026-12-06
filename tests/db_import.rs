//! Тесты импорта с БД. Нужен Postgres:
//! `docker compose up -d && cargo test -- --include-ignored`

use std::collections::HashMap;

use dsa_tracker::csv_log::{LogRow, parse_record, parse_reference, read_records};
use dsa_tracker::import::{apply_import, parse_csv, plan_import};
use dsa_tracker::repo::{load_problem_states, load_settings};
use sqlx::PgPool;

const FIXTURE: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/fixture_log.csv"));
const HEADER: &str = "Date,#,Problem,Level,Pattern,\"Time, min\",Help,Trigger → tool\n";

/// Строку настроек создаёт приложение при старте, не миграция.
async fn init(pool: &PgPool) {
    sqlx::query!("INSERT INTO settings (id) VALUES (1) ON CONFLICT (id) DO NOTHING")
        .execute(pool)
        .await
        .unwrap();
}

fn fixture_rows() -> Vec<LogRow> {
    parse_csv(FIXTURE).unwrap_or_else(|e| panic!("{e:?}"))
}

async fn attempts_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM attempts")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn problems_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM problems")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn imported_schedule_matches_fixture(pool: PgPool) {
    init(&pool).await;
    let records = read_records(FIXTURE).unwrap();
    let total_records = records.len();
    let plan = apply_import(&pool, &fixture_rows()).await.unwrap();
    assert_eq!(plan.new_attempts, total_records);
    assert_eq!(plan.duplicates, 0);

    // эталоны по задаче в порядке файла; в БД порядок (solved_on, id),
    // а id растёт в порядке файла → та же стабильная сортировка по дате.
    let mut refs: HashMap<i32, Vec<(time::Date, dsa_tracker::csv_log::Reference)>> = HashMap::new();
    for rec in &records {
        let row = parse_record(rec).unwrap();
        refs.entry(row.number)
            .or_default()
            .push((row.date, parse_reference(rec).unwrap()));
    }
    for v in refs.values_mut() {
        v.sort_by_key(|(d, _)| *d);
    }

    let settings = load_settings(&pool).await.unwrap();
    let states = load_problem_states(&pool, &settings.schedule)
        .await
        .unwrap();
    assert_eq!(states.len(), refs.len());

    let (mut total, mut matched) = (0, 0);
    for st in &states {
        let want = &refs[&st.number];
        assert_eq!(st.attempts.len(), want.len(), "#{}", st.number);
        for ((a, step), (date, r)) in st.attempts.iter().zip(&st.steps).zip(want) {
            total += 1;
            if a.solved_on == *date
                && step.grade == r.grade
                && step.prev == r.prev
                && step.interval == r.interval
                && step.due == r.review_on
            {
                matched += 1;
            } else {
                eprintln!("#{} {date}: расхождение", st.number);
            }
        }
    }
    println!("{matched}/{total} совпало");
    assert_eq!(matched, total);
    assert_eq!(total, total_records);
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn reimport_adds_nothing(pool: PgPool) {
    init(&pool).await;
    let rows = fixture_rows();
    apply_import(&pool, &rows).await.unwrap();
    let attempts = attempts_count(&pool).await;

    let preview = plan_import(&pool, &rows).await.unwrap();
    assert_eq!(preview.new_attempts, 0);
    assert_eq!(preview.new_problems, 0);
    assert_eq!(preview.duplicates, rows.len());

    let plan = apply_import(&pool, &rows).await.unwrap();
    assert_eq!(plan.new_attempts, 0);
    assert_eq!(plan.duplicates, rows.len());
    assert_eq!(attempts_count(&pool).await, attempts);
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn unknown_pattern_goes_to_end(pool: PgPool) {
    init(&pool).await;
    let max: i32 = sqlx::query_scalar("SELECT max(sort_order) FROM patterns")
        .fetch_one(&pool)
        .await
        .unwrap();
    let csv = format!(
        "{HEADER}03.08.2026,1,Two Sum,Easy,Brand New,4,None,\n04.08.2026,2,X,Hard,Other New,40,Notes,\n"
    );
    let rows = parse_csv(csv.as_bytes()).unwrap();
    let plan = apply_import(&pool, &rows).await.unwrap();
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
async fn bad_row_reports_line_and_writes_nothing(pool: PgPool) {
    init(&pool).await;
    let csv = format!(
        "{HEADER}03.08.2026,1,Two Sum,Easy,Arrays & hashing,4,None,\n99.99.2026,2,X,Easy,Arrays & hashing,4,None,\n"
    );
    let errs = parse_csv(csv.as_bytes()).unwrap_err();
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].line, 3);
    assert_eq!(attempts_count(&pool).await, 0);
    assert_eq!(problems_count(&pool).await, 0);
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn db_failure_rolls_back(pool: PgPool) {
    init(&pool).await;
    // отрицательные минуты разбираются, но нарушают CHECK в БД — на второй попытке
    let csv = format!(
        "{HEADER}03.08.2026,1,Two Sum,Easy,Brand New,4,None,\n04.08.2026,1,Two Sum,Easy,Brand New,-5,None,\n"
    );
    let rows = parse_csv(csv.as_bytes()).unwrap();
    assert!(apply_import(&pool, &rows).await.is_err());
    assert_eq!(attempts_count(&pool).await, 0);
    assert_eq!(problems_count(&pool).await, 0);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM patterns WHERE name = 'Brand New'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn identical_rows_within_file_are_kept(pool: PgPool) {
    init(&pool).await;
    let csv = format!(
        "{HEADER}03.08.2026,1,Two Sum,Easy,Arrays & hashing,4,None,\n03.08.2026,1,Two Sum,Easy,Arrays & hashing,4,None,\n"
    );
    let rows = parse_csv(csv.as_bytes()).unwrap();
    assert_eq!(apply_import(&pool, &rows).await.unwrap().new_attempts, 2);
    assert_eq!(apply_import(&pool, &rows).await.unwrap().duplicates, 2);
}
