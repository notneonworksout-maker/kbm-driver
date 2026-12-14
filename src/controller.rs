use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::hid::json_escape;
use crate::logger::Logger;

pub const GAMESIR_VID: u16 = 0x3537;
const LED_BANK: u8 = 0x20;
const LED_SLOT: u16 = 1;
const LED_REC_LEN: usize = 0x7C;

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

const POLLIN: i16 = 0x0001;
const POLLERR: i16 = 0x0008;
const POLLHUP: i16 = 0x0010;
const POLLNVAL: i16 = 0x0020;

extern "C" {
    fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
}

#[derive(Clone, Debug)]
pub struct ControllerState {
    pub connected: bool,
    pub device_path: String,
    pub product_name: String,
    pub pid: u16,
    pub battery: u8,
    pub charging: bool,
    pub profile: u8,
    pub lx: u8,
    pub ly: u8,
    pub rx: u8,
    pub ry: u8,
    pub lt: u8,
    pub rt: u8,
    pub dpad: String,
    pub buttons: Vec<String>,
}

impl Default for ControllerState {
    fn default() -> Self {
        Self {
            connected: false,
            device_path: String::new(),
            product_name: "GameSir Cyclone 2".to_string(),
            pid: 0,
            battery: 0,
            charging: false,
            profile: 1,
            lx: 128,
            ly: 128,
            rx: 128,
            ry: 128,
            lt: 0,
            rt: 0,
            dpad: "neutral".to_string(),
            buttons: Vec::new(),
        }
    }
}

impl ControllerState {
    pub fn to_json(&self) -> String {
        let btns: Vec<String> = self
            .buttons
            .iter()
            .map(|b| format!("\"{}\"", json_escape(b)))
            .collect();
        format!(
            concat!(
                "{{",
                "\"ok\":true,",
                "\"connected\":{},",
                "\"devicePath\":\"{}\",",
                "\"productName\":\"{}\",",
                "\"vid\":\"3537\",\"pid\":\"{:04X}\",",
                "\"battery\":{},\"charging\":{},\"profile\":{},",
                "\"lx\":{},\"ly\":{},\"rx\":{},\"ry\":{},",
                "\"lt\":{},\"rt\":{},\"dpad\":\"{}\",",
                "\"buttons\":[{}]",
                "}}"
            ),
            self.connected,
            json_escape(&self.device_path),
            json_escape(&self.product_name),
            self.pid,
            self.battery,
            self.charging,
            self.profile,
            self.lx,
            self.ly,
            self.rx,
            self.ry,
            self.lt,
            self.rt,
            json_escape(&self.dpad),
            btns.join(",")
        )
    }
}

pub struct ControllerManager {
    logger: Logger,
    state: Arc<Mutex<ControllerState>>,
    write_file: Arc<Mutex<Option<File>>>,
    write_seq_lock: Mutex<()>,
}

impl ControllerManager {
    pub fn new(logger: Logger) -> Self {
        Self {
            logger,
            state: Arc::new(Mutex::new(ControllerState::default())),
            write_file: Arc::new(Mutex::new(None)),
            write_seq_lock: Mutex::new(()),
        }
    }

    pub fn spawn_worker(self: &Arc<Self>, shutdown: Arc<AtomicBool>) {
        let mgr = self.clone();
        thread::spawn(move || {
            while !shutdown.load(Ordering::Relaxed) {
                let Some((path, pid, name)) = find_gamesir_hidraw() else {
                    {
                        let mut st = mgr.state.lock().unwrap();
                        if st.connected {
                            mgr.logger.log("CONTROLLER", "GameSir Cyclone 2 disconnected");
                            *st = ControllerState::default();
                        }
                    }
                    *mgr.write_file.lock().unwrap() = None;
                    thread::sleep(Duration::from_secs(2));
                    continue;
                };

                let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) else {
                    {
                        let mut st = mgr.state.lock().unwrap();
                        st.connected = false;
                        st.device_path = path;
                        st.product_name = name;
                        st.pid = pid;
                    }
                    thread::sleep(Duration::from_secs(2));
                    continue;
                };

                let Ok(mut read_file) = file.try_clone() else {
                    thread::sleep(Duration::from_secs(2));
                    continue;
                };

                *mgr.write_file.lock().unwrap() = Some(file);
                {
                    let mut st = mgr.state.lock().unwrap();
                    st.connected = true;
                    st.device_path = path.clone();
                    st.product_name = name.clone();
                    st.pid = pid;
                }
                mgr.logger.log(
                    "CONTROLLER",
                    &format!("Connected GameSir Cyclone 2 at {} (PID=0x{:04X})", path, pid),
                );

                // Initial heartbeat + active profile query
                let _ = mgr.send_cmd(&[0x0F, 0xF2]);
                thread::sleep(Duration::from_millis(25));
                let _ = mgr.send_cmd(&[0x0F, 0x0B]);

                let fd = read_file.as_raw_fd();
                let mut buf = [0u8; 128];
                let mut last_hb = Instant::now();
                let mut last_prof = Instant::now();

                while !shutdown.load(Ordering::Relaxed) {
                    if last_hb.elapsed() >= Duration::from_millis(500) {
                        if mgr.send_cmd(&[0x0F, 0xF2]).is_err() {
                            break;
                        }
                        last_hb = Instant::now();
                    }
                    if last_prof.elapsed() >= Duration::from_secs(3) {
                        let _ = mgr.send_cmd(&[0x0F, 0x0B]);
                        last_prof = Instant::now();
                    }

                    let mut pfd = PollFd {
                        fd,
                        events: POLLIN,
                        revents: 0,
                    };
                    let rc = unsafe { poll(&mut pfd as *mut PollFd, 1, 100) };
                    if rc < 0 {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if rc == 0 {
                        continue;
                    }
                    if (pfd.revents & (POLLERR | POLLHUP | POLLNVAL)) != 0 {
                        break;
                    }
                    if (pfd.revents & POLLIN) != 0 {
                        match read_file.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) if n >= 3 => {
                                let d = &buf[..n];
                                if d[0] == 0x12 && n >= 61 {
                                    let mut st = mgr.state.lock().unwrap();
                                    parse_enhanced_into(d, &mut st);
                                } else if d[0] == 0x10 && d[1] == 0x0C {
                                    let mut st = mgr.state.lock().unwrap();
                                    if (1..=4).contains(&d[2]) {
                                        st.profile = d[2];
                                    }
                                }
                            }
                            Ok(_) => {}
                        }
                    }
                }

                *mgr.write_file.lock().unwrap() = None;
                {
                    let mut st = mgr.state.lock().unwrap();
                    st.connected = false;
                }
                mgr.logger.log("CONTROLLER", "GameSir Cyclone 2 reader loop exited");
                thread::sleep(Duration::from_millis(800));
            }
        });
    }

    pub fn status_json(&self) -> String {
        self.state.lock().unwrap().to_json()
    }

    fn send_cmd(&self, payload: &[u8]) -> Result<(), String> {
        let mut guard = self.write_file.lock().unwrap();
        let Some(ref mut f) = *guard else {
            return Err("GameSir Cyclone 2 is not connected".to_string());
        };
        let mut pkt = [0u8; 64];
        let copy = payload.len().min(64);
        pkt[..copy].copy_from_slice(&payload[..copy]);
        f.write_all(&pkt)
            .map_err(|e| format!("Controller write error: {}", e))
    }

    fn write_reg(&self, bank: u8, addr: u16, data: &[u8]) -> Result<(), String> {
        let _seq = self.write_seq_lock.lock().unwrap();
        let mut i = 0usize;
        while i < data.len() {
            let chunk = &data[i..(i + 48).min(data.len())];
            let a = addr + i as u16;
            let mut pkt = [0u8; 64];
            pkt[0] = 0x0F;
            pkt[1] = 0x03;
            pkt[2] = bank;
            pkt[3] = ((a >> 8) & 0xFF) as u8;
            pkt[4] = (a & 0xFF) as u8;
            pkt[5] = chunk.len() as u8;
            pkt[6..6 + chunk.len()].copy_from_slice(chunk);
            self.send_cmd(&pkt)?;
            thread::sleep(Duration::from_millis(20));
            i += chunk.len();
        }
        Ok(())
    }

    pub fn set_profile(&self, profile: u8) -> Result<(), String> {
        let p = profile.clamp(1, 4);
        self.send_cmd(&[0x0F, 0x07, p])?;
        self.state.lock().unwrap().profile = p;
        self.logger
            .log("CONTROLLER", &format!("Switched Cyclone 2 profile -> {}", p));
        Ok(())
    }

    pub fn rumble_test(self: &Arc<Self>, left: u8, right: u8) -> Result<(), String> {
        self.send_cmd(&[0x0F, 0x20, 0x66, 0x55, left, right])?;
        self.logger.log(
            "CONTROLLER",
            &format!("Rumble test L={} R={}", left, right),
        );
        let mgr = self.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(400));
            let _ = mgr.send_cmd(&[0x0F, 0x20, 0x66, 0x55, 0, 0]);
        });
        Ok(())
    }

    /// Sets the 4 addressable LEDs (Left Grip, Right Grip, Profile, Home) + brightness (0..100)
    /// using the verified Bank 0x20 Slot 1 format: header [count=1, 0x05, speed, brightness].
    pub fn set_rgb(&self, colors: [(u8, u8, u8); 4], brightness: u8) -> Result<(), String> {
        let bri = brightness.min(100);
        let mut rec = [0u8; LED_REC_LEN];
        rec[0] = 0x01; // 1 static frame
        rec[1] = 0x05; // keyframe/palette engine marker
        rec[2] = 0x0A; // speed
        rec[3] = bri;

        // 5-triplet frame: pos 0=Left, 1=Right, 2=filler(non-zero keeps Profile LED active), 3=Profile, 4=Home
        let filler = if colors[0] == (0, 0, 0) {
            (1, 1, 1)
        } else {
            colors[0]
        };
        let frame = [colors[0], colors[1], filler, colors[2], colors[3]];
        for (p, &(r, g, b)) in frame.iter().enumerate() {
            let off = 4 + p * 3;
            rec[off] = r;
            rec[off + 1] = g;
            rec[off + 2] = b;
        }

        let slot_addr = 0x0001 + LED_SLOT * (LED_REC_LEN as u16);
        self.write_reg(LED_BANK, slot_addr, &rec)?;
        self.write_reg(LED_BANK, 0x0000, &[LED_SLOT as u8])?;
        self.logger.log(
            "CONTROLLER",
            &format!("Updated Cyclone 2 static 4-zone RGB (brightness={}%)", bri),
        );
        Ok(())
    }

    /// Writes an official animated Cyclone 2 RGB pattern ("flow", "rainbow", "pulse", "standoff", "alarm", "off")
    /// with brightness (0..100) and UI speed (1..20, higher = faster).
    pub fn set_pattern(&self, pattern: &str, brightness: u8, speed: u8) -> Result<(), String> {
        let bri = if pattern == "off" { 0 } else { brightness.min(100) };
        let ui_spd = speed.clamp(1, 20);
        let raw_spd = 21 - ui_spd; // device uses 1 = fastest, 20 = slowest

        let mut rec = [0u8; LED_REC_LEN];
        match pattern {
            "flow" => {
                let frames: &[[(u8, u8, u8); 4]] = &[
                    [(0, 255, 0), (255, 255, 0), (255, 0, 0), (255, 0, 0)],
                    [(0, 0, 255), (0, 255, 128), (255, 128, 0), (0, 255, 255)],
                    [(0, 128, 0), (128, 0, 0), (255, 255, 255), (0, 0, 255)],
                    [(0, 255, 0), (0, 255, 0), (0, 20, 255), (1, 0, 0)],
                    [(255, 255, 0), (0, 128, 128), (0, 15, 255), (255, 0, 128)],
                ];
                fill_keyframe_record(&mut rec, frames, raw_spd, bri);
            }
            "rainbow" => {
                let frames: &[[(u8, u8, u8); 4]] = &[
                    [(255, 0, 0), (255, 0, 0), (255, 0, 0), (255, 0, 0)],
                    [(255, 165, 0), (255, 165, 0), (255, 165, 0), (255, 165, 0)],
                    [(255, 255, 0), (255, 255, 0), (255, 255, 0), (255, 255, 0)],
                    [(0, 255, 0), (0, 255, 0), (0, 255, 0), (0, 255, 0)],
                    [(0, 255, 255), (0, 255, 255), (0, 255, 255), (0, 255, 255)],
                    [(0, 0, 255), (0, 0, 255), (0, 0, 255), (0, 0, 255)],
                    [(160, 0, 255), (160, 0, 255), (160, 0, 255), (160, 0, 255)],
                    [(255, 0, 180), (255, 0, 180), (255, 0, 180), (255, 0, 180)],
                ];
                fill_keyframe_record(&mut rec, frames, raw_spd, bri);
            }
            "pulse" => {
                let frames: &[[(u8, u8, u8); 4]] = &[
                    [(128, 0, 255), (128, 0, 255), (255, 0, 200), (255, 0, 0)],
                    [(0, 128, 255), (0, 128, 255), (0, 128, 255), (0, 200, 255)],
                ];
                fill_keyframe_record(&mut rec, frames, raw_spd, bri);
            }
            "standoff" => {
                let frames: &[[(u8, u8, u8); 4]] = &[
                    [(0, 64, 255), (255, 5, 0), (255, 255, 255), (255, 5, 0)],
                ];
                fill_keyframe_record(&mut rec, frames, raw_spd, bri);
            }
            "alarm" => {
                let frames: &[[(u8, u8, u8); 4]] = &[
                    [(255, 0, 0), (255, 0, 0), (255, 0, 0), (255, 0, 0)],
                    [(10, 0, 0), (10, 0, 0), (10, 0, 0), (10, 0, 0)],
                    [(255, 0, 0), (255, 0, 0), (255, 0, 0), (255, 0, 0)],
                    [(10, 0, 0), (10, 0, 0), (10, 0, 0), (10, 0, 0)],
                ];
                fill_keyframe_record(&mut rec, frames, raw_spd, bri);
            }
            "cyberpunk" => {
                let frames: &[[(u8, u8, u8); 4]] = &[
                    [(0, 229, 255), (255, 30, 142), (214, 255, 54), (255, 30, 142)],
                    [(140, 40, 255), (0, 229, 255), (0, 229, 255), (140, 40, 255)],
                    [(255, 30, 142), (0, 229, 255), (255, 30, 142), (0, 229, 255)],
                ];
                fill_keyframe_record(&mut rec, frames, raw_spd, bri);
            }
            "blackwall" => {
                let frames: &[[(u8, u8, u8); 4]] = &[
                    [(220, 0, 0), (40, 0, 0), (255, 0, 0), (180, 0, 0)],
                    [(60, 0, 0), (255, 0, 0), (90, 0, 0), (255, 0, 0)],
                    [(255, 0, 0), (120, 0, 0), (255, 0, 0), (40, 0, 0)],
                ];
                fill_keyframe_record(&mut rec, frames, raw_spd, bri);
            }
            "arctic" => {
                let frames: &[[(u8, u8, u8); 4]] = &[
                    [(200, 245, 255), (0, 190, 255), (255, 255, 255), (0, 220, 255)],
                    [(0, 190, 255), (200, 245, 255), (0, 220, 255), (255, 255, 255)],
                ];
                fill_keyframe_record(&mut rec, frames, raw_spd, bri);
            }
            "solar" => {
                let frames: &[[(u8, u8, u8); 4]] = &[
                    [(255, 90, 0), (255, 190, 20), (255, 140, 0), (255, 60, 0)],
                    [(255, 190, 20), (255, 60, 0), (255, 220, 40), (255, 130, 0)],
                ];
                fill_keyframe_record(&mut rec, frames, raw_spd, bri);
            }
            "lime" => {
                let frames: &[[(u8, u8, u8); 4]] = &[
                    [(214, 255, 54), (40, 220, 90), (214, 255, 54), (160, 255, 40)],
                    [(40, 220, 90), (214, 255, 54), (160, 255, 40), (214, 255, 54)],
                ];
                fill_keyframe_record(&mut rec, frames, raw_spd, bri);
            }
            _ => {
                // off
                rec[0] = 1;
                rec[1] = 0x05;
                rec[2] = raw_spd;
                rec[3] = 0;
            }
        }

        let slot_addr = 0x0001 + LED_SLOT * (LED_REC_LEN as u16);
        self.write_reg(LED_BANK, slot_addr, &rec)?;
        self.write_reg(LED_BANK, 0x0000, &[LED_SLOT as u8])?;
        self.logger.log(
            "CONTROLLER",
            &format!(
                "Applied Cyclone 2 RGB pattern='{}' bri={}% speed={}",
                pattern, bri, ui_spd
            ),
        );
        Ok(())
    }

    /// Live single-byte updates for brightness, speed, and play/pause without rewriting the whole slot.
    pub fn set_rgb_live(
        &self,
        brightness: Option<u8>,
        speed: Option<u8>,
        playing: Option<bool>,
    ) -> Result<(), String> {
        let base = 0x0001 + LED_SLOT * (LED_REC_LEN as u16);
        if let Some(bri) = brightness {
            self.write_reg(LED_BANK, base + 3, &[bri.min(100)])?;
        }
        if let Some(spd) = speed {
            let raw = 21 - spd.clamp(1, 20);
            self.write_reg(LED_BANK, base + 2, &[raw])?;
        }
        if let Some(play) = playing {
            self.send_cmd(&[0x0F, 0x0D, if play { 1 } else { 0 }, 1])?;
        }
        Ok(())
    }

    pub fn set_power(
        &self,
        pickup_wake: Option<bool>,
        sleep_mins: Option<u8>,
        audio_reactive: Option<bool>,
    ) -> Result<(), String> {
        if let Some(ar) = audio_reactive {
            self.write_reg(LED_BANK, 0x026D, &[if ar { 1 } else { 0 }])?;
            self.logger
                .log("CONTROLLER", &format!("Set Cyclone 2 audio-reactive={}", ar));
        }
        if let Some(pw) = pickup_wake {
            self.write_reg(LED_BANK, 0x0272, &[if pw { 1 } else { 0 }])?;
            self.logger
                .log("CONTROLLER", &format!("Set Cyclone 2 pick-up-to-wake={}", pw));
        }
        if let Some(mins) = sleep_mins {
            self.write_reg(LED_BANK, 0x0273, &[mins.min(60)])?;
            self.logger.log(
                "CONTROLLER",
                &format!("Set Cyclone 2 sleep timeout={} min", mins),
            );
        }
        Ok(())
    }
}

fn fill_keyframe_record(
    rec: &mut [u8; LED_REC_LEN],
    frames: &[[(u8, u8, u8); 4]],
    raw_spd: u8,
    bri: u8,
) {
    let count = frames.len().min(8);
    rec[0] = count as u8;
    rec[1] = 0x05;
    rec[2] = raw_spd;
    rec[3] = bri;
    for (f, cols) in frames.iter().take(8).enumerate() {
        let filler = if cols[0] == (0, 0, 0) { (1, 1, 1) } else { cols[0] };
        let frame = [cols[0], cols[1], filler, cols[2], cols[3]];
        for (p, &(r, g, b)) in frame.iter().enumerate() {
            let off = 4 + (f * 5 + p) * 3;
            if off + 2 < rec.len() {
                rec[off] = r;
                rec[off + 1] = g;
                rec[off + 2] = b;
            }
        }
    }
}

fn find_gamesir_hidraw() -> Option<(String, u16, String)> {
    let entries = fs::read_dir("/sys/class/hidraw").ok()?;
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();

    for name in names {
        let base = Path::new("/sys/class/hidraw").join(&name).join("device");
        let Ok(uevent) = fs::read_to_string(base.join("uevent")) else {
            continue;
        };
        let mut vid: u16 = 0;
        let mut pid: u16 = 0;
        let mut product = String::from("GameSir Cyclone 2");
        for line in uevent.lines() {
            if let Some(rest) = line.strip_prefix("HID_ID=") {
                let parts: Vec<&str> = rest.split(':').collect();
                if parts.len() == 3 {
                    vid = u16::from_str_radix(parts[1].trim_start_matches('0'), 16).unwrap_or(0);
                    pid = u16::from_str_radix(parts[2].trim_start_matches('0'), 16).unwrap_or(0);
                }
            } else if let Some(rest) = line.strip_prefix("HID_NAME=") {
                product = rest.trim().to_string();
            }
        }
        if vid == GAMESIR_VID {
            return Some((format!("/dev/{}", name), pid, product));
        }
    }
    None
}

fn parse_enhanced_into(d: &[u8], st: &mut ControllerState) {
    st.lx = d[1];
    st.ly = d[2];
    st.rx = d[3];
    st.ry = d[4];
    st.lt = d[8];
    st.rt = d[9];
    st.battery = d[36].min(100);
    st.charging = (d[35] & 0x01) != 0;

    let b5 = d[5];
    let b6 = d[6];
    let b60 = d[60];

    st.dpad = match b5 & 0x0F {
        0 => "up",
        1 => "up-right",
        2 => "right",
        3 => "down-right",
        4 => "down",
        5 => "down-left",
        6 => "left",
        7 => "up-left",
        _ => "neutral",
    }
    .to_string();

    let mut btns = Vec::new();
    if (b5 & 0x20) != 0 { btns.push("A".to_string()); }
    if (b5 & 0x40) != 0 { btns.push("B".to_string()); }
    if (b5 & 0x10) != 0 { btns.push("X".to_string()); }
    if (b5 & 0x80) != 0 { btns.push("Y".to_string()); }
    if (b6 & 0x01) != 0 { btns.push("LB".to_string()); }
    if (b6 & 0x02) != 0 { btns.push("RB".to_string()); }
    if (b6 & 0x10) != 0 { btns.push("View".to_string()); }
    if (b6 & 0x20) != 0 { btns.push("Menu".to_string()); }
    if (b6 & 0x40) != 0 { btns.push("L3".to_string()); }
    if (b6 & 0x80) != 0 { btns.push("R3".to_string()); }
    if (b60 & 0x01) != 0 { btns.push("Home".to_string()); }
    if (b60 & 0x02) != 0 { btns.push("Share".to_string()); }
    if (b60 & 0x08) != 0 { btns.push("L4".to_string()); }
    if (b60 & 0x10) != 0 { btns.push("R4".to_string()); }
    if (b60 & 0x20) != 0 { btns.push("M".to_string()); }
    st.buttons = btns;
}
