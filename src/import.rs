//! Импорт CSV-выгрузки листа Log в БД (SPEC §9): превью и применение.

use std::collections::{HashMap, HashSet};
use std::fmt;

use sqlx::PgPool;
use time::Date;

use crate::csv_log::{LogRow, parse_record};
use crate::domain::schedule::Help;
use crate::repo::{DbDifficulty, DbHelp};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportError {
    /// Номер строки файла (1 — заголовок).
    pub line: u64,
    pub message: String,
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "строка {}: {}", self.line, self.message)
    }
}

/// Разбирает файл целиком; при любых ошибках возвращает их все.
pub fn parse_csv(bytes: &[u8]) -> Result<Vec<LogRow>, Vec<ImportError>> {
    let mut reader = csv::ReaderBuilder::new().flexible(false).from_reader(bytes);
    let mut rows = Vec::new();
    let mut errors = Vec::new();
    for rec in reader.records() {
        match rec {
            Ok(rec) => {
                let line = rec.position().map_or(0, csv::Position::line);
                match parse_record(&rec) {
                    Ok(row) => rows.push(row),
                    Err(e) => errors.push(ImportError {
                        line,
                        message: format!("{e:#}"),
                    }),
                }
            }
            Err(e) => errors.push(ImportError {
                line: e.position().map_or(0, csv::Position::line),
                message: e.to_string(),
            }),
        }
    }
    if errors.is_empty() && rows.is_empty() {
        errors.push(ImportError {
            line: 1,
            message: "в файле нет данных".into(),
        });
    }
    if errors.is_empty() {
        Ok(rows)
    } else {
        Err(errors)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportPlan {
    pub new_attempts: usize,
    pub new_problems: usize,
    pub duplicates: usize,
    pub new_patterns: Vec<String>,
}

type Key = (i32, Date, i32, Help);

fn key(r: &LogRow) -> Key {
    (r.number, r.date, r.minutes, r.help)
}

/// Индексы строк файла, которые будут вставлены, и число дублей.
/// Дубль гасит одну существующую попытку (мультимножество): одинаковые строки
/// внутри файла не теряются, но повторный импорт даёт 0 новых.
fn split_new(rows: &[LogRow], mut existing: HashMap<Key, usize>) -> (Vec<usize>, usize) {
    let mut fresh = Vec::new();
    let mut dups = 0;
    for (i, r) in rows.iter().enumerate() {
        match existing.get_mut(&key(r)) {
            Some(n) if *n > 0 => {
                *n -= 1;
                dups += 1;
            }
            _ => fresh.push(i),
        }
    }
    (fresh, dups)
}

async fn existing_attempts<'e, E>(db: E) -> sqlx::Result<HashMap<Key, usize>>
where
    E: sqlx::PgExecutor<'e>,
{
    let rows =
        sqlx::query!(r#"SELECT problem, solved_on, minutes, help AS "help: DbHelp" FROM attempts"#)
            .fetch_all(db)
            .await?;
    let mut map = HashMap::new();
    for r in rows {
        *map.entry((r.problem, r.solved_on, r.minutes, Help::from(r.help)))
            .or_default() += 1;
    }
    Ok(map)
}

/// Паттерны файла, которых нет в БД, в порядке первого появления.
fn unknown_patterns(rows: &[LogRow], known: &HashSet<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    rows.iter()
        .filter(|r| !known.contains(&r.pattern) && seen.insert(r.pattern.as_str()))
        .map(|r| r.pattern.clone())
        .collect()
}

/// Превью: ничего не пишет.
pub async fn plan_import(db: &PgPool, rows: &[LogRow]) -> sqlx::Result<ImportPlan> {
    let (fresh, duplicates) = split_new(rows, existing_attempts(db).await?);
    let known: HashSet<String> = sqlx::query_scalar!("SELECT name FROM patterns")
        .fetch_all(db)
        .await?
        .into_iter()
        .collect();
    let have: HashSet<i32> = sqlx::query_scalar!("SELECT number FROM problems")
        .fetch_all(db)
        .await?
        .into_iter()
        .collect();
    let new_problems = rows
        .iter()
        .map(|r| r.number)
        .filter(|n| !have.contains(n))
        .collect::<HashSet<_>>()
        .len();
    Ok(ImportPlan {
        new_attempts: fresh.len(),
        new_problems,
        duplicates,
        new_patterns: unknown_patterns(rows, &known),
    })
}

/// Применяет импорт одной транзакцией. Возвращает фактический итог.
pub async fn apply_import(pool: &PgPool, rows: &[LogRow]) -> sqlx::Result<ImportPlan> {
    let mut tx = pool.begin().await?;

    // Серия импортов не должна пересекаться (иначе гонка за sort_order и дубли).
    sqlx::query!("LOCK TABLE attempts, problems, patterns IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;

    let (fresh, duplicates) = split_new(rows, existing_attempts(&mut *tx).await?);

    let known: HashSet<String> = sqlx::query_scalar!("SELECT name FROM patterns")
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
    let new_patterns = unknown_patterns(rows, &known);
    let mut next_order =
        sqlx::query_scalar!(r#"SELECT COALESCE(MAX(sort_order), 0) AS "m!" FROM patterns"#)
            .fetch_one(&mut *tx)
            .await?;
    for name in &new_patterns {
        next_order += 1;
        sqlx::query!(
            "INSERT INTO patterns (name, sort_order) VALUES ($1, $2)",
            name,
            next_order
        )
        .execute(&mut *tx)
        .await?;
    }

    let have: HashSet<i32> = sqlx::query_scalar!("SELECT number FROM problems")
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();

    // Название, сложность и паттерн — из последней строки задачи в файле.
    let mut last: HashMap<i32, &LogRow> = HashMap::new();
    for r in rows {
        last.insert(r.number, r);
    }
    let mut numbers: Vec<_> = last.keys().copied().collect();
    numbers.sort_unstable();
    let new_problems = numbers.iter().filter(|n| !have.contains(n)).count();
    for n in numbers {
        let r = last[&n];
        sqlx::query!(
            r#"INSERT INTO problems (number, title, difficulty, pattern_id)
               VALUES ($1, $2, $3, (SELECT id FROM patterns WHERE name = $4))
               ON CONFLICT (number) DO UPDATE
               SET title = EXCLUDED.title, difficulty = EXCLUDED.difficulty,
                   pattern_id = EXCLUDED.pattern_id"#,
            r.number,
            r.title,
            DbDifficulty::from(r.difficulty) as DbDifficulty,
            r.pattern,
        )
        .execute(&mut *tx)
        .await?;
    }

    for &i in &fresh {
        let r = &rows[i];
        sqlx::query!(
            "INSERT INTO attempts (problem, solved_on, minutes, help, note)
             VALUES ($1, $2, $3, $4, $5)",
            r.number,
            r.date,
            r.minutes,
            DbHelp::from(r.help) as DbHelp,
            r.note,
        )
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(ImportPlan {
        new_attempts: fresh.len(),
        new_problems,
        duplicates,
        new_patterns,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    const HEADER: &str = "Date,#,Problem,Level,Pattern,\"Time, min\",Help,Trigger → tool\n";

    #[test]
    fn error_lines_are_file_lines() {
        let data = format!(
            "{HEADER}03.08.2026,1,Two Sum,Easy,Arrays,4,None,\"multi\nline\"\n\
             bad,2,X,Easy,Arrays,4,None,\n04.08.2026,3,Y,Huge,Arrays,4,None,\n"
        );
        let errs = parse_csv(data.as_bytes()).unwrap_err();
        // запись 1 занимает строки 2–3, значит битые — на 4 и 5
        assert_eq!(errs.iter().map(|e| e.line).collect::<Vec<_>>(), [4, 5]);
        assert!(errs[0].to_string().starts_with("строка 4: "));
    }

    #[test]
    fn empty_file_is_error() {
        assert!(parse_csv(HEADER.as_bytes()).is_err());
    }

    #[test]
    fn base64_roundtrip_keeps_multiline_note() {
        let data = format!("{HEADER}03.08.2026,1,Two Sum,Easy,Arrays,4,None,\"a\nb\"\n");
        let encoded = STANDARD.encode(data.as_bytes());
        let decoded = STANDARD.decode(encoded).unwrap();
        assert_eq!(decoded, data.as_bytes());
        let rows = parse_csv(&decoded).unwrap();
        assert_eq!(rows[0].note.as_deref(), Some("a\nb"));
    }
}
