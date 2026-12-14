use std::fs::{self, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use crate::hid::json_escape;
use crate::logger::{format_hex, Logger};

pub const MOUSE_VID: &str = "04d9";
pub const MOUSE_PID: &str = "a09f";
const CONFIG_IFACE: u32 = 2;
const EP_OUT: u32 = 0x03;

const DEFAULT_KEY: [u8; 6] = *b"FB1313";
const ADD_TABLE: [u8; 8] = [0x25, 0xF6, 0xE4, 0x76, 0x47, 0x54, 0xE6, 0x76];

// Default 64-byte (16 x 4B) button tables for Layer 1 & Layer 2 (from Holtek A09F reference)
const DEFAULT_LAYER_1: [u8; 64] = [
    0x01, 0x00, 0xF0, 0x00, 0x01, 0x00, 0xF1, 0x00, 0x01, 0x00, 0xF2, 0x00, 0x01, 0x00, 0xF4, 0x00,
    0x01, 0x00, 0xF3, 0x00, 0x07, 0x00, 0x03, 0x00, 0x0B, 0x00, 0x00, 0x00, 0x05, 0x00, 0x03, 0x00,
    0x0A, 0xF0, 0x05, 0x00, 0x0B, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x04, 0x00, 0x02, 0x00,
];

const DEFAULT_LAYER_2: [u8; 64] = [
    0x0C, 0x00, 0x00, 0x00, 0x01, 0x00, 0xF1, 0x00, 0x01, 0x00, 0xF2, 0x00, 0x01, 0x00, 0xF4, 0x00,
    0x01, 0x00, 0xF3, 0x00, 0x07, 0x00, 0x03, 0x00, 0x0B, 0x00, 0x00, 0x00, 0x05, 0x00, 0x03, 0x00,
    0x0A, 0xF0, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

// Linux x86_64 usbdevfs ioctl numbers (<linux/usbdevice_fs.h>)
const USBDEVFS_CONTROL: u64 = 0xC018_5500;
const USBDEVFS_BULK: u64 = 0xC018_5502;
const USBDEVFS_CLAIMINTERFACE: u64 = 0x8004_550F;
const USBDEVFS_RELEASEINTERFACE: u64 = 0x8004_5510;

#[repr(C)]
struct UsbCtrlTransfer {
    b_request_type: u8,
    b_request: u8,
    w_value: u16,
    w_index: u16,
    w_length: u16,
    timeout: u32,
    _pad: u32,
    data: *mut u8,
}

#[repr(C)]
struct UsbBulkTransfer {
    ep: u32,
    len: u32,
    timeout: u32,
    _pad: u32,
    data: *mut u8,
}

extern "C" {
    fn ioctl(fd: i32, request: u64, ...) -> i32;
}

pub fn checksum(pkt: &[u8; 8]) -> u8 {
    let sum: u32 = pkt[1..7].iter().map(|&b| b as u32).sum();
    (0xFFu32.wrapping_sub(pkt[0] as u32).wrapping_sub(sum) & 0xFF) as u8
}

pub fn build_packet(cmd: u8, data: &[u8]) -> [u8; 8] {
    let mut p = [0u8; 8];
    p[0] = cmd;
    for (i, &b) in data.iter().take(6).enumerate() {
        p[1 + i] = b;
    }
    p[7] = checksum(&p);
    p
}

pub fn encrypt(p: &[u8; 8], key: &[u8; 6]) -> [u8; 8] {
    let mut n = [p[5], p[4], p[7], p[6], p[1], p[0], p[3], p[2]];
    for i in 1..7 {
        n[i] ^= key[i - 1];
    }
    let v = u64::from_be_bytes(n).rotate_left(3);
    let mut out = v.to_be_bytes();
    for i in 0..8 {
        out[i] = out[i].wrapping_add(ADD_TABLE[i]);
    }
    out
}

pub fn decrypt(w: &[u8; 8], key: &[u8; 6]) -> [u8; 8] {
    let mut n = [0u8; 8];
    for i in 0..8 {
        n[i] = w[i].wrapping_sub(ADD_TABLE[i]);
    }
    let v = u64::from_be_bytes(n).rotate_right(3);
    let mut m = v.to_be_bytes();
    for i in 1..7 {
        m[i] ^= key[i - 1];
    }
    let mut b = [0u8; 8];
    b[5] = m[0];
    b[4] = m[1];
    b[7] = m[2];
    b[6] = m[3];
    b[1] = m[4];
    b[0] = m[5];
    b[3] = m[6];
    b[2] = m[7];
    b
}

#[derive(Clone, Debug)]
pub struct MouseDevice {
    pub detected: bool,
    pub usb_path: String,
    pub product_name: String,
    pub has_permission: bool,
}

pub fn detect_mouse() -> MouseDevice {
    let Ok(entries) = fs::read_dir("/sys/bus/usb/devices") else {
        return MouseDevice {
            detected: false,
            usb_path: String::new(),
            product_name: "Kreo Griffin (Holtek A09F)".to_string(),
            has_permission: false,
        };
    };

    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(vid) = fs::read_to_string(dir.join("idVendor")) else {
            continue;
        };
        let Ok(pid) = fs::read_to_string(dir.join("idProduct")) else {
            continue;
        };
        if vid.trim().eq_ignore_ascii_case(MOUSE_VID) && pid.trim().eq_ignore_ascii_case(MOUSE_PID) {
            let bus: u32 = fs::read_to_string(dir.join("busnum"))
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0);
            let dev: u32 = fs::read_to_string(dir.join("devnum"))
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0);
            let usb_path = format!("/dev/bus/usb/{:03}/{:03}", bus, dev);
            let product_name = fs::read_to_string(dir.join("product"))
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| "Kreo Griffin (USB Gaming Mouse)".to_string());
            let has_permission = OpenOptions::new().read(true).write(true).open(&usb_path).is_ok();
            return MouseDevice {
                detected: true,
                usb_path,
                product_name,
                has_permission,
            };
        }
    }

    MouseDevice {
        detected: false,
        usb_path: String::new(),
        product_name: "Kreo Griffin (Holtek A09F)".to_string(),
        has_permission: false,
    }
}

pub struct MouseManager {
    state_path: PathBuf,
    logger: Logger,
}

impl MouseManager {
    pub fn new(app_root: &Path, logger: Logger) -> Self {
        Self {
            state_path: app_root.join("mouse-buttons.json"),
            logger,
        }
    }

    pub fn load_tables(&self) -> ([u8; 64], [u8; 64]) {
        if let Ok(text) = fs::read_to_string(&self.state_path) {
            let l1 = crate::json::get_u8_array(&text, "layer1")
                .filter(|v| v.len() == 64)
                .map(|v| {
                    let mut a = [0u8; 64];
                    a.copy_from_slice(&v);
                    a
                })
                .unwrap_or(DEFAULT_LAYER_1);
            let l2 = crate::json::get_u8_array(&text, "layer2")
                .filter(|v| v.len() == 64)
                .map(|v| {
                    let mut a = [0u8; 64];
                    a.copy_from_slice(&v);
                    a
                })
                .unwrap_or(DEFAULT_LAYER_2);
            return (l1, l2);
        }
        (DEFAULT_LAYER_1, DEFAULT_LAYER_2)
    }

    pub fn save_tables(&self, l1: &[u8; 64], l2: &[u8; 64]) -> Result<(), String> {
        let s1: Vec<String> = l1.iter().map(|b| b.to_string()).collect();
        let s2: Vec<String> = l2.iter().map(|b| b.to_string()).collect();
        let json = format!(
            "{{\"layer1\":[{}],\"layer2\":[{}]}}",
            s1.join(","),
            s2.join(",")
        );
        fs::write(&self.state_path, json.as_bytes())
            .map_err(|e| format!("Failed to save mouse-buttons.json: {}", e))
    }

    pub fn status_json(&self) -> String {
        let dev = detect_mouse();
        let (l1, l2) = self.load_tables();
        let s1: Vec<String> = l1.iter().map(|b| b.to_string()).collect();
        let s2: Vec<String> = l2.iter().map(|b| b.to_string()).collect();
        format!(
            concat!(
                "{{",
                "\"ok\":true,",
                "\"detected\":{},",
                "\"hasPermission\":{},",
                "\"usbPath\":\"{}\",",
                "\"productName\":\"{}\",",
                "\"vid\":\"04D9\",\"pid\":\"A09F\",",
                "\"layer1\":[{}],",
                "\"layer2\":[{}]",
                "}}"
            ),
            dev.detected,
            dev.has_permission,
            json_escape(&dev.usb_path),
            json_escape(&dev.product_name),
            s1.join(","),
            s2.join(",")
        )
    }

    /// Safe read-only probe (cmd 0x83): verifies USB Interface 2 access & Holtek cipher handshake.
    pub fn probe_readonly(&self) -> Result<String, String> {
        let dev = detect_mouse();
        if !dev.detected {
            return Err("Kreo Griffin (04D9:A09F) not detected on USB".to_string());
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&dev.usb_path)
            .map_err(|e| {
                format!(
                    "Permission denied opening {} ({}). Run ./install-mouse-udev.sh and replug the mouse.",
                    dev.usb_path, e
                )
            })?;

        let fd = file.as_raw_fd();
        let mut iface = CONFIG_IFACE;
        if unsafe { ioctl(fd, USBDEVFS_CLAIMINTERFACE, &mut iface as *mut u32) } < 0 {
            return Err(format!(
                "Failed to claim USB interface 2: {}",
                std::io::Error::last_os_error()
            ));
        }

        let res = (|| -> Result<String, String> {
            let mut tx = encrypt(&build_packet(0x83, &[0; 6]), &DEFAULT_KEY);
            self.logger
                .log("MOUSE_TX", &format!("PROBE 0x83 enc=[{}]", format_hex(&tx)));
            usb_ctrl(fd, 0x21, 0x09, 0x0300, CONFIG_IFACE as u16, &mut tx)?;
            thread::sleep(Duration::from_millis(30));

            let mut rx = [0u8; 8];
            usb_ctrl(fd, 0xA1, 0x01, 0x0300, CONFIG_IFACE as u16, &mut rx)?;
            let dec = decrypt(&rx, &DEFAULT_KEY);
            let csum_ok = dec[7] == checksum(&dec);
            self.logger.log(
                "MOUSE_RX",
                &format!(
                    "PROBE raw=[{}] dec=[{}] checksum_ok={}",
                    format_hex(&rx),
                    format_hex(&dec),
                    csum_ok
                ),
            );
            Ok(format!(
                "{{\"ok\":true,\"rawHex\":\"{}\",\"decryptedHex\":\"{}\",\"checksumOk\":{}}}",
                format_hex(&rx),
                format_hex(&dec),
                csum_ok
            ))
        })();

        unsafe {
            ioctl(fd, USBDEVFS_RELEASEINTERFACE, &mut iface as *mut u32);
        }
        res
    }

    /// Writes a 64-byte button table to Layer 1 or Layer 2 and commits to onboard memory.
    pub fn write_layer(&self, layer: u8, table: &[u8; 64]) -> Result<(), String> {
        if layer != 1 && layer != 2 {
            return Err("Layer must be 1 or 2".to_string());
        }
        // Safety rule from official software: at least one button must remain a mouse click (0x01)
        let has_click = (0..16).any(|i| table[i * 4] == 0x01);
        if !has_click {
            return Err("Refused: at least one button must stay mapped to a mouse click.".to_string());
        }

        let dev = detect_mouse();
        if !dev.detected {
            return Err("Kreo Griffin (04D9:A09F) not detected on USB".to_string());
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&dev.usb_path)
            .map_err(|e| {
                format!(
                    "Permission denied opening {} ({}). Run ./install-mouse-udev.sh and replug the mouse.",
                    dev.usb_path, e
                )
            })?;

        let fd = file.as_raw_fd();
        let mut iface = CONFIG_IFACE;
        if unsafe { ioctl(fd, USBDEVFS_CLAIMINTERFACE, &mut iface as *mut u32) } < 0 {
            return Err(format!(
                "Failed to claim USB interface 2: {}",
                std::io::Error::last_os_error()
            ));
        }

        let res = (|| -> Result<(), String> {
            // 1. Header: button table, layer N, 64 bytes (0x40)
            let mut hdr = encrypt(&build_packet(0x12, &[layer, 0x40]), &DEFAULT_KEY);
            self.logger.log(
                "MOUSE_TX",
                &format!("SET_BUTTONS layer={} hdr=[{}]", layer, format_hex(&hdr)),
            );
            usb_ctrl(fd, 0x21, 0x09, 0x0300, CONFIG_IFACE as u16, &mut hdr)?;
            thread::sleep(Duration::from_millis(30));

            // 2. Two 32-byte OUT transfers on EP 0x03
            let mut chunk1 = [0u8; 32];
            chunk1.copy_from_slice(&table[0..32]);
            usb_bulk_out(fd, EP_OUT, &mut chunk1)?;
            thread::sleep(Duration::from_millis(30));

            let mut chunk2 = [0u8; 32];
            chunk2.copy_from_slice(&table[32..64]);
            usb_bulk_out(fd, EP_OUT, &mut chunk2)?;
            thread::sleep(Duration::from_millis(30));

            // 3. Commit to onboard flash: 0x08 AA CC EE
            let mut commit = encrypt(&build_packet(0x08, &[0xAA, 0xCC, 0xEE]), &DEFAULT_KEY);
            self.logger
                .log("MOUSE_TX", &format!("COMMIT enc=[{}]", format_hex(&commit)));
            usb_ctrl(fd, 0x21, 0x09, 0x0300, CONFIG_IFACE as u16, &mut commit)?;
            thread::sleep(Duration::from_millis(30));
            Ok(())
        })();

        unsafe {
            ioctl(fd, USBDEVFS_RELEASEINTERFACE, &mut iface as *mut u32);
        }

        if res.is_ok() {
            let (mut l1, mut l2) = self.load_tables();
            if layer == 1 {
                l1 = *table;
            } else {
                l2 = *table;
            }
            let _ = self.save_tables(&l1, &l2);
        }
        res
    }

    pub fn reset_layer(&self, layer: u8) -> Result<(), String> {
        let def = if layer == 2 {
            DEFAULT_LAYER_2
        } else {
            DEFAULT_LAYER_1
        };
        self.write_layer(layer, &def)
    }

    /// Reads current GNOME pointer speed & acceleration profile, mapped to standard DPI presets.
    pub fn get_dpi_json(&self) -> String {
        let speed: f64 = Command::new("gsettings")
            .args(["get", "org.gnome.desktop.peripherals.mouse", "speed"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(0.0);

        let accel = Command::new("gsettings")
            .args(["get", "org.gnome.desktop.peripherals.mouse", "accel-profile"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().trim_matches('\'').to_string())
            .unwrap_or_else(|| "default".to_string());

        let dpi = speed_to_dpi(speed);
        let raw_fps = accel == "flat";
        format!(
            "{{\"ok\":true,\"dpi\":{},\"speed\":{:.2},\"rawFps\":{},\"accelProfile\":\"{}\"}}",
            dpi,
            speed,
            raw_fps,
            json_escape(&accel)
        )
    }

    /// Sets DPI preset (400..3200) and optional Raw FPS (flat acceleration) mode via GNOME settings.
    pub fn set_dpi(&self, dpi: u32, raw_fps: Option<bool>) -> Result<String, String> {
        let speed = dpi_to_speed(dpi);
        let speed_str = format!("{:.2}", speed);
        let st = Command::new("gsettings")
            .args([
                "set",
                "org.gnome.desktop.peripherals.mouse",
                "speed",
                &speed_str,
            ])
            .status()
            .map_err(|e| format!("Failed to run gsettings: {}", e))?;
        if !st.success() {
            return Err("gsettings failed to set mouse speed".to_string());
        }

        if let Some(flat) = raw_fps {
            let profile = if flat { "flat" } else { "default" };
            let _ = Command::new("gsettings")
                .args([
                    "set",
                    "org.gnome.desktop.peripherals.mouse",
                    "accel-profile",
                    profile,
                ])
                .status();
        }

        self.logger.log(
            "MOUSE",
            &format!(
                "Set Kreo Griffin DPI preset={} (speed={}, rawFps={:?})",
                dpi, speed_str, raw_fps
            ),
        );
        Ok(self.get_dpi_json())
    }
}

fn dpi_to_speed(dpi: u32) -> f64 {
    match dpi {
        0..=500 => -0.75,
        501..=950 => -0.35,
        951..=1400 => 0.0,
        1401..=1900 => 0.30,
        1901..=2600 => 0.65,
        _ => 1.0,
    }
}

fn speed_to_dpi(speed: f64) -> u32 {
    if speed <= -0.55 {
        400
    } else if speed <= -0.18 {
        800
    } else if speed <= 0.15 {
        1200
    } else if speed <= 0.48 {
        1600
    } else if speed <= 0.82 {
        2400
    } else {
        3200
    }
}

fn usb_ctrl(
    fd: i32,
    req_type: u8,
    req: u8,
    value: u16,
    index: u16,
    buf: &mut [u8],
) -> Result<(), String> {
    let mut ctrl = UsbCtrlTransfer {
        b_request_type: req_type,
        b_request: req,
        w_value: value,
        w_index: index,
        w_length: buf.len() as u16,
        timeout: 2000,
        _pad: 0,
        data: buf.as_mut_ptr(),
    };
    let rc = unsafe { ioctl(fd, USBDEVFS_CONTROL, &mut ctrl as *mut UsbCtrlTransfer) };
    if rc < 0 {
        return Err(format!(
            "USB control transfer failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn usb_bulk_out(fd: i32, ep: u32, buf: &mut [u8]) -> Result<(), String> {
    let mut bulk = UsbBulkTransfer {
        ep,
        len: buf.len() as u32,
        timeout: 2000,
        _pad: 0,
        data: buf.as_mut_ptr(),
    };
    let rc = unsafe { ioctl(fd, USBDEVFS_BULK, &mut bulk as *mut UsbBulkTransfer) };
    if rc < 0 {
        return Err(format!(
            "USB OUT transfer failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}
