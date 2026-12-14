use std::fs;
use std::path::Path;
use std::process::Command;

use crate::hid::HidManager;
use crate::logger::Logger;
use crate::storage::AppRules;

/// Scans `/proc` for running process names & command lines with zero-vector short-circuiting.
pub fn find_matching_rule<'a>(rules: &'a AppRules) -> Option<(&'a str, &'a str)> {
    if !rules.enabled || rules.rules.is_empty() {
        return None;
    }

    let needles: Vec<(String, &'a str, &'a str)> = rules
        .rules
        .iter()
        .map(|r| (r.process.to_ascii_lowercase(), r.process.as_str(), r.profile.as_str()))
        .collect();

    let Ok(entries) = fs::read_dir("/proc") else {
        return None;
    };

    for entry in entries.flatten() {
        let name = match entry.file_name().into_string() {
            Ok(n) if n.bytes().all(|b| b.is_ascii_digit()) => n,
            _ => continue,
        };
        let proc_dir = Path::new("/proc").join(&name);

        if let Ok(comm) = fs::read_to_string(proc_dir.join("comm")) {
            let lower = comm.trim().to_ascii_lowercase();
            if !lower.is_empty() {
                for (needle, orig_proc, prof) in &needles {
                    if lower.contains(needle.as_str()) {
                        return Some((*orig_proc, *prof));
                    }
                }
            }
        }

        if let Ok(cmdline) = fs::read(proc_dir.join("cmdline")) {
            if !cmdline.is_empty() {
                let text: String = cmdline
                    .iter()
                    .map(|&b| if b == 0 { ' ' } else { (b as char).to_ascii_lowercase() })
                    .collect();
                for (needle, orig_proc, prof) in &needles {
                    if text.contains(needle.as_str()) {
                        return Some((*orig_proc, *prof));
                    }
                }
            }
        }
    }
    None
}

/// Applies a saved profile's backlight settings directly over HID (for headless / tray mode).
pub fn apply_profile_direct_hid(
    hid: &HidManager,
    backup_json: &str,
    profile_key: &str,
    logger: &Logger,
) -> Result<String, String> {
    let (prof_name, mode, brightness, speed, direction, color_index) =
        extract_profile_backlight(backup_json, profile_key)
            .ok_or_else(|| format!("Profile '{}' not found in latest backup", profile_key))?;

    let mut pkt = [0u8; 64];
    pkt[0] = 0xAA;
    pkt[1] = 0x55;
    pkt[2] = 0xCC;
    pkt[3] = 0x33;

    if mode == 21 {
        // Light Off
        pkt[4] = 0x05;
        pkt[5] = 1;
    } else if mode == 128 {
        pkt[4] = 0x07;
        pkt[5] = 170;
    } else {
        pkt[4] = 0x07;
        pkt[5] = mode.saturating_sub(1);
        pkt[6] = brightness.saturating_sub(1);
        pkt[7] = speed.saturating_sub(1);
        pkt[8] = if direction != 0 { 1 } else { 0 };
        pkt[9] = color_index;
    }

    hid.send_oneshot_report(&pkt)?;
    logger.log(
        "WATCHER",
        &format!(
            "Applied profile '{}' ({}) directly via HID: mode={} bright={} speed={} color={}",
            prof_name, profile_key, mode, brightness, speed, color_index
        ),
    );
    Ok(prof_name)
}

/// Extracts `(name, mode, brightness, speed, direction, colorIndex)` for a given profile key
/// from the saved `latest.json` backup structure, falling back to sensible presets for built-in profiles.
fn extract_profile_backlight(
    json: &str,
    profile_key: &str,
) -> Option<(String, u8, u8, u8, u8, u8)> {
    let profiles_idx = json.find("\"profiles\"")?;
    let after_profiles = &json[profiles_idx..];
    let key_needle = format!("\"{}\"", profile_key);
    let key_pos = after_profiles.find(&key_needle)?;
    let from_key = &after_profiles[key_pos + key_needle.len()..];
    let obj_start = from_key.find('{')?;
    let slice = extract_balanced_object(&from_key[obj_start..])?;

    let name = crate::json::get_string(slice, "name").unwrap_or_else(|| profile_key.to_string());
    if let Some(bl_pos) = slice.find("\"backlight\"") {
        let bl_from = &slice[bl_pos..];
        if let Some(bl_obj_start) = bl_from.find('{') {
            if let Some(bl_slice) = extract_balanced_object(&bl_from[bl_obj_start..]) {
                let mode = crate::json::get_u64(bl_slice, "mode").unwrap_or(1) as u8;
                let brightness = crate::json::get_u64(bl_slice, "brightness").unwrap_or(5) as u8;
                let speed = crate::json::get_u64(bl_slice, "speed").unwrap_or(3) as u8;
                let direction = crate::json::get_u64(bl_slice, "direction").unwrap_or(0) as u8;
                let color_index = crate::json::get_u64(bl_slice, "colorIndex").unwrap_or(7) as u8;
                return Some((name, mode, brightness, speed, direction, color_index));
            }
        }
    }

    // Fallback presets for built-in profiles that haven't been customized yet
    let (mode, brightness, speed, direction, color_index) = match profile_key {
        "gaming" => (3, 5, 4, 0, 0), // Ripple, max brightness, fast, red
        "night" => (8, 2, 2, 0, 5),  // Breathing, dim, slow, cyan
        _ => (1, 5, 3, 0, 7),        // Flow, max brightness, medium, multicolor
    };
    Some((name, mode, brightness, speed, direction, color_index))
}

fn extract_balanced_object(s: &str) -> Option<&str> {
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escaped = false;
    for (idx, c) in s.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&s[..=idx]);
                }
            }
            _ => {}
        }
    }
    None
}

pub fn send_desktop_notification(title: &str, body: &str, icon_path: Option<&Path>) {
    let mut cmd = Command::new("notify-send");
    cmd.arg("-a").arg("KBM Driver");
    if let Some(icon) = icon_path {
        if icon.is_file() {
            cmd.arg("-i").arg(icon);
        }
    }
    cmd.arg(title).arg(body);
    let _ = cmd.spawn();
}
