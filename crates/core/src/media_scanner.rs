use once_cell_like::LazyRegex;
use std::cmp::Ordering;
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub const FOLDER_SCAN_MAX_DEPTH: usize = 8;
pub const FOLDER_SCAN_MAX_FILES: usize = 2000;
pub const FOLDER_SCAN_MAX_DIRS: usize = 5000;

/// Authoritative 30 supported media & playlist extensions from `hybrid-player/src/main/main.js`.
pub const MEDIA_EXTENSIONS: [&str; 30] = [
    ".mp4", ".mkv", ".avi", ".mov", ".webm", ".flv", ".m4v", ".wmv", ".mpg", ".mpeg", ".ts",
    ".m2ts", ".mts", ".vob", ".ogv", ".3gp", ".mp3", ".flac", ".wav", ".aac", ".ogg", ".m4a",
    ".wma", ".opus", ".aiff", ".alac", ".m3u", ".m3u8", ".pls", ".mpd",
];

const DOS_DEVICE_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

const GENERIC_PARENT_FOLDERS: &[&str] = &[
    "downloads",
    "desktop",
    "videos",
    "video",
    "vid",
    "movies",
    "series",
    "anime",
    "temp",
    "tmp",
    "media",
    "files",
    "hybrid-player",
    "screenshots",
    "new volume",
];

const PRESERVE_UPPERCASE_TOKENS: &[&str] = &[
    "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X", "OVA", "OAD", "SP", "PV", "MV",
    "OP", "ED", "TV", "HD", "4K",
];

mod once_cell_like {
    use regex::Regex;
    use std::sync::OnceLock;

    pub struct LazyRegex(OnceLock<Regex>, &'static str);

    impl LazyRegex {
        pub const fn new(pattern: &'static str) -> Self {
            Self(OnceLock::new(), pattern)
        }

        pub fn get(&self) -> &Regex {
            self.0
                .get_or_init(|| Regex::new(self.1).expect("valid static regex"))
        }
    }
}

#[derive(Debug, Error)]
pub enum MediaScanError {
    #[error("UNC/SMB network paths are not allowed: {0}")]
    UncPathRejected(String),
    #[error("root path does not exist or is not a directory: {0}")]
    InvalidRoot(String),
}

pub fn is_unc_or_network_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.starts_with(r"\\?\")
        || trimmed.starts_with("//?/")
        || trimmed.starts_with(r"\\.\")
        || trimmed.starts_with("//./")
    {
        let rest = &trimmed[4..];
        let bytes = rest.as_bytes();
        // `\\?\C:\...` or `\\?\C:/...` is an extended-length local drive path, not UNC.
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
        {
            return false;
        }
        if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return false;
        }
        return true;
    }
    trimmed.starts_with(r"\\") || trimmed.starts_with("//")
}

/// Auto-prefixes `\\?\` for Windows local drive paths >= 260 characters (`mpv-ipc-bridge.js:366-372`).
pub fn normalize_local_media_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 260 && !trimmed.starts_with(r"\\?\") && !trimmed.starts_with("//?/") {
        let bytes = trimmed.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
        {
            let normalized = trimmed.replace('/', r"\");
            return format!(r"\\?\{normalized}");
        }
    }
    trimmed.to_string()
}

pub fn is_media_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let dot_ext = format!(".{}", ext.to_ascii_lowercase());
    MEDIA_EXTENSIONS.contains(&dot_ext.as_str())
}

/// Natural case-insensitive numeric comparison matching JS `localeCompare(..., { numeric: true, sensitivity: 'base' })`.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.as_bytes();
    let mut bi = b.as_bytes();

    while !ai.is_empty() && !bi.is_empty() {
        let a_digit = ai[0].is_ascii_digit();
        let b_digit = bi[0].is_ascii_digit();

        if a_digit && b_digit {
            let a_len = ai.iter().take_while(|c| c.is_ascii_digit()).count();
            let b_len = bi.iter().take_while(|c| c.is_ascii_digit()).count();

            let a_num_str = &ai[..a_len];
            let b_num_str = &bi[..b_len];
            let a_trim = a_num_str
                .iter()
                .position(|&c| c != b'0')
                .map_or(&[][..], |idx| &a_num_str[idx..]);
            let b_trim = b_num_str
                .iter()
                .position(|&c| c != b'0')
                .map_or(&[][..], |idx| &b_num_str[idx..]);

            let cmp = a_trim
                .len()
                .cmp(&b_trim.len())
                .then_with(|| a_trim.cmp(b_trim));
            if cmp != Ordering::Equal {
                return cmp;
            }
            // Tie-breaker by leading zeros count so deterministic ordering holds
            let len_cmp = a_len.cmp(&b_len);
            if len_cmp != Ordering::Equal {
                return len_cmp;
            }
            ai = &ai[a_len..];
            bi = &bi[b_len..];
        } else {
            // Decode UTF-8 char by char cleanly
            let a_str = std::str::from_utf8(ai).unwrap_or("");
            let b_str = std::str::from_utf8(bi).unwrap_or("");
            let Some(ac) = a_str.chars().next() else {
                break;
            };
            let Some(bc) = b_str.chars().next() else {
                break;
            };
            let cmp = ac
                .to_lowercase()
                .cmp(bc.to_lowercase())
                .then_with(|| ac.cmp(&bc));
            if cmp != Ordering::Equal {
                return cmp;
            }
            ai = &ai[ac.len_utf8()..];
            bi = &bi[bc.len_utf8()..];
        }
    }

    ai.len().cmp(&bi.len())
}

#[derive(Debug, Clone)]
pub struct ScanStats {
    pub files: Vec<PathBuf>,
    pub dirs_visited: usize,
    pub hit_file_limit: bool,
    pub hit_dir_limit: bool,
}

pub const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
pub const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
pub const IO_REPARSE_TAG_CLOUD_BASE: u32 = 0x9000_001A;
pub const IO_REPARSE_TAG_CLOUD_MASK: u32 = 0x0000_F000;
const IO_REPARSE_TAG_NAME_SURROGATE_BIT: u32 = 0x2000_0000;
const IO_REPARSE_TAG_DFS: u32 = 0x8000_000A;
const IO_REPARSE_TAG_DFSR: u32 = 0x8000_0012;
const IO_REPARSE_TAG_NFS: u32 = 0x8000_0014;

/// Returns `true` for Windows OneDrive / Cloud Files API placeholder tags
/// (`IO_REPARSE_TAG_CLOUD` through `IO_REPARSE_TAG_CLOUD_F`: `0x9000_001A`..=`0x9000_F01A`).
pub const fn is_cloud_placeholder_reparse_tag(tag: u32) -> bool {
    (tag & !IO_REPARSE_TAG_CLOUD_MASK) == IO_REPARSE_TAG_CLOUD_BASE
}

/// Returns `true` if a Windows reparse tag can redirect traversal outside the scanned local tree
/// (NTFS junctions, symlinks, other name-surrogate reparse points, or DFS/NFS network links)
/// or is invalid (`0`), while allowing OneDrive Files On-Demand cloud placeholders and other
/// non-surrogate storage filters (e.g. WOF / Dedup).
pub const fn is_disallowed_windows_reparse_tag(tag: u32) -> bool {
    if tag == 0 {
        return true;
    }
    if is_cloud_placeholder_reparse_tag(tag) {
        return false;
    }
    tag == IO_REPARSE_TAG_MOUNT_POINT
        || tag == IO_REPARSE_TAG_SYMLINK
        || (tag & IO_REPARSE_TAG_NAME_SURROGATE_BIT) != 0
        || tag == IO_REPARSE_TAG_DFS
        || tag == IO_REPARSE_TAG_DFSR
        || tag == IO_REPARSE_TAG_NFS
}

#[cfg(windows)]
fn query_windows_reparse_tag(path: &Path) -> Option<u32> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

    #[repr(C)]
    struct FileTime {
        low_date_time: u32,
        high_date_time: u32,
    }

    #[repr(C)]
    struct Win32FindDataW {
        file_attributes: u32,
        creation_time: FileTime,
        last_access_time: FileTime,
        last_write_time: FileTime,
        file_size_high: u32,
        file_size_low: u32,
        reserved0: u32,
        reserved1: u32,
        file_name: [u16; 260],
        alternate_file_name: [u16; 14],
    }

    const _: () = assert!(std::mem::size_of::<Win32FindDataW>() == 592);

    #[link(name = "kernel32")]
    extern "system" {
        fn FindFirstFileW(
            file_name: *const u16,
            find_file_data: *mut Win32FindDataW,
        ) -> *mut c_void;
        fn FindClose(find_file: *mut c_void) -> i32;
    }

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    while matches!(wide.last().copied(), Some(0x005C | 0x002F)) {
        wide.pop();
    }
    if wide.is_empty() {
        return None;
    }

    // Apply extended-length prefix for long local drive paths so `FindFirstFileW` can inspect them.
    let has_extended_prefix = wide.len() >= 4
        && (wide[0] == 0x005C || wide[0] == 0x002F)
        && (wide[1] == 0x005C || wide[1] == 0x002F)
        && (wide[2] == 0x003F || wide[2] == 0x002E)
        && (wide[3] == 0x005C || wide[3] == 0x002F);
    if !has_extended_prefix
        && wide.len() >= 248
        && wide.len() >= 3
        && u8::try_from(wide[0]).is_ok_and(|b| b.is_ascii_alphabetic())
        && wide[1] == b':' as u16
        && (wide[2] == 0x005C || wide[2] == 0x002F)
    {
        for c in &mut wide {
            if *c == 0x002F {
                *c = 0x005C;
            }
        }
        let mut prefixed = Vec::with_capacity(wide.len() + 5);
        prefixed.extend_from_slice(&[0x005C, 0x005C, 0x003F, 0x005C]);
        prefixed.extend_from_slice(&wide);
        wide = prefixed;
    }

    let check_start = if wide.len() >= 4
        && (wide[0] == 0x005C || wide[0] == 0x002F)
        && (wide[1] == 0x005C || wide[1] == 0x002F)
        && (wide[2] == 0x003F || wide[2] == 0x002E)
        && (wide[3] == 0x005C || wide[3] == 0x002F)
    {
        4
    } else {
        0
    };
    if wide[check_start..]
        .iter()
        .any(|&c| c == 0x002A || c == 0x003F || c == 0)
    {
        return None;
    }
    wide.push(0);

    let mut data = std::mem::MaybeUninit::<Win32FindDataW>::zeroed();
    // SAFETY: `wide` is NUL-terminated UTF-16 with no interior NULs, and `data` points to valid
    // writable storage matching the Win32 `WIN32_FIND_DATAW` ABI layout.
    let handle = unsafe { FindFirstFileW(wide.as_ptr(), data.as_mut_ptr()) };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: `FindFirstFileW` succeeded, so `handle` is valid and `data` is initialized.
    let data = unsafe {
        let _ = FindClose(handle);
        data.assume_init()
    };
    if (data.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        Some(data.reserved0)
    } else {
        None
    }
}

fn is_symlink_or_reparse_point(path: &Path, meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            // Inspect the Win32 reparse tag so NTFS junctions/symlinks (and other name surrogates
            // or network links) are rejected while OneDrive Files On-Demand cloud placeholders
            // (`IO_REPARSE_TAG_CLOUD*`) remain scannable. Fail closed if the tag cannot be queried.
            return query_windows_reparse_tag(path).is_none_or(is_disallowed_windows_reparse_tag);
        }
    }
    #[cfg(not(windows))]
    let _ = path;
    false
}

/// Scans `root` recursively up to `FOLDER_SCAN_MAX_DEPTH` (8), `FOLDER_SCAN_MAX_FILES` (2000),
/// and `FOLDER_SCAN_MAX_DIRS` (5000). Rejects UNC/SMB paths, skips symlinks and redirecting
/// Windows reparse points (such as NTFS junctions) while permitting OneDrive cloud placeholders,
/// deduplicates canonical directories, and returns matching media paths sorted naturally.
pub fn scan_folder_for_media(root: &Path) -> Result<ScanStats, MediaScanError> {
    let raw = root.to_string_lossy();
    if is_unc_or_network_path(&raw) {
        return Err(MediaScanError::UncPathRejected(raw.into_owned()));
    }
    let normalized_root = PathBuf::from(normalize_local_media_path(&raw));

    let root_meta = fs::symlink_metadata(&normalized_root)
        .map_err(|_| MediaScanError::InvalidRoot(raw.to_string()))?;
    if is_symlink_or_reparse_point(&normalized_root, &root_meta) || !root_meta.is_dir() {
        return Err(MediaScanError::InvalidRoot(raw.into_owned()));
    }

    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    if let Ok(canon) = fs::canonicalize(&normalized_root) {
        if is_unc_or_network_path(&canon.to_string_lossy()) {
            return Err(MediaScanError::UncPathRejected(raw.into_owned()));
        }
        visited_dirs.insert(canon);
    } else {
        visited_dirs.insert(normalized_root.clone());
    }
    queue.push_back((normalized_root, 0));

    let mut files = Vec::new();
    let mut dirs_visited = 0usize;
    let mut hit_file_limit = false;
    let mut hit_dir_limit = false;

    while let Some((dir, depth)) = queue.pop_front() {
        if dirs_visited >= FOLDER_SCAN_MAX_DIRS {
            hit_dir_limit = true;
            break;
        }
        dirs_visited += 1;

        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };

        for entry in entries.flatten() {
            if files.len() >= FOLDER_SCAN_MAX_FILES {
                hit_file_limit = true;
                break;
            }
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if is_symlink_or_reparse_point(&path, &meta) {
                continue;
            }
            if meta.is_dir() {
                if depth < FOLDER_SCAN_MAX_DEPTH {
                    let key = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                    if is_unc_or_network_path(&key.to_string_lossy()) {
                        continue;
                    }
                    if visited_dirs.insert(key) {
                        queue.push_back((path, depth + 1));
                    }
                }
            } else if meta.is_file() && is_media_extension(&path) {
                if let Ok(canon) = fs::canonicalize(&path) {
                    if is_unc_or_network_path(&canon.to_string_lossy()) {
                        continue;
                    }
                }
                files.push(path);
            }
        }

        if hit_file_limit {
            break;
        }
    }

    files.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));

    Ok(ScanStats {
        files,
        dirs_visited,
        hit_file_limit,
        hit_dir_limit,
    })
}

pub fn sanitize_windows_name(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    static RE_ILLEGAL: LazyRegex = LazyRegex::new(r#"[<>?"*]"#);
    static RE_WS: LazyRegex = LazyRegex::new(r"\s+");
    static RE_DUP_DASH: LazyRegex = LazyRegex::new(r" - (?:[- ]+)+");

    let mut clean: String = input
        .chars()
        .filter(|c| !c.is_control() || c.is_whitespace())
        .collect();
    clean = clean.replace([':', '|'], " - ");
    clean = clean.replace(['\\', '/'], " - ");
    clean = RE_ILLEGAL.get().replace_all(&clean, "").into_owned();
    clean = RE_WS.get().replace_all(&clean, " ").into_owned();
    while RE_DUP_DASH.get().is_match(&clean) {
        clean = RE_DUP_DASH.get().replace_all(&clean, " - ").into_owned();
    }
    let trim_edges = |value: &str| -> String {
        value
            .trim()
            .trim_start_matches([' ', '-'])
            .trim_end_matches([' ', '-', '.'])
            .to_string()
    };
    clean = trim_edges(&clean);
    clean = clean.chars().take(80).collect();
    // Truncation can expose a trailing space/dot/dash; Windows rejects those names.
    clean = trim_edges(&clean);
    if clean.is_empty() || clean == "." || clean == ".." {
        return String::new();
    }

    // Reserved DOS device names are also reserved when followed by an extension
    // (e.g. `CON.txt`); check the stem before the first dot.
    let stem_raw = clean.split('.').next().unwrap_or("");
    if DOS_DEVICE_NAMES.contains(&stem_raw.trim_end().to_ascii_uppercase().as_str()) {
        let rest = &clean[stem_raw.len()..];
        clean = format!("{}_{}", stem_raw.trim_end(), rest);
    }
    clean
}

pub fn to_title_case(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    static RE_WORD: LazyRegex = LazyRegex::new(r"\b[a-zA-Z0-9']+\b");

    RE_WORD
        .get()
        .replace_all(input, |caps: &regex::Captures| {
            let word = &caps[0];
            let upper = word.to_ascii_uppercase();
            if PRESERVE_UPPERCASE_TOKENS.contains(&upper.as_str()) {
                return upper;
            }
            let mut chars = word.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => {
                    let mut out = first.to_uppercase().to_string();
                    out.push_str(&chars.as_str().to_lowercase());
                    out
                }
            }
        })
        .into_owned()
}

fn is_four_digit_year_paren(inside: &str) -> bool {
    inside.len() == 4 && inside.bytes().all(|b| b.is_ascii_digit())
}

/// Strips `[...]` and non-`(YYYY)` `(...)` tags without regex lookahead (Rust `regex` has no lookahead).
pub fn strip_bracket_tags(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    static RE_CRC: LazyRegex = LazyRegex::new(r"\[[0-9a-fA-F]{8}\]");
    static RE_SCENE: LazyRegex = LazyRegex::new(
        r"(?i)\b(?:1080p|720p|480p|2160p|4k|hevc|x264|x265|bluray|web-dl|aac|flac|dual-audio|multi-subs)\b",
    );

    let mut cleaned: String = raw.chars().take(300).collect();

    // 1. Strip all leading [...] and non-(YYYY) (...)
    loop {
        let trimmed = cleaned.trim_start();
        if trimmed.starts_with('[') {
            if let Some(end) = trimmed.find(']') {
                cleaned = trimmed[end + 1..].to_string();
                continue;
            }
        } else if trimmed.starts_with('(') {
            if let Some(end) = trimmed.find(')') {
                let inside = &trimmed[1..end];
                if !is_four_digit_year_paren(inside) {
                    cleaned = trimmed[end + 1..].to_string();
                    continue;
                }
            }
        }
        break;
    }

    // 2. Strip trailing [...] and trailing non-(YYYY) (...)
    loop {
        let trimmed = cleaned.trim_end();
        if trimmed.ends_with(']') {
            if let Some(start) = trimmed.rfind('[') {
                cleaned = trimmed[..start].to_string();
                continue;
            }
        } else if trimmed.ends_with(')') {
            if let Some(start) = trimmed.rfind('(') {
                let inside = &trimmed[start + 1..trimmed.len() - 1];
                if !is_four_digit_year_paren(inside) {
                    cleaned = trimmed[..start].to_string();
                    continue;
                }
            }
        }
        break;
    }

    // 3. Strip standalone CRC32 hashes like [7F8A1B2C]
    cleaned = RE_CRC.get().replace_all(&cleaned, "").into_owned();

    // 4. Strip common scene resolution and codec tags
    cleaned = RE_SCENE.get().replace_all(&cleaned, "").into_owned();

    cleaned.trim().to_string()
}

fn roman_to_num(s: &str) -> Option<u32> {
    match s.to_ascii_uppercase().as_str() {
        "I" => Some(1),
        "II" => Some(2),
        "III" => Some(3),
        "IV" => Some(4),
        "V" => Some(5),
        "VI" => Some(6),
        "VII" => Some(7),
        "VIII" => Some(8),
        "IX" => Some(9),
        "X" => Some(10),
        _ => None,
    }
}

fn ordinal_to_num(s: &str) -> Option<u32> {
    match s.to_ascii_lowercase().as_str() {
        "1st" | "first" => Some(1),
        "2nd" | "second" => Some(2),
        "3rd" | "third" => Some(3),
        "4th" | "fourth" => Some(4),
        "5th" | "fifth" => Some(5),
        "final" => Some(99),
        _ => None,
    }
}

fn split_path_components_cross_platform(path_str: &str) -> (String, String) {
    // Handle both Windows `\` and Unix `/` separators cleanly for tests and runtime.
    let trimmed = path_str.trim();
    let parts: Vec<&str> = trimmed
        .split(['\\', '/'])
        .filter(|s| !s.is_empty())
        .collect();
    let file_part = parts.last().copied().unwrap_or("");
    let stem = match file_part.rfind('.') {
        Some(idx) if idx > 0 => &file_part[..idx],
        _ => file_part,
    };
    let parent = if parts.len() >= 2 {
        parts[parts.len() - 2]
    } else {
        ""
    };
    (stem.to_string(), parent.to_string())
}

pub fn resolve_screenshot_subfolder(file_path: &str, media_title: &str) -> PathBuf {
    static RE_URL: LazyRegex = LazyRegex::new(r"(?i)^(?:https?|rtmps?|rtsp|srt|ytdl):");
    static RE_STREAM_SUFFIX: LazyRegex =
        LazyRegex::new(r"(?i)\s*[-|]\s*(?:YouTube|Crunchyroll|Netflix|Funimation)\s*$");
    static RE_STREAM_SERIES: LazyRegex = LazyRegex::new(
        r"(?i)^(.+?)\s+[-_:]?\s*(?:Season\s*(\d+)|S(\d+)|(2nd|3rd|4th|final)\s+Season)\s*(?:[-_:]\s*(.+))?$",
    );
    static RE_TRAILER: LazyRegex = LazyRegex::new(r"(?i)\b(?:trailer|pv|teaser|preview)\b");

    static RE_GENERIC_RECORDING: LazyRegex =
        LazyRegex::new(r"(?i)^(?:VID_\d|recording_\d|capture_\d|screenshot|image|video_\d|output)");
    static RE_SPECIAL: LazyRegex = LazyRegex::new(r"(?i)\b(?:OVA|OAD|SP\d*|Special|NCOP|NCED)\b");
    static RE_MOVIE: LazyRegex = LazyRegex::new(r"(?i)\b(?:Movie|The Movie|Film)\b");
    static RE_PATTERN_1: LazyRegex =
        LazyRegex::new(r"(?i)^(.*?)[-_\s]+S0*(\d{1,2})(?:E\d+|(?:-|_)?(?:v\d+)|\b)(.*)$");
    static RE_PATTERN_2: LazyRegex = LazyRegex::new(
        r"(?i)^(.*?)[-_\s]+(?:season|series)\s*0*(\d{1,2})(?:[-_\s]+(?:episode|ep)\s*\d+)?(.*)$",
    );
    static RE_PATTERN_3: LazyRegex =
        LazyRegex::new(r"(?i)^(.*?)\s+(I{1,3}|IV|V|VI)\s*[-_:]?\s*(?:\d+.*)?$");
    static RE_PATTERN_4: LazyRegex =
        LazyRegex::new(r"(?i)^(.*?)[-_\s]+(1st|2nd|3rd|4th|5th|final)\s+season\b(.*)$");
    static RE_PATTERN_5: LazyRegex =
        LazyRegex::new(r"(?i)^(.*?)[-_\s]+(?:E|EP|Episode|#)?\s*\d{1,3}(?:v\d+)?$");
    static RE_PARENT_SEASON: LazyRegex = LazyRegex::new(r"(?i)\b(?:Season|S)\s*0*(\d{1,2})\b");
    static RE_PARENT_FALLBACK: LazyRegex =
        LazyRegex::new(r"(?i)^(.*?)\s*[-_:(]?\s*(?:Season\s*(\d+)|S(\d+))\)?");
    static RE_MOVIE_YEAR: LazyRegex = LazyRegex::new(r"^(.+?\s*\(\d{4}\))$");
    static RE_BASE_SPLIT: LazyRegex = LazyRegex::new(r"^(.*?)\s*[-:]\s*.+$");

    let trimmed_path = file_path.trim();

    // Case A: Web Streams / YouTube
    if RE_URL.get().is_match(trimmed_path) {
        let raw_title = media_title.trim();
        if raw_title.is_empty() {
            return PathBuf::from("Streams");
        }
        let clean_title = RE_STREAM_SUFFIX
            .get()
            .replace(raw_title, "")
            .trim()
            .to_string();

        if let Some(caps) = RE_STREAM_SERIES.get().captures(&clean_title) {
            let raw_show = caps.get(1).map_or("", |m| m.as_str());
            let show_name = sanitize_windows_name(&to_title_case(&strip_bracket_tags(raw_show)));
            let season_num = caps
                .get(2)
                .or_else(|| caps.get(3))
                .and_then(|m| m.as_str().parse::<u32>().ok())
                .or_else(|| caps.get(4).and_then(|m| ordinal_to_num(m.as_str())));
            let extra = caps.get(5).map_or("", |m| m.as_str());
            let is_trailer =
                RE_TRAILER.get().is_match(extra) || RE_TRAILER.get().is_match(&clean_title);

            if !show_name.is_empty() {
                if is_trailer {
                    return PathBuf::from(show_name).join("Trailers");
                }
                if let Some(season) = season_num {
                    return PathBuf::from(show_name).join(format!("Season {season}"));
                }
                return PathBuf::from(show_name);
            }
        }

        let safe_title = sanitize_windows_name(&clean_title);
        return if safe_title.is_empty() {
            PathBuf::from("YouTube")
        } else {
            PathBuf::from("YouTube").join(safe_title)
        };
    }

    // Case B: Local Media Files
    if trimmed_path.is_empty() {
        return PathBuf::new();
    }

    let (raw_file_name, parent_folder) = split_path_components_cross_platform(trimmed_path);
    if raw_file_name.is_empty() || RE_GENERIC_RECORDING.get().is_match(&raw_file_name) {
        return PathBuf::new();
    }

    let mut working_name = strip_bracket_tags(&raw_file_name);
    if working_name.contains('.') && !working_name.contains(' ') {
        working_name = working_name.replace('.', " ");
    }

    let is_special = RE_SPECIAL.get().is_match(&raw_file_name);
    let is_movie = RE_MOVIE.get().is_match(&raw_file_name);

    let mut detected_season: Option<u32> = None;
    let mut clean_show_name = String::new();

    if let Some(caps) = RE_PATTERN_1.get().captures(&working_name) {
        clean_show_name = caps.get(1).map_or("", |m| m.as_str()).trim().to_string();
        detected_season = caps.get(2).and_then(|m| m.as_str().parse::<u32>().ok());
    }

    if detected_season.is_none() {
        if let Some(caps) = RE_PATTERN_2.get().captures(&working_name) {
            clean_show_name = caps.get(1).map_or("", |m| m.as_str()).trim().to_string();
            detected_season = caps.get(2).and_then(|m| m.as_str().parse::<u32>().ok());
        }
    }

    if detected_season.is_none() {
        if let Some(caps) = RE_PATTERN_3.get().captures(&working_name) {
            clean_show_name = caps.get(1).map_or("", |m| m.as_str()).trim().to_string();
            detected_season = caps.get(2).and_then(|m| roman_to_num(m.as_str()));
        }
    }

    if detected_season.is_none() {
        if let Some(caps) = RE_PATTERN_4.get().captures(&working_name) {
            clean_show_name = caps.get(1).map_or("", |m| m.as_str()).trim().to_string();
            detected_season = caps.get(2).and_then(|m| ordinal_to_num(m.as_str()));
        }
    }

    if detected_season.is_none() {
        if let Some(caps) = RE_PATTERN_5.get().captures(&working_name) {
            clean_show_name = caps.get(1).map_or("", |m| m.as_str()).trim().to_string();
            let parent_clean = strip_bracket_tags(&parent_folder);
            if let Some(p_caps) = RE_PARENT_SEASON.get().captures(&parent_clean) {
                detected_season = p_caps.get(1).and_then(|m| m.as_str().parse::<u32>().ok());
            } else {
                detected_season = Some(1);
            }
        }
    }

    if clean_show_name.is_empty() && !parent_folder.is_empty() {
        let clean_parent = strip_bracket_tags(&parent_folder);
        let parent_lower = clean_parent.to_ascii_lowercase();
        if !GENERIC_PARENT_FOLDERS.contains(&parent_lower.as_str()) {
            if let Some(caps) = RE_PARENT_FALLBACK.get().captures(&clean_parent) {
                if caps.get(2).is_some() || caps.get(3).is_some() {
                    clean_show_name = caps.get(1).map_or("", |m| m.as_str()).trim().to_string();
                    if detected_season.is_none() {
                        detected_season = caps
                            .get(2)
                            .or_else(|| caps.get(3))
                            .and_then(|m| m.as_str().parse::<u32>().ok());
                    }
                } else {
                    clean_show_name = clean_parent;
                }
            } else {
                clean_show_name = clean_parent;
            }
        }
    }

    let source_name = if clean_show_name.is_empty() {
        working_name.as_str()
    } else {
        clean_show_name.as_str()
    };
    let final_show_name = sanitize_windows_name(&to_title_case(&strip_bracket_tags(source_name)));

    if final_show_name.chars().count() < 2 {
        return PathBuf::new();
    }

    if detected_season.is_none() {
        if let Some(caps) = RE_MOVIE_YEAR.get().captures(&final_show_name) {
            return PathBuf::from(caps[1].trim());
        }
    }

    if is_special {
        let base_show = RE_BASE_SPLIT
            .get()
            .captures(&final_show_name)
            .map_or(final_show_name.as_str(), |c| {
                c.get(1).map_or("", |m| m.as_str()).trim()
            });
        return PathBuf::from(base_show).join("Specials");
    }

    if is_movie {
        let base_show = RE_BASE_SPLIT
            .get()
            .captures(&final_show_name)
            .map_or(final_show_name.as_str(), |c| {
                c.get(1).map_or("", |m| m.as_str()).trim()
            });
        return PathBuf::from(base_show).join("Movies");
    }

    if let Some(season) = detected_season {
        return PathBuf::from(final_show_name).join(format!("Season {season}"));
    }

    PathBuf::from(final_show_name)
}
