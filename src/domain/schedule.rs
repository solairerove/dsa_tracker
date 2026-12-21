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
    /// Множитель Clean для задач Hard.
    pub clean_multiplier_hard: f64,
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
            max_interval: 180,
            clean_multiplier: 3.5,
            clean_multiplier_hard: 2.5,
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

/// Не уложился в лимит (без подсказок) = провал, как и любая подсказка.
fn grade(a: &AttemptInput, limit: i32) -> Grade {
    if a.help == Help::None && a.minutes <= limit {
        Grade::Clean
    } else {
        Grade::Reset
    }
}

fn next_interval(
    grade: Grade,
    help: Help,
    difficulty: Difficulty,
    prev: i32,
    s: &ScheduleSettings,
) -> i32 {
    let p = f64::from(prev);
    match grade {
        Grade::Clean => {
            let m = if difficulty == Difficulty::Hard {
                s.clean_multiplier_hard
            } else {
                s.clean_multiplier
            };
            s.max_interval.min(s.min_interval.max(round_days(p * m)))
        }
        // Solution — цепочка начинается заново.
        Grade::Reset if help == Help::Solution => s.reset_interval,
        // Notes или время сверх лимита — ступенька вниз.
        Grade::Reset if prev > 0 => s
            .max_interval
            .min(s.min_interval.max(round_days(p / s.notes_divider))),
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
            let interval = next_interval(grade, a.help, difficulty, prev, settings);
            let step = Step {
                grade,
                prev,
                interval,
                // При огромном max_interval дата упирается в Date::MAX, а не паникует.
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
        let steps = schedule(&attempts, difficulty, &s60());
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

    use Grade::{Clean, Reset};
    use Help::{None as N, Notes, Solution};

    /// Векторы SPEC §5 посчитаны с потолком 60; профиль Обучения теперь 180.
    fn s60() -> ScheduleSettings {
        ScheduleSettings {
            max_interval: 60,
            ..ScheduleSettings::default()
        }
    }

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
                    Reset,
                    0,
                    2,
                    date!(2026 - 08 - 08),
                ),
                (
                    date!(2026 - 08 - 10),
                    20,
                    Solution,
                    Reset,
                    2,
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
                    Reset,
                    0,
                    2,
                    date!(2026 - 08 - 20),
                ),
                (
                    date!(2026 - 08 - 21),
                    30,
                    Solution,
                    Reset,
                    2,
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
            assert_eq!(schedule(&at(limit + 1), d, &s)[0].grade, Reset);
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
            clean_multiplier: 1e9,
            max_interval: i32::MAX,
            ..ScheduleSettings::default()
        };
        let clean = AttemptInput {
            solved_on: date!(2026 - 12 - 01),
            minutes: 1,
            help: Help::None,
        };
        let steps = schedule(&[clean, clean, clean], Difficulty::Easy, &settings);
        assert_eq!(steps[2].due, Date::MAX);
    }

    fn attempts(rows: &[(i32, Help)]) -> Vec<AttemptInput> {
        rows.iter()
            .map(|&(minutes, help)| AttemptInput {
                solved_on: date!(2026 - 01 - 01),
                minutes,
                help,
            })
            .collect()
    }

    fn intervals(rows: &[(i32, Help)], d: Difficulty) -> Vec<i32> {
        schedule(&attempts(rows), d, &s60())
            .iter()
            .map(|s| s.interval)
            .collect()
    }

    #[test]
    fn clean_chain_hard_uses_hard_multiplier() {
        // 7.5 → 8, 125 → потолок 60.
        assert_eq!(
            intervals(&[(1, N); 5], Difficulty::Hard),
            [3, 8, 20, 50, 60]
        );
        // Medium с теми же попытками — обычный множитель.
        assert_eq!(intervals(&[(1, N); 4], Difficulty::Medium), [3, 11, 39, 60]);
    }

    #[test]
    fn over_limit_without_help_steps_down_like_notes() {
        // prev = 39 (три Clean), затем 30 мин > 25 → round(39 / 3.5) = 11.
        let mut rows = vec![(1, N); 3];
        rows.push((30, N));
        let steps = schedule(&attempts(&rows), Difficulty::Medium, &s60());
        assert_eq!(steps[3].grade, Reset);
        assert_eq!((steps[3].prev, steps[3].interval), (39, 11));
    }

    #[test]
    fn over_limit_at_ceiling_stays_within_max_interval() {
        // Регрессия: «долго, но без подсказок» при prev = 60 давало 90 дней.
        let mut rows = vec![(1, N); 4];
        rows.push((99, N));
        let got = intervals(&rows, Difficulty::Easy);
        assert_eq!(got, [3, 11, 39, 60, 17]);
        assert!(got.iter().all(|&i| i <= 60));
    }

    fn mode_intervals(mode: crate::domain::mode::Mode, d: Difficulty, n: usize) -> Vec<i32> {
        use crate::domain::mode::effective_params;
        use crate::repo::AppSettings;
        let mut app = AppSettings::defaults("UTC");
        app.mode = mode;
        schedule(
            &attempts(&vec![(1, N); n]),
            d,
            &effective_params(&app).schedule,
        )
        .iter()
        .map(|s| s.interval)
        .collect()
    }

    #[test]
    fn clean_chains_per_mode() {
        use crate::domain::mode::Mode::{Learn, Sprint};
        // Обучение: 39 × 3.5 = 136.5 → 137, затем потолок 180.
        assert_eq!(
            mode_intervals(Learn, Difficulty::Medium, 5),
            [3, 11, 39, 137, 180]
        );
        assert_eq!(
            mode_intervals(Learn, Difficulty::Hard, 6),
            [3, 8, 20, 50, 125, 180]
        );
        assert_eq!(
            mode_intervals(Sprint, Difficulty::Medium, 5),
            [3, 8, 20, 45, 45]
        );
        assert_eq!(
            mode_intervals(Sprint, Difficulty::Hard, 5),
            [3, 6, 12, 24, 45]
        );
    }

    /// Вектор #705 из SPEC §5 при потолке 180 (Обучение): 39 → 137 вместо 60 — ожидаемо.
    #[test]
    fn vector_705_with_learn_ceiling() {
        let rows = [
            (16, N),
            (20, Solution),
            (8, N),
            (12, Notes),
            (6, N),
            (4, N),
            (5, N),
        ];
        assert_eq!(
            schedule(
                &attempts(&rows),
                Difficulty::Easy,
                &ScheduleSettings::default()
            )
            .iter()
            .map(|s| s.interval)
            .collect::<Vec<_>>(),
            [2, 2, 7, 3, 11, 39, 137]
        );
    }

    /// Инвариант: при настройках, проходящих валидацию (`min ≤ max`, `reset ≤ max`,
    /// множители и делитель ≥ 1), любой интервал лежит в `[min(reset, min), max]`.
    #[test]
    fn interval_always_within_bounds() {
        let limits = [(1, 1, 1), (15, 25, 30)];
        let ints = [
            (1, 1, 1),
            (3, 2, 60),
            (3, 2, 3),
            (1, 5, 5),
            (7, 1, 90),
            (2, 2, 2),
        ];
        let mults = [1.0, 1.5, 2.5, 3.5, 10.0];
        let divs = [1.0, 1.5, 3.5, 10.0];
        let minutes = [0, 1, 15, 16, 25, 26, 30, 31, 999];
        let helps = [Help::None, Help::Notes, Help::Solution];
        let diffs = [Difficulty::Easy, Difficulty::Medium, Difficulty::Hard];
        let mut checked = 0u64;
        for &(le, lm, lh) in &limits {
            for &(min_i, reset_i, max_i) in &ints {
                for &cm in &mults {
                    for &cmh in &mults {
                        for &nd in &divs {
                            let st = ScheduleSettings {
                                limit_easy: le,
                                limit_medium: lm,
                                limit_hard: lh,
                                min_interval: min_i,
                                reset_interval: reset_i,
                                max_interval: max_i,
                                clean_multiplier: cm,
                                clean_multiplier_hard: cmh,
                                notes_divider: nd,
                            };
                            let (lo, hi) = (reset_i.min(min_i), max_i);
                            for &d in &diffs {
                                for prev in 0..=max_i {
                                    for &m in &minutes {
                                        for &h in &helps {
                                            let g = grade(&attempts(&[(m, h)])[0], st.limit(d));
                                            let got = next_interval(g, h, d, prev, &st);
                                            assert!(
                                                (lo..=hi).contains(&got),
                                                "{got} вне [{lo}, {hi}]: prev={prev} {m} мин {h:?} {d:?} {st:?}"
                                            );
                                            checked += 1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(checked > 100_000);
    }

    /// Инвариант для обоих профилей по умолчанию.
    #[test]
    fn interval_within_bounds_for_both_profiles() {
        use crate::domain::mode::{Mode, effective_params_for};
        use crate::repo::AppSettings;
        let app = AppSettings::defaults("UTC");
        for mode in [Mode::Learn, Mode::Sprint] {
            let st = effective_params_for(&app, mode).schedule;
            let lo = st.reset_interval.min(st.min_interval);
            for d in [Difficulty::Easy, Difficulty::Medium, Difficulty::Hard] {
                for prev in 0..=st.max_interval {
                    for m in [0, 15, 16, 25, 26, 30, 31, 999] {
                        for h in [Help::None, Help::Notes, Help::Solution] {
                            let g = grade(&attempts(&[(m, h)])[0], st.limit(d));
                            let got = next_interval(g, h, d, prev, &st);
                            assert!(
                                (lo..=st.max_interval).contains(&got),
                                "{mode:?} {got}: prev={prev} {m} {h:?} {d:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}
