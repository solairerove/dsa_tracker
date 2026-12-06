//! «Сегодня» по часовому поясу из настроек. Время передаётся параметром — часы подменяемы.

use jiff::Timestamp;
use time::{Date, Month};

/// Календарная дата момента `now` в поясе `tz` (IANA-имя).
pub fn today_in(tz: &str, now: Timestamp) -> Result<Date, String> {
    let d = now
        .in_tz(tz)
        .map_err(|e| format!("часовой пояс {tz:?}: {e}"))?
        .date();
    let month = Month::try_from(d.month() as u8).map_err(|e| e.to_string())?;
    Date::from_calendar_date(i32::from(d.year()), month, d.day() as u8).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::date;

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn utc_matches_utc_date() {
        assert_eq!(
            today_in("UTC", ts("2026-12-06T23:30:00Z")),
            Ok(date!(2026 - 12 - 06))
        );
    }

    #[test]
    fn zone_ahead_of_utc_is_next_day() {
        // 23:30 UTC 6 декабря — уже 7 декабря в Окленде (UTC+13) и Хошимине (UTC+7).
        let now = ts("2026-12-06T23:30:00Z");
        assert_eq!(today_in("Pacific/Auckland", now), Ok(date!(2026 - 12 - 07)));
        assert_eq!(today_in("Asia/Ho_Chi_Minh", now), Ok(date!(2026 - 12 - 07)));
    }

    #[test]
    fn zone_behind_utc_is_previous_day() {
        assert_eq!(
            today_in("America/Los_Angeles", ts("2026-12-06T03:00:00Z")),
            Ok(date!(2026 - 12 - 05))
        );
    }

    #[test]
    fn unknown_zone_is_error() {
        assert!(today_in("Mars/Olympus", ts("2026-12-06T00:00:00Z")).is_err());
    }
}
