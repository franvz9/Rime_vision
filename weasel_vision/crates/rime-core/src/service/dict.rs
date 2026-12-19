use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use unicode_normalization::UnicodeNormalization;

use crate::rime::{backup::write_atomic, config::RimeConfig, error::RimeError};

/// Sync polling constants (used by create_snapshot)
const SYNC_POLL_INTERVAL_MS: u64 = 100;
const SYNC_POLL_MAX_ATTEMPTS: u32 = 100;

/// Validate a file path returned by the system file picker for import operations.
pub fn validate_import_path(path: &str) -> Result<(), RimeError> {
    if path.is_empty() {
        return Err(RimeError::InvalidPath("Path cannot be empty".into()));
    }
    if path.len() > 4096 {
        return Err(RimeError::InvalidPath("Path too long".into()));
    }
    if path.chars().any(|c| c.is_control()) {
        return Err(RimeError::InvalidPath(
            "Path contains invalid characters".into(),
        ));
    }
    if !Path::new(path).is_absolute() {
        return Err(RimeError::InvalidPath(
            "Import path must be absolute".into(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct UserDictInfo {
    pub dict_id: String,
    pub display_name: String,
    pub schema_ids: Vec<String>,
    #[ts(type = "number")]
    pub entry_count: i64,
    #[ts(type = "number")]
    pub file_size: i64,
    pub last_modified: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct DictEntry {
    pub word: String,
    pub code: String,
    #[ts(type = "number")]
    pub frequency: i64,
    #[ts(type = "number")]
    pub commit_count: i64,
    pub last_used: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct DictEntriesResult {
    pub entries: Vec<DictEntry>,
    pub total: usize,
    pub page: usize,
    pub per_page: usize,
    #[ts(type = "number")]
    pub total_frequency: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct SnapshotInfo {
    pub file_name: String,
    pub created_at: String,
    #[ts(type = "number")]
    pub size: i64,
    pub snapshot_type: String,
}

fn userdb_dirs() -> Vec<PathBuf> {
    let cfg = RimeConfig::detect();
    let mut dirs = Vec::new();

    if let Ok(entries) = std::fs::read_dir(&cfg.user_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    if name.ends_with(".userdb") {
                        dirs.push(path);
                    }
                }
            }
        }
    }

    dirs.sort();
    dirs
}

fn dict_id_from_path(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .replace(".userdb", "")
}

fn user_dict_snapshots_dir() -> PathBuf {
    let cfg = RimeConfig::detect();
    cfg.user_dir.join("user_dictionaries")
}

/// Parse a single line from a Rime user dictionary snapshot file.
///
/// Format: "word\tcode\tc=N d=X.XX t=XXX"
///
/// Note: kept in dict.rs (not utils.rs) because it returns DictEntry which is
/// defined in this module. Moving it would create a circular dependency or
/// require moving DictEntry to a shared crate.
fn parse_snapshot_line(line: &str) -> Option<DictEntry> {
    let parts: Vec<&str> = line.split('\t').collect();
    if parts.len() < 3 {
        return None;
    }

    let word = parts[0].to_string();
    let code = parts[1].to_string();

    // Rime snapshot format: "word\tcode\tc=N d=X.XX t=XXX"
    // Parse the third column to extract commit count (c=N)
    let third_col = parts[2];
    let mut frequency = 0i64;
    let mut commit_count = 0i64;

    // Try to parse as simple number first (legacy format)
    if let Ok(freq) = third_col.parse::<i64>() {
        frequency = freq;
        commit_count = freq;
    } else {
        // Parse Rime format: "c=N d=X.XX t=XXX"
        for part in third_col.split_whitespace() {
            if let Some(val_str) = part.strip_prefix("c=") {
                if let Ok(val) = val_str.parse::<i64>() {
                    commit_count = val;
                    frequency = val; // Use commit count as frequency
                }
            }
        }
    }

    if word.is_empty() || code.is_empty() {
        return None;
    }

    Some(DictEntry {
        word,
        code,
        frequency,
        commit_count,
        last_used: String::new(),
    })
}

pub fn list_user_dictionaries() -> Result<Vec<UserDictInfo>, RimeError> {
    let cfg = RimeConfig::detect();
    let mut result = Vec::new();

    for dir in userdb_dirs() {
        let dict_id = dict_id_from_path(&dir);
        let file_size = dir_size(&dir);
        let last_modified = dir_metadata_modified(&dir);

        let schema_ids = find_schemas_for_dict(&cfg, &dict_id);

        let entry_count = count_snapshot_entries(&dict_id);
        // If no snapshot entries found but userdb dir has data, indicate snapshot needed
        // Use i64 cast: -1 means "data exists but not exported as text snapshot"
        let entry_count: i64 = if entry_count == 0 && file_size > 0 {
            -1
        } else {
            entry_count as i64
        };

        result.push(UserDictInfo {
            dict_id: dict_id.clone(),
            display_name: dict_display_name(&dict_id),
            schema_ids,
            entry_count,
            file_size,
            last_modified,
        });
    }

    Ok(result)
}

/// 归一化检索文本：小写 + NFD 分解后剥离组合附加符号（声调等），
/// 使 "biao qing" 能命中带调拼音编码 "biǎo qíng"。
fn normalize_query_text(s: &str) -> String {
    s.to_lowercase()
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect()
}

fn is_combining_mark(c: char) -> bool {
    // NFD 分解后，附加符号落在组合变音符区段（U+0300..=U+036F）
    ('\u{0300}'..='\u{036F}').contains(&c)
}

/// 词条检索匹配器：同时匹配词条文字与编码（含去声调及忽略拼音音节空格）。
/// 注：Rime `.userdb.txt` 实际列顺序为 `code\tword\t...`，`DictEntry` 两列均参与完整匹配。
struct EntryQueryMatcher {
    raw_lower: String,
    normalized: String,
    compact: String,
}

impl EntryQueryMatcher {
    fn new(query: &str) -> Option<Self> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return None;
        }
        let raw_lower = trimmed.to_lowercase();
        let normalized = normalize_query_text(&raw_lower);
        let compact: String = normalized.chars().filter(|c| !c.is_whitespace()).collect();
        Some(Self {
            raw_lower,
            normalized,
            compact,
        })
    }

    fn matches(&self, entry: &DictEntry) -> bool {
        self.matches_field(&entry.word) || self.matches_field(&entry.code)
    }

    fn matches_field(&self, field: &str) -> bool {
        let lower = field.to_lowercase();
        if lower.contains(&self.raw_lower) {
            return true;
        }
        if self.normalized.is_empty() {
            return false;
        }
        let norm = normalize_query_text(&lower);
        if norm.contains(&self.normalized) {
            return true;
        }
        if !self.compact.is_empty() && !self.normalized.chars().any(char::is_whitespace) {
            let field_compact: String = norm.chars().filter(|c| !c.is_whitespace()).collect();
            if field_compact.contains(&self.compact) {
                return true;
            }
        }
        false
    }
}

pub fn load_user_dict_entries(
    dict_id: String,
    page: usize,
    per_page: usize,
    sort_by: String,
    search: Option<String>,
) -> Result<DictEntriesResult, RimeError> {
    validate_dict_id(&dict_id)?;
    let snapshot = match find_snapshot(&dict_id) {
        Ok(s) => s,
        Err(_) => {
            // No snapshot found - return empty result
            return Ok(DictEntriesResult {
                entries: Vec::new(),
                total: 0,
                page,
                per_page,
                total_frequency: 0,
            });
        }
    };
    let content = crate::rime::utils::read_file_with_limit(&snapshot)?;

    let mut entries: Vec<DictEntry> = content
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .filter_map(parse_snapshot_line)
        .collect();

    if let Some(matcher) = search.as_deref().and_then(EntryQueryMatcher::new) {
        entries.retain(|e| matcher.matches(e));
    }

    let total = entries.len();
    let total_frequency: i64 = entries.iter().map(|e| e.frequency).sum();

    match sort_by.as_str() {
        "frequency_desc" => entries.sort_by_key(|a| std::cmp::Reverse(a.frequency)),
        "frequency_asc" => entries.sort_by_key(|a| a.frequency),
        "word_asc" => entries.sort_by(|a, b| a.word.cmp(&b.word)),
        "word_desc" => entries.sort_by(|a, b| b.word.cmp(&a.word)),
        "code_asc" => entries.sort_by(|a, b| a.code.cmp(&b.code)),
        _ => entries.sort_by_key(|a| std::cmp::Reverse(a.frequency)),
    }

    // 限制每页大小，防止溢出
    let per_page = per_page.min(1000);
    let start = page.saturating_mul(per_page);
    let paged: Vec<DictEntry> = entries.into_iter().skip(start).take(per_page).collect();

    Ok(DictEntriesResult {
        entries: paged,
        total,
        page,
        per_page,
        total_frequency,
    })
}

pub fn list_snapshots(dict_id: String) -> Result<Vec<SnapshotInfo>, RimeError> {
    validate_dict_id(&dict_id)?;
    let cfg = RimeConfig::detect();
    let mut snapshots = Vec::new();
    let mut seen_files = std::collections::HashSet::new();

    // Priority 1: Check sync directory (Rime native sync output)
    if let Ok(installation_content) =
        std::fs::read_to_string(cfg.user_dir.join("installation.yaml"))
    {
        if let Ok(installation) = serde_yaml::from_str::<serde_yaml::Value>(&installation_content) {
            if let Some(sync_dir) = installation.get("sync_dir").and_then(|v| v.as_str()) {
                if let Some(device_id) =
                    installation.get("installation_id").and_then(|v| v.as_str())
                {
                    let sync_device_dir = std::path::PathBuf::from(sync_dir).join(device_id);
                    if sync_device_dir.exists() {
                        if let Ok(entries) = std::fs::read_dir(&sync_device_dir) {
                            for entry in entries.flatten() {
                                let name = entry.file_name().to_string_lossy().to_string();
                                if name == format!("{}.userdb.txt", dict_id) {
                                    let meta = std::fs::metadata(entry.path()).ok();
                                    snapshots.push(SnapshotInfo {
                                        file_name: name.clone(),
                                        created_at: meta
                                            .as_ref()
                                            .and_then(|m| m.modified().ok())
                                            .map(|t| {
                                                chrono::DateTime::<chrono::Local>::from(t)
                                                    .format("%Y-%m-%d %H:%M:%S")
                                                    .to_string()
                                            })
                                            .unwrap_or_default(),
                                        size: meta.as_ref().map(|m| m.len() as i64).unwrap_or(0),
                                        snapshot_type: "sync".to_string(),
                                    });
                                    seen_files.insert(name);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Priority 2: Check user_dictionaries/ directory (legacy location)
    let snapshots_dir = user_dict_snapshots_dir();
    if snapshots_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&snapshots_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with(&format!("{}.", dict_id))
                    && name.ends_with(".txt")
                    && !seen_files.contains(&name)
                {
                    let meta = std::fs::metadata(entry.path()).ok();
                    snapshots.push(SnapshotInfo {
                        file_name: name.clone(),
                        created_at: meta
                            .as_ref()
                            .and_then(|m| m.modified().ok())
                            .map(|t| {
                                chrono::DateTime::<chrono::Local>::from(t)
                                    .format("%Y-%m-%d %H:%M:%S")
                                    .to_string()
                            })
                            .unwrap_or_default(),
                        size: meta.as_ref().map(|m| m.len() as i64).unwrap_or(0),
                        snapshot_type: "manual".to_string(),
                    });
                    seen_files.insert(name);
                }
            }
        }
    }

    // Priority 3: Check *.userdb/ directory
    let userdb_dir = cfg.user_dir.join(format!("{}.userdb", dict_id));
    if let Ok(entries) = std::fs::read_dir(&userdb_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(".txt") && !seen_files.contains(&name) {
                let meta = std::fs::metadata(entry.path()).ok();
                snapshots.push(SnapshotInfo {
                    file_name: format!("{}/{}", dict_id, name),
                    created_at: meta
                        .as_ref()
                        .and_then(|m| m.modified().ok())
                        .map(|t| {
                            chrono::DateTime::<chrono::Local>::from(t)
                                .format("%Y-%m-%d %H:%M:%S")
                                .to_string()
                        })
                        .unwrap_or_default(),
                    size: meta.as_ref().map(|m| m.len() as i64).unwrap_or(0),
                    snapshot_type: "auto".to_string(),
                });
            }
        }
    }

    snapshots.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(snapshots)
}

/// Find the most recent snapshot for a dict.
/// Collects all matching files and returns the one with the latest modification time.
fn find_snapshot(dict_id: &str) -> Result<PathBuf, RimeError> {
    let cfg = RimeConfig::detect();

    // Priority 1: Check sync directory (Rime native sync output)
    // Path: ~/Library/Rime/sync/<device_id>/<dict_id>.userdb.txt
    // IMPORTANT: Scan ALL device folders in sync dir, not just current device,
    // because other devices' synced data is stored in their respective folders.
    if let Ok(installation_content) =
        std::fs::read_to_string(cfg.user_dir.join("installation.yaml"))
    {
        if let Ok(installation) = serde_yaml::from_str::<serde_yaml::Value>(&installation_content) {
            if let Some(sync_dir) = installation.get("sync_dir").and_then(|v| v.as_str()) {
                let sync_base = std::path::PathBuf::from(sync_dir);
                if sync_base.exists() {
                    // canonicalize 解析符号链接，防止路径穿越
                    let sync_canonical = match sync_base.canonicalize() {
                        Ok(p) => p,
                        Err(e) => {
                            eprintln!("Warning: sync_dir canonicalize failed: {}", e);
                            return Err(RimeError::Unknown(format!("同步目录路径无效: {}", e)));
                        }
                    };
                    // 检查原始路径是否为符号链接
                    if sync_base
                        .symlink_metadata()
                        .map(|m| m.file_type().is_symlink())
                        .unwrap_or(false)
                    {
                        return Err(RimeError::Unknown("同步目录不允许是符号链接".to_string()));
                    }
                    // Scan all device folders to find the most recent snapshot
                    let mut candidates: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();

                    if let Ok(entries) = std::fs::read_dir(&sync_canonical) {
                        for entry in entries.flatten() {
                            if entry.path().is_dir() {
                                let snapshot_path =
                                    entry.path().join(format!("{}.userdb.txt", dict_id));
                                if snapshot_path.exists() {
                                    if let Ok(meta) = std::fs::metadata(&snapshot_path) {
                                        if let Ok(modified) = meta.modified() {
                                            candidates.push((snapshot_path, modified));
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Sort by modification time (most recent first)
                    candidates.sort_by_key(|(_, m)| std::cmp::Reverse(*m));

                    if let Some((latest_path, _)) = candidates.first() {
                        return Ok(latest_path.clone());
                    }
                }
            }
        }
    }

    // Priority 2: Check user_dictionaries/ directory (legacy location)
    let snapshots_dir = user_dict_snapshots_dir();
    if snapshots_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&snapshots_dir) {
            let mut candidates: Vec<_> = entries
                .flatten()
                .filter(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    name.starts_with(&format!("{}.", dict_id)) && name.ends_with(".txt")
                })
                .collect();

            // Sort by modification time (most recent first)
            candidates.sort_by_key(|e| {
                std::cmp::Reverse(
                    e.metadata()
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .unwrap_or(std::time::SystemTime::UNIX_EPOCH),
                )
            });

            if let Some(latest) = candidates.first() {
                return Ok(latest.path());
            }
        }
    }

    // Priority 3: Check *.userdb/ directory (Rime may export here before copying to sync dir)
    let userdb_dir = cfg.user_dir.join(format!("{}.userdb", dict_id));
    if let Ok(entries) = std::fs::read_dir(&userdb_dir) {
        let mut candidates: Vec<_> = entries
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                name.ends_with(".txt")
            })
            .collect();

        // Sort by modification time (most recent first)
        candidates.sort_by_key(|e| {
            std::cmp::Reverse(
                e.metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH),
            )
        });

        if let Some(latest) = candidates.first() {
            return Ok(latest.path());
        }
    }

    Err(RimeError::NotFound(format!(
        "No snapshot found for dict '{}'",
        dict_id
    )))
}

fn find_schemas_for_dict(cfg: &RimeConfig, dict_id: &str) -> Vec<String> {
    let mut schemas = Vec::new();

    if let Ok(entries) = std::fs::read_dir(&cfg.user_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.ends_with(".schema.yaml") {
                    let schema_id = name.trim_end_matches(".schema.yaml").to_string();
                    schemas.push(schema_id);
                }
            }
        }
    }

    schemas.retain(|s| {
        s == dict_id
            || s.starts_with(&format!("{}.", dict_id))
            || dict_id.starts_with(&format!("{}.", s))
    });
    schemas
}

fn validate_dict_id(id: &str) -> Result<(), RimeError> {
    if id.is_empty() || id.len() > 64 {
        return Err(RimeError::Config("Invalid dictionary ID".into()));
    }
    if id
        .chars()
        .any(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
    {
        return Err(RimeError::Config(
            "Dictionary ID contains invalid characters".into(),
        ));
    }
    Ok(())
}

/// Get a human-readable display name for a known dictionary ID.
/// Falls back to the raw ID if unknown.
///
/// TODO(v0.3.0): Read display names from schema definitions (*.schema.yaml)
/// instead of maintaining this hardcoded map.
fn dict_display_name(dict_id: &str) -> String {
    match dict_id {
        "luna_pinyin" => "朙月拼音".to_string(),
        "terra_pinyin" => "地球拼音".to_string(),
        "double_pinyin" => "自然双拼".to_string(),
        "luna_pinyin_simp" => "朙月拼音·简化字".to_string(),
        "emoji" => "Emoji".to_string(),
        _ => dict_id.to_string(),
    }
}

fn count_snapshot_entries(dict_id: &str) -> usize {
    find_snapshot(dict_id)
        .ok()
        .and_then(|path| crate::rime::utils::read_file_with_limit(&path).ok())
        .map(|content| {
            content
                .lines()
                .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
                .filter(|line| line.contains('\t'))
                .count()
        })
        .unwrap_or(0)
}

fn dir_size(dir: &Path) -> i64 {
    crate::rime::utils::dir_size(dir)
}

fn dir_metadata_modified(dir: &Path) -> String {
    std::fs::metadata(dir)
        .ok()
        .and_then(|m| m.modified().ok())
        .map(|t| {
            chrono::DateTime::<chrono::Local>::from(t)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

/// Delete entries from user dictionary snapshot
///
/// **Important**: This function directly modifies the `.userdb.txt` snapshot file.
/// Changes may be overwritten by Rime's next sync operation.
/// For persistent changes, the correct workflow is:
/// 1. Modify the LevelDB database directly (not implemented in this tool)
/// 2. Trigger Rime sync to generate new snapshot
///
/// Current implementation is suitable for:
/// - Quick cleanup operations where temporary changes are acceptable
/// - Testing and development purposes
/// - Cases where user understands changes may not persist
pub fn delete_entries(
    dict_id: String,
    entries_to_delete: Vec<DictEntryKey>,
) -> Result<usize, RimeError> {
    validate_dict_id(&dict_id)?;
    let snapshot = find_snapshot(&dict_id)?;
    let content = crate::rime::utils::read_file_with_limit(&snapshot)?;

    let delete_set: std::collections::HashSet<(String, String)> = entries_to_delete
        .iter()
        .map(|e| (e.word.clone(), e.code.clone()))
        .collect();

    let mut deleted = 0;
    let new_lines: Vec<String> = content
        .lines()
        .filter(|line| {
            if line.starts_with('#') || line.trim().is_empty() {
                return true;
            }
            if let Some(entry) = parse_snapshot_line(line) {
                if delete_set.contains(&(entry.word, entry.code)) {
                    deleted += 1;
                    return false;
                }
            }
            true
        })
        .map(|s| s.to_string())
        .collect();

    write_atomic(&snapshot, &(new_lines.join("\n") + "\n"))?;
    Ok(deleted)
}

/// Update entry frequency in user dictionary snapshot
///
/// **Important**: This function directly modifies the `.userdb.txt` snapshot file.
/// Changes may be overwritten by Rime's next sync operation.
/// See `delete_entries` documentation for details on data persistence.
pub fn update_entry_frequency(
    dict_id: String,
    word: String,
    code: String,
    new_freq: i64,
) -> Result<(), RimeError> {
    validate_dict_id(&dict_id)?;
    let snapshot = find_snapshot(&dict_id)?;
    let content = crate::rime::utils::read_file_with_limit(&snapshot)?;

    let new_lines: Vec<String> = content
        .lines()
        .map(|line| {
            if line.starts_with('#') || line.trim().is_empty() {
                return line.to_string();
            }
            if let Some(entry) = parse_snapshot_line(line) {
                if entry.word == word && entry.code == code {
                    let parts: Vec<&str> = line.split('\t').collect();
                    if parts.len() >= 3 {
                        // Preserve extra fields (d=X.XX t=XXX) in column 2,
                        // only update the c=N part
                        let third_col = parts[2];
                        let mut new_fields: Vec<String> = Vec::new();
                        let mut c_updated = false;
                        for part in third_col.split_whitespace() {
                            if let Some(_rest) = part.strip_prefix("c=") {
                                new_fields.push(format!("c={}", new_freq));
                                c_updated = true;
                            } else {
                                new_fields.push(part.to_string());
                            }
                        }
                        if !c_updated {
                            // Simple number format (legacy), just replace
                            new_fields = vec![format!("c={}", new_freq)];
                        }
                        let new_third = new_fields.join(" ");
                        if parts.len() > 3 {
                            return format!(
                                "{}\t{}\t{}{}",
                                entry.word,
                                entry.code,
                                new_third,
                                parts[3..]
                                    .iter()
                                    .map(|p| format!("\t{}", p))
                                    .collect::<String>()
                            );
                        }
                        return format!("{}\t{}\t{}", entry.word, entry.code, new_third);
                    }
                    return format!("{}\t{}\tc={}", entry.word, entry.code, new_freq);
                }
            }
            line.to_string()
        })
        .collect();

    write_atomic(&snapshot, &(new_lines.join("\n") + "\n"))?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct DictEntryKey {
    pub word: String,
    pub code: String,
}

pub fn batch_delete_low_frequency(dict_id: String, threshold: i64) -> Result<usize, RimeError> {
    validate_dict_id(&dict_id)?;
    let snapshot = find_snapshot(&dict_id)?;
    let content = crate::rime::utils::read_file_with_limit(&snapshot)?;

    let mut deleted = 0;
    let new_lines: Vec<String> = content
        .lines()
        .filter(|line| {
            if line.starts_with('#') || line.trim().is_empty() {
                return true;
            }
            if let Some(entry) = parse_snapshot_line(line) {
                if entry.frequency < threshold {
                    deleted += 1;
                    return false;
                }
            }
            true
        })
        .map(|s| s.to_string())
        .collect();

    write_atomic(&snapshot, &(new_lines.join("\n") + "\n"))?;
    Ok(deleted)
}

pub fn export_user_dict(dict_id: String, output_path: String) -> Result<usize, RimeError> {
    validate_dict_id(&dict_id)?;
    let output = std::path::PathBuf::from(&output_path);
    // Basic security checks
    if output_path.is_empty() {
        return Err(RimeError::InvalidPath("Output path is empty".into()));
    }
    if output_path.contains("..") {
        return Err(RimeError::InvalidPath(
            "Output path contains path traversal".into(),
        ));
    }
    // Block system-critical directories
    let path_str = output_path.replace('\\', "/");
    #[cfg(target_os = "macos")]
    if path_str.starts_with("/System")
        || path_str.starts_with("/usr")
        || path_str.starts_with("/private")
    {
        return Err(RimeError::Permission("不允许写入系统关键目录".into()));
    }
    #[cfg(target_os = "windows")]
    if path_str.starts_with("C:/Windows") || path_str.starts_with("C:/Program Files") {
        return Err(RimeError::Permission("不允许写入系统关键目录".into()));
    }
    // Validate file extension (.yaml or .txt)
    let ext = output.extension().and_then(|e| e.to_str()).unwrap_or("");
    if ext != "yaml" && ext != "txt" {
        return Err(RimeError::Config("文件扩展名必须为 .yaml 或 .txt".into()));
    }
    if output.exists() && !output.is_file() {
        return Err(RimeError::InvalidPath("Output path is not a file".into()));
    }
    let snapshot = find_snapshot(&dict_id)?;
    let content = crate::rime::utils::read_file_with_limit(&snapshot)?;

    let mut count = 0;
    let mut lines = Vec::new();

    for line in content.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        if let Some(entry) = parse_snapshot_line(line) {
            lines.push(format!(
                "{}\t{}\t{}",
                entry.word, entry.code, entry.frequency
            ));
            count += 1;
        }
    }

    write_atomic(&output, &(lines.join("\n") + "\n"))?;
    Ok(count)
}

/// Clear all entries from a user dictionary
///
/// This renames the old directory, creates a new empty one, then deletes the old one.
/// This is safer than remove_dir_all + create_dir_all which can lose data if creation fails.
pub fn clear_user_dict(dict_id: String) -> Result<(), RimeError> {
    validate_dict_id(&dict_id)?;
    let cfg = RimeConfig::detect();
    let userdb_dir = cfg.user_dir.join(format!("{}.userdb", dict_id));

    if !userdb_dir.exists() {
        return Err(RimeError::NotFound(format!(
            "Dictionary '{}' not found",
            dict_id
        )));
    }

    // Rename old directory to temp name, create new empty one
    let temp_dir = cfg.user_dir.join(format!(".{}.userdb.bak", dict_id));
    // Remove any leftover temp directory from previous failed attempts
    let _ = std::fs::remove_dir_all(&temp_dir);

    std::fs::rename(&userdb_dir, &temp_dir)?;

    // Create new empty directory
    std::fs::create_dir_all(&userdb_dir).map_err(|e| {
        // Try to restore from backup if creation fails
        let _ = std::fs::rename(&temp_dir, &userdb_dir);
        RimeError::Io(format!("Failed to create new directory: {}", e))
    })?;

    // Cleanup old directory (best effort)
    let _ = std::fs::remove_dir_all(&temp_dir);

    // Also remove snapshot files so entry counts and browsing reflect the cleared state
    let snapshots_dir = cfg.user_dir.join("user_dictionaries");
    if snapshots_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&snapshots_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with(&format!("{}.", dict_id)) && name.ends_with(".txt") {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }

    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct NewDictEntry {
    pub word: String,
    pub code: String,
    #[ts(type = "number")]
    pub frequency: i64,
}

pub fn add_dict_entry(dict_id: String, entry: NewDictEntry) -> Result<(), RimeError> {
    validate_dict_id(&dict_id)?;
    let snapshot = find_snapshot(&dict_id)?;
    let content = crate::rime::utils::read_file_with_limit(&snapshot)?;

    // Check if entry already exists
    for line in content.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        if let Some(existing) = parse_snapshot_line(line) {
            if existing.word == entry.word && existing.code == entry.code {
                return Err(RimeError::Config(format!(
                    "Entry '{}' with code '{}' already exists",
                    entry.word, entry.code
                )));
            }
        }
    }

    // Append new entry
    let new_line = format!("{}\t{}\t{}", entry.word, entry.code, entry.frequency);
    let new_content = if content.is_empty() {
        new_line + "\n"
    } else {
        content.trim_end().to_string() + "\n" + &new_line + "\n"
    };

    write_atomic(&snapshot, &new_content)?;
    Ok(())
}

pub fn create_snapshot(dict_id: String) -> Result<String, RimeError> {
    validate_dict_id(&dict_id)?;
    let cfg = RimeConfig::detect();

    // Check if userdb directory exists
    let userdb_dir = cfg.user_dir.join(format!("{}.userdb", dict_id));
    if !userdb_dir.exists() {
        return Err(RimeError::NotFound(format!(
            "Dictionary '{}' not found",
            dict_id
        )));
    }

    // Check if snapshot already exists (maybe from previous sync)
    if let Ok(existing) = find_snapshot(&dict_id) {
        return Ok(existing.to_string_lossy().to_string());
    }

    // Check if sync directory is configured in installation.yaml
    let installation_path = cfg.user_dir.join("installation.yaml");
    let sync_configured = if installation_path.exists() {
        match std::fs::read_to_string(&installation_path) {
            Ok(content) => match serde_yaml::from_str::<serde_yaml::Value>(&content) {
                Ok(value) => value.get("sync_dir").and_then(|v| v.as_str()).is_some(),
                Err(e) => {
                    eprintln!("Warning: failed to parse installation.yaml: {}", e);
                    false
                }
            },
            Err(e) => {
                eprintln!("Warning: failed to read installation.yaml: {}", e);
                false
            }
        }
    } else {
        false
    };

    if !sync_configured {
        return Err(RimeError::Config("SYNC_NOT_CONFIGURED".into()));
    }

    // Sync directory is configured — trigger Rime sync
    // On macOS this triggers Squirrel sync via `Squirrel --sync` (DistributedNotificationCenter).
    // We need to wait a bit for Squirrel to generate the snapshot.
    // Trigger Rime sync and wait for it (blocking; runs on a caller-provided thread)
    crate::rime::deployer::sync().map_err(|e| RimeError::Unknown(format!("Sync failed: {}", e)))?;

    // Wait for Squirrel to process the sync and generate snapshot files
    // Poll for up to 10 seconds
    for _ in 0..SYNC_POLL_MAX_ATTEMPTS {
        std::thread::sleep(std::time::Duration::from_millis(SYNC_POLL_INTERVAL_MS));
        if let Ok(snapshot_path) = find_snapshot(&dict_id) {
            return Ok(snapshot_path.to_string_lossy().to_string());
        }
    }

    Err(RimeError::Unknown(
        "同步已完成，但未找到快照文件。请确保 Rime 输入法正在运行，然后重试。".into(),
    ))
}

pub fn delete_snapshot(dict_id: String, file_name: String) -> Result<(), RimeError> {
    validate_dict_id(&dict_id)?;

    // Validate file_name to prevent path traversal
    if file_name.contains("..") || file_name.starts_with('/') || file_name.starts_with('\\') {
        return Err(RimeError::InvalidPath("Invalid snapshot file name".into()));
    }

    // Use the same resolution logic as apply_modified_snapshot
    let snapshot_path = resolve_snapshot_path(&dict_id, &file_name)?;

    std::fs::remove_file(&snapshot_path)?;
    Ok(())
}

/// Resolve a snapshot file name to its actual path on disk.
/// Uses the same priority order as find_snapshot:
/// 1. sync directory, 2. user_dictionaries/, 3. .userdb/
fn resolve_snapshot_path(dict_id: &str, file_name: &str) -> Result<PathBuf, RimeError> {
    // Validate file_name to prevent path traversal (defense in depth)
    if file_name.contains("..") || file_name.contains('/') || file_name.contains('\\') {
        return Err(RimeError::InvalidPath(
            "Invalid file name: path traversal not allowed".into(),
        ));
    }

    let cfg = RimeConfig::detect();

    // Priority 1: Check sync directory
    if let Ok(installation_content) =
        std::fs::read_to_string(cfg.user_dir.join("installation.yaml"))
    {
        if let Ok(installation) = serde_yaml::from_str::<serde_yaml::Value>(&installation_content) {
            if let Some(sync_dir) = installation.get("sync_dir").and_then(|v| v.as_str()) {
                let sync_base = std::path::PathBuf::from(sync_dir);
                if sync_base.exists() {
                    if let Ok(entries) = std::fs::read_dir(&sync_base) {
                        for entry in entries.flatten() {
                            if entry.path().is_dir() {
                                let snapshot_path = entry.path().join(file_name);
                                if snapshot_path.exists() {
                                    return Ok(snapshot_path);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Priority 2: Check user_dictionaries/ directory
    let user_dicts_dir = cfg.user_dir.join("user_dictionaries");
    let path2 = user_dicts_dir.join(file_name);
    if path2.exists() {
        return Ok(path2);
    }

    // Priority 3: Check .userdb/ directory
    let userdb_dir = cfg.user_dir.join(format!("{}.userdb", dict_id));
    if let Ok(entries) = std::fs::read_dir(&userdb_dir) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy() == file_name {
                return Ok(entry.path());
            }
        }
    }

    Err(RimeError::NotFound(format!(
        "Snapshot '{}' not found",
        file_name
    )))
}

/// Apply modified snapshot back to Rime user dictionary
/// This copies the .txt file to user_dictionaries/ and triggers deploy
pub fn apply_modified_snapshot(dict_id: String, file_name: String) -> Result<(), RimeError> {
    validate_dict_id(&dict_id)?;

    // Validate file_name to prevent path traversal
    if file_name.contains("..") || file_name.contains('/') || file_name.contains('\\') {
        return Err(RimeError::InvalidPath(
            "Invalid file name: path traversal not allowed".into(),
        ));
    }

    let cfg = RimeConfig::detect();

    // Create user_dictionaries directory (copy target)
    let user_dicts_dir = cfg.user_dir.join("user_dictionaries");
    std::fs::create_dir_all(&user_dicts_dir)?;

    // Resolve the actual snapshot path using same priority as find_snapshot
    let snapshot_path = resolve_snapshot_path(&dict_id, &file_name)?;

    // Copy snapshot to user_dictionaries/<dict_id>.userdb.txt
    let target_path = user_dicts_dir.join(format!("{}.userdb.txt", dict_id));
    std::fs::copy(&snapshot_path, &target_path)?;

    // Trigger Rime deploy to reload the dictionary
    crate::rime::deployer::deploy()?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_strips_tone_marks_and_lowercases() {
        assert_eq!(normalize_query_text("biǎo qíng"), "biao qing");
        assert_eq!(normalize_query_text("Biǎo Qíng"), "biao qing");
        assert_eq!(normalize_query_text("biao qing"), "biao qing");
        // 中文不受影响
        assert_eq!(normalize_query_text("表情"), "表情");
    }

    #[test]
    fn search_matches_toneless_pinyin_and_word() {
        // 同时覆盖真实 Rime 快照列序（第一列带调拼音、第二列中文词条）及反向列序
        let entries = [
            DictEntry {
                word: "biǎo qíng ".into(),
                code: "表情".into(),
                frequency: 2,
                commit_count: 2,
                last_used: String::new(),
            },
            DictEntry {
                word: "表示".into(),
                code: "biǎo shì".into(),
                frequency: 9,
                commit_count: 9,
                last_used: String::new(),
            },
            DictEntry {
                word: "英文单词".into(),
                code: "hello".into(),
                frequency: 1,
                commit_count: 1,
                last_used: String::new(),
            },
        ];

        let filter = |search: &str| -> Vec<&DictEntry> {
            match EntryQueryMatcher::new(search) {
                Some(m) => entries.iter().filter(|e| m.matches(e)).collect(),
                None => entries.iter().collect(),
            }
        };

        // 无调拼音（带空格 & 连写）命中第一列带调编码
        assert_eq!(filter("biao qing").len(), 1);
        assert_eq!(filter("biao qing")[0].code, "表情");
        assert_eq!(filter("biaoqing").len(), 1);
        assert_eq!(filter("biaoqing")[0].code, "表情");
        // 带调拼音原样命中
        assert_eq!(filter("biǎo qíng").len(), 1);
        // 中文词条命中（无论位于 word 还是 code 列）
        assert_eq!(filter("表情").len(), 1);
        assert_eq!(filter("表示").len(), 1);
        // 前后空格自动忽略
        assert_eq!(filter("  表情  ").len(), 1);
        // 空白搜索返回全部
        assert_eq!(filter("   ").len(), 3);
        // 编码英文子串命中
        assert_eq!(filter("hel").len(), 1);
        // 无命中
        assert!(filter("zzz").is_empty());
    }
}
