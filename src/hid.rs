use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::logger::{format_hex, Logger};

pub const VID_EVOFOX: u16 = 0x1A2C;
pub const PID_WIRED: u16 = 0xA157;
pub const PID_24G: u16 = 0x8FF0;
pub const USAGE_PAGE_VENDOR: u16 = 0xFF02;
pub const USAGE_VENDOR: u16 = 0x0002;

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
const USBDEVFS_RESET: u64 = 0x5514;

extern "C" {
    fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
    fn ioctl(fd: i32, request: u64, ...) -> i32;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HidDeviceInfo {
    pub id: String,
    pub path: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub product_name: String,
    pub usage_page: u16,
    pub usage: u16,
    pub report_id: u8,
    pub report_count: usize,
    pub mode: String,
}

impl HidDeviceInfo {
    pub fn to_json(&self) -> String {
        format!(
            concat!(
                "{{",
                "\"id\":\"{}\",",
                "\"path\":\"{}\",",
                "\"vendorId\":{},",
                "\"productId\":{},",
                "\"productName\":\"{}\",",
                "\"usagePage\":{},",
                "\"usage\":{},",
                "\"reportId\":{},",
                "\"reportCount\":{},",
                "\"mode\":\"{}\"",
                "}}"
            ),
            json_escape(&self.id),
            json_escape(&self.path),
            self.vendor_id,
            self.product_id,
            json_escape(&self.product_name),
            self.usage_page,
            self.usage,
            self.report_id,
            self.report_count,
            json_escape(&self.mode),
        )
    }
}

#[derive(Debug, Clone)]
struct CollectionInfo {
    usage_page: u16,
    usage: u16,
    report_id: u8,
    report_count: usize,
}

fn parse_report_descriptor(data: &[u8]) -> Vec<CollectionInfo> {
    let mut collections = Vec::new();
    let mut i = 0usize;
    let mut usage_page: u16 = 0;
    let mut report_id: u8 = 0;
    let mut report_count: usize = 64;
    let mut current_usage: Option<u16> = None;
    let mut active: Vec<CollectionInfo> = Vec::new();

    while i < data.len() {
        let prefix = data[i];
        i += 1;

        if prefix == 0xFE {
            // Long item
            if i + 1 >= data.len() {
                break;
            }
            let size = data[i] as usize;
            i = i.saturating_add(2 + size);
            continue;
        }

        let size = match prefix & 0x03 {
            0 => 0,
            1 => 1,
            2 => 2,
            _ => 4,
        };
        if i + size > data.len() {
            break;
        }

        let val: u32 = match size {
            0 => 0,
            1 => data[i] as u32,
            2 => u16::from_le_bytes([data[i], data[i + 1]]) as u32,
            4 => u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]),
            _ => 0,
        };
        i += size;

        let item_type = (prefix >> 2) & 0x03;
        let item_tag = (prefix >> 4) & 0x0F;

        match item_type {
            1 => {
                // Global
                match item_tag {
                    0 => usage_page = val as u16,
                    8 => report_id = val as u8,
                    9 => report_count = val as usize,
                    _ => {}
                }
            }
            2 => {
                // Local
                if item_tag == 0 && current_usage.is_none() {
                    current_usage = Some(val as u16);
                }
            }
            0 => {
                // Main
                match item_tag {
                    10 => {
                        // Collection
                        active.push(CollectionInfo {
                            usage_page,
                            usage: current_usage.unwrap_or(0),
                            report_id,
                            report_count,
                        });
                    }
                    9 => {
                        // Output report
                        if let Some(col) = active.last_mut() {
                            col.report_id = report_id;
                            if report_count > 0 {
                                col.report_count = report_count;
                            }
                        }
                    }
                    12 => {
                        // End Collection
                        if let Some(col) = active.pop() {
                            collections.push(col);
                        }
                    }
                    _ => {}
                }
                current_usage = None;
            }
            _ => {}
        }
    }

    collections.extend(active);
    collections
}

pub fn scan_devices(logger: &Logger) -> Vec<HidDeviceInfo> {
    let mut results = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/class/hidraw") else {
        logger.warn("Unable to read /sys/class/hidraw");
        return results;
    };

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
        let mut product_name = String::from("EvoFox Ronin");

        for line in uevent.lines() {
            if let Some(rest) = line.strip_prefix("HID_ID=") {
                let parts: Vec<&str> = rest.split(':').collect();
                if parts.len() == 3 {
                    vid = u16::from_str_radix(parts[1].trim_start_matches('0'), 16).unwrap_or(0);
                    pid = u16::from_str_radix(parts[2].trim_start_matches('0'), 16).unwrap_or(0);
                }
            } else if let Some(rest) = line.strip_prefix("HID_NAME=") {
                product_name = rest.trim().to_string();
            }
        }

        if vid != VID_EVOFOX || (pid != PID_WIRED && pid != PID_24G) {
            continue;
        }

        let Ok(desc_bytes) = fs::read(base.join("report_descriptor")) else {
            continue;
        };
        let collections = parse_report_descriptor(&desc_bytes);
        if let Some(col) = collections
            .iter()
            .find(|c| c.usage_page == USAGE_PAGE_VENDOR && c.usage == USAGE_VENDOR)
        {
            let mode = if pid == PID_WIRED { "USB" } else { "2.4G" };
            results.push(HidDeviceInfo {
                id: name.clone(),
                path: format!("/dev/{}", name),
                vendor_id: vid,
                product_id: pid,
                product_name,
                usage_page: col.usage_page,
                usage: col.usage,
                report_id: col.report_id,
                report_count: if col.report_count == 0 {
                    64
                } else {
                    col.report_count
                },
                mode: mode.to_string(),
            });
        }
    }

    results
}

pub type ReportCallback = Arc<dyn Fn(&str, u8, &[u8]) + Send + Sync>;
pub type DisconnectCallback = Arc<dyn Fn(&str) + Send + Sync>;

struct OpenHid {
    info: HidDeviceInfo,
    write_file: File,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

pub struct HidManager {
    logger: Logger,
    open_dev: Mutex<Option<OpenHid>>,
    last_status: Arc<Mutex<StatusSnapshot>>,
    last_status_ms: Arc<AtomicU64>,
    last_usb_reset_ms: AtomicU64,
}

#[derive(Clone, Debug)]
pub struct StatusSnapshot {
    pub connected: bool,
    pub is_online: bool,
    pub mode: String,
    pub battery: u8,
    pub is_charging: bool,
    pub firmware: String,
    pub product_name: String,
    pub device_path: String,
}

impl Default for StatusSnapshot {
    fn default() -> Self {
        Self {
            connected: false,
            is_online: false,
            mode: "Disconnected".to_string(),
            battery: 0,
            is_charging: false,
            firmware: "--".to_string(),
            product_name: "EvoFox Ronin".to_string(),
            device_path: String::new(),
        }
    }
}

impl StatusSnapshot {
    pub fn to_json(&self) -> String {
        format!(
            "{{\"connected\":{},\"isOnline\":{},\"mode\":\"{}\",\"battery\":{},\"isCharging\":{},\"firmware\":\"{}\",\"productName\":\"{}\",\"devicePath\":\"{}\"}}",
            self.connected,
            self.is_online,
            json_escape(&self.mode),
            self.battery,
            self.is_charging,
            json_escape(&self.firmware),
            json_escape(&self.product_name),
            json_escape(&self.device_path),
        )
    }
}

fn parse_status_reply(data: &[u8], info: &HidDeviceInfo) -> Option<StatusSnapshot> {
    if data.len() < 14 || data[0] != 0xAA || data[1] != 0x55 || data[2] != 0xCC || data[3] != 0x33 || data[4] != 0x0E {
        return None;
    }
    let raw_batt = data[5];
    let mode_flag = data[6];
    let charge_flag = data[7];
    let (mode, is_online) = match mode_flag {
        3 => ("USB".to_string(), true),
        1 => ("2.4G".to_string(), true),
        _ => (info.mode.clone(), false),
    };
    let battery = if mode == "USB" {
        raw_batt.min(100)
    } else {
        raw_batt.min(100)
    };
    let is_charging = charge_flag == 1 && mode != "USB";
    let t = data[12];
    let r = data[13];
    let firmware = if t != 0 || r != 0 {
        format!("{}.{}.{}", (t >> 4) & 15, t & 15, 10 * ((r >> 4) & 15) + (r & 15))
    } else {
        "--".to_string()
    };

    Some(StatusSnapshot {
        connected: true,
        is_online,
        mode,
        battery,
        is_charging,
        firmware,
        product_name: info.product_name.clone(),
        device_path: info.path.clone(),
    })
}

impl HidManager {
    pub fn new(logger: Logger) -> Self {
        Self {
            logger,
            open_dev: Mutex::new(None),
            last_status: Arc::new(Mutex::new(StatusSnapshot::default())),
            last_status_ms: Arc::new(AtomicU64::new(0)),
            last_usb_reset_ms: AtomicU64::new(0),
        }
    }

    /// Resets the EvoFox Ronin USB 2.4GHz receiver via `USBDEVFS_RESET` to recover
    /// from post-suspend Linux xHCI `-EOVERFLOW` (`input irq status -75`) endpoint wedge.
    pub fn reset_usb_dongle(&self) -> Result<String, String> {
        let usb_path = find_evofox_usb_devnode()
            .ok_or_else(|| "EvoFox Ronin USB device (1A2C:8FF0/A157) not found in /sys/bus/usb".to_string())?;

        self.close();
        let file = OpenOptions::new()
            .write(true)
            .open(&usb_path)
            .map_err(|e| format!("Cannot open {} for USB reset ({}). Unplug & replug the 2.4GHz dongle or add USB udev rule for 1a2c.", usb_path, e))?;

        let rc = unsafe { ioctl(file.as_raw_fd(), USBDEVFS_RESET, 0) };
        drop(file);
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            let msg = format!("USBDEVFS_RESET failed on {}: {}", usb_path, err);
            self.logger.warn(&msg);
            return Err(msg);
        }

        self.last_usb_reset_ms.store(epoch_ms(), Ordering::Relaxed);
        self.logger.log("HID", &format!("Performed USBDEVFS_RESET on {} (recovering vendor endpoint)", usb_path));
        thread::sleep(std::time::Duration::from_millis(700));
        Ok(usb_path)
    }

    pub fn list_devices(&self) -> Vec<HidDeviceInfo> {
        let devs = scan_devices(&self.logger);
        self.logger.log(
            "HID",
            &format!(
                "Scanned hidraw: found {} EvoFox Ronin vendor interface(s): {:?}",
                devs.len(),
                devs.iter()
                    .map(|d| format!(
                        "{} (VID=0x{:04X} PID=0x{:04X} mode={})",
                        d.path, d.vendor_id, d.product_id, d.mode
                    ))
                    .collect::<Vec<_>>()
            ),
        );
        devs
    }

    pub fn open(
        &self,
        device_id: &str,
        on_report: ReportCallback,
        on_disconnect: DisconnectCallback,
    ) -> Result<HidDeviceInfo, String> {
        // Close any previously open device first
        self.close();

        let devs = scan_devices(&self.logger);
        let info = devs
            .into_iter()
            .find(|d| d.id == device_id)
            .ok_or_else(|| format!("EvoFox Ronin device '{}' not found", device_id))?;

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&info.path)
            .map_err(|e| {
                let msg = format!(
                    "Failed to open {} ({}). If permission denied, add a udev rule for idVendor==\"1a2c\".",
                    info.path, e
                );
                self.logger.error(&msg);
                msg
            })?;

        let mut read_file = file
            .try_clone()
            .map_err(|e| format!("Failed to clone hidraw handle: {}", e))?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = stop.clone();
        let dev_id = info.id.clone();
        let dev_path = info.path.clone();
        let expected_report_id = info.report_id;
        let logger = self.logger.clone();
        let status_cache = self.last_status.clone();
        let status_ms = self.last_status_ms.clone();
        let info_for_reader = info.clone();

        logger.log(
            "HID",
            &format!(
                "Opened {} ({} | VID=0x{:04X} PID=0x{:04X} | mode={} | reportId={} | reportCount={})",
                info.path,
                info.product_name,
                info.vendor_id,
                info.product_id,
                info.mode,
                info.report_id,
                info.report_count
            ),
        );

        let reader = thread::spawn(move || {
            let fd = read_file.as_raw_fd();
            let mut buf = [0u8; 128];
            while !stop_clone.load(Ordering::Relaxed) {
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
                    logger.warn(&format!("HID poll error on {}: {}", dev_path, err));
                    break;
                }
                if rc == 0 {
                    continue;
                }
                if (pfd.revents & (POLLERR | POLLHUP | POLLNVAL)) != 0 {
                    logger.warn(&format!("HID device {} hung up / unplugged", dev_path));
                    on_disconnect(&dev_id);
                    break;
                }
                if (pfd.revents & POLLIN) != 0 {
                    match read_file.read(&mut buf) {
                        Ok(0) => {
                            logger.warn(&format!("HID EOF on {}", dev_path));
                            on_disconnect(&dev_id);
                            break;
                        }
                        Ok(n) => {
                            let (rid, payload) = if expected_report_id != 0 && n > 1 {
                                (buf[0], &buf[1..n])
                            } else {
                                (0u8, &buf[..n])
                            };
                            logger.log(
                                "HID_RX",
                                &format!(
                                    "{} reportId={} len={} data=[{}]",
                                    dev_id,
                                    rid,
                                    payload.len(),
                                    format_hex(payload)
                                ),
                            );
                            if let Some(snap) = parse_status_reply(payload, &info_for_reader) {
                                *status_cache.lock().unwrap() = snap;
                                status_ms.store(epoch_ms(), Ordering::Relaxed);
                            }
                            on_report(&dev_id, rid, payload);
                        }
                        Err(e) => {
                            logger.warn(&format!("HID read error on {}: {}", dev_path, e));
                            on_disconnect(&dev_id);
                            break;
                        }
                    }
                }
            }
            logger.log("HID", &format!("Reader thread exited for {}", dev_path));
        });

        let mut guard = self.open_dev.lock().unwrap();
        *guard = Some(OpenHid {
            info: info.clone(),
            write_file: file,
            stop,
            reader: Some(reader),
        });
        {
            let mut st = self.last_status.lock().unwrap();
            st.connected = true;
            st.mode = info.mode.clone();
            st.product_name = info.product_name.clone();
            st.device_path = info.path.clone();
        }

        Ok(info)
    }

    pub fn send_report(&self, device_id: &str, report_id: u8, payload: &[u8]) -> Result<(), String> {
        self.send_report_inner(device_id, report_id, payload, true)
    }

    pub fn send_report_inner(
        &self,
        device_id: &str,
        report_id: u8,
        payload: &[u8],
        log_tx: bool,
    ) -> Result<(), String> {
        let mut guard = self.open_dev.lock().unwrap();
        let Some(open) = guard.as_mut() else {
            return Err("No HID device is currently open".to_string());
        };
        if open.info.id != device_id {
            return Err(format!(
                "Requested device '{}' does not match open device '{}'",
                device_id, open.info.id
            ));
        }

        let report_len = open.info.report_count.max(64);
        let mut packet = vec![0u8; 1 + report_len];
        packet[0] = report_id;
        let copy_len = payload.len().min(report_len);
        packet[1..1 + copy_len].copy_from_slice(&payload[..copy_len]);

        // Skip noisy per-frame RGB streaming logs (0x0B / 0xF6..0xFB) when quiet
        let is_stream_frame = payload.len() >= 5
            && payload[0] == 0xAA
            && (payload[4] == 0x0B || (0xF6..=0xFB).contains(&payload[4]));
        if log_tx && !is_stream_frame {
            self.logger.log(
                "HID_TX",
                &format!(
                    "{} reportId={} len={} data=[{}]",
                    device_id,
                    report_id,
                    report_len,
                    format_hex(&packet[1..])
                ),
            );
        }

        open.write_file.write_all(&packet).map_err(|e| {
            let msg = format!("HID write failed on {}: {}", open.info.path, e);
            self.logger.error(&msg);
            msg
        })?;

        Ok(())
    }

    pub fn close(&self) {
        let taken = {
            let mut guard = self.open_dev.lock().unwrap();
            guard.take()
        };
        if let Some(mut open) = taken {
            self.logger
                .log("HID", &format!("Closing {}", open.info.path));
            open.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = open.reader.take() {
                let _ = handle.join();
            }
        }
    }

    pub fn current_device_id(&self) -> Option<String> {
        self.open_dev
            .lock()
            .unwrap()
            .as_ref()
            .map(|o| o.info.id.clone())
    }

    pub fn send_oneshot_report(&self, payload: &[u8]) -> Result<(), String> {
        self.send_oneshot_inner(payload, true)
    }

    pub fn send_oneshot_report_quiet(&self, payload: &[u8]) -> Result<(), String> {
        self.send_oneshot_inner(payload, false)
    }

    fn send_oneshot_inner(&self, payload: &[u8], log_tx: bool) -> Result<(), String> {
        if let Some(cur_id) = self.current_device_id() {
            return self.send_report_inner(&cur_id, 0, payload, log_tx);
        }
        let devs = scan_devices(&self.logger);
        let info = devs
            .into_iter()
            .next()
            .ok_or_else(|| "No EvoFox Ronin receiver or cable detected".to_string())?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&info.path)
            .map_err(|e| format!("Failed to open {}: {}", info.path, e))?;

        let report_len = info.report_count.max(64);
        let mut packet = vec![0u8; 1 + report_len];
        packet[0] = info.report_id;
        let copy_len = payload.len().min(report_len);
        packet[1..1 + copy_len].copy_from_slice(&payload[..copy_len]);

        if log_tx {
            self.logger.log(
                "HID_TX",
                &format!(
                    "{} (oneshot) reportId={} len={} data=[{}]",
                    info.id,
                    info.report_id,
                    report_len,
                    format_hex(&packet[1..])
                ),
            );
        }
        file.write_all(&packet)
            .map_err(|e| format!("HID oneshot write failed: {}", e))?;
        Ok(())
    }

    pub fn query_live_status(&self, force_refresh: bool) -> StatusSnapshot {
        // Fast path: return fresh cached status (< 5s old) without extra RF/USB traffic
        if !force_refresh {
            let last = self.last_status_ms.load(Ordering::Relaxed);
            if last > 0 && epoch_ms().saturating_sub(last) < 5_000 {
                return self.last_status.lock().unwrap().clone();
            }
        }

        // If already open by WebSocket client, send a status query and wait up to 350ms for fresh reply
        if let Some(cur_id) = self.current_device_id() {
            let before_ms = self.last_status_ms.load(Ordering::Relaxed);
            let mut pkt = [0u8; 64];
            pkt[0] = 0xAA;
            pkt[1] = 0x55;
            pkt[2] = 0xCC;
            pkt[3] = 0x33;
            pkt[4] = 0x0E;
            let _ = self.send_report_inner(&cur_id, 0, &pkt, false);
            for _ in 0..14 {
                thread::sleep(std::time::Duration::from_millis(25));
                if self.last_status_ms.load(Ordering::Relaxed) != before_ms {
                    break;
                }
            }
            let mut snap = self.last_status.lock().unwrap().clone();
            snap.connected = true;
            return snap;
        }

        // Headless poll: briefly open the first Ronin hidraw device, query 0x0E, read reply
        let devs = scan_devices(&self.logger);
        let Some(info) = devs.into_iter().next() else {
            // Fallback: check Bluetooth HID battery via Linux power_supply sysfs
            if let Some(bt) = read_bluetooth_hid_battery() {
                return bt;
            }
            return StatusSnapshot::default();
        };

        let Ok(mut file) = OpenOptions::new().read(true).write(true).open(&info.path) else {
            return StatusSnapshot::default();
        };

        let mut pkt = [0u8; 65];
        pkt[0] = info.report_id;
        pkt[1] = 0xAA;
        pkt[2] = 0x55;
        pkt[3] = 0xCC;
        pkt[4] = 0x33;
        pkt[5] = 0x0E;
        if file.write_all(&pkt).is_err() {
            return StatusSnapshot::default();
        }

        let fd = file.as_raw_fd();
        let mut pfd = PollFd {
            fd,
            events: POLLIN,
            revents: 0,
        };
        let rc = unsafe { poll(&mut pfd as *mut PollFd, 1, 1200) };
        if rc > 0 && (pfd.revents & POLLIN) != 0 {
            let mut buf = [0u8; 128];
            if let Ok(n) = file.read(&mut buf) {
                let payload = if info.report_id != 0 && n > 1 {
                    &buf[1..n]
                } else {
                    &buf[..n]
                };
                if let Some(snap) = parse_status_reply(payload, &info) {
                    *self.last_status.lock().unwrap() = snap.clone();
                    self.last_status_ms.store(epoch_ms(), Ordering::Relaxed);
                    return snap;
                }
            }
        }
        drop(file);

        // Auto-recover from post-suspend USB endpoint `-EOVERFLOW` (-75) wedge on 2.4GHz dongle
        let now = epoch_ms();
        let last_rst = self.last_usb_reset_ms.load(Ordering::Relaxed);
        if info.product_id == PID_24G && (last_rst == 0 || now.saturating_sub(last_rst) > 60_000) {
            self.last_usb_reset_ms.store(now, Ordering::Relaxed);
            if self.reset_usb_dongle().is_ok() {
                if let Some(retry_info) = scan_devices(&self.logger).into_iter().next() {
                    if let Ok(mut f2) = OpenOptions::new().read(true).write(true).open(&retry_info.path) {
                        let mut p2 = [0u8; 65];
                        p2[0] = retry_info.report_id;
                        p2[1] = 0xAA;
                        p2[2] = 0x55;
                        p2[3] = 0xCC;
                        p2[4] = 0x33;
                        p2[5] = 0x0E;
                        if f2.write_all(&p2).is_ok() {
                            let mut pfd2 = PollFd {
                                fd: f2.as_raw_fd(),
                                events: POLLIN,
                                revents: 0,
                            };
                            let rc2 = unsafe { poll(&mut pfd2 as *mut PollFd, 1, 1200) };
                            if rc2 > 0 && (pfd2.revents & POLLIN) != 0 {
                                let mut buf = [0u8; 128];
                                if let Ok(n) = f2.read(&mut buf) {
                                    let payload = if retry_info.report_id != 0 && n > 1 {
                                        &buf[1..n]
                                    } else {
                                        &buf[..n]
                                    };
                                    if let Some(snap) = parse_status_reply(payload, &retry_info) {
                                        *self.last_status.lock().unwrap() = snap.clone();
                                        self.last_status_ms.store(epoch_ms(), Ordering::Relaxed);
                                        return snap;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if let Some(bt) = read_bluetooth_hid_battery() {
            return bt;
        }

        StatusSnapshot {
            connected: true,
            is_online: false,
            mode: info.mode,
            battery: 0,
            is_charging: false,
            firmware: "--".to_string(),
            product_name: info.product_name,
            device_path: info.path,
        }
    }
}

/// Reads real battery percentage for any Bluetooth HID device from `/sys/class/power_supply/hid-*`.
fn read_bluetooth_hid_battery() -> Option<StatusSnapshot> {
    let entries = fs::read_dir("/sys/class/power_supply").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().into_string().ok()?;
        if !name.starts_with("hid-") {
            continue;
        }
        let dir = entry.path();
        let cap: u8 = fs::read_to_string(dir.join("capacity"))
            .ok()
            .and_then(|s| s.trim().parse::<u8>().ok())?;
        let status = fs::read_to_string(dir.join("status"))
            .unwrap_or_default()
            .trim()
            .to_string();
        let model = fs::read_to_string(dir.join("model_name"))
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "Bluetooth HID Device".to_string());
        return Some(StatusSnapshot {
            connected: true,
            is_online: true,
            mode: "Bluetooth".to_string(),
            battery: cap.min(100),
            is_charging: status.eq_ignore_ascii_case("Charging"),
            firmware: "BT".to_string(),
            product_name: model,
            device_path: dir.display().to_string(),
        });
    }
    None
}

fn find_evofox_usb_devnode() -> Option<String> {
    let entries = fs::read_dir("/sys/bus/usb/devices").ok()?;
    for entry in entries.flatten() {
        let dir = entry.path();
        let vid = fs::read_to_string(dir.join("idVendor")).ok()?;
        if vid.trim().eq_ignore_ascii_case("1a2c") {
            let pid = fs::read_to_string(dir.join("idProduct")).unwrap_or_default();
            let pid_t = pid.trim();
            if pid_t.eq_ignore_ascii_case("8ff0") || pid_t.eq_ignore_ascii_case("a157") {
                let bus: u32 = fs::read_to_string(dir.join("busnum")).ok()?.trim().parse().ok()?;
                let dev: u32 = fs::read_to_string(dir.join("devnum")).ok()?.trim().parse().ok()?;
                return Some(format!("/dev/bus/usb/{:03}/{:03}", bus, dev));
            }
        }
    }
    None
}

fn epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
