use std::fs;
use std::path::{Path, PathBuf};

use crate::hid::scan_devices;
use crate::logger::Logger;
use crate::mouse::detect_mouse;

/// Modular Device Registry: loads all JSON descriptors from `<app_root>/devices/*.json`
/// so contributors can add new keyboards or mice without touching core server code.
pub struct DeviceRegistry {
    devices_dir: PathBuf,
    logger: Logger,
}

impl DeviceRegistry {
    pub fn new(app_root: &Path, logger: Logger) -> Self {
        Self {
            devices_dir: app_root.join("devices"),
            logger,
        }
    }

    pub fn list_json(&self) -> String {
        let mut raw_entries: Vec<String> = Vec::new();
        if let Ok(entries) = fs::read_dir(&self.devices_dir) {
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
                .collect();
            paths.sort();

            for path in paths {
                if let Ok(content) = fs::read_to_string(&path) {
                    let trimmed = content.trim();
                    if trimmed.starts_with('{') && trimmed.ends_with('}') {
                        raw_entries.push(trimmed.to_string());
                    }
                }
            }
        }

        let kb_connected = !scan_devices(&self.logger).is_empty();
        let mouse_dev = detect_mouse();

        format!(
            "{{\"ok\":true,\"devices\":[{}],\"live\":{{\"keyboardConnected\":{},\"mouseConnected\":{},\"mouseHasPermission\":{}}}}}",
            raw_entries.join(","),
            kb_connected,
            mouse_dev.detected,
            mouse_dev.has_permission
        )
    }
}
