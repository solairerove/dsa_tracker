//! Слой БД: настройки и состояние задач (задача + попытки + расписание).

use std::collections::HashMap;

use sqlx::PgPool;
use time::Date;

use crate::domain::schedule::{AttemptInput, Difficulty, Help, ScheduleSettings, Step, schedule};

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
    pub schedule: ScheduleSettings,
    pub max_repeats_per_day: i32,
    pub new_per_day: i32,
    pub soon_days: i32,
    pub goal_total: i32,
    pub timezone: String,
}

pub async fn load_settings(pool: &PgPool) -> sqlx::Result<AppSettings> {
    let r = sqlx::query!(
        r#"SELECT limit_easy, limit_medium, limit_hard, min_interval, reset_interval,
                  max_interval,
                  clean_multiplier::float8 AS "clean_multiplier!",
                  slow_multiplier::float8  AS "slow_multiplier!",
                  notes_divider::float8    AS "notes_divider!",
                  max_repeats_per_day, new_per_day, soon_days, goal_total, timezone
           FROM settings WHERE id = 1"#
    )
    .fetch_one(pool)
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
            slow_multiplier: r.slow_multiplier,
            notes_divider: r.notes_divider,
        },
        max_repeats_per_day: r.max_repeats_per_day,
        new_per_day: r.new_per_day,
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
}

#[derive(Debug, Clone)]
pub struct ProblemState {
    pub number: i32,
    pub title: String,
    pub difficulty: Difficulty,
    pub pattern: String,
    /// По (solved_on, id).
    pub attempts: Vec<AttemptRow>,
    /// По шагу на попытку.
    pub steps: Vec<Step>,
    /// Дата повтора = due последней попытки.
    pub due: Date,
}

/// Все задачи с попытками и расписанием, по возрастанию номера.
pub async fn load_problem_states(
    pool: &PgPool,
    settings: &ScheduleSettings,
) -> sqlx::Result<Vec<ProblemState>> {
    let problems = sqlx::query!(
        r#"SELECT p.number, p.title, p.difficulty AS "difficulty: DbDifficulty",
                  pt.name AS pattern
           FROM problems p JOIN patterns pt ON pt.id = p.pattern_id
           ORDER BY p.number"#
    )
    .fetch_all(pool)
    .await?;
    let attempts = sqlx::query!(
        r#"SELECT id, problem, solved_on, minutes, help AS "help: DbHelp", note
           FROM attempts ORDER BY problem, solved_on, id"#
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
        });
    }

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
                difficulty,
                pattern: p.pattern,
                attempts,
                steps,
                due,
            })
        })
        .collect())
}
