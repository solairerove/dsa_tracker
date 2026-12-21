//! Имена и разбор перечислений для форм, фильтров и JSON.

use anyhow::{Result, bail};

use crate::domain::schedule::{Difficulty, Grade, Help};

pub fn parse_difficulty(s: &str) -> Result<Difficulty> {
    match s {
        "Easy" => Ok(Difficulty::Easy),
        "Medium" => Ok(Difficulty::Medium),
        "Hard" => Ok(Difficulty::Hard),
        _ => bail!("неизвестная сложность {s:?}"),
    }
}

pub fn parse_help(s: &str) -> Result<Help> {
    match s {
        "None" => Ok(Help::None),
        "Notes" => Ok(Help::Notes),
        "Solution" => Ok(Help::Solution),
        _ => bail!("неизвестное значение Help {s:?}"),
    }
}

pub fn parse_grade(s: &str) -> Result<Grade> {
    match s {
        "Clean" => Ok(Grade::Clean),
        "Reset" => Ok(Grade::Reset),
        _ => bail!("неизвестная оценка {s:?}"),
    }
}

pub fn difficulty_name(d: Difficulty) -> &'static str {
    match d {
        Difficulty::Easy => "Easy",
        Difficulty::Medium => "Medium",
        Difficulty::Hard => "Hard",
    }
}

pub fn help_name(h: Help) -> &'static str {
    match h {
        Help::None => "None",
        Help::Notes => "Notes",
        Help::Solution => "Solution",
    }
}
