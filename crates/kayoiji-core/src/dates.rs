//! 「きょう」「ことし」「いま」のような読みに対する、日付と時刻の候補。

use chrono::{Datelike, Duration, Local, Months, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Timelike};

/// 令和元年の前の年。西暦からこれを引くと令和の年になる。
const REIWA_OFFSET: i32 = 2018;

/// `reading` が日付か時刻を表す語なら、`now` を基準にした表記を返す。
pub fn date_candidates(reading: &str, now: NaiveDateTime) -> Vec<String> {
    let today = now.date();
    let day = |offset: i64| today + Duration::days(offset);
    match reading {
        "いま" => vec![time_format(now), datetime_format(now)],
        "じこく" => vec![time_format(now)],
        "にちじ" => vec![datetime_format(now)],
        "たいむすたんぷ" => timestamps(now),
        "きょう" => day_formats(day(0)),
        "きのう" => day_formats(day(-1)),
        "おととい" => day_formats(day(-2)),
        "あした" | "あす" => day_formats(day(1)),
        "あさって" => day_formats(day(2)),
        "こんげつ" => month_formats(today),
        "せんげつ" => month_formats(today - Months::new(1)),
        "らいげつ" => month_formats(today + Months::new(1)),
        "ことし" => year_formats(today.year()),
        "きょねん" | "さくねん" => year_formats(today.year() - 1),
        "らいねん" => year_formats(today.year() + 1),
        _ => Vec::new(),
    }
}

/// ログや API で使う時刻の表記。ISO 8601 (このマシンのタイムゾーンの差を付ける) と UNIX 時間 (秒)。
/// 夏時間の切り替わりで存在しない時刻なら、何も返さない。
fn timestamps(now: NaiveDateTime) -> Vec<String> {
    match Local.from_local_datetime(&now).earliest() {
        Some(local) => vec![local.to_rfc3339_opts(SecondsFormat::Secs, false), local.timestamp().to_string()],
        None => Vec::new(),
    }
}

fn day_formats(date: NaiveDate) -> Vec<String> {
    let (year, month, day) = (date.year(), date.month(), date.day());
    vec![
        iso_date(date),
        format!("{year}{month:02}{day:02}"),
        format!("{year}/{month:02}/{day:02}"),
        format!("{year}年{month}月{day}日"),
        format!("{month}月{day}日"),
    ]
}

fn iso_date(date: NaiveDate) -> String {
    format!("{}-{:02}-{:02}", date.year(), date.month(), date.day())
}

fn time_format(now: NaiveDateTime) -> String {
    format!("{:02}:{:02}", now.hour(), now.minute())
}

fn datetime_format(now: NaiveDateTime) -> String {
    format!("{} {}", iso_date(now.date()), time_format(now))
}

fn month_formats(date: NaiveDate) -> Vec<String> {
    let (year, month) = (date.year(), date.month());
    vec![
        format!("{year}-{month:02}"),
        format!("{year}{month:02}"),
        format!("{year}/{month:02}"),
        format!("{year}年{month}月"),
        format!("{month}月"),
    ]
}

fn year_formats(year: i32) -> Vec<String> {
    let mut formats = vec![format!("{year}"), format!("{year}年")];
    if year > REIWA_OFFSET {
        formats.push(format!("令和{}年", year - REIWA_OFFSET));
    }
    formats
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timestamp_is_offered_in_iso_8601_and_unix_time() {
        // Arrange
        let now = NaiveDate::from_ymd_opt(2026, 11, 25).and_then(|date| date.and_hms_opt(9, 5, 7)).expect("valid");
        let unix = Local.from_local_datetime(&now).earliest().expect("exists").timestamp();

        // Act
        let candidates = date_candidates("たいむすたんぷ", now);

        // Assert: タイムゾーンの差はマシンごとに違うので、日時の部分と UNIX 時間を確かめる。
        assert!(candidates[0].starts_with("2026-11-25T09:05:07"), "{candidates:?}");
        assert_eq!(candidates[1], unix.to_string());
    }

    fn date(year: i32, month: u32, day: u32) -> NaiveDateTime {
        at(year, month, day, 12, 0)
    }

    fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(year, month, day)
            .and_then(|date| date.and_hms_opt(hour, minute, 30))
            .expect("valid date and time")
    }

    #[test]
    fn today_has_the_requested_formats_first() {
        let candidates = date_candidates("きょう", date(2026, 11, 25));
        assert_eq!(
            candidates,
            ["2026-11-25", "20261125", "2026/11/25", "2026年11月25日", "11月25日"]
        );
    }

    #[test]
    fn relative_days_cross_month_and_year_boundaries() {
        assert_eq!(date_candidates("きのう", date(2026, 3, 1))[0], "2026-02-28");
        assert_eq!(date_candidates("あした", date(2026, 12, 31))[0], "2027-01-01");
        assert_eq!(date_candidates("おととい", date(2026, 1, 1))[0], "2025-12-30");
        assert_eq!(date_candidates("あさって", date(2028, 2, 28))[0], "2028-03-01");
    }

    #[test]
    fn months_and_years_follow_the_calendar() {
        assert_eq!(
            date_candidates("こんげつ", date(2026, 11, 25)),
            ["2026-11", "202611", "2026/11", "2026年11月", "11月"]
        );
        assert_eq!(date_candidates("せんげつ", date(2026, 1, 31))[0], "2025-12");
        // 翌月に同じ日が無い時は、その月の末日になる。月の表記には影響しない。
        assert_eq!(date_candidates("らいげつ", date(2026, 1, 31))[0], "2026-02");
        assert_eq!(date_candidates("ことし", date(2026, 11, 25)), ["2026", "2026年", "令和8年"]);
        assert_eq!(date_candidates("きょねん", date(2019, 5, 1)), ["2018", "2018年"]);
        assert_eq!(date_candidates("らいねん", date(2026, 11, 25))[2], "令和9年");
    }

    #[test]
    fn now_and_datetime_are_zero_padded() {
        let now = at(2026, 3, 4, 9, 5);
        assert_eq!(date_candidates("いま", now), ["09:05", "2026-03-04 09:05"]);
        assert_eq!(date_candidates("じこく", now), ["09:05"]);
        assert_eq!(date_candidates("にちじ", now), ["2026-03-04 09:05"]);
    }

    #[test]
    fn other_readings_have_no_date_candidates() {
        assert!(date_candidates("きょうは", date(2026, 11, 25)).is_empty());
        assert!(date_candidates("", date(2026, 11, 25)).is_empty());
    }
}
