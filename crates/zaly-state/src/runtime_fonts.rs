//! Off-UI-thread system/user `.ttf`/`.otf` font enumeration, SFNT family-name parsing,
//! and bounded byte loading for immediate GPUI `TextSystem::add_fonts` registration.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};

const MAX_FONT_SCAN_FILES: usize = 2_500;
const MAX_FONT_SCAN_DEPTH: usize = 4;
const MAX_FONT_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_FONTS_PER_FAMILY: usize = 8;

/// A discovered TrueType/OpenType font family and its backing local font file paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredFont {
    pub family: String,
    pub paths: Vec<PathBuf>,
}

fn push_unique_dir(dirs: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !candidate.as_os_str().is_empty() && !dirs.contains(&candidate) && candidate.is_dir() {
        dirs.push(candidate);
    }
}

/// Standard OS and user font directories for Linux, macOS, and Windows.
pub fn system_font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(target_os = "linux")]
    {
        push_unique_dir(&mut dirs, PathBuf::from("/usr/share/fonts"));
        push_unique_dir(&mut dirs, PathBuf::from("/usr/local/share/fonts"));
        if let Some(xdg_data) = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
            push_unique_dir(&mut dirs, PathBuf::from(xdg_data).join("fonts"));
        }
        if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
            let h = PathBuf::from(home);
            push_unique_dir(&mut dirs, h.join(".local/share/fonts"));
            push_unique_dir(&mut dirs, h.join(".fonts"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        push_unique_dir(&mut dirs, PathBuf::from("/System/Library/Fonts"));
        push_unique_dir(&mut dirs, PathBuf::from("/Library/Fonts"));
        if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
            push_unique_dir(&mut dirs, PathBuf::from(home).join("Library/Fonts"));
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(windir) = std::env::var_os("WINDIR")
            .or_else(|| std::env::var_os("SystemRoot"))
            .filter(|s| !s.is_empty())
        {
            push_unique_dir(&mut dirs, PathBuf::from(windir).join("Fonts"));
        }
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA").filter(|s| !s.is_empty()) {
            push_unique_dir(
                &mut dirs,
                PathBuf::from(local_app).join("Microsoft\\Windows\\Fonts"),
            );
        }
    }
    dirs
}

fn is_supported_font_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|e| matches!(e.as_str(), "ttf" | "otf"))
}

/// Extract the font family name (preferring nameID 16 typographic family, falling back to nameID 1)
/// from SFNT `.ttf`/`.otf` bytes without unsafe code or external dependencies.
pub fn parse_sfnt_family_name(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 12 {
        return None;
    }
    let sfnt_ver = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    // TrueType (`0x00010000` / `true`) or OpenType CFF (`OTTO`).
    if !matches!(sfnt_ver, 0x0001_0000 | 0x4F54_544F | 0x7472_7565) {
        return None;
    }
    const MAX_SFNT_TABLES: usize = 256;
    const MAX_SFNT_NAME_RECORDS: usize = 4096;

    let num_tables = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    if num_tables == 0 || num_tables > MAX_SFNT_TABLES {
        return None;
    }
    let table_dir_end = 12usize.checked_add(num_tables.checked_mul(16)?)?;
    if table_dir_end > bytes.len() {
        return None;
    }

    let mut name_table: Option<(usize, usize)> = None;
    for i in 0..num_tables {
        let off = 12 + i * 16;
        if &bytes[off..off + 4] == b"name" {
            let tbl_off = u32::from_be_bytes([
                bytes[off + 8],
                bytes[off + 9],
                bytes[off + 10],
                bytes[off + 11],
            ]) as usize;
            let tbl_len = u32::from_be_bytes([
                bytes[off + 12],
                bytes[off + 13],
                bytes[off + 14],
                bytes[off + 15],
            ]) as usize;
            let end = tbl_off.checked_add(tbl_len)?;
            if end <= bytes.len() && tbl_len >= 6 {
                name_table = Some((tbl_off, tbl_len));
            }
            break;
        }
    }
    let (tbl_off, tbl_len) = name_table?;
    let tbl = &bytes[tbl_off..tbl_off + tbl_len];
    let count = u16::from_be_bytes([tbl[2], tbl[3]]) as usize;
    if count > MAX_SFNT_NAME_RECORDS {
        return None;
    }
    let string_storage_off = u16::from_be_bytes([tbl[4], tbl[5]]) as usize;
    let records_end = 6usize.checked_add(count.checked_mul(12)?)?;
    if records_end > tbl.len() || string_storage_off > tbl.len() {
        return None;
    }

    let mut best_id16: Option<(u8, String)> = None;
    let mut best_id1: Option<(u8, String)> = None;

    for i in 0..count {
        let rec = &tbl[6 + i * 12..6 + (i + 1) * 12];
        let platform_id = u16::from_be_bytes([rec[0], rec[1]]);
        let encoding_id = u16::from_be_bytes([rec[2], rec[3]]);
        let name_id = u16::from_be_bytes([rec[6], rec[7]]);
        if name_id != 1 && name_id != 16 {
            continue;
        }
        let len = u16::from_be_bytes([rec[8], rec[9]]) as usize;
        let str_off = u16::from_be_bytes([rec[10], rec[11]]) as usize;
        let abs_start = string_storage_off.checked_add(str_off)?;
        let abs_end = abs_start.checked_add(len)?;
        if abs_end > tbl.len() || len == 0 || len > 512 {
            continue;
        }
        let raw = &tbl[abs_start..abs_end];
        let (prio, decoded) = match platform_id {
            3 => {
                // Windows UTF-16BE
                if !len.is_multiple_of(2) {
                    continue;
                }
                let units: Vec<u16> = raw
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                let s = String::from_utf16(&units).ok()?;
                let p = if encoding_id == 1 || encoding_id == 10 {
                    3
                } else {
                    2
                };
                (p, s)
            }
            0 => {
                // Unicode UTF-16BE
                if !len.is_multiple_of(2) {
                    continue;
                }
                let units: Vec<u16> = raw
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                (2, String::from_utf16(&units).ok()?)
            }
            1 if encoding_id == 0 => {
                // Mac Roman / ASCII
                let s: String = raw
                    .iter()
                    .filter(|&&b| (0x20..0x7f).contains(&b))
                    .map(|&b| b as char)
                    .collect();
                (1, s)
            }
            _ => continue,
        };
        let clean = decoded
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .trim()
            .to_string();
        if clean.is_empty() {
            continue;
        }
        let slot = if name_id == 16 {
            &mut best_id16
        } else {
            &mut best_id1
        };
        if slot.as_ref().is_none_or(|(p, _)| prio > *p) {
            *slot = Some((prio, clean));
        }
    }

    best_id16.or(best_id1).map(|(_, name)| name)
}

fn read_font_family_from_file(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() < 12 || meta.len() > MAX_FONT_FILE_BYTES {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let cap = (meta.len() as usize).min(512 * 1024);
    let mut head = Vec::with_capacity(cap);
    (&mut file)
        .take(2 * 1024 * 1024)
        .read_to_end(&mut head)
        .ok()?;
    if let Some(fam) = parse_sfnt_family_name(&head) {
        return Some(fam);
    }
    // Fallback to cleaned filename stem if SFNT name table exceeds 2 MiB header window.
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.replace(['_', '-'], " ").trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Enumerate TrueType/OpenType font families inside `dirs` with bounded file count and depth.
pub fn enumerate_fonts_in_dirs(dirs: &[PathBuf]) -> Vec<DiscoveredFont> {
    let mut families: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut stack: Vec<(PathBuf, usize)> = dirs.iter().cloned().map(|d| (d, 0)).collect();
    let mut scanned = 0usize;

    while let Some((dir, depth)) = stack.pop() {
        if scanned >= MAX_FONT_SCAN_FILES {
            break;
        }
        let Ok(canon_dir) = std::fs::canonicalize(&dir) else {
            continue;
        };
        if !visited_dirs.insert(canon_dir) {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            if scanned >= MAX_FONT_SCAN_FILES {
                break;
            }
            let p = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if depth < MAX_FONT_SCAN_DEPTH {
                    stack.push((p, depth + 1));
                }
                continue;
            }
            if !meta.is_file() || !is_supported_font_file(&p) {
                continue;
            }
            scanned += 1;
            if let Some(family) = read_font_family_from_file(&p) {
                let paths = families.entry(family).or_default();
                if paths.len() < MAX_FONTS_PER_FAMILY && !paths.contains(&p) {
                    paths.push(p);
                }
            }
        }
    }

    families
        .into_iter()
        .map(|(family, paths)| DiscoveredFont { family, paths })
        .collect()
}

/// Directory under `data_dir` storing user-imported custom `.ttf`/`.otf` font files.
pub fn app_custom_fonts_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("fonts")
}

/// Ordered search directories combining optional app custom font dir + OS system/user font dirs.
pub fn all_font_dirs(custom_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(cd) = custom_dir {
        push_unique_dir(&mut dirs, cd.to_path_buf());
    }
    for d in system_font_dirs() {
        push_unique_dir(&mut dirs, d);
    }
    dirs
}

/// Validate a user-selected `.ttf`/`.otf` file (`<= 32 MiB`, valid SFNT header + parsed family name)
/// and copy it atomically into `dest_dir` with private permissions.
pub fn validate_and_import_font_file(
    src: &Path,
    dest_dir: &Path,
) -> Result<(String, PathBuf, Vec<Cow<'static, [u8]>>), String> {
    if !is_supported_font_file(src) {
        return Err(
            "Only TrueType (.ttf) and OpenType (.otf) font files are supported".to_string(),
        );
    }
    let meta = std::fs::metadata(src).map_err(|e| format!("Cannot read font file: {e}"))?;
    if !meta.is_file() {
        return Err("Selected font path is not a regular file".to_string());
    }
    if meta.len() < 12 || meta.len() > MAX_FONT_FILE_BYTES {
        return Err("Font file must be between 12 bytes and 32 MiB".to_string());
    }
    let file = std::fs::File::open(src).map_err(|e| format!("Failed opening font file: {e}"))?;
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_FONT_FILE_BYTES) as usize);
    file.take(MAX_FONT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed reading font file: {e}"))?;
    if bytes.len() < 12 || (bytes.len() as u64) > MAX_FONT_FILE_BYTES {
        return Err("Font file exceeds 32 MiB limit".to_string());
    }
    let family = parse_sfnt_family_name(&bytes)
        .ok_or_else(|| "Invalid or corrupt TrueType/OpenType font header".to_string())?;

    if !dest_dir.exists() {
        std::fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
        zaly_platform::process::set_dir_mode_0700(dest_dir);
    }
    zaly_platform::process::verify_private_dir(dest_dir)?;

    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .filter(|e| matches!(e.as_str(), "ttf" | "otf"))
        .unwrap_or_else(|| "ttf".to_string());
    let safe_stem: String = family
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    let stem = if safe_stem.trim_matches('_').is_empty() {
        "custom-font".to_string()
    } else {
        safe_stem
    };
    let dest_path = dest_dir.join(format!("{stem}.{ext}"));
    zaly_platform::process::write_atomic_private(&dest_path, &bytes)?;
    Ok((family, dest_path, vec![Cow::Owned(bytes)]))
}

/// Enumerate available system/user `.ttf`/`.otf` font families (call off the UI thread).
pub fn enumerate_system_ttf_fonts() -> Vec<DiscoveredFont> {
    enumerate_fonts_in_dirs(&system_font_dirs())
}

/// Enumerate available font families including imported custom fonts in `custom_dir`.
pub fn enumerate_fonts_with_custom_dir(custom_dir: Option<&Path>) -> Vec<DiscoveredFont> {
    enumerate_fonts_in_dirs(&all_font_dirs(custom_dir))
}

/// Read `.ttf`/`.otf` font face bytes for `family` inside `dirs` (call off the UI thread).
pub fn load_font_family_bytes_in_dirs(
    dirs: &[PathBuf],
    family: &str,
) -> Result<Vec<Cow<'static, [u8]>>, String> {
    let target = family.trim();
    if target.is_empty() {
        return Ok(Vec::new());
    }
    let fonts = enumerate_fonts_in_dirs(dirs);
    let Some(found) = fonts
        .into_iter()
        .find(|f| f.family.eq_ignore_ascii_case(target))
    else {
        return Err(format!("Font family '{target}' not found on disk"));
    };

    let mut out = Vec::new();
    for path in found.paths.into_iter().take(MAX_FONTS_PER_FAMILY) {
        let Ok(file) = std::fs::File::open(&path) else {
            continue;
        };
        let Ok(meta) = file.metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FONT_FILE_BYTES {
            continue;
        }
        let mut bytes = Vec::new();
        let read_ok = std::io::Read::take(file, MAX_FONT_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_ok();
        if read_ok && !bytes.is_empty() && (bytes.len() as u64) <= MAX_FONT_FILE_BYTES {
            out.push(Cow::Owned(bytes));
        }
    }
    if out.is_empty() {
        return Err(format!("Failed to read font files for '{target}'"));
    }
    Ok(out)
}

/// Read `.ttf`/`.otf` font face bytes for `family` from system/user font directories (call off the UI thread).
pub fn load_font_family_bytes(family: &str) -> Result<Vec<Cow<'static, [u8]>>, String> {
    load_font_family_bytes_in_dirs(&system_font_dirs(), family)
}

/// Read `.ttf`/`.otf` font face bytes for `family` checking `custom_dir` first, then system dirs.
pub fn load_font_family_bytes_with_custom_dir(
    custom_dir: Option<&Path>,
    family: &str,
) -> Result<Vec<Cow<'static, [u8]>>, String> {
    load_font_family_bytes_in_dirs(&all_font_dirs(custom_dir), family)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_minimal_sfnt_with_name(family: &str) -> Vec<u8> {
        let utf16_be: Vec<u8> = family
            .encode_utf16()
            .flat_map(|u| u.to_be_bytes())
            .collect();
        // name table: 6 byte header + 1 * 12 byte record = 18 bytes string offset
        let str_off = 18u16;
        let mut name_tbl = Vec::new();
        name_tbl.extend_from_slice(&0u16.to_be_bytes()); // format
        name_tbl.extend_from_slice(&1u16.to_be_bytes()); // count = 1
        name_tbl.extend_from_slice(&str_off.to_be_bytes()); // stringOffset
        // NameRecord: platform=3 (Windows), encoding=1 (Unicode BMP), lang=0x0409, nameID=1
        name_tbl.extend_from_slice(&3u16.to_be_bytes());
        name_tbl.extend_from_slice(&1u16.to_be_bytes());
        name_tbl.extend_from_slice(&0x0409u16.to_be_bytes());
        name_tbl.extend_from_slice(&1u16.to_be_bytes());
        name_tbl.extend_from_slice(&(utf16_be.len() as u16).to_be_bytes());
        name_tbl.extend_from_slice(&0u16.to_be_bytes());
        name_tbl.extend_from_slice(&utf16_be);

        let tbl_offset = 12u32 + 16u32;
        let mut sfnt = Vec::new();
        sfnt.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // sfntVersion
        sfnt.extend_from_slice(&1u16.to_be_bytes()); // numTables
        sfnt.extend_from_slice(&16u16.to_be_bytes());
        sfnt.extend_from_slice(&0u16.to_be_bytes());
        sfnt.extend_from_slice(&0u16.to_be_bytes());
        // TableRecord for 'name'
        sfnt.extend_from_slice(b"name");
        sfnt.extend_from_slice(&0u32.to_be_bytes());
        sfnt.extend_from_slice(&tbl_offset.to_be_bytes());
        sfnt.extend_from_slice(&(name_tbl.len() as u32).to_be_bytes());
        sfnt.extend_from_slice(&name_tbl);
        sfnt
    }

    #[test]
    fn parses_sfnt_family_name_and_enumerates_bounded_ttf_dirs() {
        let bytes = build_minimal_sfnt_with_name("Zaly Sans Test");
        assert_eq!(
            parse_sfnt_family_name(&bytes).as_deref(),
            Some("Zaly Sans Test")
        );
        assert!(parse_sfnt_family_name(&bytes[..8]).is_none());

        let dir = zaly_platform::process::create_private_temp_dir("zaly-font-test")
            .expect("private temp dir");
        let ttf_path = dir.join("ZalySans-Regular.ttf");
        std::fs::write(&ttf_path, &bytes).expect("write ttf");
        std::fs::write(dir.join("ignored.txt"), b"not a font").expect("write txt");

        let found = enumerate_fonts_in_dirs(std::slice::from_ref(&dir));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].family, "Zaly Sans Test");
        assert_eq!(found[0].paths, vec![ttf_path.clone()]);

        let loaded = load_font_family_bytes_in_dirs(std::slice::from_ref(&dir), "zaly sans test")
            .expect("load font bytes");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].as_ref(), bytes.as_slice());

        let custom_dest = dir.join("imported");
        let (imp_fam, imp_path, imp_faces) =
            validate_and_import_font_file(&ttf_path, &custom_dest).expect("import valid ttf");
        assert_eq!(imp_fam, "Zaly Sans Test");
        assert!(imp_path.is_file());
        assert_eq!(imp_faces.len(), 1);
        assert!(validate_and_import_font_file(&dir.join("ignored.txt"), &custom_dest).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
