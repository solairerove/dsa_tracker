//! Экспорт (SPEC §9): CSV в формате листа Log и JSON со всем содержимым.

use anyhow::Result;
use time::Date;
use time::macros::format_description;

use crate::csv_log::{difficulty_name, help_name};
use crate::domain::queue::grade_name;
use crate::domain::schedule::ScheduleSettings;
use crate::history::{HistoryEntry, flatten};
use crate::repo::ProblemState;

/// Заголовок листа Log — 17 колонок A–Q.
pub const HEADER: [&str; 17] = [
    "Date",
    "#",
    "Problem",
    "Level",
    "Pattern",
    "Time, min",
    "Help",
    "Trigger → tool",
    "Limit",
    "Grade",
    "Attempt #",
    "Prev int.",
    "Interval",
    "Review on",
    "Days left",
    "Queue",
    "Current",
];

/// `DD.MM.YYYY`.
pub fn format_date(d: Date) -> String {
    d.format(format_description!("[day].[month].[year]"))
        .expect("формат даты без компонентов времени")
}

/// `YYYY-MM-DD`.
pub fn format_iso(d: Date) -> String {
    d.format(format_description!("[year]-[month]-[day]"))
        .expect("формат даты без компонентов времени")
}

/// Строка CSV: A–H из БД, I–N посчитаны, O–Q пустые.
pub fn csv_record(e: &HistoryEntry, settings: &ScheduleSettings) -> [String; 17] {
    [
        format_date(e.date),
        e.number.to_string(),
        e.title.clone(),
        difficulty_name(e.difficulty).into(),
        e.pattern.clone(),
        e.minutes.to_string(),
        help_name(e.help).into(),
        e.note.clone().unwrap_or_default(),
        settings.limit(e.difficulty).to_string(),
        grade_name(e.grade).into(),
        e.attempt_no.to_string(),
        e.prev.to_string(),
        e.interval.to_string(),
        format_date(e.due),
        String::new(),
        String::new(),
        String::new(),
    ]
}

/// CSV со всеми попытками по `(дата, id)`.
pub fn export_csv(states: &[ProblemState], settings: &ScheduleSettings) -> Result<Vec<u8>> {
    let mut w = csv::WriterBuilder::new()
        .terminator(csv::Terminator::Any(b'\n'))
        .from_writer(Vec::new());
    w.write_record(HEADER)?;
    for e in flatten(states) {
        w.write_record(csv_record(&e, settings))?;
    }
    Ok(w.into_inner()?)
}

/// `dsa_tracker_YYYY-MM-DD.<ext>`.
pub fn filename(today: Date, ext: &str) -> String {
    format!("dsa_tracker_{}.{ext}", format_iso(today))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::schedule::{Difficulty, Grade, Help};
    use time::macros::date;

    fn entry() -> HistoryEntry {
        HistoryEntry {
            attempt_id: 7,
            date: date!(2026 - 08 - 03),
            number: 560,
            title: "Subarray Sum Equals K".into(),
            difficulty: Difficulty::Medium,
            pattern: "Prefix sum".into(),
            minutes: 30,
            help: Help::Notes,
            note: Some("a, \"b\"\nc".into()),
            attempt_no: 2,
            grade: Grade::Reset,
            prev: 10,
            interval: 3,
            due: date!(2026 - 08 - 06),
            url: None,
        }
    }

    #[test]
    fn header_has_17_columns_like_fixture() {
        assert_eq!(HEADER.len(), 17);
        let fixture = include_str!("../fixture_log.csv");
        let first = fixture.lines().next().unwrap();
        let rec = csv::ReaderBuilder::new()
            .has_headers(false)
            .from_reader(first.as_bytes())
            .records()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(rec.iter().collect::<Vec<_>>(), HEADER);
    }

    #[test]
    fn record_columns() {
        let r = csv_record(&entry(), &ScheduleSettings::default());
        assert_eq!(
            r.iter().map(String::as_str).collect::<Vec<_>>(),
            [
                "03.08.2026",
                "560",
                "Subarray Sum Equals K",
                "Medium",
                "Prefix sum",
                "30",
                "Notes",
                "a, \"b\"\nc",
                "25",
                "Reset",
                "2",
                "10",
                "3",
                "06.08.2026",
                "",
                "",
                ""
            ]
        );
    }

    #[test]
    fn note_with_comma_quotes_and_newline_is_quoted() {
        let mut w = csv::WriterBuilder::new()
            .terminator(csv::Terminator::Any(b'\n'))
            .from_writer(Vec::new());
        w.write_record(csv_record(&entry(), &ScheduleSettings::default()))
            .unwrap();
        let text = String::from_utf8(w.into_inner().unwrap()).unwrap();
        assert_eq!(
            text,
            "03.08.2026,560,Subarray Sum Equals K,Medium,Prefix sum,30,Notes,\
             \"a, \"\"b\"\"\nc\",25,Reset,2,10,3,06.08.2026,,,\n"
        );
        // и читается обратно тем же парсером, что и импорт
        let recs: Vec<_> = csv::ReaderBuilder::new()
            .has_headers(false)
            .from_reader(text.as_bytes())
            .records()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(recs[0].get(7), Some("a, \"b\"\nc"));
    }

    #[test]
    fn empty_export_is_header_only() {
        let out = export_csv(&[], &ScheduleSettings::default()).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(text.starts_with("Date,#,Problem,Level,Pattern,\"Time, min\",Help,"));
    }

    #[test]
    fn file_names() {
        assert_eq!(
            filename(date!(2026 - 12 - 07), "csv"),
            "dsa_tracker_2026-12-07.csv"
        );
        assert_eq!(format_date(date!(2026 - 01 - 05)), "05.01.2026");
    }
}
