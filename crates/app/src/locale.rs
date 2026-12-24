//! Dates and numbers the way the user set them up in the system, not only by their region.

/// The time in `seconds` since the Unix epoch, or only its day. `None` when it is out of range.
pub fn date(seconds: u64, with_time: bool) -> Option<String> {
    // A hundred thousand years, which every system can still count.
    if seconds > 3_155_760_000_000 {
        return None;
    }
    system::date(seconds, with_time)
}

/// `1500` as `1,500`.
#[cfg(not(test))]
pub use system::count;

/// Tests get the same text on every machine.
#[cfg(test)]
pub fn count(count: u64) -> String {
    grouped(count, ",", "3;0")
}

/// `value` with `digits` decimals.
pub fn decimal(value: f64, digits: usize) -> String {
    let text = format!("{value:.digits$}");
    if cfg!(test) {
        return text;
    }
    text.replace('.', system::decimal_separator())
}

/// `sizes` lists the group sizes from the right, as Windows writes them: `3;0` repeats the 3, and
/// `3;2;0` the 2.
#[cfg(any(windows, test))]
fn grouped(count: u64, separator: &str, sizes: &str) -> String {
    let sizes: Vec<usize> = sizes
        .split(';')
        .filter_map(|size| size.trim().parse().ok())
        .collect();
    let repeats = sizes.len() > 1 && sizes.last() == Some(&0);
    let sizes = sizes.strip_suffix(&[0]).unwrap_or(&sizes);
    let mut rest = count.to_string();
    let mut groups = Vec::new();
    let mut next = 0;
    while let Some(&size) = sizes.get(next).or(sizes.last().filter(|_| repeats)) {
        if size == 0 || rest.len() <= size {
            break;
        }
        groups.push(rest.split_off(rest.len() - size));
        next += 1;
    }
    groups.push(rest);
    groups.reverse();
    groups.join(separator)
}

#[cfg(target_os = "macos")]
mod system {
    use std::sync::OnceLock;

    use objc2::rc::Retained;
    use objc2_foundation::{
        NSDate, NSDateFormatter, NSLocale, NSNumber, NSNumberFormatter, NSNumberFormatterStyle,
        NSString,
    };

    thread_local! {
        // Slow to make, and every row in view needs one.
        static DAY: Retained<NSDateFormatter> = formatter(false, &NSLocale::currentLocale());
        static TIME: Retained<NSDateFormatter> = formatter(true, &NSLocale::currentLocale());
    }

    pub(super) fn formatter(with_time: bool, locale: &NSLocale) -> Retained<NSDateFormatter> {
        let formatter = NSDateFormatter::new();
        formatter.setLocale(Some(locale));
        // The parts to show. The locale orders them, and `j` is its 12 or 24 hour clock.
        let parts = if with_time { "yMMMdjmm" } else { "yMMMd" };
        formatter.setLocalizedDateFormatFromTemplate(&NSString::from_str(parts));
        formatter
    }

    pub fn date(seconds: u64, with_time: bool) -> Option<String> {
        let date = NSDate::dateWithTimeIntervalSince1970(seconds as f64);
        let formatter = if with_time { &TIME } else { &DAY };
        Some(formatter.with(|formatter| formatter.stringFromDate(&date).to_string()))
    }

    pub fn count(count: u64) -> String {
        NSNumberFormatter::localizedStringFromNumber_numberStyle(
            &NSNumber::new_u64(count),
            NSNumberFormatterStyle::DecimalStyle,
        )
        .to_string()
    }

    pub fn decimal_separator() -> &'static str {
        static SEPARATOR: OnceLock<String> = OnceLock::new();
        SEPARATOR.get_or_init(|| NSLocale::currentLocale().decimalSeparator().to_string())
    }
}

#[cfg(windows)]
mod system {
    use std::ptr::null;
    use std::sync::OnceLock;

    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::Globalization::{
        DATE_SHORTDATE, GetDateFormatEx, GetLocaleInfoEx, GetTimeFormatEx, LOCALE_SDECIMAL,
        LOCALE_SGROUPING, LOCALE_STHOUSAND, TIME_NOSECONDS,
    };
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

    /// Calls `fill` with a buffer and its length. It returns the length written with the final
    /// NUL, or 0 when it fails.
    fn text(fill: impl FnOnce(*mut u16, i32) -> i32) -> Option<String> {
        let mut buffer = [0u16; 128];
        let written = usize::try_from(fill(buffer.as_mut_ptr(), buffer.len() as i32)).ok()?;
        Some(String::from_utf16_lossy(
            buffer.get(..written.checked_sub(1)?)?,
        ))
    }

    fn local_time(seconds: u64) -> Option<SYSTEMTIME> {
        // Windows counts 100 ns steps since 1601.
        let ticks = (seconds + 11_644_473_600).checked_mul(10_000_000)?;
        let time = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
        // SAFETY: every pointer is to a live value, and a null time zone means the current one.
        let converted = unsafe {
            FileTimeToSystemTime(&time, &mut utc) != 0
                && SystemTimeToTzSpecificLocalTime(null(), &utc, &mut local) != 0
        };
        converted.then_some(local)
    }

    /// In the short format, as Explorer shows dates.
    pub fn date(seconds: u64, with_time: bool) -> Option<String> {
        let time = local_time(seconds)?;
        // SAFETY: the buffer holds `length` units. A null locale is the user's, and a null format
        // is the one its flags name.
        let day = text(|buffer, length| unsafe {
            GetDateFormatEx(
                null(),
                DATE_SHORTDATE,
                &time,
                null(),
                buffer,
                length,
                null(),
            )
        })?;
        if !with_time {
            return Some(day);
        }
        // SAFETY: as above.
        let clock = text(|buffer, length| unsafe {
            GetTimeFormatEx(null(), TIME_NOSECONDS, &time, null(), buffer, length)
        })?;
        Some(format!("{day} {clock}"))
    }

    fn setting(kind: u32, default: &str) -> String {
        // SAFETY: the buffer holds `length` units, and a null locale is the user's.
        text(|buffer, length| unsafe { GetLocaleInfoEx(null(), kind, buffer, length) })
            .unwrap_or_else(|| default.into())
    }

    pub fn count(count: u64) -> String {
        static GROUPS: OnceLock<(String, String)> = OnceLock::new();
        let (separator, sizes) = GROUPS.get_or_init(|| {
            (
                setting(LOCALE_STHOUSAND, ","),
                setting(LOCALE_SGROUPING, "3;0"),
            )
        });
        super::grouped(count, separator, sizes)
    }

    pub fn decimal_separator() -> &'static str {
        static SEPARATOR: OnceLock<String> = OnceLock::new();
        SEPARATOR.get_or_init(|| setting(LOCALE_SDECIMAL, "."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_grouped_as_the_system_says() {
        for (count, separator, sizes, text) in [
            (0, ",", "3;0", "0"),
            (999, ",", "3;0", "999"),
            (1_500, ",", "3;0", "1,500"),
            (1_234_567, ".", "3;0", "1.234.567"),
            (12_345_678, ",", "3;2;0", "1,23,45,678"),
            (1_234_567, ",", "3", "1234,567"),
            (1_234_567, ",", "0", "1234567"),
            (1_234_567, ",", "", "1234567"),
        ] {
            assert_eq!(grouped(count, separator, sizes), text, "{sizes}");
        }
    }

    #[test]
    fn the_system_can_format_everything() {
        assert!(date(1_798_152_180, false).unwrap().contains("24"));
        let with_time = date(1_798_152_180, true).unwrap();
        assert!(with_time.len() > date(1_798_152_180, false).unwrap().len());
        assert!(date(0, true).is_some());
        assert_eq!(date(u64::MAX, true), None);
        assert!(!system::count(1_234_567).is_empty());
        assert!(!system::decimal_separator().is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn dates_follow_the_locale() {
        use objc2_foundation::{NSDate, NSLocale, NSString, NSTimeZone};

        let time = NSDate::dateWithTimeIntervalSince1970(1_798_152_180.0);
        for (locale, with_time, text) in [
            ("en_US", true, "Dec 24, 2026 at 5:43 PM"),
            ("en_US", false, "Dec 24, 2026"),
            ("en_GB", true, "24 Dec 2026 at 17:43"),
            ("de_DE", false, "24. Dez. 2026"),
            ("ja_JP", false, "2026年12月24日"),
        ] {
            let locale_id = NSLocale::localeWithLocaleIdentifier(&NSString::from_str(locale));
            let formatter = system::formatter(with_time, &locale_id);
            formatter.setTimeZone(Some(&NSTimeZone::timeZoneForSecondsFromGMT(-5 * 3600)));
            let shown = formatter.stringFromDate(&time).to_string();
            // Newer systems put a narrow space before PM.
            assert_eq!(shown.replace('\u{202f}', " "), text, "{locale}");
        }
    }
}
