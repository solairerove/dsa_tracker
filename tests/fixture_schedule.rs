//! Регрессионный снапшот расписания по `tests/fixture.json`.
//!
//! Вычисляемые колонки старой Google-таблицы (`Prev int.`, `Interval`, `Review on`) больше не
//! эталон: таблица брошена, а алгоритм ушёл от неё (нет Slow, отдельный множитель Hard).
//! Эталон теперь — `tests/fixture_snapshot.json`: расчёт по текущему коду, зафиксированный,
//! чтобы любое изменение алгоритма было видно в диффе.
//!
//! Снапшот перегенерирован при вводе режимов: профиль Обучения (по умолчанию) имеет потолок
//! 180 дней вместо прежних 60, поэтому интервалы длинных цепочек Clean выросли (например,
//! 39 → 137 вместо 39 → 60). Это ожидаемое изменение, не регрессия. Обновить осознанно:
//! `UPDATE_SNAPSHOT=1 cargo test --test fixture_schedule`.

mod common;

#[test]
fn schedule_matches_snapshot() {
    let got = common::compute();
    if std::env::var_os("UPDATE_SNAPSHOT").is_some() {
        std::fs::write(common::SNAPSHOT_PATH, common::render(&got)).unwrap();
        return;
    }
    let want = common::load_snapshot();
    assert!(!want.is_empty(), "снапшот пуст");
    assert_eq!(
        got.keys().collect::<Vec<_>>(),
        want.keys().collect::<Vec<_>>(),
        "набор задач"
    );
    let mut diffs = Vec::new();
    for (number, rows) in &got {
        let expected = &want[number];
        assert_eq!(rows.len(), expected.len(), "#{number}: число попыток");
        for (g, w) in rows.iter().zip(expected) {
            if g != w {
                diffs.push(format!(
                    "ожидалось {}\n    получено  {}",
                    w.line(),
                    g.line()
                ));
            }
        }
    }
    assert!(
        diffs.is_empty(),
        "расхождения со снапшотом:\n{}",
        diffs.join("\n")
    );
}
