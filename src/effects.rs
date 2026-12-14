use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::hid::{json_escape, HidManager};
use crate::logger::Logger;
use crate::smart::{restore_saved_backlight_pub, send_backlight_packet_pub, RONIN_KEYS};
use crate::storage::Storage;

#[derive(Clone, Debug)]
pub struct EffectState {
    pub active: Option<String>, // None | "matrix_rain" | "fire" | "starlight" | "plasma" | "aurora" | "strobe"
    pub speed: u8,              // 1..=5
}

impl Default for EffectState {
    fn default() -> Self {
        Self {
            active: None,
            speed: 3,
        }
    }
}

pub struct EffectsEngine {
    state: Mutex<EffectState>,
    logger: Logger,
}

impl EffectsEngine {
    pub fn new(logger: Logger) -> Self {
        Self {
            state: Mutex::new(EffectState::default()),
            logger,
        }
    }

    pub fn get(&self) -> EffectState {
        self.state.lock().unwrap().clone()
    }

    pub fn set(&self, effect: Option<String>, speed: Option<u8>) -> EffectState {
        let mut guard = self.state.lock().unwrap();
        guard.active = effect.filter(|s| !s.is_empty() && s != "none" && s != "off");
        if let Some(sp) = speed {
            guard.speed = sp.clamp(1, 5);
        }
        let snap = guard.clone();
        self.logger.log(
            "EFFECTS",
            &format!(
                "Chroma Studio effect={:?} speed={}",
                snap.active, snap.speed
            ),
        );
        snap
    }

    pub fn status_json(&self) -> String {
        let st = self.get();
        let active_json = match st.active {
            Some(ref s) => format!("\"{}\"", json_escape(s)),
            None => "null".to_string(),
        };
        format!(
            "{{\"ok\":true,\"active\":{},\"speed\":{}}}",
            active_json, st.speed
        )
    }
}

pub fn spawn_effects_worker(
    engine: Arc<EffectsEngine>,
    hid: Arc<HidManager>,
    storage: Arc<Storage>,
    logger: Logger,
    shutdown: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        let mut was_running = false;
        let mut tick: u64 = 0;
        let mut drops = [0.0f32; 16];
        let mut drop_speeds = [0.0f32; 16];
        let mut rng: u32 = 0x5A17_C301;

        for c in 0..16 {
            rng = xorshift(rng);
            drops[c] = ((rng % 60) as f32) / 10.0;
            drop_speeds[c] = 0.25 + ((rng >> 8) % 35) as f32 / 100.0;
        }

        while !shutdown.load(Ordering::Relaxed) {
            let st = engine.get();
            let Some(mode) = st.active else {
                if was_running {
                    was_running = false;
                    restore_saved_backlight_pub(&hid, &storage, &logger);
                }
                thread::sleep(Duration::from_millis(250));
                continue;
            };

            if !was_running {
                was_running = true;
                // Put keyboard into custom per-key RGB mode (23) once
                let _ = send_backlight_packet_pub(&hid, 23, 5, 3, 0, 7);
            }

            let speed_mul = 0.45 + (st.speed as f32) * 0.28;
            let t = (tick as f32) * 0.14 * speed_mul;
            let mut buf = [0u8; 324];

            match mode.as_str() {
                "matrix_rain" => {
                    for c in 0..16 {
                        drops[c] += drop_speeds[c] * speed_mul;
                        if drops[c] > 8.5 {
                            rng = xorshift(rng);
                            drops[c] = -((rng % 25) as f32) / 10.0;
                            drop_speeds[c] = 0.28 + ((rng >> 8) % 38) as f32 / 100.0;
                        }
                    }
                    for &(row, col, idx) in RONIN_KEYS {
                        let c = (col as usize).min(15);
                        let dist = drops[c] - (row as f32);
                        let (r, g, b) = if dist >= 0.0 && dist < 1.0 {
                            (190, 255, 210) // bright head
                        } else if dist >= 1.0 && dist < 4.2 {
                            let fade = (1.0 - (dist - 1.0) / 3.2).max(0.0);
                            (0, (fade * 255.0) as u8, (fade * 55.0) as u8)
                        } else {
                            (0, 12, 4) // subtle dark emerald base
                        };
                        put_rgb(&mut buf, idx, r, g, b);
                    }
                }
                "fire" => {
                    for &(row, col, idx) in RONIN_KEYS {
                        rng = xorshift(rng ^ ((row as u32) << 8) ^ (col as u32));
                        let flicker = ((rng & 0xFF) as f32) / 255.0;
                        let wave = ((col as f32 * 0.55 + t * 1.8).sin() * 0.5 + 0.5) * 0.35;
                        let height = (5 - row) as f32 / 5.0; // 1.0 at bottom, 0.0 at top
                        let heat = (1.0 - height * 0.82 + flicker * 0.32 + wave - 0.15).clamp(0.0, 1.0);
                        let (r, g, b) = if heat > 0.78 {
                            (255, (180.0 + (heat - 0.78) * 320.0).min(255.0) as u8, 40)
                        } else if heat > 0.42 {
                            (255, ((heat - 0.42) / 0.36 * 175.0) as u8, 0)
                        } else {
                            ((heat / 0.42 * 220.0) as u8, 0, 0)
                        };
                        put_rgb(&mut buf, idx, r, g, b);
                    }
                }
                "starlight" => {
                    for &(row, col, idx) in RONIN_KEYS {
                        let phase = (idx as f32) * 1.37 + (row as f32) * 0.9;
                        let twinkle = ((t * 1.2 + phase).sin() * 0.5 + 0.5).powf(4.5);
                        let hue_sel = (idx + col as usize) % 3;
                        let (sr, sg, sb) = match hue_sel {
                            0 => (120.0, 220.0, 255.0),
                            1 => (200.0, 140.0, 255.0),
                            _ => (255.0, 255.0, 255.0),
                        };
                        let r = (10.0 + sr * twinkle).min(255.0) as u8;
                        let g = (12.0 + sg * twinkle).min(255.0) as u8;
                        let b = (30.0 + sb * twinkle).min(255.0) as u8;
                        put_rgb(&mut buf, idx, r, g, b);
                    }
                }
                "plasma" => {
                    for &(row, col, idx) in RONIN_KEYS {
                        let x = col as f32 * 0.38;
                        let y = row as f32 * 0.55;
                        let v = (x + t).sin() + (y - t * 0.8).cos() + ((x + y + t * 0.7) * 0.7).sin();
                        let n = (v / 3.0) * 0.5 + 0.5;
                        let r = (255.0 * n).clamp(0.0, 255.0) as u8;
                        let g = (40.0 + 180.0 * (1.0 - (n - 0.5).abs() * 2.0)).clamp(0.0, 255.0) as u8;
                        let b = (255.0 * (1.0 - n * 0.65)).clamp(0.0, 255.0) as u8;
                        put_rgb(&mut buf, idx, r, g, b);
                    }
                }
                "aurora" => {
                    for &(row, col, idx) in RONIN_KEYS {
                        let wave = ((col as f32 * 0.32 - t * 0.9) + (row as f32 * 0.45).sin()).sin() * 0.5 + 0.5;
                        let r = (35.0 + 135.0 * (1.0 - wave)).clamp(0.0, 255.0) as u8;
                        let g = (60.0 + 195.0 * wave).clamp(0.0, 255.0) as u8;
                        let b = (140.0 + 115.0 * (0.5 + 0.5 * (t + col as f32 * 0.2).cos())).clamp(0.0, 255.0) as u8;
                        put_rgb(&mut buf, idx, r, g, b);
                    }
                }
                "strobe" => {
                    let phase = ((tick / (6u64.saturating_sub(st.speed as u64).max(1))) % 4) as u8;
                    for &(_, col, idx) in RONIN_KEYS {
                        let left = col < 7;
                        let (r, g, b) = match (left, phase) {
                            (true, 0) | (true, 2) => (255, 15, 25),
                            (false, 1) | (false, 3) => (20, 120, 255),
                            _ => (8, 8, 16),
                        };
                        put_rgb(&mut buf, idx, r, g, b);
                    }
                }
                _ => {}
            }

            // Stream single-pass per-key RGB frame
            let mut init_pkt = [0u8; 64];
            init_pkt[0..5].copy_from_slice(&[0xAA, 0x55, 0xCC, 0x33, 0x0B]);
            if hid.send_oneshot_report(&init_pkt).is_ok() {
                for chunk in 0..6 {
                    let mut pkt = [0u8; 64];
                    pkt[0..5].copy_from_slice(&[0xAA, 0x55, 0xCC, 0x33, 0xF6 + chunk as u8]);
                    let off = chunk * 54;
                    pkt[5..5 + 54].copy_from_slice(&buf[off..off + 54]);
                    let _ = hid.send_oneshot_report(&pkt);
                }
            }

            tick = tick.wrapping_add(1);
            thread::sleep(Duration::from_millis(95));
        }
    });
}

fn put_rgb(buf: &mut [u8; 324], idx: usize, r: u8, g: u8, b: u8) {
    let base = idx * 3;
    if base + 2 < buf.len() {
        buf[base] = r;
        buf[base + 1] = g;
        buf[base + 2] = b;
    }
}

fn xorshift(mut x: u32) -> u32 {
    if x == 0 {
        x = 0x1234_5678;
    }
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    x
}
