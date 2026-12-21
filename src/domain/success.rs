//! Успешность задачи: доля Clean среди всех попыток. Чистые функции.

use crate::domain::queue::grade_css;
use crate::domain::schedule::Grade;

/// Ниже этого процента — красный.
pub const LOW_BELOW: u32 = 50;
/// С этого процента — зелёный.
pub const HIGH_FROM: u32 = 80;
/// «Слабая» — только после стольких попыток.
pub const WEAK_MIN_ATTEMPTS: usize = 3;

/// Доля Clean, целые проценты вниз: так пороги совпадают с точной долей. Без попыток — 0.
pub fn success_pct(grades: &[Grade]) -> u32 {
    let clean = grades.iter().filter(|g| **g == Grade::Clean).count();
    (clean * 100).checked_div(grades.len()).unwrap_or(0) as u32
}

/// CSS-класс цвета процента.
pub fn level(pct: u32) -> &'static str {
    if pct < LOW_BELOW {
        "low"
    } else if pct < HIGH_FROM {
        "mid"
    } else {
        "high"
    }
}

/// Тег «слабая».
pub fn is_weak(grades: &[Grade]) -> bool {
    grades.len() >= WEAK_MIN_ATTEMPTS && success_pct(grades) < LOW_BELOW
}

/// Всё для показа рядом с задачей: полоски попыток, процент и тег.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    /// CSS-классы полосок по порядку; у выделенной — ещё `current`.
    pub bars: Vec<String>,
    pub pct: u32,
    pub level: &'static str,
    pub weak: bool,
}

impl Track {
    /// `current` — индекс выделенной попытки (в истории).
    pub fn new(grades: &[Grade], current: Option<usize>) -> Self {
        let pct = success_pct(grades);
        let bars = grades
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let mark = if current == Some(i) { " current" } else { "" };
                format!("{}{mark}", grade_css(*g))
            })
            .collect();
        Self {
            bars,
            pct,
            level: level(pct),
            weak: is_weak(grades),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Grade::*;

    fn share(clean: usize, total: usize) -> Vec<Grade> {
        let mut v = vec![Clean; clean];
        v.resize(total, Reset);
        v
    }

    #[test]
    fn level_boundaries() {
        for (clean, expected) in [(49, "low"), (50, "mid"), (79, "mid"), (80, "high")] {
            let t = Track::new(&share(clean, 100), None);
            assert_eq!((t.pct, t.level), (clean as u32, expected));
        }
    }

    #[test]
    fn percent_rounds_down() {
        assert_eq!(success_pct(&share(2, 3)), 66);
        assert_eq!(success_pct(&share(99, 200)), 49);
        assert_eq!(success_pct(&[]), 0);
    }

    #[test]
    fn weak_needs_three_attempts_and_below_half() {
        assert!(!is_weak(&share(0, 2)));
        assert!(is_weak(&share(0, 3)));
        assert!(is_weak(&share(49, 100)));
        assert!(!is_weak(&share(2, 4)), "ровно 50% — не слабая");
    }

    #[test]
    fn current_bar_is_marked() {
        let t = Track::new(&[Reset, Clean, Reset], Some(1));
        assert_eq!(t.bars, ["reset", "clean current", "reset"]);
    }
}
