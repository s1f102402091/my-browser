//! 時刻と経過時間を、表示用の文字列にする (キャッシュに保存した時刻の表示に使う)。
//!
//! 標準ライブラリにはタイムゾーンの情報がないので、時刻は世界標準時 (UTC) で表す。

use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SECONDS_PER_DAY: u64 = 24 * 60 * 60;

/// 時刻を `2026-11-29 03:30:00 UTC` の形にする。
///
/// 1970 年より前の時刻 (時計が大きくずれているとき) は、1970-01-01 00:00:00 として表す。
pub fn format_utc(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let (year, month, day) = civil_from_days(seconds / SECONDS_PER_DAY);
    let seconds_of_day = seconds % SECONDS_PER_DAY;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        seconds_of_day / 3600,
        seconds_of_day / 60 % 60,
        seconds_of_day % 60
    )
}

/// 1970-01-01 からの日数を、(年, 月, 日) にする。
///
/// Howard Hinnant の `civil_from_days` のアルゴリズム。3 月 1 日を年の始まりとみなすと、
/// うるう日 (2 月 29 日) が年の最後に来るので、月の長さを式で表せる。
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    // 0000-03-01 からの日数にずらす
    let days = days + 719_468;
    // 400 年 (146,097 日) ごとに、うるう年の並びが繰り返す
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    // 3 月を 0 とした月
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    // 1 月と 2 月は、3 月始まりで数えた年の次の年
    let year = era * 400 + year_of_era + u64::from(month <= 2);
    (year, month, day)
}

/// 経過時間を `4 分 30 秒` のような形にする。大きい単位から 2 つまでを表す。
pub fn format_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        0..60 => format!("{seconds} 秒"),
        60..3600 => format!("{} 分 {} 秒", seconds / 60, seconds % 60),
        3600..SECONDS_PER_DAY => format!("{} 時間 {} 分", seconds / 3600, seconds / 60 % 60),
        _ => format!(
            "{} 日 {} 時間",
            seconds / SECONDS_PER_DAY,
            seconds / 3600 % 24
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(seconds: u64) -> String {
        format_utc(UNIX_EPOCH + Duration::from_secs(seconds))
    }

    #[test]
    fn formats_utc_time() {
        assert_eq!(utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc(1_000_000_000), "2001-09-09 01:46:40 UTC");
        assert_eq!(utc(1_798_515_000), "2026-12-29 03:30:00 UTC");
        assert_eq!(utc(2_000_000_000), "2033-05-18 03:33:20 UTC");
        assert_eq!(utc(4_102_444_799), "2099-12-31 23:59:59 UTC");
    }

    #[test]
    fn handles_leap_days() {
        // 2000 年は 400 で割り切れるのでうるう年
        assert_eq!(utc(951_782_400), "2000-02-29 00:00:00 UTC");
        assert_eq!(
            utc(951_782_400 + SECONDS_PER_DAY),
            "2000-03-01 00:00:00 UTC"
        );
    }

    #[test]
    fn time_before_1970_is_shown_as_1970() {
        let before = UNIX_EPOCH - Duration::from_secs(1);
        assert_eq!(format_utc(before), "1970-01-01 00:00:00 UTC");
    }

    #[test]
    fn formats_duration() {
        let format = |seconds| format_duration(Duration::from_secs(seconds));
        assert_eq!(format(0), "0 秒");
        assert_eq!(format(59), "59 秒");
        assert_eq!(format(270), "4 分 30 秒");
        assert_eq!(format(3600 + 120 + 5), "1 時間 2 分");
        assert_eq!(format(3 * SECONDS_PER_DAY + 4 * 3600), "3 日 4 時間");
    }
}
