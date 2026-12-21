//! Форма настроек и порядок паттернов (SPEC §7.5). Чистые функции: без БД и HTTP.

use std::collections::BTreeMap;

use crate::domain::mode::{Mode, Profile};
use crate::domain::schedule::ScheduleSettings;
use crate::repo::AppSettings;

/// Сообщения об ошибках по именам полей.
pub type FieldErrors = BTreeMap<&'static str, String>;

/// Поля формы настроек. Всё строками: ошибки разбора показываем у полей.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct SettingsForm {
    pub limit_easy: String,
    pub limit_medium: String,
    pub limit_hard: String,
    pub min_interval: String,
    pub reset_interval: String,
    pub max_interval: String,
    pub clean_multiplier: String,
    pub clean_multiplier_hard: String,
    pub notes_divider: String,
    pub max_repeats_per_day: String,
    pub new_per_day: String,
    pub soon_days: String,
    pub goal_total: String,
    pub timezone: String,
    pub mode: String,
    pub sprint_max_interval: String,
    pub sprint_clean_multiplier: String,
    pub sprint_clean_multiplier_hard: String,
    pub sprint_max_repeats_per_day: String,
    pub sprint_new_per_day: String,
}

impl From<&AppSettings> for SettingsForm {
    fn from(s: &AppSettings) -> Self {
        let c = &s.schedule;
        Self {
            limit_easy: c.limit_easy.to_string(),
            limit_medium: c.limit_medium.to_string(),
            limit_hard: c.limit_hard.to_string(),
            min_interval: c.min_interval.to_string(),
            reset_interval: c.reset_interval.to_string(),
            max_interval: c.max_interval.to_string(),
            clean_multiplier: c.clean_multiplier.to_string(),
            clean_multiplier_hard: c.clean_multiplier_hard.to_string(),
            notes_divider: c.notes_divider.to_string(),
            max_repeats_per_day: s.max_repeats_per_day.to_string(),
            new_per_day: s.new_per_day.to_string(),
            soon_days: s.soon_days.to_string(),
            goal_total: s.goal_total.to_string(),
            timezone: s.timezone.clone(),
            mode: s.mode.as_str().to_owned(),
            sprint_max_interval: s.sprint.max_interval.to_string(),
            sprint_clean_multiplier: s.sprint.clean_multiplier.to_string(),
            sprint_clean_multiplier_hard: s.sprint.clean_multiplier_hard.to_string(),
            sprint_max_repeats_per_day: s.sprint.max_repeats_per_day.to_string(),
            sprint_new_per_day: s.sprint.new_per_day.to_string(),
        }
    }
}

fn whole(errors: &mut FieldErrors, field: &'static str, value: &str) -> i32 {
    match value.trim().parse::<i32>() {
        Ok(n) if n >= 1 => n,
        _ => {
            errors.insert(field, "Целое число от 1".into());
            0
        }
    }
}

/// Целое ≥ 0 (число новых в день: 0 — «новые не обязательны»).
fn non_negative(errors: &mut FieldErrors, field: &'static str, value: &str) -> i32 {
    match value.trim().parse::<i32>() {
        Ok(n) if n >= 0 => n,
        _ => {
            errors.insert(field, "Целое число от 0".into());
            0
        }
    }
}

/// Дробное ≥ 1 (множители и делитель: меньше 1 интервал не рос бы или вылезал за потолок);
/// запятая принимается наравне с точкой.
fn at_least_one(errors: &mut FieldErrors, field: &'static str, value: &str) -> f64 {
    match value.trim().replace(',', ".").parse::<f64>() {
        Ok(x) if x.is_finite() && x >= 1.0 => x,
        _ => {
            errors.insert(field, "Число не меньше 1".into());
            0.0
        }
    }
}

impl SettingsForm {
    /// `zones` — допустимые имена поясов (см. [`timezones`]).
    pub fn parse(&self, zones: &[String]) -> Result<AppSettings, FieldErrors> {
        let mut e = FieldErrors::new();
        let schedule = ScheduleSettings {
            limit_easy: whole(&mut e, "limit_easy", &self.limit_easy),
            limit_medium: whole(&mut e, "limit_medium", &self.limit_medium),
            limit_hard: whole(&mut e, "limit_hard", &self.limit_hard),
            min_interval: whole(&mut e, "min_interval", &self.min_interval),
            reset_interval: whole(&mut e, "reset_interval", &self.reset_interval),
            max_interval: whole(&mut e, "max_interval", &self.max_interval),
            clean_multiplier: at_least_one(&mut e, "clean_multiplier", &self.clean_multiplier),
            clean_multiplier_hard: at_least_one(
                &mut e,
                "clean_multiplier_hard",
                &self.clean_multiplier_hard,
            ),
            notes_divider: at_least_one(&mut e, "notes_divider", &self.notes_divider),
        };
        let settings = AppSettings {
            max_repeats_per_day: whole(&mut e, "max_repeats_per_day", &self.max_repeats_per_day),
            new_per_day: non_negative(&mut e, "new_per_day", &self.new_per_day),
            soon_days: whole(&mut e, "soon_days", &self.soon_days),
            goal_total: whole(&mut e, "goal_total", &self.goal_total),
            timezone: self.timezone.clone(),
            mode: Mode::parse(self.mode.trim()).unwrap_or_else(|| {
                e.insert("mode", "Выберите режим".into());
                Mode::default()
            }),
            sprint: Profile {
                max_interval: whole(&mut e, "sprint_max_interval", &self.sprint_max_interval),
                clean_multiplier: at_least_one(
                    &mut e,
                    "sprint_clean_multiplier",
                    &self.sprint_clean_multiplier,
                ),
                clean_multiplier_hard: at_least_one(
                    &mut e,
                    "sprint_clean_multiplier_hard",
                    &self.sprint_clean_multiplier_hard,
                ),
                max_repeats_per_day: whole(
                    &mut e,
                    "sprint_max_repeats_per_day",
                    &self.sprint_max_repeats_per_day,
                ),
                new_per_day: non_negative(&mut e, "sprint_new_per_day", &self.sprint_new_per_day),
            },
            schedule,
        };
        let c = &settings.schedule;
        if !e.contains_key("min_interval")
            && !e.contains_key("max_interval")
            && c.min_interval > c.max_interval
        {
            e.insert("max_interval", "Не меньше минимального интервала".into());
        }
        if !e.contains_key("reset_interval")
            && !e.contains_key("max_interval")
            && c.reset_interval > c.max_interval
        {
            e.insert("reset_interval", "Не больше максимального интервала".into());
        }
        // Общие min/reset не должны превышать потолок профиля Подготовки.
        let sm = settings.sprint.max_interval;
        if !e.contains_key("sprint_max_interval")
            && !e.contains_key("min_interval")
            && !e.contains_key("reset_interval")
            && (c.min_interval > sm || c.reset_interval > sm)
        {
            e.insert(
                "sprint_max_interval",
                "Не меньше минимального интервала и интервала после сброса".into(),
            );
        }
        if !zones.contains(&settings.timezone) {
            e.insert("timezone", "Неизвестный часовой пояс".into());
        }
        if e.is_empty() { Ok(settings) } else { Err(e) }
    }
}

/// IANA-пояса из базы jiff: `UTC` и имена вида `Область/Город`, по алфавиту.
pub fn timezones() -> Vec<String> {
    let mut zones: Vec<String> = jiff::tz::db()
        .available()
        .map(|name| name.to_string())
        .filter(|n| n == "UTC" || n.contains('/'))
        .collect();
    zones.sort();
    zones.dedup();
    zones
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}

/// `order` — пары (id, sort_order) в порядке показа. Возвращает новые `sort_order`
/// паттерна и его соседа; `None` — двигать некуда или id неизвестен.
pub fn swap_with_neighbor(
    order: &[(i32, i32)],
    id: i32,
    dir: Direction,
) -> Option<[(i32, i32); 2]> {
    let i = order.iter().position(|(x, _)| *x == id)?;
    let j = match dir {
        Direction::Up => i.checked_sub(1)?,
        Direction::Down => i + 1,
    };
    let (other, other_order) = *order.get(j)?;
    Some([(id, other_order), (other, order[i].1)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zones() -> Vec<String> {
        vec!["Asia/Ho_Chi_Minh".into(), "UTC".into()]
    }

    fn good() -> SettingsForm {
        SettingsForm::from(&AppSettings::defaults("UTC"))
    }

    fn errors(change: impl FnOnce(&mut SettingsForm)) -> Vec<&'static str> {
        let mut f = good();
        change(&mut f);
        match f.parse(&zones()) {
            Ok(_) => vec![],
            Err(e) => e.into_keys().collect(),
        }
    }

    type Field = fn(&mut SettingsForm) -> &mut String;

    #[test]
    fn defaults_roundtrip() {
        assert_eq!(good().parse(&zones()), Ok(AppSettings::defaults("UTC")));
    }

    #[test]
    fn whole_fields_need_integer_from_one() {
        let fields: [(&str, Field); 11] = [
            ("limit_easy", |f| &mut f.limit_easy),
            ("limit_medium", |f| &mut f.limit_medium),
            ("limit_hard", |f| &mut f.limit_hard),
            ("min_interval", |f| &mut f.min_interval),
            ("reset_interval", |f| &mut f.reset_interval),
            ("max_interval", |f| &mut f.max_interval),
            ("max_repeats_per_day", |f| &mut f.max_repeats_per_day),
            ("sprint_max_repeats_per_day", |f| {
                &mut f.sprint_max_repeats_per_day
            }),
            ("sprint_max_interval", |f| &mut f.sprint_max_interval),
            ("soon_days", |f| &mut f.soon_days),
            ("goal_total", |f| &mut f.goal_total),
        ];
        for (name, field) in fields {
            for bad in ["", "0", "-1", "1.5", "abc", "99999999999"] {
                let got = errors(|f| *field(f) = bad.into());
                assert_eq!(got, [name], "{name}={bad:?}");
            }
        }
    }

    #[test]
    fn new_per_day_allows_zero_in_both_profiles() {
        type Set = fn(&mut SettingsForm) -> &mut String;
        let fields: [(&str, Set); 2] = [
            ("new_per_day", |f| &mut f.new_per_day),
            ("sprint_new_per_day", |f| &mut f.sprint_new_per_day),
        ];
        for (name, field) in fields {
            assert!(errors(|f| *field(f) = "0".into()).is_empty());
            for bad in ["", "-1", "1.5", "x"] {
                assert_eq!(errors(|f| *field(f) = bad.into()), [name], "{name}={bad:?}");
            }
        }
    }

    #[test]
    fn sprint_profile_intervals_are_validated() {
        // Потолок Подготовки меньше общего минимального интервала.
        assert_eq!(
            errors(|f| f.sprint_max_interval = "2".into()),
            ["sprint_max_interval"]
        );
        assert!(errors(|f| f.sprint_max_interval = "3".into()).is_empty());
        // Потолок Обучения тоже проверяется отдельно.
        assert_eq!(errors(|f| f.max_interval = "2".into()), ["max_interval"]);
    }

    #[test]
    fn mode_must_be_known() {
        assert_eq!(errors(|f| f.mode = "x".into()), ["mode"]);
        let mut f = good();
        f.mode = "sprint".into();
        assert_eq!(f.parse(&zones()).unwrap().mode, Mode::Sprint);
    }

    #[test]
    fn multipliers_and_divider_must_be_at_least_one() {
        let fields: [(&str, Field); 5] = [
            ("sprint_clean_multiplier", |f| {
                &mut f.sprint_clean_multiplier
            }),
            ("sprint_clean_multiplier_hard", |f| {
                &mut f.sprint_clean_multiplier_hard
            }),
            ("clean_multiplier", |f| &mut f.clean_multiplier),
            ("clean_multiplier_hard", |f| &mut f.clean_multiplier_hard),
            ("notes_divider", |f| &mut f.notes_divider),
        ];
        for (name, field) in fields {
            for bad in ["", "0", "0.5", "0.99", "-2", "abc", "inf", "NaN"] {
                let got = errors(|f| *field(f) = bad.into());
                assert_eq!(got, [name], "{name}={bad:?}");
            }
            assert!(errors(|f| *field(f) = "1".into()).is_empty());
            assert!(errors(|f| *field(f) = "1,5".into()).is_empty());
        }
    }

    #[test]
    fn reset_interval_must_not_exceed_max_interval() {
        assert_eq!(
            errors(|f| {
                f.reset_interval = "181".into();
            }),
            ["reset_interval"]
        );
        // Потолок Подготовки (45) тоже ограничивает интервал после сброса.
        assert_eq!(
            errors(|f| f.reset_interval = "46".into()),
            ["sprint_max_interval"]
        );
        assert!(errors(|f| f.reset_interval = "45".into()).is_empty());
    }

    #[test]
    fn decimal_comma_is_accepted() {
        let mut f = good();
        f.clean_multiplier = " 2,5 ".into();
        let s = f.parse(&zones()).unwrap();
        assert_eq!(s.schedule.clean_multiplier, 2.5);
    }

    #[test]
    fn min_interval_must_not_exceed_max() {
        let got = errors(|f| {
            f.min_interval = "10".into();
            f.max_interval = "9".into();
        });
        assert_eq!(got, ["max_interval"]);
        let equal = errors(|f| {
            f.min_interval = "9".into();
            f.max_interval = "9".into();
        });
        assert!(equal.is_empty());
    }

    #[test]
    fn timezone_must_be_known() {
        for bad in ["", "Mars/Olympus", "utc"] {
            assert_eq!(errors(|f| f.timezone = bad.into()), ["timezone"], "{bad}");
        }
    }

    #[test]
    fn jiff_zone_list_is_usable() {
        let zones = timezones();
        for z in ["UTC", "Asia/Ho_Chi_Minh", "Europe/Berlin"] {
            assert!(zones.iter().any(|x| x == z), "{z}");
        }
        assert!(zones.is_sorted());
        let now: jiff::Timestamp = "2026-12-06T12:00:00Z".parse().unwrap();
        for z in &zones {
            assert!(now.in_tz(z).is_ok(), "{z}");
        }
    }

    #[test]
    fn swap_changes_only_the_two_neighbors() {
        // С дыркой в нумерации (после удаления паттерна).
        let order = [(10, 1), (20, 2), (30, 5)];
        assert_eq!(
            swap_with_neighbor(&order, 30, Direction::Up),
            Some([(30, 2), (20, 5)])
        );
        assert_eq!(
            swap_with_neighbor(&order, 10, Direction::Down),
            Some([(10, 2), (20, 1)])
        );
    }

    #[test]
    fn swap_at_edge_or_unknown_id_does_nothing() {
        let order = [(10, 1), (20, 2)];
        assert_eq!(swap_with_neighbor(&order, 10, Direction::Up), None);
        assert_eq!(swap_with_neighbor(&order, 20, Direction::Down), None);
        assert_eq!(swap_with_neighbor(&order, 99, Direction::Up), None);
    }
}
