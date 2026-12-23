//! Слой БД: настройки и состояние задач (задача + попытки + расписание).

use std::collections::HashMap;

use sqlx::PgPool;
use time::Date;

use crate::domain::mode::{Mode, Profile, effective_params};
use crate::domain::schedule::{AttemptInput, Difficulty, Help, ScheduleSettings, Step, schedule};
use crate::settings_form::{Direction, swap_with_neighbor};

#[derive(Debug, Clone, Copy, sqlx::Type)]
#[sqlx(type_name = "difficulty")]
pub enum DbDifficulty {
    Easy,
    Medium,
    Hard,
}

#[derive(Debug, Clone, Copy, sqlx::Type)]
#[sqlx(type_name = "help_kind")]
pub enum DbHelp {
    None,
    Notes,
    Solution,
}

impl From<Difficulty> for DbDifficulty {
    fn from(d: Difficulty) -> Self {
        match d {
            Difficulty::Easy => Self::Easy,
            Difficulty::Medium => Self::Medium,
            Difficulty::Hard => Self::Hard,
        }
    }
}

impl From<DbDifficulty> for Difficulty {
    fn from(d: DbDifficulty) -> Self {
        match d {
            DbDifficulty::Easy => Self::Easy,
            DbDifficulty::Medium => Self::Medium,
            DbDifficulty::Hard => Self::Hard,
        }
    }
}

impl From<Help> for DbHelp {
    fn from(h: Help) -> Self {
        match h {
            Help::None => Self::None,
            Help::Notes => Self::Notes,
            Help::Solution => Self::Solution,
        }
    }
}

impl From<DbHelp> for Help {
    fn from(h: DbHelp) -> Self {
        match h {
            DbHelp::None => Self::None,
            DbHelp::Notes => Self::Notes,
            DbHelp::Solution => Self::Solution,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppSettings {
    /// Общие параметры + множители и потолок профиля Обучения.
    pub schedule: ScheduleSettings,
    /// Профиль Обучения.
    pub max_repeats_per_day: i32,
    pub new_per_day: i32,
    /// Текущий режим.
    pub mode: Mode,
    /// Профиль Подготовки.
    pub sprint: Profile,
    pub soon_days: i32,
    pub goal_total: i32,
    pub timezone: String,
}

impl AppSettings {
    /// Профиль режима (Обучение собирается из полей `schedule` и `*_per_day`).
    pub fn profile(&self, mode: Mode) -> Profile {
        match mode {
            Mode::Learn => Profile {
                max_interval: self.schedule.max_interval,
                clean_multiplier: self.schedule.clean_multiplier,
                clean_multiplier_hard: self.schedule.clean_multiplier_hard,
                max_repeats_per_day: self.max_repeats_per_day,
                new_per_day: self.new_per_day,
            },
            Mode::Sprint => self.sprint.clone(),
        }
    }

    /// Значения по умолчанию (SPEC, приложение A); пояс своего умолчания здесь не имеет.
    pub fn defaults(timezone: impl Into<String>) -> Self {
        Self {
            schedule: ScheduleSettings::default(),
            max_repeats_per_day: 5,
            new_per_day: 1,
            mode: Mode::Learn,
            sprint: Profile::sprint_default(),
            soon_days: 2,
            goal_total: 250,
            timezone: timezone.into(),
        }
    }
}

pub async fn update_settings<'e, E>(db: E, s: &AppSettings) -> sqlx::Result<()>
where
    E: sqlx::PgExecutor<'e>,
{
    let c = &s.schedule;
    sqlx::query!(
        "UPDATE settings SET
           limit_easy = $1, limit_medium = $2, limit_hard = $3,
           min_interval = $4, reset_interval = $5, max_interval = $6,
           clean_multiplier = $7::float8::numeric,
           clean_multiplier_hard = $8::float8::numeric,
           notes_divider = $9::float8::numeric,
           max_repeats_per_day = $10, new_per_day = $11, soon_days = $12,
           goal_total = $13, timezone = $14, mode = $15,
           sprint_max_interval = $16,
           sprint_clean_multiplier = $17::float8::numeric,
           sprint_clean_multiplier_hard = $18::float8::numeric,
           sprint_max_repeats_per_day = $19, sprint_new_per_day = $20
         WHERE id = 1",
        c.limit_easy,
        c.limit_medium,
        c.limit_hard,
        c.min_interval,
        c.reset_interval,
        c.max_interval,
        c.clean_multiplier,
        c.clean_multiplier_hard,
        c.notes_divider,
        s.max_repeats_per_day,
        s.new_per_day,
        s.soon_days,
        s.goal_total,
        s.timezone,
        s.mode.as_str(),
        s.sprint.max_interval,
        s.sprint.clean_multiplier,
        s.sprint.clean_multiplier_hard,
        s.sprint.max_repeats_per_day,
        s.sprint.new_per_day
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Переключает режим.
pub async fn set_mode(pool: &PgPool, mode: Mode) -> sqlx::Result<()> {
    sqlx::query!("UPDATE settings SET mode = $1 WHERE id = 1", mode.as_str())
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn load_settings<'e, E>(db: E) -> sqlx::Result<AppSettings>
where
    E: sqlx::PgExecutor<'e>,
{
    let r = sqlx::query!(
        r#"SELECT limit_easy, limit_medium, limit_hard, min_interval, reset_interval,
                  max_interval,
                  clean_multiplier::float8 AS "clean_multiplier!",
                  clean_multiplier_hard::float8 AS "clean_multiplier_hard!",
                  notes_divider::float8    AS "notes_divider!",
                  max_repeats_per_day, new_per_day, soon_days, goal_total, timezone, mode,
                  sprint_max_interval,
                  sprint_clean_multiplier::float8 AS "sprint_clean_multiplier!",
                  sprint_clean_multiplier_hard::float8 AS "sprint_clean_multiplier_hard!",
                  sprint_max_repeats_per_day, sprint_new_per_day
           FROM settings WHERE id = 1"#
    )
    .fetch_one(db)
    .await?;
    Ok(AppSettings {
        schedule: ScheduleSettings {
            limit_easy: r.limit_easy,
            limit_medium: r.limit_medium,
            limit_hard: r.limit_hard,
            min_interval: r.min_interval,
            reset_interval: r.reset_interval,
            max_interval: r.max_interval,
            clean_multiplier: r.clean_multiplier,
            clean_multiplier_hard: r.clean_multiplier_hard,
            notes_divider: r.notes_divider,
        },
        max_repeats_per_day: r.max_repeats_per_day,
        new_per_day: r.new_per_day,
        mode: Mode::parse(&r.mode).unwrap_or_default(),
        sprint: Profile {
            max_interval: r.sprint_max_interval,
            clean_multiplier: r.sprint_clean_multiplier,
            clean_multiplier_hard: r.sprint_clean_multiplier_hard,
            max_repeats_per_day: r.sprint_max_repeats_per_day,
            new_per_day: r.sprint_new_per_day,
        },
        soon_days: r.soon_days,
        goal_total: r.goal_total,
        timezone: r.timezone,
    })
}

#[derive(Debug, Clone)]
pub struct AttemptRow {
    pub id: i64,
    pub solved_on: Date,
    pub minutes: i32,
    pub help: Help,
    pub note: Option<String>,
    /// Режим, в котором записана попытка (только история).
    pub mode: Mode,
}

/// Тип задачи: из списка (в ротации) или контрольная (SPEC §5б).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProblemKind {
    #[default]
    List,
    Control,
}

impl ProblemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Control => "control",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "list" => Some(Self::List),
            "control" => Some(Self::Control),
            _ => None,
        }
    }

    pub fn is_control(self) -> bool {
        self == Self::Control
    }
}

/// Контрольная задача с попытками: расписания у неё нет. Без попыток — «ждёт».
#[derive(Debug, Clone)]
pub struct Control {
    pub number: i32,
    pub title: String,
    pub slug: Option<String>,
    pub difficulty: Difficulty,
    pub pattern: String,
    /// По (solved_on, id); первая решает, остальные — перерешивания.
    pub attempts: Vec<AttemptRow>,
}

#[derive(Debug, Clone)]
pub struct ProblemState {
    pub number: i32,
    pub title: String,
    /// Заданный вручную; `None` — вычисляется из названия.
    pub slug: Option<String>,
    pub difficulty: Difficulty,
    pub pattern: String,
    /// По (solved_on, id).
    pub attempts: Vec<AttemptRow>,
    /// По шагу на попытку.
    pub steps: Vec<Step>,
    /// Дата повтора = due последней попытки.
    pub due: Date,
}

/// Попытки задач одного типа, по задачам, внутри — по (solved_on, id).
async fn load_attempts(
    pool: &PgPool,
    kind: ProblemKind,
) -> sqlx::Result<HashMap<i32, Vec<AttemptRow>>> {
    let attempts = sqlx::query!(
        r#"SELECT a.id, a.problem, a.solved_on, a.minutes, a.help AS "help: DbHelp", a.note, a.mode
           FROM attempts a JOIN problems p ON p.number = a.problem
           WHERE p.kind = $1
           ORDER BY a.problem, a.solved_on, a.id"#,
        kind.as_str()
    )
    .fetch_all(pool)
    .await?;

    let mut by_problem: HashMap<i32, Vec<AttemptRow>> = HashMap::new();
    for a in attempts {
        by_problem.entry(a.problem).or_default().push(AttemptRow {
            id: a.id,
            solved_on: a.solved_on,
            minutes: a.minutes,
            help: a.help.into(),
            note: a.note,
            mode: Mode::parse(&a.mode).unwrap_or_default(),
        });
    }
    Ok(by_problem)
}

/// Все контрольные, по возрастанию номера.
pub async fn load_controls(pool: &PgPool) -> sqlx::Result<Vec<Control>> {
    let problems = sqlx::query!(
        r#"SELECT p.number, p.title, p.slug, p.difficulty AS "difficulty: DbDifficulty",
                  pt.name AS pattern
           FROM problems p JOIN patterns pt ON pt.id = p.pattern_id
           WHERE p.kind = 'control'
           ORDER BY p.number"#
    )
    .fetch_all(pool)
    .await?;
    let mut by_problem = load_attempts(pool, ProblemKind::Control).await?;
    Ok(problems
        .into_iter()
        .map(|p| Control {
            number: p.number,
            title: p.title,
            slug: p.slug,
            difficulty: p.difficulty.into(),
            pattern: p.pattern,
            attempts: by_problem.remove(&p.number).unwrap_or_default(),
        })
        .collect())
}

/// Задачи из списка с попытками и расписанием, по возрастанию номера.
/// Контрольные сюда не попадают (см. `load_controls`).
pub async fn load_problem_states(
    pool: &PgPool,
    app: &AppSettings,
) -> sqlx::Result<Vec<ProblemState>> {
    let settings = &effective_params(app).schedule;
    let problems = sqlx::query!(
        r#"SELECT p.number, p.title, p.slug, p.difficulty AS "difficulty: DbDifficulty",
                  pt.name AS pattern
           FROM problems p JOIN patterns pt ON pt.id = p.pattern_id
           WHERE p.kind = 'list'
           ORDER BY p.number"#
    )
    .fetch_all(pool)
    .await?;
    let mut by_problem = load_attempts(pool, ProblemKind::List).await?;

    Ok(problems
        .into_iter()
        .filter_map(|p| {
            let attempts = by_problem.remove(&p.number)?;
            let difficulty = Difficulty::from(p.difficulty);
            let inputs: Vec<_> = attempts
                .iter()
                .map(|a| AttemptInput {
                    solved_on: a.solved_on,
                    minutes: a.minutes,
                    help: a.help,
                })
                .collect();
            let steps = schedule(&inputs, difficulty, settings);
            let due = steps.last()?.due;
            Some(ProblemState {
                number: p.number,
                title: p.title,
                slug: p.slug,
                difficulty,
                pattern: p.pattern,
                attempts,
                steps,
                due,
            })
        })
        .collect())
}

/// Пересчитывает расписание тех же попыток с другими параметрами (превью переключения режима).
pub fn reschedule(states: &[ProblemState], settings: &ScheduleSettings) -> Vec<ProblemState> {
    states
        .iter()
        .map(|p| {
            let inputs: Vec<_> = p
                .attempts
                .iter()
                .map(|a| AttemptInput {
                    solved_on: a.solved_on,
                    minutes: a.minutes,
                    help: a.help,
                })
                .collect();
            let steps = schedule(&inputs, p.difficulty, settings);
            let due = steps.last().map_or(p.due, |s| s.due);
            ProblemState {
                steps,
                due,
                ..p.clone()
            }
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct PatternRow {
    pub id: i32,
    pub name: String,
}

/// Паттерны по `sort_order`.
pub async fn list_patterns(pool: &PgPool) -> sqlx::Result<Vec<PatternRow>> {
    sqlx::query_as!(
        PatternRow,
        "SELECT id, name FROM patterns ORDER BY sort_order, id"
    )
    .fetch_all(pool)
    .await
}

/// Паттерн и число задач в нём.
#[derive(Debug, Clone)]
pub struct PatternUsage {
    pub id: i32,
    pub name: String,
    pub problems: i64,
}

pub async fn list_pattern_usage(pool: &PgPool) -> sqlx::Result<Vec<PatternUsage>> {
    sqlx::query_as!(
        PatternUsage,
        r#"SELECT pt.id, pt.name, count(p.number) AS "problems!"
           FROM patterns pt LEFT JOIN problems p ON p.pattern_id = pt.id
           GROUP BY pt.id ORDER BY pt.sort_order, pt.id"#
    )
    .fetch_all(pool)
    .await
}

/// Транзакция, в которой никто другой не меняет паттерны: иначе гонка за `sort_order`.
async fn lock_patterns(pool: &PgPool) -> sqlx::Result<sqlx::Transaction<'_, sqlx::Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query!("LOCK TABLE patterns IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// Новый паттерн в конец списка. Занятое имя — unique violation.
pub async fn add_pattern(pool: &PgPool, name: &str) -> sqlx::Result<()> {
    let mut tx = lock_patterns(pool).await?;
    sqlx::query!(
        "INSERT INTO patterns (name, sort_order)
         SELECT $1, COALESCE(MAX(sort_order), 0) + 1 FROM patterns",
        name
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// `false`, если паттерна нет. Занятое имя — unique violation.
pub async fn rename_pattern(pool: &PgPool, id: i32, name: &str) -> sqlx::Result<bool> {
    let r = sqlx::query!("UPDATE patterns SET name = $2 WHERE id = $1", id, name)
        .execute(pool)
        .await?;
    Ok(r.rows_affected() > 0)
}

/// Меняет паттерн местами с соседом (на краю — ничего). `false`, если паттерна нет.
pub async fn move_pattern(pool: &PgPool, id: i32, dir: Direction) -> sqlx::Result<bool> {
    let mut tx = lock_patterns(pool).await?;
    let order: Vec<(i32, i32)> =
        sqlx::query!("SELECT id, sort_order FROM patterns ORDER BY sort_order, id")
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .map(|r| (r.id, r.sort_order))
            .collect();
    if !order.iter().any(|(i, _)| *i == id) {
        return Ok(false);
    }
    for (id, sort_order) in swap_with_neighbor(&order, id, dir).into_iter().flatten() {
        sqlx::query!(
            "UPDATE patterns SET sort_order = $2 WHERE id = $1",
            id,
            sort_order
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeletePattern {
    Deleted,
    InUse,
    NotFound,
}

/// Удаляет паттерн, только если в нём нет задач.
pub async fn delete_pattern(pool: &PgPool, id: i32) -> sqlx::Result<DeletePattern> {
    let r = sqlx::query!(
        "DELETE FROM patterns WHERE id = $1
           AND NOT EXISTS (SELECT 1 FROM problems WHERE pattern_id = $1)",
        id
    )
    .execute(pool)
    .await;
    match r {
        Ok(r) if r.rows_affected() > 0 => return Ok(DeletePattern::Deleted),
        Ok(_) => {}
        // Гонка: задачу добавили между проверкой и удалением.
        Err(sqlx::Error::Database(e)) if e.is_foreign_key_violation() => {
            return Ok(DeletePattern::InUse);
        }
        Err(e) => return Err(e),
    }
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM patterns WHERE id = $1) AS "e!""#,
        id
    )
    .fetch_one(pool)
    .await?;
    Ok(if exists {
        DeletePattern::InUse
    } else {
        DeletePattern::NotFound
    })
}

#[derive(Debug, Clone)]
pub struct ProblemInfo {
    pub number: i32,
    pub title: String,
    pub difficulty: Difficulty,
    pub pattern_id: i32,
    pub pattern: String,
    /// Заданный вручную; `None` — вычисляется из названия.
    pub slug: Option<String>,
    pub kind: ProblemKind,
}

pub async fn get_problem(pool: &PgPool, number: i32) -> sqlx::Result<Option<ProblemInfo>> {
    let r = sqlx::query!(
        r#"SELECT p.number, p.title, p.difficulty AS "difficulty: DbDifficulty",
                  p.pattern_id, pt.name AS pattern, p.slug, p.kind
           FROM problems p JOIN patterns pt ON pt.id = p.pattern_id
           WHERE p.number = $1"#,
        number
    )
    .fetch_optional(pool)
    .await?;
    Ok(r.map(|r| ProblemInfo {
        number: r.number,
        title: r.title,
        difficulty: r.difficulty.into(),
        pattern_id: r.pattern_id,
        pattern: r.pattern,
        slug: r.slug,
        kind: ProblemKind::parse(&r.kind).unwrap_or_default(),
    }))
}

/// Редактируемые поля задачи (номер не меняется).
#[derive(Debug, Clone)]
pub struct ProblemEdit {
    pub title: String,
    pub difficulty: Difficulty,
    pub pattern_id: i32,
    pub slug: Option<String>,
    pub kind: ProblemKind,
}

/// `false`, если задачи нет или её нельзя перевести в список (нет ни одной попытки).
pub async fn update_problem(pool: &PgPool, number: i32, e: &ProblemEdit) -> sqlx::Result<bool> {
    let r = sqlx::query!(
        "UPDATE problems SET title = $2, difficulty = $3, pattern_id = $4, slug = $5, kind = $6
         WHERE number = $1
           AND ($6 <> 'list' OR EXISTS (SELECT 1 FROM attempts WHERE problem = $1))",
        number,
        e.title,
        DbDifficulty::from(e.difficulty) as DbDifficulty,
        e.pattern_id,
        e.slug,
        e.kind.as_str()
    )
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// Последняя непустая заметка задачи (по `solved_on`, `id`).
pub async fn last_note(pool: &PgPool, number: i32) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar!(
        r#"SELECT note AS "note!" FROM attempts
           WHERE problem = $1 AND note IS NOT NULL AND btrim(note) <> ''
           ORDER BY solved_on DESC, id DESC LIMIT 1"#,
        number
    )
    .fetch_optional(pool)
    .await
}

#[derive(Debug, Clone)]
pub struct NewProblem {
    pub number: i32,
    pub title: String,
    pub difficulty: Difficulty,
    pub pattern_id: i32,
}

#[derive(Debug, Clone)]
pub struct NewAttempt {
    pub problem: i32,
    pub solved_on: Date,
    pub minutes: i32,
    pub help: Help,
    pub note: Option<String>,
    pub mode: Mode,
}

async fn insert_attempt_in(conn: &mut sqlx::PgConnection, a: &NewAttempt) -> sqlx::Result<i64> {
    sqlx::query_scalar!(
        r#"INSERT INTO attempts (problem, solved_on, minutes, help, note, mode)
           VALUES ($1, $2, $3, $4, $5, $6) RETURNING id"#,
        a.problem,
        a.solved_on,
        a.minutes,
        DbHelp::from(a.help) as DbHelp,
        a.note,
        a.mode.as_str()
    )
    .fetch_one(conn)
    .await
}

/// Попытка для существующей задачи. Возвращает id попытки.
pub async fn insert_attempt(pool: &PgPool, a: &NewAttempt) -> sqlx::Result<i64> {
    let mut conn = pool.acquire().await?;
    insert_attempt_in(&mut conn, a).await
}

/// Новая задача и её первая попытка — одной транзакцией.
pub async fn create_problem_with_attempt(
    pool: &PgPool,
    p: &NewProblem,
    a: &NewAttempt,
) -> sqlx::Result<i64> {
    let mut tx = pool.begin().await?;
    sqlx::query!(
        "INSERT INTO problems (number, title, difficulty, pattern_id) VALUES ($1, $2, $3, $4)",
        p.number,
        p.title,
        DbDifficulty::from(p.difficulty) as DbDifficulty,
        p.pattern_id
    )
    .execute(&mut *tx)
    .await?;
    let id = insert_attempt_in(&mut tx, a).await?;
    tx.commit().await?;
    Ok(id)
}

/// Новая контрольная без попыток. Занятый номер — unique violation.
pub async fn create_control(pool: &PgPool, p: &NewProblem) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO problems (number, title, difficulty, pattern_id, kind)
         VALUES ($1, $2, $3, $4, 'control')",
        p.number,
        p.title,
        DbDifficulty::from(p.difficulty) as DbDifficulty,
        p.pattern_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Удаляет контрольную вместе с попытками. `false`, если контрольной с таким номером нет.
pub async fn delete_control(pool: &PgPool, number: i32) -> sqlx::Result<bool> {
    let r = sqlx::query!(
        "DELETE FROM problems WHERE number = $1 AND kind = 'control'",
        number
    )
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// Удаляет попытку; если у задачи из списка не осталось попыток — удаляет и задачу
/// (в той же транзакции). Контрольная остаётся и снова «ждёт». `false`, если попытки нет.
pub async fn delete_attempt(pool: &PgPool, id: i64) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    let problem = sqlx::query_scalar!("DELETE FROM attempts WHERE id = $1 RETURNING problem", id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(problem) = problem else {
        return Ok(false);
    };
    sqlx::query!(
        "DELETE FROM problems WHERE number = $1 AND kind = 'list'
           AND NOT EXISTS (SELECT 1 FROM attempts WHERE problem = $1)",
        problem
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Попытка с названием задачи — для формы правки.
#[derive(Debug, Clone)]
pub struct AttemptDetail {
    pub id: i64,
    pub problem: i32,
    pub title: String,
    pub solved_on: Date,
    pub minutes: i32,
    pub help: Help,
    pub note: Option<String>,
    pub kind: ProblemKind,
}

pub async fn get_attempt(pool: &PgPool, id: i64) -> sqlx::Result<Option<AttemptDetail>> {
    let r = sqlx::query!(
        r#"SELECT a.id, a.problem, p.title, a.solved_on, a.minutes,
                  a.help AS "help: DbHelp", a.note, p.kind
           FROM attempts a JOIN problems p ON p.number = a.problem
           WHERE a.id = $1"#,
        id
    )
    .fetch_optional(pool)
    .await?;
    Ok(r.map(|r| AttemptDetail {
        id: r.id,
        problem: r.problem,
        title: r.title,
        solved_on: r.solved_on,
        minutes: r.minutes,
        help: r.help.into(),
        note: r.note,
        kind: ProblemKind::parse(&r.kind).unwrap_or_default(),
    }))
}

/// Редактируемые поля попытки (задача не меняется).
#[derive(Debug, Clone)]
pub struct AttemptEdit {
    pub solved_on: Date,
    pub minutes: i32,
    pub help: Help,
    pub note: Option<String>,
}

/// `false`, если попытки нет.
pub async fn update_attempt(pool: &PgPool, id: i64, e: &AttemptEdit) -> sqlx::Result<bool> {
    let r = sqlx::query!(
        "UPDATE attempts SET solved_on = $2, minutes = $3, help = $4, note = $5 WHERE id = $1",
        id,
        e.solved_on,
        e.minutes,
        DbHelp::from(e.help) as DbHelp,
        e.note
    )
    .execute(pool)
    .await?;
    Ok(r.rows_affected() > 0)
}

#[derive(Debug, serde::Serialize)]
pub struct PatternDump {
    pub id: i32,
    pub name: String,
    pub sort_order: i32,
}

#[derive(Debug, serde::Serialize)]
pub struct ProblemDump {
    pub number: i32,
    pub title: String,
    pub difficulty: &'static str,
    pub pattern_id: i32,
    /// Имя паттерна: файл переносим между базами.
    pub pattern: String,
    pub slug: Option<String>,
    pub kind: String,
    pub created_at: String,
}

#[derive(Debug, serde::Serialize)]
pub struct AttemptDump {
    pub id: i64,
    pub problem: i32,
    /// `YYYY-MM-DD`.
    pub solved_on: String,
    pub minutes: i32,
    pub help: &'static str,
    pub note: Option<String>,
    pub mode: String,
    pub created_at: String,
}

#[derive(Debug, serde::Serialize)]
pub struct SettingsDump {
    pub limit_easy: i32,
    pub limit_medium: i32,
    pub limit_hard: i32,
    pub min_interval: i32,
    pub reset_interval: i32,
    pub clean_multiplier: f64,
    pub max_interval: i32,
    pub clean_multiplier_hard: f64,
    pub notes_divider: f64,
    pub max_repeats_per_day: i32,
    pub new_per_day: i32,
    pub soon_days: i32,
    pub goal_total: i32,
    pub timezone: String,
    pub mode: String,
    pub sprint_max_interval: i32,
    pub sprint_clean_multiplier: f64,
    pub sprint_clean_multiplier_hard: f64,
    pub sprint_max_repeats_per_day: i32,
    pub sprint_new_per_day: i32,
}

impl From<&AppSettings> for SettingsDump {
    fn from(s: &AppSettings) -> Self {
        let c = &s.schedule;
        Self {
            limit_easy: c.limit_easy,
            limit_medium: c.limit_medium,
            limit_hard: c.limit_hard,
            min_interval: c.min_interval,
            reset_interval: c.reset_interval,
            clean_multiplier: c.clean_multiplier,
            max_interval: c.max_interval,
            clean_multiplier_hard: c.clean_multiplier_hard,
            notes_divider: c.notes_divider,
            max_repeats_per_day: s.max_repeats_per_day,
            new_per_day: s.new_per_day,
            soon_days: s.soon_days,
            goal_total: s.goal_total,
            timezone: s.timezone.clone(),
            mode: s.mode.as_str().to_owned(),
            sprint_max_interval: s.sprint.max_interval,
            sprint_clean_multiplier: s.sprint.clean_multiplier,
            sprint_clean_multiplier_hard: s.sprint.clean_multiplier_hard,
            sprint_max_repeats_per_day: s.sprint.max_repeats_per_day,
            sprint_new_per_day: s.sprint.new_per_day,
        }
    }
}

/// Версия формата `/export.json`.
pub const FORMAT_VERSION: u32 = 3;

/// Всё содержимое БД для `/export.json`.
#[derive(Debug, serde::Serialize)]
pub struct Dump {
    pub format_version: u32,
    pub patterns: Vec<PatternDump>,
    pub problems: Vec<ProblemDump>,
    pub attempts: Vec<AttemptDump>,
    pub settings: SettingsDump,
}

/// Снимок таблиц одной транзакцией (REPEATABLE READ).
pub async fn load_dump(pool: &PgPool) -> sqlx::Result<Dump> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let patterns = sqlx::query_as!(
        PatternDump,
        "SELECT id, name, sort_order FROM patterns ORDER BY sort_order, id"
    )
    .fetch_all(&mut *tx)
    .await?;
    let problems = sqlx::query!(
        r#"SELECT p.number, p.title, p.difficulty AS "difficulty: DbDifficulty", p.pattern_id,
                  pt.name AS pattern, p.slug, p.kind, p.created_at::text AS "created_at!"
           FROM problems p JOIN patterns pt ON pt.id = p.pattern_id ORDER BY p.number"#
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| ProblemDump {
        number: r.number,
        title: r.title,
        difficulty: match r.difficulty {
            DbDifficulty::Easy => "Easy",
            DbDifficulty::Medium => "Medium",
            DbDifficulty::Hard => "Hard",
        },
        pattern_id: r.pattern_id,
        pattern: r.pattern,
        slug: r.slug,
        kind: r.kind,
        created_at: r.created_at,
    })
    .collect();
    let attempts = sqlx::query!(
        r#"SELECT id, problem, solved_on::text AS "solved_on!", minutes,
                  help AS "help: DbHelp", note, mode, created_at::text AS "created_at!"
           FROM attempts ORDER BY solved_on, id"#
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| AttemptDump {
        id: r.id,
        problem: r.problem,
        solved_on: r.solved_on,
        minutes: r.minutes,
        help: match r.help {
            DbHelp::None => "None",
            DbHelp::Notes => "Notes",
            DbHelp::Solution => "Solution",
        },
        note: r.note,
        mode: r.mode,
        created_at: r.created_at,
    })
    .collect();
    let settings = load_settings(&mut *tx).await?;
    tx.commit().await?;
    Ok(Dump {
        format_version: FORMAT_VERSION,
        patterns,
        problems,
        attempts,
        settings: SettingsDump::from(&settings),
    })
}
