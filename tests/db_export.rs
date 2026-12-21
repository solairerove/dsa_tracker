//! Круг импорт → экспорт → импорт. Нужен Postgres:
//! `docker compose up -d && cargo test -- --include-ignored`

use dsa_tracker::csv_log::{parse_record, parse_reference, read_records};
use dsa_tracker::export::{HEADER, export_csv};
use dsa_tracker::import::{apply_import, parse_csv, plan_import};
use dsa_tracker::repo::{load_problem_states, load_settings};
use sqlx::PgPool;

mod common;

use common::FIXTURE;

async fn init(pool: &PgPool) {
    sqlx::query!("INSERT INTO settings (id) VALUES (1) ON CONFLICT (id) DO NOTHING")
        .execute(pool)
        .await
        .unwrap();
}

async fn export(pool: &PgPool) -> Vec<u8> {
    let settings = load_settings(pool).await.unwrap();
    let states = load_problem_states(pool, &settings.schedule).await.unwrap();
    export_csv(&states, &settings.schedule).unwrap()
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn export_roundtrip_matches_fixture(pool: PgPool) {
    init(&pool).await;
    let rows = parse_csv(FIXTURE).unwrap_or_else(|e| panic!("{e:?}"));
    apply_import(&pool, &rows).await.unwrap();

    let exported = export(&pool).await;

    // Файл парсится тем же кодом, что и импорт; заголовок — как в fixture.
    let exported_records = read_records(exported.as_slice()).unwrap();
    let header = csv::ReaderBuilder::new()
        .from_reader(exported.as_slice())
        .headers()
        .unwrap()
        .clone();
    assert_eq!(header.iter().collect::<Vec<_>>(), HEADER);

    // Эталон: строки fixture, стабильно отсортированные по дате
    // (id в БД растут в порядке файла → при равных датах порядок тот же).
    let mut fixture_records = read_records(FIXTURE).unwrap();
    fixture_records.sort_by_key(|r| parse_record(r).unwrap().date);
    assert_eq!(exported_records.len(), fixture_records.len());

    let snapshot = common::load_snapshot();
    let mut seen: std::collections::HashMap<i32, usize> = Default::default();
    for (i, (got, want)) in exported_records.iter().zip(&fixture_records).enumerate() {
        // A–H совпадают построчно
        assert_eq!(
            parse_record(got).unwrap(),
            parse_record(want).unwrap(),
            "строка {}: колонки A–H",
            i + 1
        );
        // J, L–N совпадают со снапшотом расписания (старые колонки таблицы — не эталон)
        let number = parse_record(got).unwrap().number;
        let k = seen.entry(number).or_insert(0);
        let snap = &snapshot[&number][*k];
        *k += 1;
        let r = parse_reference(got).unwrap();
        assert_eq!(
            (r.grade, r.prev, r.interval, r.review_on.to_string()),
            (
                snap.grade.clone(),
                snap.prev,
                snap.interval,
                snap.due.clone()
            ),
            "строка {}: колонки J, L–N",
            i + 1
        );
        // I, K — как в fixture (лимит и номер попытки не менялись)
        for col in [8, 10] {
            assert_eq!(
                got.get(col),
                want.get(col),
                "строка {}: колонка {col}",
                i + 1
            );
        }
        // O–Q пустые
        assert!((14..17).all(|c| got.get(c) == Some("")), "строка {}", i + 1);
    }

    // Импорт экспорта в ту же БД — 0 новых.
    let rows2 = parse_csv(&exported).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(rows2.len(), rows.len());
    let preview = plan_import(&pool, &rows2).await.unwrap();
    assert_eq!(preview.new_attempts, 0);
    assert_eq!(preview.new_problems, 0);
    let plan = apply_import(&pool, &rows2).await.unwrap();
    assert_eq!(plan.new_attempts, 0);
    assert_eq!(plan.duplicates, rows.len());
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn reimporting_export_keeps_export_identical(pool: PgPool) {
    init(&pool).await;
    apply_import(&pool, &parse_csv(FIXTURE).unwrap())
        .await
        .unwrap();
    let first = export(&pool).await;
    apply_import(&pool, &parse_csv(&first).unwrap())
        .await
        .unwrap();
    assert_eq!(export(&pool).await, first);
}
