//! Разбор CSV-выгрузки листа Log (SPEC §9). Без записи в БД.
//! Используется импортом и интеграционным тестом расписания.

use std::io::Read;

use anyhow::{Context, Result, anyhow, bail};
use time::Date;
use time::macros::format_description;

use crate::domain::schedule::{Difficulty, Grade, Help};

/// Колонки A–H: то, что импортируется.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRow {
    pub date: Date,
    pub number: i32,
    pub title: String,
    pub difficulty: Difficulty,
    pub pattern: String,
    pub minutes: i32,
    pub help: Help,
    pub note: Option<String>,
}

/// Вычисляемые колонки старой таблицы (J, L, M, N): при импорте игнорируются.
/// Таблица брошена, это не эталон; оценка — строка как в файле (старые
/// оценки приложению не нужны).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub grade: String,
    pub prev: i32,
    pub interval: i32,
    pub review_on: Date,
}

/// `DD.MM.YYYY` или `YYYY-MM-DD`.
pub fn parse_date(s: &str) -> Result<Date> {
    let s = s.trim();
    let dmy = format_description!("[day].[month].[year]");
    let iso = format_description!("[year]-[month]-[day]");
    Date::parse(s, dmy)
        .or_else(|_| Date::parse(s, iso))
        .map_err(|_| anyhow!("неверная дата {s:?}, ожидается DD.MM.YYYY или YYYY-MM-DD"))
}

fn field<'a>(rec: &'a csv::StringRecord, i: usize, name: &str) -> Result<&'a str> {
    rec.get(i)
        .map(str::trim)
        .ok_or_else(|| anyhow!("нет колонки {name} (индекс {i})"))
}

pub fn parse_difficulty(s: &str) -> Result<Difficulty> {
    match s {
        "Easy" => Ok(Difficulty::Easy),
        "Medium" => Ok(Difficulty::Medium),
        "Hard" => Ok(Difficulty::Hard),
        _ => bail!("неизвестная сложность {s:?}"),
    }
}

pub fn parse_help(s: &str) -> Result<Help> {
    match s {
        "None" => Ok(Help::None),
        "Notes" => Ok(Help::Notes),
        "Solution" => Ok(Help::Solution),
        _ => bail!("неизвестное значение Help {s:?}"),
    }
}

pub fn parse_grade(s: &str) -> Result<Grade> {
    match s {
        "Clean" => Ok(Grade::Clean),
        "Reset" => Ok(Grade::Reset),
        _ => bail!("неизвестная оценка {s:?}"),
    }
}

pub fn difficulty_name(d: Difficulty) -> &'static str {
    match d {
        Difficulty::Easy => "Easy",
        Difficulty::Medium => "Medium",
        Difficulty::Hard => "Hard",
    }
}

pub fn help_name(h: Help) -> &'static str {
    match h {
        Help::None => "None",
        Help::Notes => "Notes",
        Help::Solution => "Solution",
    }
}

/// Одна строка CSV → колонки A–H.
pub fn parse_record(rec: &csv::StringRecord) -> Result<LogRow> {
    let note = field(rec, 7, "Trigger → tool")?;
    Ok(LogRow {
        date: parse_date(field(rec, 0, "Date")?)?,
        number: field(rec, 1, "#")?.parse().context("колонка #")?,
        title: field(rec, 2, "Problem")?.to_owned(),
        difficulty: parse_difficulty(field(rec, 3, "Level")?)?,
        pattern: field(rec, 4, "Pattern")?.to_owned(),
        minutes: field(rec, 5, "Time, min")?
            .parse()
            .context("колонка Time, min")?,
        help: parse_help(field(rec, 6, "Help")?)?,
        note: (!note.is_empty()).then(|| note.to_owned()),
    })
}

/// Эталонные колонки J, L, M, N одной строки.
pub fn parse_reference(rec: &csv::StringRecord) -> Result<Reference> {
    Ok(Reference {
        grade: field(rec, 9, "Grade")?.to_owned(),
        prev: field(rec, 11, "Prev int.")?
            .parse()
            .context("колонка Prev int.")?,
        interval: field(rec, 12, "Interval")?
            .parse()
            .context("колонка Interval")?,
        review_on: parse_date(field(rec, 13, "Review on")?)?,
    })
}

/// Читает все строки выгрузки (заголовок пропускается). Ошибка содержит номер строки файла.
pub fn read_records<R: Read>(reader: R) -> Result<Vec<csv::StringRecord>> {
    csv::ReaderBuilder::new()
        .flexible(false)
        .from_reader(reader)
        .records()
        .map(|r| r.map_err(Into::into))
        .collect()
}

/// Читает выгрузку и разбирает колонки A–H.
pub fn read_log<R: Read>(reader: R) -> Result<Vec<LogRow>> {
    read_records(reader)?
        .iter()
        .enumerate()
        .map(|(i, rec)| parse_record(rec).with_context(|| format!("строка данных {}", i + 1)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::date;

    #[test]
    fn dates_both_formats() {
        assert_eq!(parse_date("03.08.2026").unwrap(), date!(2026 - 08 - 03));
        assert_eq!(parse_date("2026-08-03").unwrap(), date!(2026 - 08 - 03));
        assert!(parse_date("08/03/2026").is_err());
    }

    #[test]
    fn multiline_quoted_note() {
        let data = "Date,#,Problem,Level,Pattern,\"Time, min\",Help,Trigger → tool\n\
                    03.08.2026,1,Two Sum,Easy,Arrays,4,None,\"a, \"\"b\"\"\nc\"\n";
        let rows = read_log(data.as_bytes()).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].note.as_deref(), Some("a, \"b\"\nc"));
    }
}
