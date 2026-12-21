//! Экспорт (SPEC §9): общие помощники; сам JSON собирает `repo::load_dump`.

use time::Date;
use time::macros::format_description;

/// `DD.MM.YYYY`.
pub fn format_date(d: Date) -> String {
    d.format(format_description!("[day].[month].[year]"))
        .expect("формат даты без компонентов времени")
}

/// `YYYY-MM-DD`.
pub fn format_iso(d: Date) -> String {
    d.format(format_description!("[year]-[month]-[day]"))
        .expect("формат даты без компонентов времени")
}

/// `dsa_tracker_YYYY-MM-DD.<ext>`.
pub fn filename(today: Date, ext: &str) -> String {
    format!("dsa_tracker_{}.{ext}", format_iso(today))
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::date;

    #[test]
    fn file_names() {
        assert_eq!(
            filename(date!(2026 - 12 - 07), "json"),
            "dsa_tracker_2026-12-07.json"
        );
        assert_eq!(format_date(date!(2026 - 01 - 05)), "05.01.2026");
    }
}
