//! Импорт JSON-бэкапа (SPEC §9): разбор, превью и применение одной транзакцией.
//! Понимает форматы `format_version` 3 и 2 и старые экспорты (без версии): лишние ключи
//! игнорируются, отсутствующие берутся по умолчанию.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use sqlx::PgPool;
use time::Date;
use time::macros::format_description;

use crate::domain::mode::Mode;
use crate::domain::names::{parse_difficulty, parse_help};
use crate::domain::schedule::{Difficulty, Help};
use crate::repo::{AppSettings, DbDifficulty, DbHelp, ProblemKind};
use crate::settings_form::{SettingsForm, timezones};

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct RawFile {
    format_version: Option<u32>,
    patterns: Vec<RawPattern>,
    problems: Vec<RawProblem>,
    attempts: Vec<RawAttempt>,
    settings: Option<RawSettings>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct RawPattern {
    id: Option<i64>,
    name: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct RawProblem {
    number: i32,
    title: String,
    difficulty: String,
    pattern_id: Option<i64>,
    pattern: Option<String>,
    slug: Option<String>,
    kind: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct RawAttempt {
    id: Option<i64>,
    problem: i32,
    solved_on: String,
    minutes: i32,
    help: String,
    note: Option<String>,
    mode: Option<String>,
}

/// Все поля необязательны: старые экспорты их не знают.
#[derive(Debug, Deserialize, Default, Clone)]
#[serde(default)]
pub struct RawSettings {
    limit_easy: Option<i32>,
    limit_medium: Option<i32>,
    limit_hard: Option<i32>,
    min_interval: Option<i32>,
    reset_interval: Option<i32>,
    clean_multiplier: Option<f64>,
    max_interval: Option<i32>,
    clean_multiplier_hard: Option<f64>,
    notes_divider: Option<f64>,
    max_repeats_per_day: Option<i32>,
    new_per_day: Option<i32>,
    soon_days: Option<i32>,
    goal_total: Option<i32>,
    timezone: Option<String>,
    mode: Option<String>,
    sprint_max_interval: Option<i32>,
    sprint_clean_multiplier: Option<f64>,
    sprint_clean_multiplier_hard: Option<f64>,
    sprint_max_repeats_per_day: Option<i32>,
    sprint_new_per_day: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProblemIn {
    pub number: i32,
    pub title: String,
    pub difficulty: Difficulty,
    pub pattern: String,
    pub slug: Option<String>,
    /// `None` (ключа нет в файле): новая задача — из списка, у существующей тип не меняется.
    pub kind: Option<ProblemKind>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptIn {
    pub problem: i32,
    pub date: Date,
    pub minutes: i32,
    pub help: Help,
    pub note: Option<String>,
    pub mode: Mode,
}

/// Разобранный и проверенный файл.
#[derive(Debug, Clone)]
pub struct ImportData {
    /// Имена паттернов файла в порядке файла.
    pub patterns: Vec<String>,
    pub problems: Vec<ProblemIn>,
    /// По `(solved_on, id из файла)`: порядок внутри дня сохраняется.
    pub attempts: Vec<AttemptIn>,
    pub settings: Option<RawSettings>,
    /// Файл без `format_version`: настройки со старыми дефолтами 60/8/2 обновляются как в миграции.
    pub legacy: bool,
}

const DATE: &[time::format_description::BorrowedFormatItem<'static>] =
    format_description!("[year]-[month]-[day]");

/// Разбирает файл целиком; при ошибках возвращает их все (до 20).
pub fn parse_json(bytes: &[u8]) -> Result<ImportData, Vec<String>> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Err(vec!["файл пуст".into()]);
    }
    let raw: RawFile = serde_json::from_slice(bytes)
        .map_err(|e| vec![format!("не удалось прочитать JSON: {e}")])?;
    let mut errors = Vec::new();
    let mut err = |m: String| {
        if errors.len() < 20 {
            errors.push(m);
        }
    };

    let by_id: HashMap<i64, &str> = raw
        .patterns
        .iter()
        .filter_map(|p| Some((p.id?, p.name.trim())))
        .collect();
    let mut patterns: Vec<String> = Vec::new();
    for p in &raw.patterns {
        let name = p.name.trim();
        if name.is_empty() {
            err("паттерн без названия".into());
        } else if !patterns.iter().any(|x| x == name) {
            patterns.push(name.to_owned());
        }
    }

    let mut problems = Vec::new();
    let mut seen = HashSet::new();
    for p in &raw.problems {
        let n = p.number;
        if !seen.insert(n) {
            err(format!("задача #{n} встречается дважды"));
            continue;
        }
        let difficulty = match parse_difficulty(&p.difficulty) {
            Ok(d) => d,
            Err(e) => {
                err(format!("задача #{n}: {e}"));
                continue;
            }
        };
        // Паттерн — по массиву patterns этого же файла, id базы не используется.
        let pattern = p
            .pattern_id
            .and_then(|id| by_id.get(&id).copied())
            .or(p.pattern.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(pattern) = pattern else {
            err(format!("задача #{n}: не найден паттерн"));
            continue;
        };
        if p.title.trim().is_empty() {
            err(format!("задача #{n}: пустое название"));
            continue;
        }
        let kind = match p.kind.as_deref() {
            None => None,
            Some(k) => match ProblemKind::parse(k) {
                Some(k) => Some(k),
                None => {
                    err(format!("задача #{n}: неизвестный тип {k:?}"));
                    continue;
                }
            },
        };
        if !patterns.iter().any(|x| x == pattern) {
            patterns.push(pattern.to_owned());
        }
        problems.push(ProblemIn {
            number: n,
            title: p.title.trim().to_owned(),
            difficulty,
            pattern: pattern.to_owned(),
            slug: p.slug.clone().filter(|s| !s.trim().is_empty()),
            kind,
        });
    }

    let mut attempts: Vec<(Date, i64, AttemptIn)> = Vec::new();
    for (i, a) in raw.attempts.iter().enumerate() {
        let at = format!("попытка {} (задача #{})", i + 1, a.problem);
        let date = match Date::parse(a.solved_on.trim(), DATE) {
            Ok(d) => d,
            Err(_) => {
                err(format!(
                    "{at}: неверная дата {:?}, нужен YYYY-MM-DD",
                    a.solved_on
                ));
                continue;
            }
        };
        let help = match parse_help(&a.help) {
            Ok(h) => h,
            Err(e) => {
                err(format!("{at}: {e}"));
                continue;
            }
        };
        if a.minutes < 0 {
            err(format!("{at}: минуты меньше нуля"));
            continue;
        }
        let mode = match a.mode.as_deref() {
            None => Mode::Learn,
            Some(m) => match Mode::parse(m) {
                Some(m) => m,
                None => {
                    err(format!("{at}: неизвестный режим {m:?}"));
                    continue;
                }
            },
        };
        let note = a
            .note
            .as_deref()
            .map(|n| n.replace("\r\n", "\n").replace('\r', "\n"))
            .filter(|n| !n.trim().is_empty());
        let order = a.id.unwrap_or(i as i64);
        attempts.push((
            date,
            order,
            AttemptIn {
                problem: a.problem,
                date,
                minutes: a.minutes,
                help,
                note,
                mode,
            },
        ));
    }
    attempts.sort_by_key(|(d, id, _)| (*d, *id));
    let attempts: Vec<AttemptIn> = attempts.into_iter().map(|(_, _, a)| a).collect();

    if errors.is_empty() && raw.problems.is_empty() && raw.attempts.is_empty() {
        errors.push("в файле нет задач и попыток".into());
    }
    if errors.is_empty() {
        Ok(ImportData {
            patterns,
            problems,
            attempts,
            settings: raw.settings,
            legacy: raw.format_version.is_none(),
        })
    } else {
        Err(errors)
    }
}

/// Настройки из файла поверх значений по умолчанию (пояс и режим — из файла, если есть).
/// В файле без `format_version` старые дефолты 60/8/2 заменяются новыми, как в миграции.
pub fn merge_settings(
    file: &RawSettings,
    legacy: bool,
    current_tz: &str,
) -> Result<AppSettings, Vec<String>> {
    let mut s = AppSettings::defaults(current_tz);
    macro_rules! set {
        ($dst:expr, $src:expr) => {
            if let Some(v) = $src {
                $dst = v;
            }
        };
    }
    set!(s.schedule.limit_easy, file.limit_easy);
    set!(s.schedule.limit_medium, file.limit_medium);
    set!(s.schedule.limit_hard, file.limit_hard);
    set!(s.schedule.min_interval, file.min_interval);
    set!(s.schedule.reset_interval, file.reset_interval);
    set!(s.schedule.clean_multiplier, file.clean_multiplier);
    set!(s.schedule.max_interval, file.max_interval);
    set!(s.schedule.clean_multiplier_hard, file.clean_multiplier_hard);
    set!(s.schedule.notes_divider, file.notes_divider);
    set!(s.max_repeats_per_day, file.max_repeats_per_day);
    set!(s.new_per_day, file.new_per_day);
    set!(s.soon_days, file.soon_days);
    set!(s.goal_total, file.goal_total);
    set!(s.timezone, file.timezone.clone());
    set!(s.sprint.max_interval, file.sprint_max_interval);
    set!(s.sprint.clean_multiplier, file.sprint_clean_multiplier);
    set!(
        s.sprint.clean_multiplier_hard,
        file.sprint_clean_multiplier_hard
    );
    set!(
        s.sprint.max_repeats_per_day,
        file.sprint_max_repeats_per_day
    );
    set!(s.sprint.new_per_day, file.sprint_new_per_day);
    if let Some(m) = &file.mode {
        s.mode =
            Mode::parse(m).ok_or_else(|| vec![format!("настройки: неизвестный режим {m:?}")])?;
    }
    if legacy {
        if s.schedule.max_interval == 60 {
            s.schedule.max_interval = 180;
        }
        if s.max_repeats_per_day == 8 {
            s.max_repeats_per_day = 5;
        }
        if s.new_per_day == 2 {
            s.new_per_day = 1;
        }
    }
    let mut zones = timezones();
    zones.push(current_tz.to_owned());
    SettingsForm::from(&s).parse(&zones).map_err(|e| {
        e.into_iter()
            .map(|(k, v)| format!("настройки: {k}: {v}"))
            .collect()
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportPlan {
    pub new_attempts: usize,
    pub new_problems: usize,
    pub duplicates: usize,
    pub new_patterns: Vec<String>,
    pub settings_restored: bool,
}

type Key = (i32, Date, i32, Help);

fn key(a: &AttemptIn) -> Key {
    (a.problem, a.date, a.minutes, a.help)
}

/// Индексы попыток файла, которые будут вставлены, и число дублей.
/// Дубль гасит одну существующую попытку (мультимножество): одинаковые попытки
/// внутри файла не теряются, но повторный импорт даёт 0 новых.
fn split_new(rows: &[AttemptIn], mut existing: HashMap<Key, usize>) -> (Vec<usize>, usize) {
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

/// Ошибки согласованности с БД: попытки задач, которых нет ни в файле, ни в базе.
fn orphan_errors(data: &ImportData, have: &HashSet<i32>) -> Vec<String> {
    let known: HashSet<i32> = data.problems.iter().map(|p| p.number).collect();
    let mut missing: Vec<i32> = data
        .attempts
        .iter()
        .map(|a| a.problem)
        .filter(|n| !known.contains(n) && !have.contains(n))
        .collect();
    missing.sort_unstable();
    missing.dedup();
    missing
        .into_iter()
        .map(|n| format!("попытки задачи #{n}: задачи нет ни в файле, ни в базе"))
        .collect()
}

/// Что уже есть в базе по задаче: тип и есть ли попытки.
type Existing = HashMap<i32, (ProblemKind, bool)>;

async fn existing_problems<'e, E>(db: E) -> sqlx::Result<Existing>
where
    E: sqlx::PgExecutor<'e>,
{
    let rows = sqlx::query!(
        r#"SELECT number, kind,
                  EXISTS (SELECT 1 FROM attempts a WHERE a.problem = p.number) AS "solved!"
           FROM problems p"#
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let kind = ProblemKind::parse(&r.kind).unwrap_or_default();
            (r.number, (kind, r.solved))
        })
        .collect())
}

/// Задача из списка живёт только с попытками: после импорта таких без попыток быть не должно.
fn unsolved_list_errors(data: &ImportData, have: &Existing) -> Vec<String> {
    let in_file: HashSet<i32> = data.attempts.iter().map(|a| a.problem).collect();
    data.problems
        .iter()
        .filter(|p| {
            let old = have.get(&p.number);
            let kind = p.kind.or(old.map(|o| o.0)).unwrap_or_default();
            !kind.is_control() && !in_file.contains(&p.number) && !old.is_some_and(|o| o.1)
        })
        .map(|p| {
            format!(
                "задача #{}: задача из списка должна иметь хотя бы одну попытку",
                p.number
            )
        })
        .collect()
}

/// Превью: ничего не пишет.
pub async fn plan_import(
    db: &PgPool,
    data: &ImportData,
    restore_settings: bool,
) -> Result<ImportPlan, PlanError> {
    let (fresh, duplicates) = split_new(&data.attempts, existing_attempts(db).await?);
    let known: HashSet<String> = sqlx::query_scalar!("SELECT name FROM patterns")
        .fetch_all(db)
        .await?
        .into_iter()
        .collect();
    let existing = existing_problems(db).await?;
    let have: HashSet<i32> = existing.keys().copied().collect();
    let mut errors = orphan_errors(data, &have);
    errors.extend(unsolved_list_errors(data, &existing));
    if !errors.is_empty() {
        return Err(PlanError::Invalid(errors));
    }
    if restore_settings {
        check_settings(db, data).await?;
    }
    Ok(ImportPlan {
        new_attempts: fresh.len(),
        new_problems: data
            .problems
            .iter()
            .filter(|p| !have.contains(&p.number))
            .count(),
        duplicates,
        new_patterns: data
            .patterns
            .iter()
            .filter(|p| !known.contains(*p))
            .cloned()
            .collect(),
        settings_restored: restore_settings && data.settings.is_some(),
    })
}

#[derive(Debug)]
pub enum PlanError {
    /// Файл не годится: понятные пользователю причины.
    Invalid(Vec<String>),
    Db(sqlx::Error),
}

impl From<sqlx::Error> for PlanError {
    fn from(e: sqlx::Error) -> Self {
        Self::Db(e)
    }
}

async fn current_timezone<'e, E>(db: E) -> sqlx::Result<String>
where
    E: sqlx::PgExecutor<'e>,
{
    Ok(crate::repo::load_settings(db).await?.timezone)
}

async fn check_settings(db: &PgPool, data: &ImportData) -> Result<(), PlanError> {
    if let Some(raw) = &data.settings {
        let tz = current_timezone(db).await?;
        merge_settings(raw, data.legacy, &tz).map_err(PlanError::Invalid)?;
    }
    Ok(())
}

/// Применяет импорт одной транзакцией. Возвращает фактический итог.
pub async fn apply_import(
    pool: &PgPool,
    data: &ImportData,
    restore_settings: bool,
) -> Result<ImportPlan, PlanError> {
    let mut tx = pool.begin().await?;

    // Серия импортов не должна пересекаться (иначе гонка за sort_order и дубли).
    sqlx::query!("LOCK TABLE attempts, problems, patterns IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;

    let (fresh, duplicates) = split_new(&data.attempts, existing_attempts(&mut *tx).await?);
    let known: HashSet<String> = sqlx::query_scalar!("SELECT name FROM patterns")
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
    let existing = existing_problems(&mut *tx).await?;
    let have: HashSet<i32> = existing.keys().copied().collect();
    let mut errors = orphan_errors(data, &have);
    errors.extend(unsolved_list_errors(data, &existing));
    if !errors.is_empty() {
        return Err(PlanError::Invalid(errors));
    }
    let new_settings = match (&data.settings, restore_settings) {
        (Some(raw), true) => {
            let tz = current_timezone(&mut *tx).await?;
            Some(merge_settings(raw, data.legacy, &tz).map_err(PlanError::Invalid)?)
        }
        _ => None,
    };

    let new_patterns: Vec<String> = data
        .patterns
        .iter()
        .filter(|p| !known.contains(*p))
        .cloned()
        .collect();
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

    for p in &data.problems {
        sqlx::query!(
            r#"INSERT INTO problems (number, title, difficulty, pattern_id, slug, kind)
               VALUES ($1, $2, $3, (SELECT id FROM patterns WHERE name = $4), $5,
                       COALESCE($6, 'list'))
               ON CONFLICT (number) DO UPDATE
               SET title = EXCLUDED.title, difficulty = EXCLUDED.difficulty,
                   pattern_id = EXCLUDED.pattern_id, slug = EXCLUDED.slug,
                   kind = COALESCE($6, problems.kind)"#,
            p.number,
            p.title,
            DbDifficulty::from(p.difficulty) as DbDifficulty,
            p.pattern,
            p.slug,
            p.kind.map(ProblemKind::as_str),
        )
        .execute(&mut *tx)
        .await?;
    }

    // `fresh` — индексы по возрастанию, а `attempts` уже по (дата, id файла).
    for &i in &fresh {
        let a = &data.attempts[i];
        sqlx::query!(
            "INSERT INTO attempts (problem, solved_on, minutes, help, note, mode)
             VALUES ($1, $2, $3, $4, $5, $6)",
            a.problem,
            a.date,
            a.minutes,
            DbHelp::from(a.help) as DbHelp,
            a.note,
            a.mode.as_str(),
        )
        .execute(&mut *tx)
        .await?;
    }

    let settings_restored = new_settings.is_some();
    if let Some(s) = new_settings {
        crate::repo::update_settings(&mut *tx, &s).await?;
    }

    tx.commit().await?;
    Ok(ImportPlan {
        new_attempts: fresh.len(),
        new_problems: data
            .problems
            .iter()
            .filter(|p| !have.contains(&p.number))
            .count(),
        duplicates,
        new_patterns,
        settings_restored,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    fn parse(s: &str) -> ImportData {
        parse_json(s.as_bytes()).unwrap_or_else(|e| panic!("{e:?}"))
    }

    #[test]
    fn broken_json_is_readable_error() {
        let e = parse_json(b"{\"attempts\": [").unwrap_err();
        assert_eq!(e.len(), 1);
        assert!(e[0].starts_with("не удалось прочитать JSON"), "{e:?}");
        assert!(parse_json(b"").is_err());
        assert!(parse_json(b"{}").is_err());
        assert!(parse_json(b"id,date\n1,2").is_err());
    }

    #[test]
    fn field_errors_are_listed() {
        let e = parse_json(
            br#"{"patterns":[{"id":1,"name":"A"}],
                 "problems":[{"number":1,"title":"T","difficulty":"Huge","pattern_id":1}],
                 "attempts":[{"problem":1,"solved_on":"03.08.2026","minutes":1,"help":"None"},
                             {"problem":1,"solved_on":"2026-08-03","minutes":1,"help":"Hm"}]}"#,
        )
        .unwrap_err();
        assert_eq!(e.len(), 3, "{e:?}");
    }

    #[test]
    fn old_format_maps_patterns_through_the_file_itself() {
        // id паттернов файла (101, 102) не совпадают ни с чем в БД; slow_multiplier игнорируется.
        let d = parse(
            r#"{"patterns":[{"id":101,"name":"Zed"},{"id":102,"name":"Tree DFS"}],
                "problems":[{"number":7,"title":"Seven","difficulty":"Easy","pattern_id":102}],
                "attempts":[{"id":9,"problem":7,"solved_on":"2026-08-03","minutes":4,"help":"None","note":null}],
                "settings":{"slow_multiplier":1.5,"max_interval":60}}"#,
        );
        assert_eq!(d.problems[0].pattern, "Tree DFS");
        assert_eq!(d.patterns, ["Zed", "Tree DFS"]);
        assert!(d.legacy);
        assert_eq!(d.attempts[0].mode, Mode::Learn);
    }

    #[test]
    fn attempts_keep_file_order_within_a_day() {
        let d = parse(
            r#"{"patterns":[{"id":1,"name":"A"}],
                "problems":[{"number":1,"title":"T","difficulty":"Easy","pattern_id":1}],
                "attempts":[
                  {"id":5,"problem":1,"solved_on":"2026-08-05","minutes":3,"help":"None"},
                  {"id":3,"problem":1,"solved_on":"2026-08-03","minutes":20,"help":"Solution"},
                  {"id":4,"problem":1,"solved_on":"2026-08-03","minutes":4,"help":"None"}]}"#,
        );
        let m: Vec<_> = d.attempts.iter().map(|a| a.minutes).collect();
        assert_eq!(m, [20, 4, 3]);
    }

    #[test]
    fn legacy_settings_get_migration_rule() {
        let raw: RawSettings = serde_json::from_str(
            r#"{"max_interval":60,"max_repeats_per_day":8,"new_per_day":2,"timezone":"UTC"}"#,
        )
        .unwrap();
        let s = merge_settings(&raw, true, "UTC").unwrap();
        assert_eq!(
            (
                s.schedule.max_interval,
                s.max_repeats_per_day,
                s.new_per_day
            ),
            (180, 5, 1)
        );
        // Изменённые пользователем значения не трогаются; в новом формате правило не действует.
        let raw: RawSettings =
            serde_json::from_str(r#"{"max_interval":90,"max_repeats_per_day":8,"new_per_day":3}"#)
                .unwrap();
        let s = merge_settings(&raw, true, "UTC").unwrap();
        assert_eq!(
            (
                s.schedule.max_interval,
                s.max_repeats_per_day,
                s.new_per_day
            ),
            (90, 5, 3)
        );
        let raw: RawSettings = serde_json::from_str(r#"{"max_interval":60}"#).unwrap();
        assert_eq!(
            merge_settings(&raw, false, "UTC")
                .unwrap()
                .schedule
                .max_interval,
            60
        );
    }

    #[test]
    fn missing_settings_keys_take_defaults_and_bad_ones_are_errors() {
        let s = merge_settings(&RawSettings::default(), false, "Asia/Tokyo").unwrap();
        assert_eq!(s, AppSettings::defaults("Asia/Tokyo"));
        let raw: RawSettings = serde_json::from_str(r#"{"clean_multiplier":0.5}"#).unwrap();
        assert!(merge_settings(&raw, false, "UTC").is_err());
    }

    #[test]
    fn base64_roundtrip_keeps_multiline_note() {
        let data = r#"{"patterns":[{"name":"A"}],"problems":[{"number":1,"title":"T","difficulty":"Easy","pattern":"A"}],
            "attempts":[{"problem":1,"solved_on":"2026-08-03","minutes":1,"help":"None","note":"a\r\nb"}]}"#;
        let decoded = STANDARD.decode(STANDARD.encode(data.as_bytes())).unwrap();
        let d = parse_json(&decoded).unwrap();
        assert_eq!(d.attempts[0].note.as_deref(), Some("a\nb"));
    }
}
