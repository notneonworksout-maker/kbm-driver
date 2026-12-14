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
                "Chroma FX Studio effect={:?} speed={}",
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
                .log("EFFECTS", "Stopped Chroma FX Studio effect (switched to hardware mode)");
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
        let mut phase: f32 = 0.0;
        let mut drops = [0.0f32; 16];
        let mut drop_speeds = [0.0f32; 16];
        let mut smooth_buf = [0.0f32; 324];
        let mut glitch_col: usize = 99;
        let mut glitch_ttl: u8 = 0;
        let mut rng: u32 = 0x5A17_C301;
        let mut tick: u64 = 0;

        for c in 0..16 {
            rng = xorshift(rng);
            drops[c] = ((rng % 60) as f32) / 10.0;
            drop_speeds[c] = 0.14 + ((rng >> 8) % 18) as f32 / 100.0;
        }

        while !shutdown.load(Ordering::Relaxed) {
            let st = engine.get();
            let Some(mode) = st.active else {
                if was_running {
                    was_running = false;
                    smooth_buf.fill(0.0);
                    restore_saved_backlight_pub(&hid, &storage, &logger);
                }
                thread::sleep(Duration::from_millis(180));
                continue;
            };

            if !was_running {
                was_running = true;
                smooth_buf.fill(0.0);
                phase = 0.0;
                // Enter custom per-key RGB mode (23) + init channel ONCE (never spam 0x0B per frame!)
                let _ = send_backlight_packet_pub(&hid, 23, 5, 3, 0, 7);
                thread::sleep(Duration::from_millis(35));
                let mut init_pkt = [0u8; 64];
                init_pkt[0..5].copy_from_slice(&[0xAA, 0x55, 0xCC, 0x33, 0x0B]);
                let _ = hid.send_oneshot_report_quiet(&init_pkt);
                thread::sleep(Duration::from_millis(15));
            }

            // Wide, unmistakable speed curve (Level 1 = ultra-slow chill, Level 5 = fast & energetic)
            let speed_mul: f32 = match st.speed {
                1 => 0.18,
                2 => 0.42,
                3 => 0.85,
                4 => 1.65,
                _ => 3.00,
            };

            // Advance continuous phase smoothly (no jumps when changing speed!)
            phase += 0.065 * speed_mul;
            let t = phase;
            let mut target = [0u8; 324];

            // Color interpolation factor: silky smooth transitions between colors
            let alpha: f32 = match mode.as_str() {
                "fire" | "starlight" | "plasma" | "aurora" => 0.22,
                "blackwall" => 0.30,
                "matrix_rain" => 0.50,
                _ => 1.0,
            };

            match mode.as_str() {
                "matrix_rain" => {
                    for c in 0..16 {
                        drops[c] += drop_speeds[c] * speed_mul;
                        if drops[c] > 8.5 {
                            rng = xorshift(rng);
                            drops[c] = -((rng % 30) as f32) / 10.0;
                            drop_speeds[c] = 0.15 + ((rng >> 8) % 20) as f32 / 100.0;
                        }
                    }
                    for &(row, col, idx) in RONIN_KEYS {
                        let c = (col as usize).min(15);
                        let dist = drops[c] - (row as f32);
                        let (r, g, b) = if dist >= 0.0 && dist < 1.0 {
                            (185, 255, 200)
                        } else if dist >= 1.0 && dist < 4.5 {
                            let fade = (1.0 - (dist - 1.0) / 3.5).max(0.0);
                            (0, (fade * 245.0) as u8, (fade * 40.0) as u8)
                        } else {
                            (0, 14, 4)
                        };
                        put_rgb(&mut target, idx, r, g, b);
                    }
                }
                "fire" => {
                    // Smooth rolling lava/ember gradient (deep crimson -> burnt orange -> warm gold, ZERO random strobe)
                    for &(row, col, idx) in RONIN_KEYS {
                        let x = col as f32 * 0.42;
                        let y = (row as f32) / 5.0; // 0.0 top -> 1.0 bottom
                        let w1 = (x + t * 1.1).sin() * 0.5 + 0.5;
                        let w2 = (x * 1.7 - t * 0.75 + y * 2.1).cos() * 0.5 + 0.5;
                        let heat = (y * 0.65 + (w1 * 0.6 + w2 * 0.4) * 0.42).clamp(0.0, 1.0);
                        let (r, g, b) = lerp_rgb3(
                            (120, 8, 0),    // deep ember red (always softly lit, never flashes black)
                            (255, 75, 0),   // vivid flame orange
                            (255, 200, 30), // warm gold core
                            heat,
                        );
                        put_rgb(&mut target, idx, r, g, b);
                    }
                }
                "starlight" => {
                    // Serene midnight blue/violet gradient with slow-breathing star highlights
                    for &(row, col, idx) in RONIN_KEYS {
                        let p = (idx as f32) * 1.73 + (row as f32) * 0.91;
                        let glow = ((t * 0.7 + p).sin() * 0.5 + 0.5).powf(3.2);
                        let base = (16, 18, 55); // soft midnight indigo base (never flashes off)
                        let star = match (idx + col as usize) % 3 {
                            0 => (110, 225, 255),
                            1 => (205, 140, 255),
                            _ => (255, 248, 235),
                        };
                        let (r, g, b) = lerp_rgb2(base, star, glow);
                        put_rgb(&mut target, idx, r, g, b);
                    }
                }
                "plasma" => {
                    // Silky Cyberpunk gradient: Electric Cyan -> Deep Violet -> Neon Magenta
                    for &(row, col, idx) in RONIN_KEYS {
                        let x = col as f32 * 0.25;
                        let y = row as f32 * 0.35;
                        let wave = ((x - t) + (y + t * 0.5).sin() * 0.85).sin() * 0.5 + 0.5;
                        let (r, g, b) = lerp_rgb3(
                            (0, 220, 255),  // electric cyan
                            (130, 40, 255), // neon violet
                            (255, 20, 140), // hot magenta
                            wave,
                        );
                        put_rgb(&mut target, idx, r, g, b);
                    }
                }
                "aurora" => {
                    // Smooth northern lights: Deep Teal -> Emerald -> Soft Violet
                    for &(row, col, idx) in RONIN_KEYS {
                        let wave = ((col as f32 * 0.22 - t * 0.8) + (row as f32 * 0.35).sin() * 0.7).sin() * 0.5 + 0.5;
                        let (r, g, b) = lerp_rgb3(
                            (15, 160, 190), // arctic teal
                            (20, 245, 130), // emerald aurora
                            (135, 65, 255), // violet curtain
                            wave,
                        );
                        put_rgb(&mut target, idx, r, g, b);
                    }
                }
                "blackwall" => {
                    // Cyberpunk 2077 Blackwall: STRICTLY pure crimson/red & dark void (ZERO blue, ZERO green!)
                    if glitch_ttl == 0 {
                        rng = xorshift(rng);
                        if (rng % 18) == 0 {
                            glitch_col = ((rng >> 8) % 14) as usize;
                            glitch_ttl = 3;
                        }
                    } else {
                        glitch_ttl -= 1;
                    }

                    for &(row, col, idx) in RONIN_KEYS {
                        let barrier = ((col as f32 * 0.30 - t * 0.9) + (row as f32 * 0.50).cos() * 0.55).sin() * 0.5 + 0.5;
                        let pulse = barrier.powf(2.0);
                        let is_vein = glitch_ttl > 0 && (col as usize) == glitch_col;
                        let red = if is_vein {
                            255u8
                        } else {
                            (28.0 + pulse * 215.0).clamp(0.0, 245.0) as u8
                        };
                        // Strictly (red, 0, 0) so ZERO blue can ever appear on WASD or any key
                        put_rgb(&mut target, idx, red, 0, 0);
                    }
                }
                "strobe" => {
                    let period = (12u64.saturating_sub(st.speed as u64 * 2)).max(2);
                    let ph = ((tick / period) % 2) as u8;
                    for &(_, col, idx) in RONIN_KEYS {
                        let left = col < 7;
                        let (r, g, b) = if (left && ph == 0) || (!left && ph == 1) {
                            (255, 15, 20)
                        } else {
                            (15, 110, 255)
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

            // Stream the 6 RGB chunks (0xF6..0xFB) with 6ms pacing so 2.4GHz RF never drops or scrambles channels
            for chunk in 0..6 {
                let mut pkt = [0u8; 64];
                pkt[0..5].copy_from_slice(&[0xAA, 0x55, 0xCC, 0x33, 0xF6 + chunk as u8]);
                let off = chunk * 54;
                pkt[5..5 + 54].copy_from_slice(&out_buf[off..off + 54]);
                if hid.send_oneshot_report_quiet(&pkt).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(6));
            }

            tick = tick.wrapping_add(1);
            thread::sleep(Duration::from_millis(45));
        }
    });
}

fn lerp_rgb2(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    (
        (a.0 as f32 + (b.0 as f32 - a.0 as f32) * t).round() as u8,
        (a.1 as f32 + (b.1 as f32 - a.1 as f32) * t).round() as u8,
        (a.2 as f32 + (b.2 as f32 - a.2 as f32) * t).round() as u8,
    )
}

fn lerp_rgb3(a: (u8, u8, u8), b: (u8, u8, u8), c: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        lerp_rgb2(a, b, t * 2.0)
    } else {
        lerp_rgb2(b, c, (t - 0.5) * 2.0)
    }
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
