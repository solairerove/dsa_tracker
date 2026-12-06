use std::collections::BTreeMap;
use std::fs::File;

use dsa_tracker::csv_log::{parse_record, parse_reference, read_records};
use dsa_tracker::domain::schedule::{AttemptInput, ScheduleSettings, schedule};

#[test]
fn schedule_matches_fixture_log() {
    let file = File::open(concat!(env!("CARGO_MANIFEST_DIR"), "/fixture_log.csv")).unwrap();
    let records = read_records(file).unwrap();

    // (номер строки в файле, строка, эталон) по задачам
    let mut by_problem = BTreeMap::new();
    for (i, rec) in records.iter().enumerate() {
        let row = parse_record(rec).unwrap_or_else(|e| panic!("строка данных {}: {e:#}", i + 1));
        let reference =
            parse_reference(rec).unwrap_or_else(|e| panic!("строка данных {}: {e:#}", i + 1));
        by_problem
            .entry(row.number)
            .or_insert_with(Vec::new)
            .push((row, reference));
    }

    let settings = ScheduleSettings::default();
    let mut total = 0;
    let mut matched = 0;
    let mut mismatches = Vec::new();

    for (number, mut rows) in by_problem {
        // порядок: дата, затем порядок строк в файле (сортировка стабильная)
        rows.sort_by_key(|(row, _)| row.date);
        let difficulty = rows.last().unwrap().0.difficulty;
        let attempts: Vec<_> = rows
            .iter()
            .map(|(row, _)| AttemptInput {
                solved_on: row.date,
                minutes: row.minutes,
                help: row.help,
            })
            .collect();
        let steps = schedule(&attempts, difficulty, &settings);

        for ((row, want), got) in rows.iter().zip(&steps) {
            total += 1;
            if got.grade == want.grade
                && got.prev == want.prev
                && got.interval == want.interval
                && got.due == want.review_on
            {
                matched += 1;
            } else {
                mismatches.push(format!(
                    "#{number} {}: ожидалось {:?} {} → {} {}, получено {:?} {} → {} {}",
                    row.date,
                    want.grade,
                    want.prev,
                    want.interval,
                    want.review_on,
                    got.grade,
                    got.prev,
                    got.interval,
                    got.due,
                ));
            }
        }
    }

    println!("{matched}/{total} совпало");
    assert!(total > 0, "в fixture_log.csv нет строк");
    assert!(
        mismatches.is_empty(),
        "{matched}/{total} совпало, расхождения:\n{}",
        mismatches.join("\n")
    );
}
