/// UTC conversions matching `python-can`'s BLF system time (naive fields treated as UTC).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CivilTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub millis: u32,
}

/// Days from the Unix epoch to a civil date, Howard Hinnant's algorithm.
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + u64::from(doy);
    i64::from(era) * 146097 + doe as i64 - 719468
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

/// Convert a BLF `SYSTEMTIME` to Unix seconds. Invalid dates become `0`, as `python-can` does.
pub fn systemtime_to_unix(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    millis: u32,
) -> f64 {
    if !(1..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
        || millis > 999
    {
        return 0.0;
    }
    let days = days_from_civil(year, month, day);
    let (y, m, d) = civil_from_days(days);
    if y != year || m != month || d != day {
        return 0.0;
    }
    days as f64 * 86400.0
        + f64::from(hour) * 3600.0
        + f64::from(minute) * 60.0
        + f64::from(second)
        + f64::from(millis) / 1000.0
}

pub fn civil_from_unix(timestamp: f64) -> CivilTime {
    let negative = timestamp < 0.0;
    let abs = timestamp.abs();
    let mut whole = abs.floor() as i64;
    let mut millis = ((abs - whole as f64) * 1000.0).round() as u32;
    if millis >= 1000 {
        whole += 1;
        millis = 0;
    }
    let signed = if negative { -whole } else { whole };
    let days = signed.div_euclid(86400);
    let sod = signed.rem_euclid(86400) as u32;
    let (year, month, day) = civil_from_days(days);
    CivilTime {
        year,
        month,
        day,
        hour: sod / 3600,
        minute: (sod % 3600) / 60,
        second: sod % 60,
        millis,
    }
}

pub fn format_calendar(timestamp: f64) -> String {
    let civil = civil_from_unix(timestamp);
    format!("{}月{}日", civil.month, civil.day)
}

pub fn format_clock(timestamp: f64) -> String {
    let civil = civil_from_unix(timestamp);
    if civil.millis == 0 {
        format!("{:02}:{:02}:{:02}", civil.hour, civil.minute, civil.second)
    } else {
        format!(
            "{:02}:{:02}:{:02}.{:03}",
            civil.hour, civil.minute, civil.second, civil.millis
        )
    }
}

/// Axis label. Multi-day spans use the calendar date, the same role as History's day ticks.
pub fn format_axis(timestamp: f64, span_seconds: f64) -> String {
    let civil = civil_from_unix(timestamp);
    if span_seconds >= 20.0 * 3600.0 {
        if civil.hour == 0 && civil.minute == 0 && civil.second == 0 {
            format!("{}月{}日", civil.month, civil.day)
        } else {
            format!(
                "{}月{}日 {:02}:{:02}",
                civil.month, civil.day, civil.hour, civil.minute
            )
        }
    } else {
        format_clock(timestamp)
    }
}

/// Clock text that keeps the sub-second part needed to tell frames apart.
pub fn format_clock_fraction(timestamp: f64, micros: bool) -> String {
    if !micros {
        let civil = civil_from_unix(timestamp);
        return format!(
            "{:02}:{:02}:{:02}.{:03}",
            civil.hour, civil.minute, civil.second, civil.millis
        );
    }
    let mut whole = timestamp.floor();
    let mut fraction = ((timestamp - whole) * 1_000_000.0).round() as i64;
    if fraction >= 1_000_000 {
        whole += 1.0;
        fraction -= 1_000_000;
    }
    let civil = civil_from_unix(whole);
    format!(
        "{:02}:{:02}:{:02}.{:06}",
        civil.hour, civil.minute, civil.second, fraction
    )
}

/// Chart axis and tooltip text. Relative mode matches the window's offset readout.
/// A view shorter than one second keeps microseconds so neighboring frames stay distinct.
pub fn format_chart_time(timestamp: f64, span_seconds: f64, relative: bool, origin: f64) -> String {
    let fine = span_seconds < 1.0;
    if relative {
        if fine {
            format!("{:.6} s", timestamp - origin)
        } else {
            format!("{:.3} s", timestamp - origin)
        }
    } else if fine {
        format_clock_fraction(timestamp, true)
    } else {
        format_axis(timestamp, span_seconds)
    }
}

pub fn format_playhead(timestamp: f64) -> String {
    let civil = civil_from_unix(timestamp);
    format!(
        "{}月{}日 {:02}:{:02}:{:02}.{:03}",
        civil.month, civil.day, civil.hour, civil.minute, civil.second, civil.millis
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_epoch_and_known_utc_instants() {
        assert_eq!(systemtime_to_unix(1970, 1, 1, 0, 0, 0, 0), 0.0);
        assert_eq!(
            systemtime_to_unix(2024, 2, 29, 12, 0, 0, 0),
            1_709_208_000.0
        );
        assert_eq!(systemtime_to_unix(2026, 11, 9, 0, 0, 0, 0), 1_794_182_400.0);
        assert_eq!(
            systemtime_to_unix(2018, 6, 15, 13, 45, 30, 500),
            1_529_070_330.5
        );
        assert_eq!(systemtime_to_unix(0, 1, 1, 0, 0, 0, 0), 0.0);
        assert_eq!(systemtime_to_unix(2026, 2, 31, 0, 0, 0, 0), 0.0);
    }

    #[test]
    fn civil_roundtrip() {
        let stamp = 1_794_182_400.0;
        let civil = civil_from_unix(stamp);
        assert_eq!(
            civil,
            CivilTime {
                year: 2026,
                month: 11,
                day: 9,
                hour: 0,
                minute: 0,
                second: 0,
                millis: 0,
            }
        );
        assert_eq!(format_calendar(stamp), "11月9日");
        assert_eq!(
            format_axis(stamp + 6.0 * 3600.0, 3.0 * 86400.0),
            "11月9日 06:00"
        );
        assert_eq!(
            format_chart_time(stamp + 1.25, 30.0, true, stamp),
            "1.250 s"
        );
        assert_eq!(
            format_chart_time(stamp + 1.25, 30.0, false, stamp),
            format_axis(stamp + 1.25, 30.0)
        );
        assert_eq!(
            format_chart_time(stamp + 1.2504, 0.2, true, stamp),
            "1.250400 s"
        );
        assert_eq!(format_playhead(stamp + 1.25), "11月9日 00:00:01.250");
    }
}
