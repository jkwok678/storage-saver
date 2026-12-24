//! What the table shows for an entry, and the order entries go in.

use std::cmp::Ordering;

use gpui_kit::SharedString;
use icu_normalizer::DecomposingNormalizer;
use jiff::{Timestamp, tz::TimeZone};
use storage_saver_core::scan::ChildEntry;

use crate::format::format_bytes;
use crate::paths::Os;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Modified,
    Size,
    Kind,
}

impl SortKey {
    pub const ALL: [Self; 4] = [Self::Name, Self::Modified, Self::Size, Self::Kind];

    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Modified => "Date Modified",
            Self::Size => "Size",
            Self::Kind => "Kind",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub key: SortKey,
    pub descending: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            descending: false,
        }
    }
}

impl Sort {
    /// Choosing the current column flips it. A new one starts descending, except Name.
    pub fn next(self, key: SortKey) -> Self {
        Self {
            key,
            descending: if key == self.key {
                !self.descending
            } else {
                key != SortKey::Name
            },
        }
    }
}

/// What an entry's row needs besides the entry. Worked out once, as sorting compares it often.
pub struct RowInfo {
    pub path: SharedString,
    pub kind: SharedString,
    name_order: String,
    kind_order: String,
}

impl RowInfo {
    pub fn new(os: Os, entry: &ChildEntry) -> Self {
        let kind = kind_of(os, entry);
        Self {
            path: entry.path.clone().into(),
            name_order: text_order(&entry.name),
            kind_order: text_order(&kind),
            kind,
        }
    }
}

/// Folders first whatever the direction, then by `sort`, then by name.
pub fn compare(sort: Sort, a: (&ChildEntry, &RowInfo), b: (&ChildEntry, &RowInfo)) -> Ordering {
    let ((a, a_info), (b, b_info)) = (a, b);
    let by_key = match sort.key {
        SortKey::Name => Ordering::Equal,
        SortKey::Modified => a.modified.cmp(&b.modified),
        SortKey::Size => a.bytes.unwrap_or(0).cmp(&b.bytes.unwrap_or(0)),
        SortKey::Kind => a_info.kind_order.cmp(&b_info.kind_order),
    };
    let order = by_key
        .then_with(|| a_info.name_order.cmp(&b_info.name_order))
        .then_with(|| a.name.cmp(&b.name));
    b.is_dir.cmp(&a.is_dir).then(if sort.descending {
        order.reverse()
    } else {
        order
    })
}

/// Text that sorts the way people read `text`: ignoring case and accents, with numbers by value.
/// Punctuation comes first, then digits, then letters.
fn text_order(text: &str) -> String {
    const PUNCTUATION: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    /// Above every place in `PUNCTUATION` and below every letter.
    const NUMBER: char = '@';

    let lower = text.to_lowercase();
    let mut chars = DecomposingNormalizer::new_nfd()
        .normalize_iter(lower.chars())
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .peekable();
    let mut order = String::with_capacity(text.len());
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            let mut digits = String::from(c);
            while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                digits.push(digit);
            }
            let digits = digits.trim_start_matches('0');
            order.push(NUMBER);
            // The longer number is the larger one.
            order.extend(char::from_u32(digits.len() as u32));
            order.push_str(digits);
        } else if let Some(place) = PUNCTUATION.find(c) {
            order.push(place as u8 as char);
        } else {
            order.push(c);
        }
    }
    order
}

/// A folder that could not be read does not open.
pub fn openable(entry: &ChildEntry) -> bool {
    entry.is_dir && entry.error.is_none()
}

pub fn size_text(entry: &ChildEntry) -> String {
    match (&entry.error, entry.bytes) {
        (Some(error), _) => error.clone(),
        (None, None) => "Measuring…".into(),
        (None, Some(bytes)) => format_bytes(bytes),
    }
}

/// `seconds` since the Unix epoch, like "Dec 24, 2026, 5:43 PM", or only the day.
pub fn format_date(seconds: Option<u64>, with_time: bool, zone: TimeZone) -> String {
    seconds
        .and_then(|seconds| Timestamp::from_second(seconds.try_into().ok()?).ok())
        .map_or("—".into(), |time| {
            let format = if with_time {
                "%b %-d, %Y, %-I:%M %p"
            } else {
                "%b %-d, %Y"
            };
            time.to_zoned(zone).strftime(format).to_string()
        })
}

fn kind_of(os: Os, entry: &ChildEntry) -> SharedString {
    if entry.is_dir {
        return if os.is_volume_root(&entry.path) {
            "Drive"
        } else {
            "Folder"
        }
        .into();
    }
    let extension = match entry.name.rsplit_once('.') {
        Some(("", _)) => return "Hidden file".into(),
        None | Some((_, "")) => return "Document".into(),
        Some((_, extension)) => extension.to_lowercase(),
    };
    match extension.as_str() {
        "7z" => "7-Zip archive",
        "avi" => "AVI movie",
        "bat" => "Windows batch file",
        "bmp" => "Bitmap image",
        "cmd" => "Windows command script",
        "csv" => "CSV document",
        "dll" => "Dynamic link library",
        "dmg" | "iso" => "Disk image",
        "doc" | "docx" => "Word document",
        "exe" => "Windows application",
        "gif" => "GIF image",
        "gz" => "Gzip archive",
        "heic" => "HEIC image",
        "jpeg" | "jpg" => "JPEG image",
        "js" => "JavaScript file",
        "json" => "JSON document",
        "lnk" => "Windows shortcut",
        "m4a" => "AAC audio",
        "m4v" | "mp4" => "MPEG-4 movie",
        "md" => "Markdown document",
        "mov" => "QuickTime movie",
        "mp3" => "MP3 audio",
        "msi" => "Windows installer",
        "pdf" => "PDF document",
        "png" => "PNG image",
        "ppt" | "pptx" => "PowerPoint presentation",
        "ps1" => "PowerShell script",
        "svg" => "SVG image",
        "tar" => "Tar archive",
        "tif" | "tiff" => "TIFF image",
        "ts" | "tsx" => "TypeScript file",
        "txt" => "Text document",
        "vhdx" => "Virtual hard disk",
        "wav" => "WAV audio",
        "webp" => "Web image",
        "xls" | "xlsx" => "Excel spreadsheet",
        "zip" => "ZIP archive",
        _ => return format!("{} file", extension.to_uppercase()).into(),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool, bytes: Option<u64>, modified: Option<u64>) -> ChildEntry {
        ChildEntry {
            name: name.into(),
            path: format!("/x/{name}"),
            is_dir,
            bytes,
            modified,
            error: None,
        }
    }

    fn sorted(entries: &[ChildEntry], key: SortKey, descending: bool) -> Vec<&str> {
        let mut rows: Vec<_> = entries
            .iter()
            .map(|entry| (entry, RowInfo::new(Os::Mac, entry)))
            .collect();
        rows.sort_by(|a, b| compare(Sort { key, descending }, (a.0, &a.1), (b.0, &b.1)));
        rows.iter().map(|(entry, _)| entry.name.as_str()).collect()
    }

    #[test]
    fn folders_come_first_and_ties_go_by_name() {
        let entries = [
            entry("b.txt", false, Some(10), Some(3)),
            entry("Docs", true, Some(5), Some(1)),
            entry("a10.png", false, Some(30), Some(2)),
            entry("a2.png", false, Some(30), Some(2)),
        ];
        for key in [SortKey::Name, SortKey::Modified, SortKey::Kind] {
            assert_eq!(
                sorted(&entries, key, false),
                ["Docs", "a2.png", "a10.png", "b.txt"],
                "{key:?}"
            );
        }
        assert_eq!(
            sorted(&entries, SortKey::Size, true),
            ["Docs", "a10.png", "a2.png", "b.txt"]
        );
    }

    #[test]
    fn unmeasured_sizes_count_as_zero() {
        let entries = [
            entry("big", false, Some(9), None),
            entry("pending", false, None, None),
        ];
        assert_eq!(sorted(&entries, SortKey::Size, false), ["pending", "big"]);
    }

    #[test]
    fn names_sort_as_people_read_them() {
        let names = [
            "_notes",
            ".hidden",
            "007",
            "8",
            "10",
            "Apple",
            "e\u{301}clair",
            "\u{c9}tude",
            "Eve",
            "file",
            "file 2",
            "file 10",
            "Zoo",
            "写真",
        ];
        let entries: Vec<_> = names
            .iter()
            .rev()
            .map(|name| entry(name, false, None, None))
            .collect();
        assert_eq!(sorted(&entries, SortKey::Name, false), names);
    }

    #[test]
    fn choosing_a_column_flips_it_or_starts_it_descending() {
        let size = Sort {
            key: SortKey::Size,
            descending: true,
        };
        assert!(!size.next(SortKey::Size).descending);
        assert!(Sort::default().next(SortKey::Size).descending);
        assert_eq!(size.next(SortKey::Name), Sort::default());
    }

    #[test]
    fn size_shows_the_error_then_progress_then_the_size() {
        let mut item = entry("x", true, None, None);
        assert_eq!(size_text(&item), "Measuring…");
        item.bytes = Some(2048);
        assert_eq!(size_text(&item), "2.00 KB");
        item.error = Some("Permission denied".into());
        assert_eq!(size_text(&item), "Permission denied");
        assert!(!openable(&item));
    }

    #[test]
    fn dates_are_in_the_given_zone() {
        let zone = TimeZone::fixed(jiff::tz::offset(-5));
        assert_eq!(
            format_date(Some(1_798_152_180), true, zone.clone()),
            "Dec 24, 2026, 5:43 PM"
        );
        assert_eq!(
            format_date(Some(1_798_152_180), false, zone.clone()),
            "Dec 24, 2026"
        );
        assert_eq!(format_date(Some(u64::MAX), true, zone.clone()), "—");
        assert_eq!(format_date(None, true, zone), "—");
    }

    #[test]
    fn kinds_come_from_the_extension() {
        for (name, kind) in [
            ("a.PNG", "PNG image"),
            ("a.tar.gz", "Gzip archive"),
            ("a.xyz", "XYZ file"),
            ("README", "Document"),
            ("a.", "Document"),
            (".zshrc", "Hidden file"),
        ] {
            assert_eq!(kind_of(Os::Mac, &entry(name, false, None, None)), kind);
        }
        let volume = |path: &str| ChildEntry {
            path: path.into(),
            ..entry("x", true, None, None)
        };
        assert_eq!(kind_of(Os::Windows, &volume("C:\\")), "Drive");
        assert_eq!(kind_of(Os::Mac, &volume("/Volumes/T7")), "Drive");
        assert_eq!(kind_of(Os::Mac, &volume("/Users")), "Folder");
    }
}
