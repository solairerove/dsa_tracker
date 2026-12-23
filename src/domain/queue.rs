//! Очередь экрана «Сегодня» (SPEC §6). Чистая функция: без БД и HTTP.

use time::Date;

use crate::domain::mode::{Mode, effective_params};
use crate::domain::schedule::{Difficulty, Grade, Status, status};
use crate::domain::success::Track;
use crate::domain::topic::{passed, result_label};
use crate::problems::leetcode_url;
use crate::repo::{AppSettings, AttemptRow, Control, ProblemState};

/// Задача в очереди повторов или в блоке «Скоро».
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueItem {
    pub number: i32,
    pub title: String,
    pub difficulty: Difficulty,
    pub pattern: String,
    /// Оценки всех попыток по порядку.
    pub grades: Vec<Grade>,
    /// `due - today`: < 0 — просрочено.
    pub days_left: i64,
    /// Последняя непустая заметка задачи (предзаполняет поле заметки); пусто, если нет.
    pub last_note: String,
    /// Задача на LeetCode.
    pub url: Option<String>,
}

impl QueueItem {
    pub fn letter(&self) -> &'static str {
        difficulty_letter(self.difficulty)
    }

    pub fn difficulty_css(&self) -> &'static str {
        difficulty_css(self.difficulty)
    }

    pub fn track(&self) -> Track {
        Track::new(&self.grades, None)
    }

    pub fn due_label(&self) -> String {
        match self.days_left {
            d if d < 0 => format!("просрочено {} дн", -d),
            0 => "сегодня".to_owned(),
            d => format!("через {d} дн"),
        }
    }
}

/// Попытка, сделанная сегодня.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoneItem {
    pub attempt_id: i64,
    pub number: i32,
    pub title: String,
    pub difficulty: Difficulty,
    pub pattern: String,
    /// Оценки всех попыток по порядку, включая сегодняшние.
    pub grades: Vec<Grade>,
    pub grade: Grade,
    pub interval: i32,
    /// Контрольная: подпись результата. Полосок и интервала у неё нет.
    pub control: Option<&'static str>,
    pub url: Option<String>,
}

impl DoneItem {
    pub fn letter(&self) -> &'static str {
        difficulty_letter(self.difficulty)
    }

    pub fn difficulty_css(&self) -> &'static str {
        difficulty_css(self.difficulty)
    }

    pub fn track(&self) -> Track {
        Track::new(&self.grades, None)
    }

    pub fn grade_name(&self) -> &'static str {
        grade_name(self.grade)
    }

    pub fn css(&self) -> &'static str {
        grade_css(self.grade)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Counters {
    pub overdue: usize,
    pub today: usize,
    pub new_today: usize,
    pub new_per_day: i32,
    /// Задачи, повторённые сегодня (новые не в счёт).
    pub repeats_done_today: usize,
    pub max_repeats_per_day: i32,
    pub total: usize,
    pub goal_total: i32,
}

impl Counters {
    /// Пора повторить и ещё не сделано сегодня, включая перенесённое.
    pub fn remaining(&self) -> usize {
        self.overdue + self.today
    }

    /// Задач от цели, целые проценты вниз.
    pub fn goal_pct(&self) -> usize {
        let goal = usize::try_from(self.goal_total).unwrap_or(0);
        (self.total * 100).checked_div(goal).unwrap_or(0)
    }
}

/// Новая задача, решённая сегодня.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewItem {
    pub number: i32,
    pub title: String,
}

impl NewItem {
    /// `#N Название`.
    pub fn label(&self) -> String {
        format!("#{} {}", self.number, self.title)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodayView {
    pub mode: Mode,
    /// Новые задачи сегодня (первая попытка сегодня), по номеру.
    pub new_items: Vec<NewItem>,
    /// К повтору сегодня: не больше `max_repeats_per_day` минус уже повторённые.
    pub due: Vec<QueueItem>,
    /// Не поместились в лимит: «переносится на завтра».
    pub deferred: Vec<QueueItem>,
    pub soon: Vec<QueueItem>,
    pub done: Vec<DoneItem>,
    pub counters: Counters,
}

impl TodayView {
    /// Показывать «Шаг 1 — новая задача»: в Обучении всегда, в Подготовке — только если
    /// новые в день не равны нулю.
    pub fn has_step_one(&self) -> bool {
        self.mode.is_learn() || self.counters.new_per_day > 0
    }

    /// Дневная цель новых выполнена.
    pub fn new_goal_reached(&self) -> bool {
        i64::try_from(self.counters.new_today).unwrap_or(i64::MAX)
            >= i64::from(self.counters.new_per_day)
    }

    /// Новые строкой через запятую.
    pub fn new_line(&self) -> String {
        self.new_items
            .iter()
            .map(NewItem::label)
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Повторять есть что, но дневной лимит уже выбран.
    pub fn limit_reached(&self) -> bool {
        self.due.is_empty() && !self.deferred.is_empty()
    }
}

pub fn difficulty_letter(d: Difficulty) -> &'static str {
    match d {
        Difficulty::Easy => "E",
        Difficulty::Medium => "M",
        Difficulty::Hard => "H",
    }
}

/// CSS-класс бейджа сложности.
pub fn difficulty_css(d: Difficulty) -> &'static str {
    match d {
        Difficulty::Easy => "diff-e",
        Difficulty::Medium => "diff-m",
        Difficulty::Hard => "diff-h",
    }
}

pub fn grade_name(g: Grade) -> &'static str {
    match g {
        Grade::Clean => "Clean",
        Grade::Reset => "Reset",
    }
}

pub fn grade_css(g: Grade) -> &'static str {
    match g {
        Grade::Clean => "clean",
        Grade::Reset => "reset",
    }
}

/// Последняя непустая заметка; `attempts` — по `(solved_on, id)`.
pub fn last_note(attempts: &[AttemptRow]) -> Option<&str> {
    attempts
        .iter()
        .rev()
        .filter_map(|a| a.note.as_deref())
        .find(|n| !n.trim().is_empty())
}

pub fn build_today(states: &[ProblemState], today: Date, settings: &AppSettings) -> TodayView {
    let params = effective_params(settings);
    let mut new_items = Vec::new();
    let mut queue = Vec::new();
    let mut soon = Vec::new();
    let mut done = Vec::new();
    let mut overdue = 0;
    let mut due_today = 0;
    let mut new_today = 0;
    let mut repeats_done_today = 0;

    for p in states {
        let new = p.attempts.first().is_some_and(|a| a.solved_on == today);
        if new {
            new_today += 1;
            new_items.push(NewItem {
                number: p.number,
                title: p.title.clone(),
            });
        }
        let url = leetcode_url(p.slug.as_deref(), &p.title);
        let grades: Vec<Grade> = p.steps.iter().map(|s| s.grade).collect();
        let mut solved_today = false;
        for (a, step) in p.attempts.iter().zip(&p.steps) {
            if a.solved_on == today {
                solved_today = true;
                done.push(DoneItem {
                    attempt_id: a.id,
                    number: p.number,
                    title: p.title.clone(),
                    difficulty: p.difficulty,
                    pattern: p.pattern.clone(),
                    grades: grades.clone(),
                    grade: step.grade,
                    interval: step.interval,
                    control: None,
                    url: url.clone(),
                });
            }
        }
        // Решённая сегодня задача живёт только в «Сделано сегодня».
        if solved_today {
            if !new {
                repeats_done_today += 1;
            }
            continue;
        }
        let item = || QueueItem {
            number: p.number,
            title: p.title.clone(),
            difficulty: p.difficulty,
            pattern: p.pattern.clone(),
            grades: grades.clone(),
            days_left: (p.due - today).whole_days(),
            last_note: last_note(&p.attempts).unwrap_or_default().to_owned(),
            url: url.clone(),
        };
        match status(p.due, today, settings.soon_days) {
            Status::Overdue => {
                overdue += 1;
                queue.push(item());
            }
            Status::Today => {
                due_today += 1;
                queue.push(item());
            }
            Status::Soon => soon.push(item()),
            Status::Scheduled => {}
        }
    }

    queue.sort_by_key(|i| (i.days_left, i.number));
    soon.sort_by_key(|i| (i.days_left, i.number));
    // Последняя записанная — сверху.
    done.sort_by_key(|d| std::cmp::Reverse(d.attempt_id));

    // Лимит — на весь день: уже повторённое его расходует.
    let limit = usize::try_from(params.max_repeats_per_day)
        .unwrap_or(0)
        .saturating_sub(repeats_done_today);
    let deferred = queue.split_off(limit.min(queue.len()));

    TodayView {
        mode: settings.mode,
        new_items,
        due: queue,
        deferred,
        soon,
        done,
        counters: Counters {
            overdue,
            today: due_today,
            new_today,
            new_per_day: params.new_per_day,
            repeats_done_today,
            max_repeats_per_day: params.max_repeats_per_day,
            total: states.len(),
            goal_total: settings.goal_total,
        },
    }
}

/// Добавляет в «Сделано сегодня» сегодняшние попытки контрольных. Очередь и счётчики
/// контрольные не видят.
pub fn add_done_controls(
    view: &mut TodayView,
    controls: &[Control],
    today: Date,
    settings: &AppSettings,
) {
    let limits = effective_params(settings).schedule;
    for c in controls {
        let limit = limits.limit(c.difficulty);
        for a in c.attempts.iter().filter(|a| a.solved_on == today) {
            view.done.push(DoneItem {
                attempt_id: a.id,
                number: c.number,
                title: c.title.clone(),
                difficulty: c.difficulty,
                pattern: c.pattern.clone(),
                grades: Vec::new(),
                grade: if passed(a.help, a.minutes, limit) {
                    Grade::Clean
                } else {
                    Grade::Reset
                },
                interval: 0,
                control: Some(result_label(a.help, a.minutes, limit)),
                url: leetcode_url(c.slug.as_deref(), &c.title),
            });
        }
    }
    view.done.sort_by_key(|d| std::cmp::Reverse(d.attempt_id));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::schedule::{Help, ScheduleSettings, Step};
    use time::Duration;
    use time::macros::date;

    const TODAY: Date = date!(2026 - 12 - 06);

    fn settings() -> AppSettings {
        AppSettings {
            schedule: ScheduleSettings::default(),
            max_repeats_per_day: 8,
            new_per_day: 2,
            mode: Mode::Learn,
            sprint: crate::domain::mode::Profile::sprint_default(),
            soon_days: 2,
            goal_total: 250,
            timezone: "UTC".into(),
        }
    }

    /// Задача с попытками в указанные дни (все Clean) и датой повтора `due`.
    fn problem(number: i32, solved: &[Date], due: Date) -> ProblemState {
        problem_graded(number, solved, due, Grade::Clean)
    }

    fn problem_graded(number: i32, solved: &[Date], due: Date, grade: Grade) -> ProblemState {
        ProblemState {
            number,
            title: format!("P{number}"),
            slug: None,
            difficulty: Difficulty::Medium,
            pattern: "Two pointers".into(),
            attempts: solved
                .iter()
                .enumerate()
                .map(|(i, d)| AttemptRow {
                    id: i64::from(number) * 100 + i as i64,
                    solved_on: *d,
                    minutes: 10,
                    help: Help::None,
                    note: None,
                    mode: Mode::Learn,
                })
                .collect(),
            steps: solved
                .iter()
                .map(|_| Step {
                    grade,
                    prev: 0,
                    interval: 3,
                    due,
                })
                .collect(),
            due,
        }
    }

    fn due_in(days: i64) -> Date {
        TODAY + Duration::days(days)
    }

    fn old(number: i32, days_left: i64) -> ProblemState {
        problem(number, &[date!(2026 - 01 - 01)], due_in(days_left))
    }

    fn numbers(items: &[QueueItem]) -> Vec<i32> {
        items.iter().map(|i| i.number).collect()
    }

    #[test]
    fn last_note_skips_empty_and_takes_latest() {
        let mut p = problem(1, &[date!(2026 - 01 - 01); 4], due_in(0));
        for (a, n) in p
            .attempts
            .iter_mut()
            .zip([Some("old"), Some("new"), Some("  "), None])
        {
            a.note = n.map(str::to_owned);
        }
        assert_eq!(last_note(&p.attempts), Some("new"));
        let v = build_today(&[p.clone()], TODAY, &settings());
        assert_eq!(v.due[0].last_note, "new");
        for a in &mut p.attempts {
            a.note = Some(" ".into());
        }
        assert_eq!(last_note(&p.attempts), None);
        assert_eq!(last_note(&[]), None);
    }

    #[test]
    fn sorted_by_days_left_then_number() {
        let states = [old(5, -2), old(9, -14), old(3, 0), old(1, -2), old(7, 0)];
        let v = build_today(&states, TODAY, &settings());
        assert_eq!(numbers(&v.due), [9, 1, 5, 3, 7]);
        assert_eq!(v.due[0].days_left, -14);
        assert_eq!(v.due[0].due_label(), "просрочено 14 дн");
        assert_eq!(v.due[3].due_label(), "сегодня");
    }

    #[test]
    fn limit_splits_into_deferred() {
        let mut s = settings();
        s.max_repeats_per_day = 3;
        let states: Vec<_> = (1..=5).map(|n| old(n, -i64::from(n))).collect();
        let v = build_today(&states, TODAY, &s);
        // Самые просроченные (5, 4, 3) — сегодня, остальные переносятся.
        assert_eq!(numbers(&v.due), [5, 4, 3]);
        assert_eq!(numbers(&v.deferred), [2, 1]);
        // Счётчики считают всё, а не только видимое.
        assert_eq!(v.counters.overdue, 5);
    }

    #[test]
    fn limit_zero_defers_everything() {
        let mut s = settings();
        s.max_repeats_per_day = 0;
        let v = build_today(&[old(1, 0)], TODAY, &s);
        assert!(v.due.is_empty());
        assert_eq!(numbers(&v.deferred), [1]);
    }

    /// `done` задач, повторённых сегодня, и `waiting` ждущих повтора.
    fn day(done: i32, waiting: i32) -> Vec<ProblemState> {
        (1..=done)
            .map(|n| problem(n, &[date!(2026 - 11 - 01), TODAY], due_in(7)))
            .chain((done + 1..=done + waiting).map(|n| old(n, -1)))
            .collect()
    }

    #[test]
    fn done_repeats_consume_the_daily_limit() {
        let v = build_today(&day(3, 10), TODAY, &settings());
        assert_eq!((v.due.len(), v.deferred.len()), (5, 5));
        assert_eq!(v.counters.repeats_done_today, 3);
        assert_eq!(v.counters.max_repeats_per_day, 8);
    }

    #[test]
    fn exhausted_limit_defers_everything() {
        for done in [8, 9] {
            let v = build_today(&day(done, 4), TODAY, &settings());
            assert!(v.due.is_empty(), "сделано {done}");
            assert_eq!(v.deferred.len(), 4);
            assert!(v.limit_reached());
        }
    }

    #[test]
    fn empty_queue_is_not_a_reached_limit() {
        // Повторять нечего — и без повторов, и когда лимит выбран ровно под ноль.
        for done in [0, 8] {
            let v = build_today(&day(done, 0), TODAY, &settings());
            assert!(v.due.is_empty() && !v.limit_reached(), "сделано {done}");
        }
        assert!(!build_today(&day(3, 10), TODAY, &settings()).limit_reached());
    }

    #[test]
    fn new_problem_does_not_consume_repeat_limit() {
        let mut states = day(0, 10);
        states.push(problem(100, &[TODAY], due_in(3)));
        // Новая, решённая за день дважды, — тоже не повтор.
        states.push(problem(101, &[TODAY, TODAY], due_in(3)));
        let v = build_today(&states, TODAY, &settings());
        assert_eq!(v.due.len(), 8);
        assert_eq!(v.counters.repeats_done_today, 0);
        assert_eq!(v.counters.new_today, 2);
    }

    #[test]
    fn two_attempts_of_one_problem_are_one_repeat() {
        let states = [problem(
            1,
            &[date!(2026 - 11 - 01), TODAY, TODAY],
            due_in(7),
        )];
        let v = build_today(&states, TODAY, &settings());
        assert_eq!(v.counters.repeats_done_today, 1);
        assert_eq!(v.done.len(), 2);
        assert_eq!(v.done[0].grades.len(), 3);
    }

    #[test]
    fn status_boundaries() {
        // soon_days = 2: -1 overdue, 0 today, 1..=2 soon, 3 — нигде.
        let states = [old(1, -1), old(2, 0), old(3, 1), old(4, 2), old(5, 3)];
        let v = build_today(&states, TODAY, &settings());
        assert_eq!(numbers(&v.due), [1, 2]);
        assert_eq!(numbers(&v.soon), [3, 4]);
        assert!(v.deferred.is_empty());
        assert_eq!(v.counters.overdue, 1);
        assert_eq!(v.counters.today, 1);
    }

    #[test]
    fn soon_sorted_by_due_date() {
        let states = [old(1, 2), old(2, 1), old(3, 2), old(4, 1)];
        let v = build_today(&states, TODAY, &settings());
        assert_eq!(numbers(&v.soon), [2, 4, 1, 3]);
        assert_eq!(v.soon[0].due_label(), "через 1 дн");
    }

    #[test]
    fn done_today_listed_with_grade_and_interval() {
        // Решена сегодня, Reset с интервалом 2 → due через 2 дня.
        let p = problem_graded(7, &[date!(2026 - 11 - 01), TODAY], due_in(2), Grade::Reset);
        let v = build_today(&[p], TODAY, &settings());
        assert_eq!(v.done.len(), 1);
        assert_eq!(v.done[0].number, 7);
        assert_eq!(v.done[0].attempt_id, 701);
        assert_eq!(v.done[0].grade, Grade::Reset);
        assert_eq!(v.done[0].interval, 3);
        assert!(v.due.is_empty());
    }

    #[test]
    fn done_today_is_not_in_soon() {
        // Reset сегодня с интервалом 2: due = сегодня+2 попал бы в «Скоро».
        let p = problem_graded(7, &[date!(2026 - 11 - 01), TODAY], due_in(2), Grade::Reset);
        let v = build_today(&[p], TODAY, &settings());
        assert!(v.soon.is_empty());
        assert_eq!(v.done.len(), 1);
    }

    #[test]
    fn done_today_is_not_in_due_queue() {
        // Даже если due всё ещё не в будущем (нулевой интервал), задача не дублируется.
        let p = problem(7, &[date!(2026 - 11 - 01), TODAY], TODAY);
        let v = build_today(&[p], TODAY, &settings());
        assert!(v.due.is_empty() && v.deferred.is_empty());
        assert_eq!(v.counters.today, 0);
        assert_eq!(v.done.len(), 1);
    }

    #[test]
    fn done_sorted_latest_first() {
        let states = [
            problem(1, &[date!(2026 - 11 - 01), TODAY], due_in(5)),
            problem(2, &[TODAY], due_in(3)),
        ];
        let v = build_today(&states, TODAY, &settings());
        let ids: Vec<_> = v.done.iter().map(|d| d.attempt_id).collect();
        assert_eq!(ids, [200, 101]);
    }

    #[test]
    fn new_today_counts_only_first_attempts() {
        let states = [
            // Первая попытка сегодня — новая.
            problem(1, &[TODAY], due_in(3)),
            // Вторая попытка сегодня — не новая.
            problem(2, &[date!(2026 - 11 - 20), TODAY], due_in(7)),
            // Новая вчера.
            problem(3, &[date!(2026 - 12 - 05)], due_in(2)),
            // Две попытки сегодня: новой считается один раз.
            problem(4, &[TODAY, TODAY], due_in(4)),
        ];
        let v = build_today(&states, TODAY, &settings());
        assert_eq!(v.counters.new_today, 2);
        assert_eq!(v.counters.new_per_day, 2);
        assert_eq!(v.counters.total, 4);
        assert_eq!(v.counters.goal_total, 250);
    }

    #[test]
    fn remaining_is_overdue_plus_today_without_done() {
        let mut states = vec![old(1, -3), old(2, -1), old(3, 0), old(4, 1)];
        states.push(problem(5, &[date!(2026 - 11 - 01), TODAY], due_in(0)));
        let mut s = settings();
        s.max_repeats_per_day = 2;
        let c = build_today(&states, TODAY, &s).counters;
        assert_eq!((c.remaining(), c.overdue, c.today), (3, 2, 1));
    }

    #[test]
    fn goal_percent_rounds_down() {
        let mut c = build_today(&[], TODAY, &settings()).counters;
        for (total, goal, pct) in [(108, 250, 43), (2, 3, 66), (249, 250, 99), (5, 0, 0)] {
            (c.total, c.goal_total) = (total, goal);
            assert_eq!(c.goal_pct(), pct, "{total}/{goal}");
        }
    }

    #[test]
    fn grades_become_bars() {
        let mut p = old(1, -1);
        p.steps = vec![
            Step {
                grade: Grade::Reset,
                prev: 0,
                interval: 2,
                due: due_in(-1),
            },
            Step {
                grade: Grade::Clean,
                prev: 2,
                interval: 7,
                due: due_in(-1),
            },
            Step {
                grade: Grade::Reset,
                prev: 7,
                interval: 10,
                due: due_in(-1),
            },
        ];
        let v = build_today(&[p], TODAY, &settings());
        assert_eq!(v.due[0].track().bars, ["reset", "clean", "reset"]);
    }
}
