//! Общее для интеграционных тестов: регрессионный снапшот расписания по `tests/fixture.json`.
#![allow(dead_code)]

use std::collections::BTreeMap;

use dsa_tracker::domain::mode::effective_params;
use dsa_tracker::domain::schedule::{AttemptInput, ScheduleSettings, schedule};
use dsa_tracker::import::{ImportData, parse_json};
use dsa_tracker::repo::AppSettings;

pub const FIXTURE: &[u8] =
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixture.json"));
pub const SNAPSHOT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixture_snapshot.json");

/// Фикстура: ~530 попыток, 108 задач, формат экспорта.
pub fn fixture() -> ImportData {
    parse_json(FIXTURE).unwrap_or_else(|e| panic!("{e:?}"))
}

/// Строка снапшота: ожидаемый результат расчёта для одной попытки.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Snap {
    pub number: i32,
    pub date: String,
    pub grade: String,
    pub prev: i32,
    pub interval: i32,
    pub due: String,
}

impl Snap {
    pub fn line(&self) -> String {
        format!(
            "#{} {} {} {} → {} ({})",
            self.number, self.date, self.grade, self.prev, self.interval, self.due
        )
    }
}

/// Расчёт по текущему коду с профилем Обучения (настройки по умолчанию),
/// по задачам; внутри задачи — по (дата, id файла).
pub fn compute_with(settings: &ScheduleSettings) -> BTreeMap<i32, Vec<Snap>> {
    let data = fixture();
    data.problems
        .iter()
        .map(|p| {
            let rows: Vec<_> = data
                .attempts
                .iter()
                .filter(|a| a.problem == p.number)
                .collect();
            let inputs: Vec<_> = rows
                .iter()
                .map(|a| AttemptInput {
                    solved_on: a.date,
                    minutes: a.minutes,
                    help: a.help,
                })
                .collect();
            let steps = schedule(&inputs, p.difficulty, settings);
            let snaps = rows
                .iter()
                .zip(&steps)
                .map(|(a, s)| Snap {
                    number: p.number,
                    date: a.date.to_string(),
                    grade: format!("{:?}", s.grade),
                    prev: s.prev,
                    interval: s.interval,
                    due: s.due.to_string(),
                })
                .collect();
            (p.number, snaps)
        })
        .collect()
}

pub fn compute() -> BTreeMap<i32, Vec<Snap>> {
    compute_with(&effective_params(&AppSettings::defaults("UTC")).schedule)
}

pub fn render(snap: &BTreeMap<i32, Vec<Snap>>) -> String {
    let lines: Vec<String> = snap
        .values()
        .flatten()
        .map(|s| serde_json::to_string(s).unwrap())
        .collect();
    format!("[\n{}\n]\n", lines.join(",\n"))
}

/// Снапшот из файла, по задачам в порядке попыток.
pub fn load_snapshot() -> BTreeMap<i32, Vec<Snap>> {
    let text = std::fs::read_to_string(SNAPSHOT_PATH).expect(
        "нет tests/fixture_snapshot.json: UPDATE_SNAPSHOT=1 cargo test --test fixture_schedule",
    );
    let snaps: Vec<Snap> = serde_json::from_str(&text).unwrap();
    let mut out: BTreeMap<i32, Vec<Snap>> = BTreeMap::new();
    for s in snaps {
        out.entry(s.number).or_default().push(s);
    }
    out
}
