//! Состояние топика по контрольным задачам (SPEC §5б). Чистые функции; в БД не хранится.

use time::Date;

use crate::domain::schedule::{Grade, Help, grade};

/// Первая попытка контрольной: только она идёт в оценку топика.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirstAttempt {
    pub solved_on: Date,
    pub id: i64,
    pub passed: bool,
}

/// Засчитана — та же оценка, что в расписании, даёт Clean.
pub fn passed(help: Help, minutes: i32, limit: i32) -> bool {
    grade(help, minutes, limit) == Grade::Clean
}

/// Подпись результата контрольной.
pub fn result_label(help: Help, minutes: i32, limit: i32) -> &'static str {
    match help {
        Help::None if passed(help, minutes, limit) => "Увидел сам",
        Help::None => "Сам, но долго",
        Help::Notes => "С подсказкой",
        Help::Solution => "Не увидел",
    }
}

/// CSS-класс цвета результата.
pub fn result_css(help: Help, minutes: i32, limit: i32) -> &'static str {
    if passed(help, minutes, limit) {
        "clean"
    } else {
        "reset"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopicState {
    Unchecked,
    HalfChecked,
    Holds,
    Shaky,
    Fails,
}

impl TopicState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unchecked => "не проверен",
            Self::HalfChecked => "проверка 1 из 2",
            Self::Holds => "держится",
            Self::Shaky => "шатко",
            Self::Fails => "не держится",
        }
    }

    pub fn advice(self) -> &'static str {
        match self {
            Self::Unchecked => "возьми 2 контрольные",
            Self::HalfChecked => "возьми ещё одну",
            Self::Holds => "можно дальше",
            Self::Shaky => "можно дальше, позже возьми ещё одну",
            Self::Fails => "вернись к идеям темы, потом новая контрольная",
        }
    }

    /// CSS-класс чипа.
    pub fn css(self) -> &'static str {
        match self {
            Self::Holds => "holds",
            Self::Shaky => "shaky",
            Self::Fails => "fails",
            Self::Unchecked | Self::HalfChecked => "neutral",
        }
    }
}

/// Состояние по первым попыткам контрольных топика (в любом порядке):
/// берутся две последние по `(solved_on, id)`.
pub fn topic_state(firsts: &[FirstAttempt]) -> TopicState {
    let mut sorted = firsts.to_vec();
    sorted.sort_by_key(|a| (a.solved_on, a.id));
    match sorted.as_slice() {
        [] => TopicState::Unchecked,
        [_] => TopicState::HalfChecked,
        [.., a, b] => match (a.passed, b.passed) {
            (true, true) => TopicState::Holds,
            (false, false) => TopicState::Fails,
            _ => TopicState::Shaky,
        },
    }
}

/// «Топики: держатся A · шатко B · …» по состояниям топиков с хотя бы одной задачей.
pub fn summary(states: &[TopicState]) -> String {
    let n = |s: TopicState| states.iter().filter(|x| **x == s).count();
    format!(
        "Топики: держатся {} · шатко {} · не держатся {} · проверяются {} · не проверены {}",
        n(TopicState::Holds),
        n(TopicState::Shaky),
        n(TopicState::Fails),
        n(TopicState::HalfChecked),
        n(TopicState::Unchecked),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::date;

    fn state(results: &[bool]) -> TopicState {
        let firsts: Vec<_> = results
            .iter()
            .enumerate()
            .map(|(i, passed)| FirstAttempt {
                solved_on: date!(2026 - 12 - 01),
                id: i as i64,
                passed: *passed,
            })
            .collect();
        topic_state(&firsts)
    }

    #[test]
    fn state_table() {
        use TopicState::*;
        const Y: bool = true;
        const N: bool = false;
        for (results, want) in [
            (&[][..], Unchecked),
            (&[Y], HalfChecked),
            (&[N], HalfChecked),
            (&[Y, Y], Holds),
            (&[N, Y], Shaky),
            (&[Y, N], Shaky),
            (&[N, N], Fails),
            (&[N, N, Y], Shaky),
            (&[N, N, Y, Y], Holds),
            (&[Y, Y, N, N], Fails),
        ] {
            assert_eq!(state(results), want, "{results:?}");
        }
    }

    #[test]
    fn order_is_by_date_then_attempt_id() {
        let at = |solved_on, id, passed| FirstAttempt {
            solved_on,
            id,
            passed,
        };
        let day = date!(2026 - 12 - 02);
        // Тот же день: последние две — id 2 и 3, как бы их ни передали.
        let firsts = [at(day, 3, true), at(day, 1, false), at(day, 2, true)];
        assert_eq!(topic_state(&firsts), TopicState::Holds);
        // Дата важнее id.
        let firsts = [
            at(date!(2026 - 12 - 01), 9, false),
            at(day, 1, true),
            at(day, 2, true),
        ];
        assert_eq!(topic_state(&firsts), TopicState::Holds);
    }

    #[test]
    fn medium_limit_20() {
        assert!(passed(Help::None, 20, 20));
        assert!(!passed(Help::None, 21, 20));
        assert!(!passed(Help::Notes, 5, 20));
        assert!(!passed(Help::Solution, 5, 20));
        assert_eq!(result_label(Help::None, 21, 20), "Сам, но долго");
        assert_eq!(result_label(Help::None, 20, 20), "Увидел сам");
    }

    #[test]
    fn summary_counts_every_state() {
        use TopicState::*;
        assert_eq!(
            summary(&[Holds, Holds, Fails, Unchecked, HalfChecked]),
            "Топики: держатся 2 · шатко 0 · не держатся 1 · проверяются 1 · не проверены 1"
        );
    }
}
