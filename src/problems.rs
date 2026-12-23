//! Список задач по паттернам и slug (SPEC §7.3, §7.4). Чистые функции: без БД и HTTP.

use std::cmp::Reverse;
use std::collections::BTreeSet;

use time::Date;

use crate::domain::schedule::{Difficulty, Grade, ScheduleSettings};
use crate::domain::success::{is_weak, success_pct};
use crate::domain::topic::{
    FirstAttempt, TopicState, passed, result_css, result_label, summary, topic_state,
};
use crate::history::matches_query;
use crate::repo::{Control, ProblemState};

/// Slug из названия, как на LeetCode: lowercase, `( ) ' ’` удаляются, всё прочее кроме
/// `a-z0-9` → `-`, повторы схлопнуты, края обрезаны.
pub fn slugify(title: &str) -> String {
    title
        .to_lowercase()
        .replace(['(', ')', '\'', '’'], "")
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Адрес задачи на LeetCode: slug, заданный вручную, иначе из названия.
/// `None`, если из названия slug не получается.
pub fn leetcode_url(slug: Option<&str>, title: &str) -> Option<String> {
    let slug = slug.map_or_else(|| slugify(title), str::to_owned);
    (!slug.is_empty()).then(|| format!("https://leetcode.com/problems/{slug}/"))
}

/// Порядок задач внутри группы.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Number,
    Due,
    /// Сначала последняя Reset, потом Clean; внутри — по дате повтора.
    Weakness,
    /// По проценту успешности, худшие сначала.
    Success,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProblemFilter {
    /// Только Overdue и Today.
    pub due_only: bool,
    /// Только с последней оценкой не Clean.
    pub unclean_only: bool,
    /// Только с тегом «слабая».
    pub weak_only: bool,
    /// Как в истории: число — точный номер, иначе подстрока названия.
    pub q: String,
}

impl ProblemFilter {
    /// «К повтору», «слабые» и «последняя не Clean» — только про список.
    pub fn hides_controls(&self) -> bool {
        self.due_only || self.unclean_only || self.weak_only
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProblemRow {
    pub number: i32,
    pub title: String,
    pub difficulty: Difficulty,
    /// Оценки всех попыток по порядку.
    pub grades: Vec<Grade>,
    pub last_grade: Grade,
    /// `due - today`: < 0 — просрочено.
    pub days_left: i64,
}

/// Результат первой попытки контрольной.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlResult {
    pub label: &'static str,
    pub css: &'static str,
    pub minutes: i32,
    pub date: Date,
    pub id: i64,
    /// Сколько раз перерешана после первой.
    pub retakes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlRow {
    pub number: i32,
    pub title: String,
    pub slug: Option<String>,
    pub difficulty: Difficulty,
    /// `None` — ждёт.
    pub result: Option<ControlResult>,
}

pub fn control_result(c: &Control, limits: &ScheduleSettings) -> Option<ControlResult> {
    let a = c.attempts.first()?;
    let limit = limits.limit(c.difficulty);
    Some(ControlResult {
        label: result_label(a.help, a.minutes, limit),
        css: result_css(a.help, a.minutes, limit),
        minutes: a.minutes,
        date: a.solved_on,
        id: a.id,
        retakes: c.attempts.len() - 1,
    })
}

/// Состояние топика по первым попыткам его контрольных.
pub fn pattern_state(controls: &[Control], pattern: &str, limits: &ScheduleSettings) -> TopicState {
    let firsts: Vec<FirstAttempt> = controls
        .iter()
        .filter(|c| c.pattern == pattern)
        .filter_map(|c| {
            let a = c.attempts.first()?;
            Some(FirstAttempt {
                solved_on: a.solved_on,
                id: a.id,
                passed: passed(a.help, a.minutes, limits.limit(c.difficulty)),
            })
        })
        .collect();
    topic_state(&firsts)
}

/// Сводка по топикам, где есть хотя бы одна задача (из списка или контрольная).
pub fn topics_summary(
    states: &[ProblemState],
    controls: &[Control],
    limits: &ScheduleSettings,
) -> String {
    let patterns: BTreeSet<&str> = states
        .iter()
        .map(|p| p.pattern.as_str())
        .chain(controls.iter().map(|c| c.pattern.as_str()))
        .collect();
    let all: Vec<TopicState> = patterns
        .into_iter()
        .map(|p| pattern_state(controls, p, limits))
        .collect();
    summary(&all)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub pattern: String,
    pub state: TopicState,
    /// Прошедшие фильтр.
    pub rows: Vec<ProblemRow>,
    /// Контрольные, прошедшие поиск: сначала ждущие по номеру, потом свежие сверху.
    pub controls: Vec<ControlRow>,
    /// Следующие три числа — по всему паттерну, без учёта фильтров.
    pub total: usize,
    /// Доля задач с последней оценкой Clean, %.
    pub clean_pct: u32,
    /// Overdue + Today.
    pub due: usize,
}

/// Подпись даты повтора в списке задач.
pub fn repeat_label(days_left: i64) -> String {
    match days_left {
        d if d < 0 => format!("просрочено {} дн", -d),
        0 => "сегодня".to_owned(),
        d => format!("повтор через {d} дн"),
    }
}

fn weakness(g: Grade) -> u8 {
    match g {
        Grade::Reset => 0,
        Grade::Clean => 1,
    }
}

fn percent(part: usize, total: usize) -> u32 {
    if total == 0 {
        return 0;
    }
    (part as f64 * 100.0 / total as f64).round() as u32
}

fn control_rows(
    controls: &[Control],
    pattern: &str,
    limits: &ScheduleSettings,
    filter: &ProblemFilter,
) -> Vec<ControlRow> {
    // Фильтры по расписанию и оценкам к контрольным неприменимы.
    if filter.hides_controls() {
        return Vec::new();
    }
    let mut rows: Vec<ControlRow> = controls
        .iter()
        .filter(|c| c.pattern == pattern && matches_query(&filter.q, c.number, &c.title))
        .map(|c| ControlRow {
            number: c.number,
            title: c.title.clone(),
            slug: c.slug.clone(),
            difficulty: c.difficulty,
            result: control_result(c, limits),
        })
        .collect();
    rows.sort_by_key(|r| {
        let used = r.result.as_ref().map(|x| Reverse((x.date, x.id)));
        (used, r.number)
    });
    rows
}

/// Группы в порядке `patterns`; группы без подходящих задач не возвращаются.
pub fn build_groups(
    states: &[ProblemState],
    controls: &[Control],
    limits: &ScheduleSettings,
    patterns: &[&str],
    today: Date,
    filter: &ProblemFilter,
    sort: Sort,
) -> Vec<Group> {
    patterns
        .iter()
        .filter_map(|pattern| {
            let all: Vec<ProblemRow> = states
                .iter()
                .filter(|p| p.pattern == *pattern)
                .filter_map(|p| {
                    Some(ProblemRow {
                        number: p.number,
                        title: p.title.clone(),
                        difficulty: p.difficulty,
                        grades: p.steps.iter().map(|s| s.grade).collect(),
                        last_grade: p.steps.last()?.grade,
                        days_left: (p.due - today).whole_days(),
                    })
                })
                .collect();
            let total = all.len();
            let clean = all.iter().filter(|r| r.last_grade == Grade::Clean).count();
            let due = all.iter().filter(|r| r.days_left <= 0).count();

            let mut rows: Vec<ProblemRow> = all
                .into_iter()
                .filter(|r| !filter.due_only || r.days_left <= 0)
                .filter(|r| !filter.unclean_only || r.last_grade != Grade::Clean)
                .filter(|r| !filter.weak_only || is_weak(&r.grades))
                .filter(|r| matches_query(&filter.q, r.number, &r.title))
                .collect();
            let control_rows = control_rows(controls, pattern, limits, filter);
            if rows.is_empty() && control_rows.is_empty() {
                return None;
            }
            match sort {
                Sort::Number => rows.sort_by_key(|r| r.number),
                Sort::Due => rows.sort_by_key(|r| (r.days_left, r.number)),
                Sort::Weakness => {
                    rows.sort_by_key(|r| (weakness(r.last_grade), r.days_left, r.number))
                }
                Sort::Success => {
                    rows.sort_by_key(|r| (success_pct(&r.grades), r.days_left, r.number))
                }
            }
            Some(Group {
                pattern: (*pattern).to_owned(),
                state: pattern_state(controls, pattern, limits),
                rows,
                controls: control_rows,
                total,
                clean_pct: percent(clean, total),
                due,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::schedule::Step;
    use time::Duration;
    use time::macros::date;

    const TODAY: Date = date!(2026 - 12 - 06);
    const PATTERNS: [&str; 3] = ["Two pointers", "Arrays", "Trie"];

    fn p(number: i32, title: &str, pattern: &str, last: Grade, days_left: i64) -> ProblemState {
        let due = TODAY + Duration::days(days_left);
        let step = |grade| Step {
            grade,
            prev: 0,
            interval: 3,
            due,
        };
        ProblemState {
            number,
            title: title.into(),
            slug: None,
            difficulty: Difficulty::Easy,
            pattern: pattern.into(),
            attempts: vec![],
            steps: vec![step(Grade::Reset), step(last)],
            due,
        }
    }

    fn sample() -> Vec<ProblemState> {
        use Grade::*;
        vec![
            p(1, "Two Sum", "Arrays", Clean, 5),
            p(14, "Longest Common Prefix", "Arrays", Reset, 0),
            p(49, "Group Anagrams", "Arrays", Reset, 2),
            p(125, "Valid Palindrome", "Two pointers", Clean, -3),
            p(141, "Linked List Cycle", "Arrays", Reset, -1),
            p(217, "Contains Duplicate", "Arrays", Clean, -7),
        ]
    }

    fn groups(filter: ProblemFilter, sort: Sort) -> Vec<Group> {
        build_groups(
            &sample(),
            &[],
            &ScheduleSettings::default(),
            &PATTERNS,
            TODAY,
            &filter,
            sort,
        )
    }

    fn numbers(g: &Group) -> Vec<i32> {
        g.rows.iter().map(|r| r.number).collect()
    }

    fn names(g: &[Group]) -> Vec<&str> {
        g.iter().map(|g| g.pattern.as_str()).collect()
    }

    #[test]
    fn slugify_examples() {
        assert_eq!(slugify("Two Sum"), "two-sum");
        assert_eq!(
            slugify("Best Time to Buy and Sell Stock II"),
            "best-time-to-buy-and-sell-stock-ii"
        );
        assert_eq!(slugify("Pow(x, n)"), "powx-n");
        assert_eq!(slugify("Sqrt(x)"), "sqrtx");
        assert_eq!(slugify("Pascal's Triangle"), "pascals-triangle");
        assert_eq!(slugify("Pascal’s Triangle II"), "pascals-triangle-ii");
        assert_eq!(slugify("  3Sum -- (Closest)! "), "3sum-closest");
        assert_eq!(slugify("«»"), "");
    }

    #[test]
    fn leetcode_url_prefers_manual_slug() {
        let url = |slug, title| leetcode_url(slug, title);
        assert_eq!(
            url(None, "Two Sum").as_deref(),
            Some("https://leetcode.com/problems/two-sum/")
        );
        assert_eq!(
            url(Some("my-slug"), "Two Sum").as_deref(),
            Some("https://leetcode.com/problems/my-slug/")
        );
        assert_eq!(url(None, "«»"), None);
    }

    #[test]
    fn grouped_in_pattern_order_without_empty() {
        let g = groups(ProblemFilter::default(), Sort::Number);
        assert_eq!(names(&g), ["Two pointers", "Arrays"]);
        assert_eq!(numbers(&g[1]), [1, 14, 49, 141, 217]);
        assert_eq!(g[1].rows[0].grades, [Grade::Reset, Grade::Clean]);
    }

    #[test]
    fn header_counts_clean_share_and_due() {
        let g = groups(ProblemFilter::default(), Sort::Number);
        // Arrays: Clean — 1 и 217 из пяти; к повтору — 14 (сегодня), 141, 217.
        assert_eq!((g[1].total, g[1].clean_pct, g[1].due), (5, 40, 3));
        assert_eq!((g[0].total, g[0].clean_pct, g[0].due), (1, 100, 1));
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(2, 3), 67);
        assert_eq!(percent(1, 8), 13); // 12.5 → 13
    }

    #[test]
    fn sort_by_due_and_weakness() {
        let g = groups(ProblemFilter::default(), Sort::Due);
        assert_eq!(numbers(&g[1]), [217, 141, 14, 49, 1]);
        let g = groups(ProblemFilter::default(), Sort::Weakness);
        // Reset (141: -1, 14: 0, 49: +2), Clean (217: -7, 1: +5).
        assert_eq!(numbers(&g[1]), [141, 14, 49, 217, 1]);
    }

    #[test]
    fn filters_keep_header_numbers_of_whole_pattern() {
        let due = ProblemFilter {
            due_only: true,
            ..Default::default()
        };
        let g = groups(due, Sort::Number);
        assert_eq!(numbers(&g[1]), [14, 141, 217]);
        assert_eq!((g[1].total, g[1].clean_pct, g[1].due), (5, 40, 3));

        let weak = ProblemFilter {
            unclean_only: true,
            ..Default::default()
        };
        let g = groups(weak, Sort::Number);
        assert_eq!(names(&g), ["Arrays"], "пустая группа скрыта");
        assert_eq!(numbers(&g[0]), [14, 49, 141]);
        assert_eq!(g[0].clean_pct, 40);

        let both = ProblemFilter {
            due_only: true,
            unclean_only: true,
            ..Default::default()
        };
        assert_eq!(numbers(&groups(both, Sort::Number)[0]), [14, 141]);
    }

    #[test]
    fn weak_and_unclean_filters_differ() {
        use Grade::*;
        let with = |number, grades: &[Grade]| {
            let mut state = p(number, "T", "Arrays", Clean, 1);
            let step = state.steps[0];
            state.steps = grades.iter().map(|g| Step { grade: *g, ..step }).collect();
            state
        };
        let states = [
            with(1, &[Reset, Reset, Clean]), // 33%: слабая, но последняя Clean
            with(2, &[Clean, Clean, Reset]), // 66%: не слабая, последняя не Clean
            with(3, &[Reset, Reset]),        // 0%, но всего две попытки
        ];
        let found = |filter| {
            let g = build_groups(
                &states,
                &[],
                &ScheduleSettings::default(),
                &PATTERNS,
                TODAY,
                &filter,
                Sort::Success,
            );
            numbers(&g[0])
        };
        let weak = ProblemFilter {
            weak_only: true,
            ..Default::default()
        };
        assert_eq!(found(weak), [1]);
        let unclean = ProblemFilter {
            unclean_only: true,
            ..Default::default()
        };
        assert_eq!(found(unclean), [3, 2]);
        assert_eq!(found(ProblemFilter::default()), [3, 1, 2], "по успешности");
    }

    #[test]
    fn search_by_exact_number_or_title() {
        let search = |q: &str| {
            let f = ProblemFilter {
                q: q.into(),
                ..Default::default()
            };
            groups(f, Sort::Number)
                .iter()
                .flat_map(numbers)
                .collect::<Vec<_>>()
        };
        assert_eq!(search("14"), [14], "«14» не находит 141");
        assert_eq!(search("PALIN"), [125]);
        assert!(search("nothing").is_empty());
    }

    #[test]
    fn labels() {
        assert_eq!(repeat_label(-2), "просрочено 2 дн");
        assert_eq!(repeat_label(0), "сегодня");
        assert_eq!(repeat_label(11), "повтор через 11 дн");
    }
}
