use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::hid::json_escape;
use crate::logger::Logger;

const MAX_TIMESTAMPED_BACKUPS: usize = 20;
const AUTO_SNAPSHOT_COOLDOWN_SECS: u64 = 30;

#[derive(Clone, Debug)]
pub struct BackupMeta {
    pub filename: String,
    pub size: u64,
    pub modified_ms: u64,
}

impl BackupMeta {
    pub fn to_json(&self) -> String {
        format!(
            "{{\"filename\":\"{}\",\"size\":{},\"modifiedMs\":{}}}",
            json_escape(&self.filename),
            self.size,
            self.modified_ms
        )
    }
}

#[derive(Clone, Debug)]
pub struct AppRule {
    pub process: String,
    pub profile: String,
}

#[derive(Clone, Debug)]
pub struct AppRules {
    pub enabled: bool,
    pub default_profile: String,
    pub rules: Vec<AppRule>,
}

impl Default for AppRules {
    fn default() -> Self {
        Self {
            enabled: false,
            default_profile: "default".to_string(),
            rules: Vec::new(),
        }
    }
}

impl AppRules {
    pub fn to_json(&self) -> String {
        let items: Vec<String> = self
            .rules
            .iter()
            .map(|r| {
                format!(
                    "{{\"process\":\"{}\",\"profile\":\"{}\"}}",
                    json_escape(&r.process),
                    json_escape(&r.profile)
                )
            })
            .collect();
        format!(
            "{{\"enabled\":{},\"defaultProfile\":\"{}\",\"rules\":[{}]}}",
            self.enabled,
            json_escape(&self.default_profile),
            items.join(",")
        )
    }
}

pub struct Storage {
    backups_dir: PathBuf,
    rules_path: PathBuf,
    logger: Logger,
    last_auto_snapshot_secs: Mutex<u64>,
    rules_cache: Mutex<AppRules>,
}

impl Storage {
    pub fn new(app_root: &Path, logger: Logger) -> Self {
        let backups_dir = app_root.join("backups");
        let _ = fs::create_dir_all(&backups_dir);
        let rules_path = app_root.join("app-rules.json");

        let initial_rules = fs::read_to_string(&rules_path)
            .ok()
            .map(|s| parse_rules_json(&s))
            .unwrap_or_default();

        Self {
            backups_dir,
            rules_path,
            logger,
            last_auto_snapshot_secs: Mutex::new(0),
            rules_cache: Mutex::new(initial_rules),
        }
    }

    pub fn backups_dir(&self) -> &Path {
        &self.backups_dir
    }

    pub fn save_backup(&self, body: &str, reason: &str) -> Result<BackupMeta, String> {
        if body.trim().is_empty() || !body.trim_start().starts_with('{') {
            return Err("Backup payload must be a JSON object".to_string());
        }
        let _ = fs::create_dir_all(&self.backups_dir);

        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let latest_path = self.backups_dir.join("latest.json");
        // Skip duplicate auto-backups when content (ignoring savedAt timestamp) hasn't changed
        if reason != "manual" {
            if let Ok(prev) = fs::read_to_string(&latest_path) {
                if strip_saved_at(&prev) == strip_saved_at(body) {
                    return Ok(BackupMeta {
                        filename: "latest.json".to_string(),
                        size: prev.len() as u64,
                        modified_ms: now_secs * 1000,
                    });
                }
            }
        }

        fs::write(&latest_path, body.as_bytes())
            .map_err(|e| format!("Failed to write latest backup: {}", e))?;

        let should_snapshot = if reason == "manual" {
            true
        } else {
            let mut last = self.last_auto_snapshot_secs.lock().unwrap();
            if now_secs.saturating_sub(*last) >= AUTO_SNAPSHOT_COOLDOWN_SECS {
                *last = now_secs;
                true
            } else {
                false
            }
        };

        let mut saved_name = "latest.json".to_string();
        if should_snapshot {
            let stamp = format_compact_stamp(now_secs);
            saved_name = format!("backup-{}-{}.json", stamp, reason);
            let snap_path = self.backups_dir.join(&saved_name);
            fs::write(&snap_path, body.as_bytes())
                .map_err(|e| format!("Failed to write snapshot: {}", e))?;
            self.prune_old_snapshots();
        }

        self.logger.log(
            "BACKUP",
            &format!(
                "Saved {} backup ({} bytes) -> {}",
                reason,
                body.len(),
                saved_name
            ),
        );

        Ok(BackupMeta {
            filename: saved_name,
            size: body.len() as u64,
            modified_ms: now_secs * 1000,
        })
    }

    pub fn list_backups(&self) -> Vec<BackupMeta> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(&self.backups_dir) else {
            return out;
        };
        for entry in entries.flatten() {
            let name = match entry.file_name().into_string() {
                Ok(n) if n.ends_with(".json") => n,
                _ => continue,
            };
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let modified_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            out.push(BackupMeta {
                filename: name,
                size: meta.len(),
                modified_ms,
            });
        }
        out.sort_by(|a, b| b.modified_ms.cmp(&a.modified_ms));
        out
    }

    pub fn read_backup(&self, filename: &str) -> Result<String, String> {
        if filename.is_empty()
            || filename.contains('/')
            || filename.contains('\\')
            || filename.contains("..")
            || !filename.ends_with(".json")
        {
            return Err("Invalid backup filename".to_string());
        }
        let path = self.backups_dir.join(filename);
        fs::read_to_string(&path).map_err(|e| format!("Backup '{}' not found: {}", filename, e))
    }

    pub fn read_latest_backup(&self) -> Option<String> {
        fs::read_to_string(self.backups_dir.join("latest.json")).ok()
    }

    pub fn get_rules(&self) -> AppRules {
        self.rules_cache.lock().unwrap().clone()
    }

    pub fn save_rules(&self, raw_json: &str) -> Result<AppRules, String> {
        let parsed = parse_rules_json(raw_json);
        let serialized = parsed.to_json();
        fs::write(&self.rules_path, serialized.as_bytes())
            .map_err(|e| format!("Failed to save app-rules.json: {}", e))?;
        *self.rules_cache.lock().unwrap() = parsed.clone();
        self.logger.log(
            "WATCHER",
            &format!(
                "Updated auto-switch rules: enabled={} default='{}' count={}",
                parsed.enabled,
                parsed.default_profile,
                parsed.rules.len()
            ),
        );
        Ok(parsed)
    }

    fn prune_old_snapshots(&self) {
        let mut snaps: Vec<(u64, PathBuf)> = Vec::new();
        let Ok(entries) = fs::read_dir(&self.backups_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = match entry.file_name().into_string() {
                Ok(n) if n.starts_with("backup-") && n.ends_with(".json") => n,
                _ => continue,
            };
            let _ = name;
            let modified = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            snaps.push((modified, entry.path()));
        }
        if snaps.len() <= MAX_TIMESTAMPED_BACKUPS {
            return;
        }
        snaps.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, old_path) in snaps.into_iter().skip(MAX_TIMESTAMPED_BACKUPS) {
            let _ = fs::remove_file(old_path);
        }
    }
}

fn parse_rules_json(s: &str) -> AppRules {
    let enabled = s.contains("\"enabled\":true") || s.contains("\"enabled\": true");
    let default_profile = crate::json::get_string(s, "defaultProfile")
        .unwrap_or_else(|| "default".to_string());

    let mut rules = Vec::new();
    if let Some(arr_pos) = s.find("\"rules\"") {
        if let Some(open_br) = s[arr_pos..].find('[') {
            let after_open = &s[arr_pos + open_br + 1..];
            if let Some(close_br) = after_open.find(']') {
                let inner = &after_open[..close_br];
                let mut rest = inner;
                while let Some(obj_start) = rest.find('{') {
                    let from_obj = &rest[obj_start..];
                    let Some(obj_end) = from_obj.find('}') else {
                        break;
                    };
                    let obj_str = &from_obj[..=obj_end];
                    if let (Some(proc_name), Some(prof_name)) = (
                        crate::json::get_string(obj_str, "process"),
                        crate::json::get_string(obj_str, "profile"),
                    ) {
                        let p = proc_name.trim().to_string();
                        let pr = prof_name.trim().to_string();
                        if !p.is_empty() && !pr.is_empty() {
                            rules.push(AppRule {
                                process: p,
                                profile: pr,
                            });
                        }
                    }
                    rest = &from_obj[obj_end + 1..];
                }
            }
        }
    }

    AppRules {
        enabled,
        default_profile,
        rules,
    }
}

fn strip_saved_at(json: &str) -> String {
    if let Some(pos) = json.find("\"savedAt\"") {
        if let Some(comma) = json[pos..].find(',') {
            let mut out = String::with_capacity(json.len());
            out.push_str(&json[..pos]);
            out.push_str(&json[pos + comma + 1..]);
            return out;
        }
    }
    json.to_string()
}

fn format_compact_stamp(secs: u64) -> String {
    let total = secs as i64;
    let days = total.div_euclid(86_400);
    let sod = total.rem_euclid(86_400);
    let h = sod / 3600;
    let m = (sod % 3600) / 60;
    let s = sod % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = y + if mo <= 2 { 1 } else { 0 };
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", yr, mo, d, h, m, s)
}
