//! Ядро расписания повторений (SPEC §5). Чистые функции: без БД, HTTP и IO.

use time::{Date, Duration};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Difficulty {
    Easy,
    Medium,
    Hard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Help {
    None,
    Notes,
    Solution,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grade {
    Clean,
    Slow,
    Reset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Overdue,
    Today,
    Soon,
    Scheduled,
}

/// Поля таблицы `settings`, влияющие на расписание.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleSettings {
    pub limit_easy: i32,
    pub limit_medium: i32,
    pub limit_hard: i32,
    pub min_interval: i32,
    pub reset_interval: i32,
    pub max_interval: i32,
    pub clean_multiplier: f64,
    pub slow_multiplier: f64,
    pub notes_divider: f64,
}

impl Default for ScheduleSettings {
    fn default() -> Self {
        Self {
            limit_easy: 15,
            limit_medium: 25,
            limit_hard: 30,
            min_interval: 3,
            reset_interval: 2,
            max_interval: 60,
            clean_multiplier: 3.5,
            slow_multiplier: 1.5,
            notes_divider: 3.5,
        }
    }
}

impl ScheduleSettings {
    /// Лимит времени (минуты) для сложности.
    pub fn limit(&self, difficulty: Difficulty) -> i32 {
        match difficulty {
            Difficulty::Easy => self.limit_easy,
            Difficulty::Medium => self.limit_medium,
            Difficulty::Hard => self.limit_hard,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttemptInput {
    pub solved_on: Date,
    pub minutes: i32,
    pub help: Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub grade: Grade,
    pub prev: i32,
    pub interval: i32,
    pub due: Date,
}

/// Округление половины от нуля, как `ROUND(x, 0)` в Excel/Sheets.
fn round_days(x: f64) -> i32 {
    x.round() as i32
}

fn grade(a: &AttemptInput, limit: i32) -> Grade {
    if a.help != Help::None {
        Grade::Reset
    } else if a.minutes > limit {
        Grade::Slow
    } else {
        Grade::Clean
    }
}

fn next_interval(grade: Grade, help: Help, prev: i32, s: &ScheduleSettings) -> i32 {
    let p = f64::from(prev);
    match grade {
        Grade::Clean => s
            .max_interval
            .min(s.min_interval.max(round_days(p * s.clean_multiplier))),
        Grade::Slow => s.min_interval.max(round_days(p * s.slow_multiplier)),
        Grade::Reset if help == Help::Notes && prev > 0 => {
            s.min_interval.max(round_days(p / s.notes_divider))
        }
        Grade::Reset => s.reset_interval,
    }
}

/// Расписание одной задачи. `attempts` уже отсортированы по (`solved_on`, `id`).
/// Возвращает по шагу на каждую попытку; дата повтора задачи — `due` последнего.
pub fn schedule(
    attempts: &[AttemptInput],
    difficulty: Difficulty,
    settings: &ScheduleSettings,
) -> Vec<Step> {
    let limit = settings.limit(difficulty);
    let mut prev = 0;
    attempts
        .iter()
        .map(|a| {
            let grade = grade(a, limit);
            let interval = next_interval(grade, a.help, prev, settings);
            let step = Step {
                grade,
                prev,
                interval,
                // Интервалы Slow и Notes не ограничены сверху: при больших множителях
                // дата упирается в Date::MAX, а не паникует.
                due: a
                    .solved_on
                    .saturating_add(Duration::days(i64::from(interval))),
            };
            prev = interval;
            step
        })
        .collect()
}

pub fn status(due: Date, today: Date, soon_days: i32) -> Status {
    let days_left = (due - today).whole_days();
    if days_left < 0 {
        Status::Overdue
    } else if days_left == 0 {
        Status::Today
    } else if days_left <= i64::from(soon_days) {
        Status::Soon
    } else {
        Status::Scheduled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::date;

    type Row = (Date, i32, Help, Grade, i32, i32, Date);

    fn check(difficulty: Difficulty, rows: &[Row]) {
        let attempts: Vec<_> = rows
            .iter()
            .map(|r| AttemptInput {
                solved_on: r.0,
                minutes: r.1,
                help: r.2,
            })
            .collect();
        let steps = schedule(&attempts, difficulty, &ScheduleSettings::default());
        assert_eq!(steps.len(), rows.len());
        for (i, (step, r)) in steps.iter().zip(rows).enumerate() {
            let want = Step {
                grade: r.3,
                prev: r.4,
                interval: r.5,
                due: r.6,
            };
            assert_eq!(*step, want, "строка {i} ({})", r.0);
        }
    }

    use Grade::{Clean, Reset, Slow};
    use Help::{None as N, Notes, Solution};

    #[test]
    fn vector_1929_easy() {
        check(
            Difficulty::Easy,
            &[
                (
                    date!(2026 - 08 - 03),
                    4,
                    N,
                    Clean,
                    0,
                    3,
                    date!(2026 - 08 - 06),
                ),
                (
                    date!(2026 - 08 - 11),
                    3,
                    N,
                    Clean,
                    3,
                    11,
                    date!(2026 - 08 - 22),
                ),
                (
                    date!(2026 - 08 - 15),
                    2,
                    N,
                    Clean,
                    11,
                    39,
                    date!(2026 - 09 - 23),
                ),
                (
                    date!(2026 - 09 - 23),
                    2,
                    N,
                    Clean,
                    39,
                    60,
                    date!(2026 - 11 - 22),
                ),
            ],
        );
    }

    #[test]
    fn vector_705_easy() {
        check(
            Difficulty::Easy,
            &[
                (
                    date!(2026 - 08 - 06),
                    16,
                    N,
                    Slow,
                    0,
                    3,
                    date!(2026 - 08 - 09),
                ),
                (
                    date!(2026 - 08 - 10),
                    20,
                    Solution,
                    Reset,
                    3,
                    2,
                    date!(2026 - 08 - 12),
                ),
                (
                    date!(2026 - 08 - 14),
                    8,
                    N,
                    Clean,
                    2,
                    7,
                    date!(2026 - 08 - 21),
                ),
                (
                    date!(2026 - 08 - 19),
                    12,
                    Notes,
                    Reset,
                    7,
                    3,
                    date!(2026 - 08 - 22),
                ),
                (
                    date!(2026 - 08 - 21),
                    6,
                    N,
                    Clean,
                    3,
                    11,
                    date!(2026 - 09 - 01),
                ),
                (
                    date!(2026 - 08 - 26),
                    4,
                    N,
                    Clean,
                    11,
                    39,
                    date!(2026 - 10 - 04),
                ),
                (
                    date!(2026 - 09 - 20),
                    5,
                    N,
                    Clean,
                    39,
                    60,
                    date!(2026 - 11 - 19),
                ),
            ],
        );
    }

    #[test]
    fn vector_560_medium() {
        check(
            Difficulty::Medium,
            &[
                (
                    date!(2026 - 08 - 18),
                    28,
                    N,
                    Slow,
                    0,
                    3,
                    date!(2026 - 08 - 21),
                ),
                (
                    date!(2026 - 08 - 21),
                    30,
                    Solution,
                    Reset,
                    3,
                    2,
                    date!(2026 - 08 - 23),
                ),
                (
                    date!(2026 - 08 - 23),
                    7,
                    N,
                    Clean,
                    2,
                    7,
                    date!(2026 - 08 - 30),
                ),
                (
                    date!(2026 - 08 - 29),
                    9,
                    N,
                    Clean,
                    7,
                    25,
                    date!(2026 - 09 - 23),
                ),
                (
                    date!(2026 - 09 - 23),
                    25,
                    Notes,
                    Reset,
                    25,
                    7,
                    date!(2026 - 09 - 30),
                ),
                (
                    date!(2026 - 09 - 25),
                    18,
                    N,
                    Clean,
                    7,
                    25,
                    date!(2026 - 10 - 20),
                ),
            ],
        );
    }

    #[test]
    fn vector_25_hard() {
        check(
            Difficulty::Hard,
            &[
                (
                    date!(2026 - 10 - 08),
                    25,
                    Solution,
                    Reset,
                    0,
                    2,
                    date!(2026 - 10 - 10),
                ),
                (
                    date!(2026 - 10 - 10),
                    16,
                    Notes,
                    Reset,
                    2,
                    3,
                    date!(2026 - 10 - 13),
                ),
            ],
        );
    }

    #[test]
    fn vector_658_medium() {
        check(
            Difficulty::Medium,
            &[
                (
                    date!(2026 - 08 - 30),
                    25,
                    Solution,
                    Reset,
                    0,
                    2,
                    date!(2026 - 09 - 01),
                ),
                (
                    date!(2026 - 09 - 01),
                    35,
                    Solution,
                    Reset,
                    2,
                    2,
                    date!(2026 - 09 - 03),
                ),
                (
                    date!(2026 - 09 - 03),
                    7,
                    Solution,
                    Reset,
                    2,
                    2,
                    date!(2026 - 09 - 05),
                ),
                (
                    date!(2026 - 09 - 05),
                    30,
                    Notes,
                    Reset,
                    2,
                    3,
                    date!(2026 - 09 - 08),
                ),
                (
                    date!(2026 - 09 - 07),
                    10,
                    N,
                    Clean,
                    3,
                    11,
                    date!(2026 - 09 - 18),
                ),
                (
                    date!(2026 - 09 - 14),
                    17,
                    N,
                    Clean,
                    11,
                    39,
                    date!(2026 - 10 - 23),
                ),
            ],
        );
    }

    #[test]
    fn exactly_limit_is_clean() {
        let s = ScheduleSettings::default();
        for (d, limit) in [
            (Difficulty::Easy, 15),
            (Difficulty::Medium, 25),
            (Difficulty::Hard, 30),
        ] {
            let at = |minutes| {
                [AttemptInput {
                    solved_on: date!(2026 - 01 - 01),
                    minutes,
                    help: Help::None,
                }]
            };
            assert_eq!(schedule(&at(limit), d, &s)[0].grade, Clean);
            assert_eq!(schedule(&at(limit + 1), d, &s)[0].grade, Slow);
        }
    }

    #[test]
    fn status_boundaries() {
        let today = date!(2026 - 12 - 06);
        let soon = 2;
        let st = |offset: i64| status(today + Duration::days(offset), today, soon);
        assert_eq!(st(-1), Status::Overdue);
        assert_eq!(st(0), Status::Today);
        assert_eq!(st(1), Status::Soon);
        assert_eq!(st(soon.into()), Status::Soon);
        assert_eq!(st(i64::from(soon) + 1), Status::Scheduled);
    }

    #[test]
    fn changing_help_of_earlier_attempt_recomputes_later_intervals() {
        use time::macros::date;
        let st = ScheduleSettings::default();
        let mut a = vec![
            AttemptInput {
                solved_on: date!(2026 - 11 - 01),
                minutes: 10,
                help: Help::None,
            },
            AttemptInput {
                solved_on: date!(2026 - 11 - 04),
                minutes: 10,
                help: Help::None,
            },
        ];
        let before: Vec<_> = schedule(&a, Difficulty::Medium, &st)
            .iter()
            .map(|s| s.interval)
            .collect();
        assert_eq!(before, [3, 11]);
        a[0].help = Help::Solution;
        let after: Vec<_> = schedule(&a, Difficulty::Medium, &st)
            .iter()
            .map(|s| s.interval)
            .collect();
        assert_eq!(after, [2, 7]);
    }

    #[test]
    fn huge_interval_saturates_date_instead_of_panicking() {
        let settings = ScheduleSettings {
            slow_multiplier: 1e9,
            ..ScheduleSettings::default()
        };
        let slow = AttemptInput {
            solved_on: time::macros::date!(2026 - 12 - 01),
            minutes: 999,
            help: Help::None,
        };
        let steps = schedule(&[slow, slow, slow], Difficulty::Easy, &settings);
        assert_eq!(steps[2].due, Date::MAX);
    }
}
