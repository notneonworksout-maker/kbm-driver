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
    pub active: Option<String>, // None | "matrix_rain" | "fire" | "starlight" | "plasma" | "aurora" | "blackwall" | "strobe"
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

    pub fn stop(&self) {
        let mut guard = self.state.lock().unwrap();
        if guard.active.is_some() {
            guard.active = None;
            self.logger
                .log("EFFECTS", "Stopped Chroma Studio effect (switched to hardware mode)");
        }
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
        let mut fire_noise = [0.5f32; 108];
        let mut smooth_buf = [0.0f32; 324];
        let mut glitch_col: usize = 99;
        let mut glitch_ttl: u8 = 0;
        let mut rng: u32 = 0x5A17_C301;

        for c in 0..16 {
            rng = xorshift(rng);
            drops[c] = ((rng % 60) as f32) / 10.0;
            drop_speeds[c] = 0.14 + ((rng >> 8) % 20) as f32 / 100.0;
        }

        while !shutdown.load(Ordering::Relaxed) {
            let st = engine.get();
            let Some(mode) = st.active else {
                if was_running {
                    was_running = false;
                    smooth_buf.fill(0.0);
                    restore_saved_backlight_pub(&hid, &storage, &logger);
                }
                thread::sleep(Duration::from_millis(200));
                continue;
            };

            if !was_running {
                was_running = true;
                smooth_buf.fill(0.0);
                // Put keyboard into custom per-key RGB mode (23) once
                let _ = send_backlight_packet_pub(&hid, 23, 5, 3, 0, 7);
            }

            // Calibrated smooth speed curve: Level 1 = calm ambient, Level 3 = relaxed, Level 5 = lively
            let speed_mul = 0.30 + (st.speed as f32) * 0.22;
            let t = (tick as f32) * 0.045 * speed_mul;
            let mut target = [0u8; 324];

            // Temporal blend factor (smaller = smoother / silkier transitions)
            let alpha: f32 = match mode.as_str() {
                "fire" | "starlight" | "plasma" | "aurora" => 0.18,
                "blackwall" => 0.28,
                "matrix_rain" => 0.45,
                _ => 1.0,
            };

            match mode.as_str() {
                "matrix_rain" => {
                    for c in 0..16 {
                        drops[c] += drop_speeds[c] * speed_mul;
                        if drops[c] > 8.5 {
                            rng = xorshift(rng);
                            drops[c] = -((rng % 30) as f32) / 10.0;
                            drop_speeds[c] = 0.16 + ((rng >> 8) % 22) as f32 / 100.0;
                        }
                    }
                    for &(row, col, idx) in RONIN_KEYS {
                        let c = (col as usize).min(15);
                        let dist = drops[c] - (row as f32);
                        let (r, g, b) = if dist >= 0.0 && dist < 1.0 {
                            (185, 255, 205)
                        } else if dist >= 1.0 && dist < 4.5 {
                            let fade = (1.0 - (dist - 1.0) / 3.5).max(0.0);
                            (0, (fade * 245.0) as u8, (fade * 45.0) as u8)
                        } else {
                            (0, 10, 3)
                        };
                        put_rgb(&mut target, idx, r, g, b);
                    }
                }
                "fire" => {
                    // Gently drift ember noise so fire breathes smoothly instead of strobing
                    for i in 0..fire_noise.len() {
                        if (tick + i as u64) % 4 == 0 {
                            rng = xorshift(rng);
                            let sample = ((rng & 0xFF) as f32) / 255.0;
                            fire_noise[i] = fire_noise[i] * 0.80 + sample * 0.20;
                        }
                    }
                    for &(row, col, idx) in RONIN_KEYS {
                        let n = fire_noise[idx % fire_noise.len()];
                        let swell = ((col as f32 * 0.45 + t * 1.1).sin() * 0.5 + 0.5) * 0.22;
                        let from_top = (row as f32) / 5.0; // 0.0 top, 1.0 bottom
                        let heat = (from_top * 0.78 + n * 0.28 + swell - 0.08).clamp(0.0, 1.0);
                        let (r, g, b) = if heat > 0.80 {
                            (255, (150.0 + (heat - 0.80) * 450.0).min(245.0) as u8, 25)
                        } else if heat > 0.40 {
                            (255, ((heat - 0.40) / 0.40 * 145.0) as u8, 0)
                        } else {
                            ((60.0 + (heat / 0.40) * 195.0) as u8, 0, 0)
                        };
                        put_rgb(&mut target, idx, r, g, b);
                    }
                }
                "starlight" => {
                    for &(row, col, idx) in RONIN_KEYS {
                        let phase = (idx as f32) * 1.91 + (row as f32) * 1.13;
                        let twinkle = ((t * 0.65 + phase).sin() * 0.5 + 0.5).powf(5.0);
                        let hue_sel = (idx + col as usize) % 3;
                        let (sr, sg, sb) = match hue_sel {
                            0 => (110.0, 215.0, 255.0),
                            1 => (190.0, 130.0, 255.0),
                            _ => (255.0, 250.0, 240.0),
                        };
                        let r = (8.0 + sr * twinkle).min(255.0) as u8;
                        let g = (10.0 + sg * twinkle).min(255.0) as u8;
                        let b = (28.0 + sb * twinkle).min(255.0) as u8;
                        put_rgb(&mut target, idx, r, g, b);
                    }
                }
                "plasma" => {
                    // Clean Cyberpunk dual-tone gradient: Electric Cyan (#00E5FF) <-> Neon Magenta (#FF1E8E)
                    for &(row, col, idx) in RONIN_KEYS {
                        let x = col as f32 * 0.28;
                        let y = row as f32 * 0.42;
                        let wave = ((x - t) + (y * 0.7 + t * 0.6).sin() * 0.8).sin() * 0.5 + 0.5;
                        let r = (255.0 * wave).clamp(0.0, 255.0) as u8;
                        let g = (225.0 * (1.0 - wave) + 25.0 * wave).clamp(0.0, 255.0) as u8;
                        let b = (255.0 * (1.0 - wave * 0.42)).clamp(0.0, 255.0) as u8;
                        put_rgb(&mut target, idx, r, g, b);
                    }
                }
                "aurora" => {
                    for &(row, col, idx) in RONIN_KEYS {
                        let wave = ((col as f32 * 0.24 - t * 0.7) + (row as f32 * 0.35).sin() * 0.7).sin() * 0.5 + 0.5;
                        let r = (25.0 + 125.0 * (1.0 - wave)).clamp(0.0, 255.0) as u8;
                        let g = (45.0 + 205.0 * wave).clamp(0.0, 255.0) as u8;
                        let b = (135.0 + 110.0 * (0.5 + 0.5 * (t * 0.5 + col as f32 * 0.18).cos())).clamp(0.0, 255.0) as u8;
                        put_rgb(&mut target, idx, r, g, b);
                    }
                }
                "blackwall" => {
                    // Cyberpunk 2077 Blackwall: dark void with slow creeping crimson barrier + rare scarlet data-breach vein
                    if glitch_ttl == 0 {
                        rng = xorshift(rng);
                        if (rng % 26) == 0 {
                            glitch_col = ((rng >> 8) % 14) as usize;
                            glitch_ttl = 3;
                        }
                    } else {
                        glitch_ttl -= 1;
                    }

                    for &(row, col, idx) in RONIN_KEYS {
                        let barrier = ((col as f32 * 0.35 - t * 0.85) + (row as f32 * 0.55).cos() * 0.6).sin() * 0.5 + 0.5;
                        let pulse = barrier.powf(2.6);
                        let is_vein = glitch_ttl > 0 && (col as usize) == glitch_col;
                        let (r, g, b) = if is_vein {
                            (255, 20, 35) // sharp crimson breach streak
                        } else {
                            let red = (18.0 + pulse * 215.0).clamp(0.0, 240.0) as u8;
                            let blue = (pulse * 18.0) as u8;
                            (red, 0, blue)
                        };
                        put_rgb(&mut target, idx, r, g, b);
                    }
                }
                "strobe" => {
                    let period = (10u64.saturating_sub(st.speed as u64)).max(2);
                    let phase = ((tick / period) % 4) as u8;
                    for &(_, col, idx) in RONIN_KEYS {
                        let left = col < 7;
                        let (r, g, b) = match (left, phase) {
                            (true, 0) | (true, 2) => (255, 15, 25),
                            (false, 1) | (false, 3) => (20, 120, 255),
                            _ => (8, 8, 16),
                        };
                        put_rgb(&mut target, idx, r, g, b);
                    }
                }
                _ => {}
            }

            // Smooth temporal blend between previous and target frame
            let mut out_buf = [0u8; 324];
            for i in 0..324 {
                smooth_buf[i] = smooth_buf[i] * (1.0 - alpha) + (target[i] as f32) * alpha;
                out_buf[i] = smooth_buf[i].round().clamp(0.0, 255.0) as u8;
            }

            // Stream single-pass per-key RGB frame quietly (no per-frame log spam)
            let mut init_pkt = [0u8; 64];
            init_pkt[0..5].copy_from_slice(&[0xAA, 0x55, 0xCC, 0x33, 0x0B]);
            if hid.send_oneshot_report_quiet(&init_pkt).is_ok() {
                for chunk in 0..6 {
                    let mut pkt = [0u8; 64];
                    pkt[0..5].copy_from_slice(&[0xAA, 0x55, 0xCC, 0x33, 0xF6 + chunk as u8]);
                    let off = chunk * 54;
                    pkt[5..5 + 54].copy_from_slice(&out_buf[off..off + 54]);
                    let _ = hid.send_oneshot_report_quiet(&pkt);
                }
            }

            tick = tick.wrapping_add(1);
            thread::sleep(Duration::from_millis(70));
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
