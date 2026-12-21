//! Режимы «Обучение» и «Подготовка» (SPEC «Режимы»): два профиля параметров.
//! Расписание всегда считается из всего лога с параметрами текущего режима.

use crate::domain::schedule::ScheduleSettings;
use crate::repo::AppSettings;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Mode {
    /// Обучение: годы, длинные интервалы, сначала новая задача.
    #[default]
    Learn,
    /// Подготовка: спринт к собеседованию, короткие интервалы, много повторов.
    Sprint,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Learn => "learn",
            Self::Sprint => "sprint",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "learn" => Some(Self::Learn),
            "sprint" => Some(Self::Sprint),
            _ => None,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Learn => "Обучение",
            Self::Sprint => "Подготовка",
        }
    }

    /// Название в винительном падеже: «переключить на …».
    pub fn title_acc(self) -> &'static str {
        match self {
            Self::Learn => "Обучение",
            Self::Sprint => "Подготовку",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Learn => Self::Sprint,
            Self::Sprint => Self::Learn,
        }
    }

    pub fn is_learn(self) -> bool {
        self == Self::Learn
    }

    pub fn is_sprint(self) -> bool {
        self == Self::Sprint
    }
}

/// Параметры, меняющиеся от режима к режиму.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub max_interval: i32,
    pub clean_multiplier: f64,
    pub clean_multiplier_hard: f64,
    pub max_repeats_per_day: i32,
    pub new_per_day: i32,
}

impl Profile {
    /// Профиль Обучения по умолчанию.
    pub fn learn_default() -> Self {
        Self {
            max_interval: 180,
            clean_multiplier: 3.5,
            clean_multiplier_hard: 2.5,
            max_repeats_per_day: 5,
            new_per_day: 1,
        }
    }

    /// Профиль Подготовки по умолчанию.
    pub fn sprint_default() -> Self {
        Self {
            max_interval: 45,
            clean_multiplier: 2.5,
            clean_multiplier_hard: 2.0,
            max_repeats_per_day: 10,
            new_per_day: 0,
        }
    }
}

/// Всё, что нужно расписанию и очереди «Сегодня» для выбранного режима.
#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    pub schedule: ScheduleSettings,
    pub max_repeats_per_day: i32,
    pub new_per_day: i32,
}

/// Параметры режима, выбранного в настройках.
pub fn effective_params(s: &AppSettings) -> Params {
    effective_params_for(s, s.mode)
}

/// Параметры указанного режима (для превью переключения).
pub fn effective_params_for(s: &AppSettings, mode: Mode) -> Params {
    let p = s.profile(mode);
    Params {
        schedule: ScheduleSettings {
            max_interval: p.max_interval,
            clean_multiplier: p.clean_multiplier,
            clean_multiplier_hard: p.clean_multiplier_hard,
            ..s.schedule.clone()
        },
        max_repeats_per_day: p.max_repeats_per_day,
        new_per_day: p.new_per_day,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_params_pick_profile_by_mode() {
        let mut s = AppSettings::defaults("UTC");
        let learn = effective_params(&s);
        assert_eq!(learn.schedule.max_interval, 180);
        assert_eq!(learn.schedule.clean_multiplier, 3.5);
        assert_eq!(learn.schedule.clean_multiplier_hard, 2.5);
        assert_eq!((learn.max_repeats_per_day, learn.new_per_day), (5, 1));
        s.mode = Mode::Sprint;
        let sprint = effective_params(&s);
        assert_eq!(sprint.schedule.max_interval, 45);
        assert_eq!(sprint.schedule.clean_multiplier, 2.5);
        assert_eq!(sprint.schedule.clean_multiplier_hard, 2.0);
        assert_eq!((sprint.max_repeats_per_day, sprint.new_per_day), (10, 0));
        // Общие поля одинаковы в обоих режимах.
        assert_eq!(learn.schedule.limit_easy, sprint.schedule.limit_easy);
        assert_eq!(learn.schedule.min_interval, sprint.schedule.min_interval);
        assert_eq!(learn.schedule.notes_divider, sprint.schedule.notes_divider);
        assert_eq!(effective_params_for(&s, Mode::Learn), learn);
    }

    #[test]
    fn mode_roundtrip() {
        for m in [Mode::Learn, Mode::Sprint] {
            assert_eq!(Mode::parse(m.as_str()), Some(m));
            assert_ne!(m.other(), m);
        }
        assert_eq!(Mode::parse("x"), None);
    }
}
