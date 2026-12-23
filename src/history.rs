//! История попыток (SPEC §7.2): плоский список, фильтры и пагинация. Чистые функции.

use std::ops::Range;

use time::Date;

use crate::domain::mode::Mode;
use crate::domain::schedule::{Difficulty, Grade, Help, ScheduleSettings};
use crate::domain::topic::{passed, result_css, result_label};
use crate::problems::leetcode_url;
use crate::repo::{Control, ProblemKind, ProblemState};

pub const PAGE_SIZE: usize = 50;

/// Одна попытка вместе с задачей и посчитанным шагом расписания.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub attempt_id: i64,
    pub date: Date,
    pub number: i32,
    pub title: String,
    pub difficulty: Difficulty,
    pub pattern: String,
    pub minutes: i32,
    pub help: Help,
    pub note: Option<String>,
    /// Режим, в котором записана попытка.
    pub mode: Mode,
    /// Оценка той же функцией, что и в расписании; у контрольной Clean = засчитана.
    pub grade: Grade,
    pub detail: Detail,
    /// Задача на LeetCode.
    pub url: Option<String>,
}

/// То, что есть только у одного типа задач.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Detail {
    List {
        /// Номер попытки внутри задачи, с 1.
        attempt_no: usize,
        prev: i32,
        interval: i32,
        due: Date,
    },
    Control {
        /// Не первая попытка: на топик не влияет.
        retake: bool,
        label: &'static str,
        css: &'static str,
    },
}

impl HistoryEntry {
    pub fn kind(&self) -> ProblemKind {
        match self.detail {
            Detail::List { .. } => ProblemKind::List,
            Detail::Control { .. } => ProblemKind::Control,
        }
    }
}

/// Все попытки по возрастанию `(solved_on, id)`. `limits` — лимиты времени для контрольных.
pub fn flatten(
    states: &[ProblemState],
    controls: &[Control],
    limits: &ScheduleSettings,
) -> Vec<HistoryEntry> {
    let mut out: Vec<HistoryEntry> = states
        .iter()
        .flat_map(|p| {
            p.attempts
                .iter()
                .zip(&p.steps)
                .enumerate()
                .map(|(i, (a, s))| HistoryEntry {
                    attempt_id: a.id,
                    date: a.solved_on,
                    number: p.number,
                    title: p.title.clone(),
                    difficulty: p.difficulty,
                    pattern: p.pattern.clone(),
                    minutes: a.minutes,
                    help: a.help,
                    note: a.note.clone(),
                    mode: a.mode,
                    grade: s.grade,
                    detail: Detail::List {
                        attempt_no: i + 1,
                        prev: s.prev,
                        interval: s.interval,
                        due: s.due,
                    },
                    url: leetcode_url(p.slug.as_deref(), &p.title),
                })
        })
        .collect();
    out.extend(controls.iter().flat_map(|c| {
        let limit = limits.limit(c.difficulty);
        c.attempts
            .iter()
            .enumerate()
            .map(move |(i, a)| HistoryEntry {
                attempt_id: a.id,
                date: a.solved_on,
                number: c.number,
                title: c.title.clone(),
                difficulty: c.difficulty,
                pattern: c.pattern.clone(),
                minutes: a.minutes,
                help: a.help,
                note: a.note.clone(),
                mode: a.mode,
                grade: if passed(a.help, a.minutes, limit) {
                    Grade::Clean
                } else {
                    Grade::Reset
                },
                detail: Detail::Control {
                    retake: i > 0,
                    label: result_label(a.help, a.minutes, limit),
                    css: result_css(a.help, a.minutes, limit),
                },
                url: leetcode_url(c.slug.as_deref(), &c.title),
            })
    }));
    out.sort_by_key(|e| (e.date, e.attempt_id));
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryFilter {
    pub pattern: Option<String>,
    pub difficulty: Option<Difficulty>,
    pub grade: Option<Grade>,
    pub mode: Option<Mode>,
    pub kind: Option<ProblemKind>,
    /// Границы включительно.
    pub from: Option<Date>,
    pub to: Option<Date>,
    /// Число — точный номер задачи; иначе подстрока названия без учёта регистра.
    pub q: String,
}

impl HistoryFilter {
    pub fn matches(&self, e: &HistoryEntry) -> bool {
        if self.pattern.as_ref().is_some_and(|p| *p != e.pattern)
            || self.difficulty.is_some_and(|d| d != e.difficulty)
            // Clean/Reset — оценки ротации: у контрольных свои подписи.
            || self
                .grade
                .is_some_and(|g| g != e.grade || e.kind().is_control())
            || self.kind.is_some_and(|k| k != e.kind())
            || self.mode.is_some_and(|m| m != e.mode)
            || self.from.is_some_and(|d| e.date < d)
            || self.to.is_some_and(|d| e.date > d)
        {
            return false;
        }
        matches_query(&self.q, e.number, &e.title)
    }
}

/// Поиск по задаче: число — точный номер, иначе подстрока названия без учёта регистра.
/// Пустой запрос подходит всем.
pub fn matches_query(q: &str, number: i32, title: &str) -> bool {
    let q = q.trim();
    if q.is_empty() {
        return true;
    }
    match q.parse::<i32>() {
        Ok(n) => number == n,
        Err(_) => title.to_lowercase().contains(&q.to_lowercase()),
    }
}

pub fn filter<'a>(entries: &'a [HistoryEntry], f: &HistoryFilter) -> Vec<&'a HistoryEntry> {
    entries.iter().filter(|e| f.matches(e)).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub range: Range<usize>,
    /// Номер страницы после зажатия, с 1.
    pub page: usize,
    pub pages: usize,
}

/// Страница `page` (с 1) из `len` элементов; выход за границы зажимается.
/// Пустой список — одна пустая страница.
pub fn paginate(len: usize, page: usize, size: usize) -> Page {
    let pages = len.div_ceil(size).max(1);
    let page = page.clamp(1, pages);
    let start = (page - 1) * size;
    Page {
        range: start..(start + size).min(len),
        page,
        pages,
    }
}

/// Заметка в одну строку, не длиннее `max` символов (по `char`), с «…» при обрезке.
pub fn truncate_note(note: &str, max: usize) -> String {
    let flat = note.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut s: String = flat.chars().take(max).collect();
    s.truncate(s.trim_end().len());
    s.push('…');
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::mode::Mode;
    use time::macros::date;

    fn e(
        id: i64,
        d: Date,
        n: i32,
        title: &str,
        diff: Difficulty,
        pat: &str,
        g: Grade,
    ) -> HistoryEntry {
        HistoryEntry {
            attempt_id: id,
            date: d,
            number: n,
            title: title.into(),
            difficulty: diff,
            pattern: pat.into(),
            minutes: 5,
            help: Help::None,
            note: None,
            mode: Mode::Learn,
            grade: g,
            detail: Detail::List {
                attempt_no: 1,
                prev: 0,
                interval: 3,
                due: d,
            },
            url: None,
        }
    }

    fn sample() -> Vec<HistoryEntry> {
        use Difficulty::*;
        use Grade::*;
        vec![
            e(
                1,
                date!(2026 - 08 - 01),
                14,
                "Longest Common Prefix",
                Easy,
                "Arrays",
                Clean,
            ),
            e(
                2,
                date!(2026 - 08 - 02),
                141,
                "Linked List Cycle",
                Easy,
                "Linked list",
                Reset,
            ),
            e(
                3,
                date!(2026 - 08 - 03),
                1146,
                "Snapshot Array",
                Medium,
                "Arrays",
                Reset,
            ),
            e(
                4,
                date!(2026 - 08 - 04),
                25,
                "Reverse Nodes in k-Group",
                Hard,
                "Linked list",
                Clean,
            ),
        ]
    }

    fn ids(v: &[&HistoryEntry]) -> Vec<i64> {
        v.iter().map(|e| e.attempt_id).collect()
    }

    #[test]
    fn empty_filter_keeps_all() {
        let s = sample();
        assert_eq!(ids(&filter(&s, &HistoryFilter::default())), [1, 2, 3, 4]);
    }

    #[test]
    fn by_pattern_difficulty_grade() {
        let s = sample();
        let f = HistoryFilter {
            pattern: Some("Arrays".into()),
            ..Default::default()
        };
        assert_eq!(ids(&filter(&s, &f)), [1, 3]);
        let f = HistoryFilter {
            difficulty: Some(Difficulty::Easy),
            ..Default::default()
        };
        assert_eq!(ids(&filter(&s, &f)), [1, 2]);
        let f = HistoryFilter {
            grade: Some(Grade::Clean),
            ..Default::default()
        };
        assert_eq!(ids(&filter(&s, &f)), [1, 4]);
    }

    #[test]
    fn date_range_is_inclusive() {
        let s = sample();
        let f = HistoryFilter {
            from: Some(date!(2026 - 08 - 02)),
            to: Some(date!(2026 - 08 - 03)),
            ..Default::default()
        };
        assert_eq!(ids(&filter(&s, &f)), [2, 3]);
        let f = HistoryFilter {
            from: Some(date!(2026 - 08 - 04)),
            ..Default::default()
        };
        assert_eq!(ids(&filter(&s, &f)), [4]);
        let f = HistoryFilter {
            to: Some(date!(2026 - 08 - 01)),
            ..Default::default()
        };
        assert_eq!(ids(&filter(&s, &f)), [1]);
    }

    #[test]
    fn numeric_query_is_exact_number() {
        let s = sample();
        let q = |q: &str| {
            let f = HistoryFilter {
                q: q.into(),
                ..Default::default()
            };
            ids(&filter(&s, &f))
        };
        assert_eq!(q("14"), [1], "«14» не находит 141 и 1146");
        assert_eq!(q(" 141 "), [2]);
        assert_eq!(q("1146"), [3]);
        assert!(q("1").is_empty());
    }

    #[test]
    fn text_query_is_case_insensitive_substring() {
        let s = sample();
        let f = HistoryFilter {
            q: "LINKED".into(),
            ..Default::default()
        };
        assert_eq!(ids(&filter(&s, &f)), [2]);
        let f = HistoryFilter {
            q: "nodes in".into(),
            ..Default::default()
        };
        assert_eq!(ids(&filter(&s, &f)), [4]);
    }

    #[test]
    fn filters_combine_with_and() {
        let s = sample();
        let f = HistoryFilter {
            pattern: Some("Linked list".into()),
            grade: Some(Grade::Clean),
            q: "reverse".into(),
            ..Default::default()
        };
        assert_eq!(ids(&filter(&s, &f)), [4]);
        let f = HistoryFilter {
            pattern: Some("Arrays".into()),
            difficulty: Some(Difficulty::Hard),
            ..Default::default()
        };
        assert!(filter(&s, &f).is_empty());
    }

    #[test]
    fn pagination_bounds() {
        assert_eq!(
            paginate(0, 1, 50),
            Page {
                range: 0..0,
                page: 1,
                pages: 1
            }
        );
        assert_eq!(paginate(50, 1, 50).pages, 1);
        let p = paginate(51, 2, 50);
        assert_eq!((p.range, p.page, p.pages), (50..51, 2, 2));
        let p = paginate(120, 0, 50);
        assert_eq!((p.range, p.page), (0..50, 1));
        let p = paginate(120, 99, 50);
        assert_eq!((p.range, p.page, p.pages), (100..120, 3, 3));
    }

    #[test]
    fn note_truncation() {
        assert_eq!(truncate_note("short", 10), "short");
        assert_eq!(truncate_note("a\nb  c", 10), "a b c");
        assert_eq!(truncate_note("абвгдеёжзи", 4), "абвг…");
        assert_eq!(truncate_note("ab cd", 3), "ab…");
        assert_eq!(truncate_note("abcde", 5), "abcde");
    }
}
