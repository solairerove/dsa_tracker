//! Общее для интеграционных тестов: регрессионный снапшот расписания по `fixture_log.csv`.
#![allow(dead_code)]

use std::collections::BTreeMap;

use dsa_tracker::csv_log::{LogRow, parse_record, read_records};
use dsa_tracker::domain::schedule::{AttemptInput, ScheduleSettings, Step, schedule};

pub const FIXTURE: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/fixture_log.csv"));
pub const SNAPSHOT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixture_snapshot.csv");
pub const SNAPSHOT_HEADER: &str = "number,date,grade,prev,interval,due";

/// Строка снапшота: ожидаемый результат расчёта для одной попытки.
#[derive(Debug, Clone, PartialEq, Eq)]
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
            "{},{},{},{},{},{}",
            self.number, self.date, self.grade, self.prev, self.interval, self.due
        )
    }

    pub fn of(row: &LogRow, step: &Step) -> Self {
        Self {
            number: row.number,
            date: row.date.to_string(),
            grade: format!("{:?}", step.grade),
            prev: step.prev,
            interval: step.interval,
            due: step.due.to_string(),
        }
    }
}

/// Расчёт по текущему коду, по задачам; внутри задачи — по дате, затем по порядку в файле.
pub fn compute() -> BTreeMap<i32, Vec<Snap>> {
    let records = read_records(FIXTURE).unwrap();
    let mut by_problem: BTreeMap<i32, Vec<LogRow>> = BTreeMap::new();
    for rec in &records {
        let row = parse_record(rec).unwrap();
        by_problem.entry(row.number).or_default().push(row);
    }
    let settings = ScheduleSettings::default();
    by_problem
        .into_iter()
        .map(|(number, mut rows)| {
            rows.sort_by_key(|r| r.date);
            let difficulty = rows.last().unwrap().difficulty;
            let attempts: Vec<_> = rows
                .iter()
                .map(|r| AttemptInput {
                    solved_on: r.date,
                    minutes: r.minutes,
                    help: r.help,
                })
                .collect();
            let steps = schedule(&attempts, difficulty, &settings);
            let snaps = rows
                .iter()
                .zip(&steps)
                .map(|(r, s)| Snap::of(r, s))
                .collect();
            (number, snaps)
        })
        .collect()
}

pub fn render(snap: &BTreeMap<i32, Vec<Snap>>) -> String {
    let mut out = String::from(SNAPSHOT_HEADER);
    out.push('\n');
    for s in snap.values().flatten() {
        out.push_str(&s.line());
        out.push('\n');
    }
    out
}

/// Снапшот из файла, по задачам в порядке попыток.
pub fn load_snapshot() -> BTreeMap<i32, Vec<Snap>> {
    let text = std::fs::read_to_string(SNAPSHOT_PATH).expect(
        "нет tests/fixture_snapshot.csv: UPDATE_SNAPSHOT=1 cargo test --test fixture_schedule",
    );
    let mut out: BTreeMap<i32, Vec<Snap>> = BTreeMap::new();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split(',').collect();
        let s = Snap {
            number: f[0].parse().unwrap(),
            date: f[1].into(),
            grade: f[2].into(),
            prev: f[3].parse().unwrap(),
            interval: f[4].parse().unwrap(),
            due: f[5].into(),
        };
        out.entry(s.number).or_default().push(s);
    }
    out
}
