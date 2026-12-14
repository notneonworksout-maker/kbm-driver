use std::f32::consts::PI;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::hid::HidManager;
use crate::logger::Logger;
use crate::storage::Storage;
use crate::watcher;

#[derive(Clone, Debug)]
pub struct SmartConfig {
    pub battery_saver: bool,
    pub battery_threshold: u8,
    pub low_battery_alerts: bool,
    pub lock_screen_sync: bool,
    pub audio_visualizer: bool,
    pub audio_gain: u8,
    pub audio_palette: String,
    pub autostart: bool,
}

impl Default for SmartConfig {
    fn default() -> Self {
        Self {
            battery_saver: true,
            battery_threshold: 25,
            low_battery_alerts: true,
            lock_screen_sync: true,
            audio_visualizer: false,
            audio_gain: 38,
            audio_palette: "neon".to_string(),
            autostart: autostart_path().map(|p| p.is_file()).unwrap_or(false),
        }
    }
}

impl SmartConfig {
    pub fn to_json(&self) -> String {
        format!(
            concat!(
                "{{",
                "\"batterySaver\":{},",
                "\"batteryThreshold\":{},",
                "\"lowBatteryAlerts\":{},",
                "\"lockScreenSync\":{},",
                "\"audioVisualizer\":{},",
                "\"audioGain\":{},",
                "\"audioPalette\":\"{}\",",
                "\"autostart\":{}",
                "}}"
            ),
            self.battery_saver,
            self.battery_threshold,
            self.low_battery_alerts,
            self.lock_screen_sync,
            self.audio_visualizer,
            self.audio_gain,
            crate::hid::json_escape(&self.audio_palette),
            self.autostart,
        )
    }
}

pub struct SmartManager {
    config_path: PathBuf,
    exe_path: PathBuf,
    icon_path: PathBuf,
    logger: Logger,
    cfg: Mutex<SmartConfig>,
}

impl SmartManager {
    pub fn new(app_root: &Path, web_dir: &Path, logger: Logger) -> Self {
        let config_path = app_root.join("smart-config.json");
        let exe_path = std::env::current_exe()
            .unwrap_or_else(|_| app_root.join("target/release/evofox-ronin-app"));
        let icon_path = web_dir.join("assets").join("kbm-icon-192.png");

        let mut initial = fs::read_to_string(&config_path)
            .ok()
            .map(|s| parse_smart_json(&s))
            .unwrap_or_default();
        initial.autostart = autostart_path().map(|p| p.is_file()).unwrap_or(false);

        Self {
            config_path,
            exe_path,
            icon_path,
            logger,
            cfg: Mutex::new(initial),
        }
    }

    pub fn get(&self) -> SmartConfig {
        let mut c = self.cfg.lock().unwrap().clone();
        c.autostart = autostart_path().map(|p| p.is_file()).unwrap_or(false);
        c
    }

    pub fn update(&self, raw_json: &str) -> Result<SmartConfig, String> {
        let parsed = parse_smart_json(raw_json);
        self.apply_autostart(parsed.autostart)?;
        let serialized = parsed.to_json();
        fs::write(&self.config_path, serialized.as_bytes())
            .map_err(|e| format!("Failed to save smart-config.json: {}", e))?;
        *self.cfg.lock().unwrap() = parsed.clone();
        self.logger.log(
            "SMART",
            &format!(
                "Updated smart config: batterySaver={} ({}%) alerts={} lockSync={} audioViz={} autostart={}",
                parsed.battery_saver,
                parsed.battery_threshold,
                parsed.low_battery_alerts,
                parsed.lock_screen_sync,
                parsed.audio_visualizer,
                parsed.autostart
            ),
        );
        Ok(parsed)
    }

    fn apply_autostart(&self, enable: bool) -> Result<(), String> {
        let Some(path) = autostart_path() else {
            return Err("HOME directory not set".to_string());
        };
        if enable {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create autostart dir: {}", e))?;
            }
            let content = format!(
                "[Desktop Entry]\n\
                 Type=Application\n\
                 Name=KBM Driver Tray\n\
                 Comment=KBM Driver background tray & smart automation\n\
                 Exec={} --tray\n\
                 Icon={}\n\
                 Terminal=false\n\
                 X-GNOME-Autostart-enabled=true\n",
                self.exe_path.display(),
                self.icon_path.display()
            );
            fs::write(&path, content.as_bytes())
                .map_err(|e| format!("Failed to write autostart entry: {}", e))?;
            self.logger
                .log("SMART", &format!("Enabled autostart: {}", path.display()));
        } else if path.is_file() {
            fs::remove_file(&path)
                .map_err(|e| format!("Failed to remove autostart entry: {}", e))?;
            self.logger
                .log("SMART", &format!("Disabled autostart: {}", path.display()));
        }
        Ok(())
    }

    pub fn icon_path(&self) -> &Path {
        &self.icon_path
    }
}

fn autostart_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("autostart")
            .join("evofox-ronin-tray.desktop"),
    )
}

fn parse_smart_json(s: &str) -> SmartConfig {
    let mut cfg = SmartConfig::default();
    if let Some(v) = json_bool(s, "batterySaver") {
        cfg.battery_saver = v;
    }
    if let Some(v) = crate::json::get_u64(s, "batteryThreshold") {
        cfg.battery_threshold = (v.clamp(10, 50)) as u8;
    }
    if let Some(v) = json_bool(s, "lowBatteryAlerts") {
        cfg.low_battery_alerts = v;
    }
    if let Some(v) = json_bool(s, "lockScreenSync") {
        cfg.lock_screen_sync = v;
    }
    if let Some(v) = json_bool(s, "audioVisualizer") {
        cfg.audio_visualizer = v;
    }
    if let Some(v) = crate::json::get_u64(s, "audioGain") {
        cfg.audio_gain = (v.clamp(10, 100)) as u8;
    }
    if let Some(v) = crate::json::get_string(s, "audioPalette") {
        if !v.is_empty() {
            cfg.audio_palette = v;
        }
    }
    if let Some(v) = json_bool(s, "autostart") {
        cfg.autostart = v;
    }
    cfg
}

fn json_bool(json: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{}\"", key);
    let pos = json.find(&needle)?;
    let after = &json[pos + needle.len()..];
    let colon = after.find(':')?;
    let val = after[colon + 1..].trim_start();
    if val.starts_with("true") {
        Some(true)
    } else if val.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

/// Spawns all 3 smart background workers:
/// 1) Battery Saver + Low-Battery Desktop Alerts
/// 2) GNOME Screen-Lock / AFK Lighting Sync
/// 3) On-demand Live Audio Visualizer (only spawns `parec` when toggled ON)
pub fn spawn_smart_workers(
    smart: Arc<SmartManager>,
    hid: Arc<HidManager>,
    storage: Arc<Storage>,
    logger: Logger,
    shutdown: Arc<AtomicBool>,
) {
    // 1. Battery Saver + Low-Battery Alerts (checks every 45s)
    {
        let smart = smart.clone();
        let hid = hid.clone();
        let storage = storage.clone();
        let logger = logger.clone();
        let shutdown = shutdown.clone();
        thread::spawn(move || {
            let mut warned_20 = false;
            let mut warned_10 = false;
            let mut saver_dimmed = false;

            while !shutdown.load(Ordering::Relaxed) {
                for _ in 0..45 {
                    if shutdown.load(Ordering::Relaxed) {
                        return;
                    }
                    thread::sleep(Duration::from_secs(1));
                }

                let cfg = smart.get();
                if !cfg.battery_saver && !cfg.low_battery_alerts {
                    continue;
                }

                let snap = hid.query_live_status(false);
                if !snap.connected || !snap.is_online {
                    continue;
                }

                // Reset alerts & restore brightness when plugged into USB or charged above threshold
                if snap.mode == "USB" || snap.is_charging || snap.battery > cfg.battery_threshold + 5 {
                    warned_20 = false;
                    warned_10 = false;
                    if saver_dimmed {
                        saver_dimmed = false;
                        logger.log("SMART", "Battery recovered / USB connected -> restoring saved lighting");
                        restore_saved_backlight(&hid, &storage, &logger);
                    }
                    continue;
                }

                // Low-battery alerts on 2.4GHz
                if cfg.low_battery_alerts {
                    if snap.battery <= 10 && !warned_10 {
                        warned_10 = true;
                        warned_20 = true;
                        logger.log("SMART", &format!("Critical battery alert: {}%", snap.battery));
                        watcher::send_desktop_notification(
                            "EvoFox Ronin — Critical Battery",
                            &format!("Keyboard battery is at {}%. Plug in USB-C soon.", snap.battery),
                            Some(smart.icon_path()),
                        );
                    } else if snap.battery <= 20 && !warned_20 {
                        warned_20 = true;
                        logger.log("SMART", &format!("Low battery alert: {}%", snap.battery));
                        watcher::send_desktop_notification(
                            "EvoFox Ronin — Low Battery",
                            &format!("Keyboard battery is at {}%.", snap.battery),
                            Some(smart.icon_path()),
                        );
                    }
                }

                // Smart Battery Saver: auto-dim brightness to Level 1
                if cfg.battery_saver && snap.battery <= cfg.battery_threshold && !saver_dimmed {
                    saver_dimmed = true;
                    let (mode, _, speed, dir, color) = read_saved_backlight(&storage);
                    if mode != 21 {
                        let _ = send_backlight_packet(&hid, mode, 1, speed, dir, color);
                        logger.log(
                            "SMART",
                            &format!(
                                "Battery Saver active ({}% <= {}%) -> dimmed brightness to Level 1",
                                snap.battery, cfg.battery_threshold
                            ),
                        );
                        watcher::send_desktop_notification(
                            "EvoFox Ronin — Battery Saver",
                            &format!("Battery at {}%. Dimmed keyboard RGB to save power.", snap.battery),
                            Some(smart.icon_path()),
                        );
                    }
                }
            }
        });
    }

    // 2. GNOME Screen-Lock / AFK Lighting Sync (event-driven via gdbus monitor)
    {
        let smart = smart.clone();
        let hid = hid.clone();
        let storage = storage.clone();
        let logger = logger.clone();
        let shutdown = shutdown.clone();
        thread::spawn(move || {
            let Ok(mut child) = Command::new("gdbus")
                .args([
                    "monitor",
                    "--session",
                    "--dest",
                    "org.gnome.ScreenSaver",
                    "--object-path",
                    "/org/gnome/ScreenSaver",
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            else {
                logger.warn("SMART: gdbus not available; lock-screen lighting sync disabled");
                return;
            };

            let Some(stdout) = child.stdout.take() else {
                let _ = child.kill();
                return;
            };

            let reader = BufReader::new(stdout);
            let mut dimmed_for_lock = false;

            for line in reader.lines().map_while(Result::ok) {
                if shutdown.load(Ordering::Relaxed) {
                    break;
                }
                if !smart.get().lock_screen_sync {
                    continue;
                }
                if line.contains("ActiveChanged") && line.contains("(true,)") {
                    if !dimmed_for_lock {
                        dimmed_for_lock = true;
                        let mut pkt = [0u8; 64];
                        pkt[0] = 0xAA;
                        pkt[1] = 0x55;
                        pkt[2] = 0xCC;
                        pkt[3] = 0x33;
                        pkt[4] = 0x05;
                        pkt[5] = 1;
                        if hid.send_oneshot_report(&pkt).is_ok() {
                            logger.log("SMART", "Screen locked -> turned keyboard RGB off");
                        }
                    }
                } else if line.contains("ActiveChanged") && line.contains("(false,)") {
                    if dimmed_for_lock {
                        dimmed_for_lock = false;
                        restore_saved_backlight(&hid, &storage, &logger);
                        logger.log("SMART", "Screen unlocked -> restored keyboard RGB");
                    }
                }
            }
            let _ = child.kill();
        });
    }

    // 3. On-demand Live Audio Visualizer (runs ONLY when audioVisualizer == true)
    {
        let smart = smart.clone();
        let hid = hid.clone();
        let storage = storage.clone();
        let logger = logger.clone();
        let shutdown = shutdown.clone();
        thread::spawn(move || {
            let mut was_running = false;
            while !shutdown.load(Ordering::Relaxed) {
                if !smart.get().audio_visualizer {
                    if was_running {
                        was_running = false;
                        restore_saved_backlight(&hid, &storage, &logger);
                        logger.log("SMART", "Audio Visualizer stopped -> restored backlight");
                    }
                    thread::sleep(Duration::from_millis(500));
                    continue;
                }

                was_running = true;
                run_audio_visualizer_loop(&smart, &hid, &logger, &shutdown);
                thread::sleep(Duration::from_millis(500));
            }
        });
    }
}

// Ronin 75% key matrix: (row 0..5, col 0..15, hardware LED index)
pub const RONIN_KEYS: &[(u8, u8, usize)] = &[
    (0,0,15),(0,1,14),(0,2,13),(0,3,12),(0,4,11),(0,5,10),(0,6,9),(0,7,8),(0,8,7),(0,9,6),(0,10,5),(0,11,4),(0,12,3),(0,13,43),
    (1,0,16),(1,1,17),(1,2,18),(1,3,19),(1,4,20),(1,5,21),(1,6,22),(1,7,23),(1,8,24),(1,9,25),(1,10,26),(1,11,27),(1,12,28),(1,13,29),
    (2,0,57),(2,1,56),(2,2,55),(2,3,54),(2,4,53),(2,5,52),(2,6,51),(2,7,50),(2,8,49),(2,9,48),(2,10,47),(2,11,46),(2,12,45),(2,13,44),
    (3,0,58),(3,1,59),(3,2,60),(3,3,61),(3,4,62),(3,5,63),(3,6,64),(3,7,65),(3,8,66),(3,9,67),(3,10,68),(3,11,69),(3,12,70),(3,13,32),
    (4,0,90),(4,1,89),(4,2,88),(4,3,87),(4,4,86),(4,5,85),(4,6,84),(4,7,83),(4,8,82),(4,9,81),(4,10,80),(4,11,79),(4,12,78),(4,13,41),
    (5,0,91),(5,1,92),(5,2,93),(5,3,94),(5,4,95),(5,5,97),(5,8,99),(5,9,100),(5,10,101),
];

fn run_audio_visualizer_loop(
    smart: &SmartManager,
    hid: &HidManager,
    logger: &Logger,
    shutdown: &AtomicBool,
) {
    let sink = Command::new("pactl")
        .arg("get-default-sink")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    let mut cmd = Command::new("parec");
    cmd.args(["--format=s16le", "--rate=16000", "--channels=1", "--latency-msec=80"]);
    if !sink.is_empty() {
        cmd.arg(format!("--device={}.monitor", sink));
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::null());

    let Ok(mut child) = cmd.spawn() else {
        logger.warn("SMART: failed to start parec for Audio Visualizer");
        return;
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        return;
    };

    logger.log("SMART", &format!("Audio Visualizer started (source: {}.monitor)", sink));

    // Switch keyboard to custom per-key RGB mode (23) once
    let _ = send_backlight_packet(hid, 23, 5, 3, 0, 7);

    // 8 frequency bands (Hz) mapped across columns 0..13
    const BAND_FREQS: [f32; 8] = [60.0, 120.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 6500.0];
    const SAMPLES: usize = 1600; // 100ms @ 16kHz (~10 FPS)
    let mut raw = vec![0u8; SAMPLES * 2];
    let mut smoothed = [0.0f32; 8];

    while !shutdown.load(Ordering::Relaxed) && smart.get().audio_visualizer {
        if stdout.read_exact(&mut raw).is_err() {
            break;
        }

        // Convert s16le -> normalized floats
        let mut samples = [0.0f32; SAMPLES];
        for i in 0..SAMPLES {
            let s = i16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]);
            samples[i] = (s as f32) / 32768.0;
        }

        let cur_cfg = smart.get();
        let gain = cur_cfg.audio_gain as f32;
        let palette = cur_cfg.audio_palette.as_str();

        // Goertzel energy per band
        for (b, &freq) in BAND_FREQS.iter().enumerate() {
            let coeff = 2.0 * (2.0 * PI * freq / 16000.0).cos();
            let mut s1 = 0.0f32;
            let mut s2 = 0.0f32;
            for &x in &samples {
                let s0 = x + coeff * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            let power = (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0).sqrt() / (SAMPLES as f32);
            let level = (power * gain).clamp(0.0, 1.0);
            smoothed[b] = smoothed[b] * 0.45 + level * 0.55;
        }

        // Paint vertical bars onto 324-byte RGB buffer
        let mut color_buf = [0u8; 324]; // 6 * 54 bytes
        for &(row, col, idx) in RONIN_KEYS {
            let band = ((col as usize) * 8 / 14).min(7);
            let height = smoothed[band] * 6.0;
            let row_from_bottom = (5 - row) as f32;
            if row_from_bottom < height {
                let (r, g, b) = audio_palette_color(palette, row);
                let base = idx * 3;
                if base + 2 < color_buf.len() {
                    color_buf[base] = r;
                    color_buf[base + 1] = g;
                    color_buf[base + 2] = b;
                }
            }
        }

        // Stream single-pass custom RGB frame quietly (no per-frame log spam)
        let mut init_pkt = [0u8; 64];
        init_pkt[0..5].copy_from_slice(&[0xAA, 0x55, 0xCC, 0x33, 0x0B]);
        if hid.send_oneshot_report_quiet(&init_pkt).is_err() {
            thread::sleep(Duration::from_millis(250));
            continue;
        }
        for chunk in 0..6 {
            let mut pkt = [0u8; 64];
            pkt[0..5].copy_from_slice(&[0xAA, 0x55, 0xCC, 0x33, 0xF6 + chunk as u8]);
            let off = chunk * 54;
            pkt[5..5 + 54].copy_from_slice(&color_buf[off..off + 54]);
            let _ = hid.send_oneshot_report_quiet(&pkt);
        }
    }

    let _ = child.kill();
    let _ = child.wait();
}

fn audio_palette_color(palette: &str, row: u8) -> (u8, u8, u8) {
    match palette {
        "lime" => match row {
            0 => (255, 255, 255),
            1 => (214, 255, 54),
            2 => (150, 240, 40),
            3 => (70, 210, 60),
            _ => (20, 140, 50),
        },
        "cyan" => match row {
            0 => (255, 255, 255),
            1 => (125, 211, 252),
            2 => (56, 189, 248),
            3 => (14, 165, 233),
            _ => (30, 64, 175),
        },
        "crimson" => match row {
            0 => (255, 220, 120),
            1 => (255, 120, 40),
            2 => (255, 60, 80),
            3 => (220, 20, 60),
            _ => (130, 10, 35),
        },
        _ => match row {
            0 => (255, 45, 110),
            1 => (214, 255, 54),
            2 => (56, 220, 248),
            3 => (40, 160, 255),
            _ => (90, 80, 255),
        },
    }
}

fn read_saved_backlight(storage: &Storage) -> (u8, u8, u8, u8, u8) {
    let Some(json) = storage.read_latest_backup() else {
        return (1, 5, 3, 0, 7);
    };
    if let Some(sess_pos) = json.find("\"session\"") {
        let sub = &json[sess_pos..];
        if let Some(bl_pos) = sub.find("\"backlight\"") {
            let bl = &sub[bl_pos..];
            let mode = crate::json::get_u64(bl, "mode").unwrap_or(1) as u8;
            let brightness = crate::json::get_u64(bl, "brightness").unwrap_or(5) as u8;
            let speed = crate::json::get_u64(bl, "speed").unwrap_or(3) as u8;
            let direction = crate::json::get_u64(bl, "direction").unwrap_or(0) as u8;
            let color = crate::json::get_u64(bl, "colorIndex").unwrap_or(7) as u8;
            return (mode, brightness, speed, direction, color);
        }
    }
    (1, 5, 3, 0, 7)
}

pub fn restore_saved_backlight_pub(hid: &HidManager, storage: &Storage, logger: &Logger) {
    restore_saved_backlight(hid, storage, logger);
}

pub fn send_backlight_packet_pub(
    hid: &HidManager,
    mode: u8,
    brightness: u8,
    speed: u8,
    direction: u8,
    color_index: u8,
) -> Result<(), String> {
    send_backlight_packet(hid, mode, brightness, speed, direction, color_index)
}

fn restore_saved_backlight(hid: &HidManager, storage: &Storage, logger: &Logger) {
    let (mode, brightness, speed, dir, color) = read_saved_backlight(storage);
    if let Err(e) = send_backlight_packet(hid, mode, brightness, speed, dir, color) {
        logger.warn(&format!("SMART: failed to restore backlight: {}", e));
    }
}

fn send_backlight_packet(
    hid: &HidManager,
    mode: u8,
    brightness: u8,
    speed: u8,
    direction: u8,
    color_index: u8,
) -> Result<(), String> {
    let mut pkt = [0u8; 64];
    pkt[0..4].copy_from_slice(&[0xAA, 0x55, 0xCC, 0x33]);
    if mode == 21 {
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
    hid.send_oneshot_report(&pkt)
}
