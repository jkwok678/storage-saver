//! Text shown for sizes, percentages and scan progress.

use storage_saver_core::scan::ChildEntry;

use crate::locale::decimal;

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let digits = if value >= 10.0 { 1 } else { 2 };
    format!("{} {}", decimal(value, digits), UNITS[unit])
}

pub fn percent_of_parent(bytes: u64, parent_bytes: u64) -> String {
    if parent_bytes == 0 {
        return format!("{}%", decimal(0.0, 1));
    }
    format!(
        "{}%",
        decimal(bytes as f64 / parent_bytes as f64 * 100.0, 1)
    )
}

/// How far a scan of `entries` has got, or how many there are once it is done.
pub fn scan_status(entries: &[ChildEntry], scanning: bool) -> String {
    let count = entries.len();
    if !scanning {
        return format!("{count} {}", if count == 1 { "item" } else { "items" });
    }
    if count == 0 {
        return "Reading this folder…".into();
    }
    let measured = entries
        .iter()
        .filter(|entry| entry.bytes.is_some() || entry.error.is_some())
        .count();
    format!("Measuring {measured} of {count}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_with_fewer_digits_as_they_grow() {
        assert_eq!(format_bytes(0), "0 bytes");
        assert_eq!(format_bytes(1023), "1023 bytes");
        assert_eq!(format_bytes(1536), "1.50 KB");
        assert_eq!(format_bytes(20 * 1024 * 1024), "20.0 MB");
        assert_eq!(format_bytes(3 * 1024u64.pow(4)), "3.00 TB");
    }

    #[test]
    fn percent_has_one_decimal_and_survives_an_empty_parent() {
        assert_eq!(percent_of_parent(4_200, 12_000), "35.0%");
        assert_eq!(percent_of_parent(5, 5), "100.0%");
        assert_eq!(percent_of_parent(0, 0), "0.0%");
    }
}
