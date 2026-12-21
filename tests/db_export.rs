//! Круг экспорт → импорт. Нужен Postgres:
//! `docker compose up -d && cargo test -- --include-ignored`

use dsa_tracker::import::{apply_import, parse_json, plan_import};
use dsa_tracker::repo::{self, load_dump, load_settings};
use serde_json::Value;
use sqlx::PgPool;

mod common;

async fn init(pool: &PgPool) {
    sqlx::query!("INSERT INTO settings (id) VALUES (1) ON CONFLICT (id) DO NOTHING")
        .execute(pool)
        .await
        .unwrap();
}

async fn export(pool: &PgPool) -> Vec<u8> {
    serde_json::to_vec_pretty(&load_dump(pool).await.unwrap()).unwrap()
}

/// Дамп без суррогатных id и времени создания: сравнивается содержимое.
async fn content(pool: &PgPool) -> Value {
    let mut v: Value = serde_json::from_slice(&export(pool).await).unwrap();
    for p in v["patterns"].as_array_mut().unwrap() {
        p.as_object_mut().unwrap().remove("id");
    }
    for p in v["problems"].as_array_mut().unwrap() {
        let o = p.as_object_mut().unwrap();
        o.remove("pattern_id");
        o.remove("created_at");
    }
    for a in v["attempts"].as_array_mut().unwrap() {
        let o = a.as_object_mut().unwrap();
        o.remove("id");
        o.remove("created_at");
    }
    v
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn export_import_roundtrip_into_empty_db(pool: PgPool) {
    init(&pool).await;
    let data = common::fixture();
    apply_import(&pool, &data, false).await.unwrap();
    // Часть попыток — из режима Подготовка, плюс нестандартные настройки и ручной slug.
    sqlx::query("UPDATE attempts SET mode = 'sprint' WHERE id % 7 = 0")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE problems SET slug = 'custom-slug' WHERE number = 1")
        .execute(&pool)
        .await
        .unwrap();
    let mut s = load_settings(&pool).await.unwrap();
    s.mode = dsa_tracker::domain::mode::Mode::Sprint;
    s.schedule.max_interval = 120;
    s.sprint.max_interval = 30;
    s.sprint.new_per_day = 2;
    s.goal_total = 111;
    repo::update_settings(&pool, &s).await.unwrap();

    let first = export(&pool).await;
    let before = content(&pool).await;
    assert_eq!(before["format_version"], 2);

    // Пустая БД: ни паттернов, ни задач, ни попыток; настройки сброшены.
    sqlx::query("TRUNCATE attempts, problems, patterns RESTART IDENTITY CASCADE")
        .execute(&pool)
        .await
        .unwrap();
    repo::update_settings(&pool, &repo::AppSettings::defaults("UTC"))
        .await
        .unwrap();

    let data = parse_json(&first).unwrap_or_else(|e| panic!("{e:?}"));
    let preview = plan_import(&pool, &data, true).await.unwrap();
    assert_eq!(preview.new_attempts, data.attempts.len());
    assert!(preview.settings_restored);
    let plan = apply_import(&pool, &data, true).await.unwrap();
    assert_eq!(plan.new_attempts, data.attempts.len());

    // Те же паттерны, задачи, попытки (с mode) и настройки.
    assert_eq!(content(&pool).await, before);
    assert!(
        before["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["mode"] == "sprint")
    );

    // Повторный импорт своего же бэкапа — 0 новых.
    let again = apply_import(&pool, &data, true).await.unwrap();
    assert_eq!(again.new_attempts, 0);
    assert_eq!(again.new_problems, 0);
    assert_eq!(again.duplicates, data.attempts.len());
    assert!(again.new_patterns.is_empty());
    assert_eq!(content(&pool).await, before);
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn reimporting_export_keeps_export_identical(pool: PgPool) {
    init(&pool).await;
    apply_import(&pool, &common::fixture(), false)
        .await
        .unwrap();
    let first = content(&pool).await;
    let bytes = export(&pool).await;
    apply_import(&pool, &parse_json(&bytes).unwrap(), true)
        .await
        .unwrap();
    assert_eq!(content(&pool).await, first);
}
