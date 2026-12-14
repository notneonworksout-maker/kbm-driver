mod controller;
mod devices;
mod effects;
mod hid;
mod json;
mod logger;
mod mouse;
mod smart;
mod storage;
mod watcher;
mod ws;

use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use controller::ControllerManager;
use devices::DeviceRegistry;
use effects::EffectsEngine;
use hid::{json_escape, scan_devices, HidManager};
use logger::Logger;
use mouse::MouseManager;
use smart::SmartManager;
use storage::Storage;
use ws::{compute_accept_key, read_frame, write_close, write_pong, write_text, WsMessage};

const DEFAULT_PORT: u16 = 3477;
const GRACE_SHUTDOWN_SECS: u64 = 5;
const INITIAL_CONNECT_TIMEOUT_SECS: u64 = 60;

struct Config {
    port: u16,
    app_root: PathBuf,
    web_dir: PathBuf,
    log_path: PathBuf,
    open_browser: bool,
    auto_shutdown: bool,
    tray_mode: bool,
    browser_cmd: Option<String>,
}

struct ClientHub {
    clients: Mutex<Vec<(usize, Arc<Mutex<TcpStream>>)>>,
    next_id: AtomicUsize,
    active_count: AtomicUsize,
    ever_connected: AtomicBool,
    last_disconnect_ms: AtomicU64,
}

impl ClientHub {
    fn new() -> Self {
        Self {
            clients: Mutex::new(Vec::new()),
            next_id: AtomicUsize::new(1),
            active_count: AtomicUsize::new(0),
            ever_connected: AtomicBool::new(false),
            last_disconnect_ms: AtomicU64::new(0),
        }
    }

    fn add(&self, stream: Arc<Mutex<TcpStream>>) -> usize {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.clients.lock().unwrap().push((id, stream));
        self.active_count.fetch_add(1, Ordering::SeqCst);
        self.ever_connected.store(true, Ordering::SeqCst);
        id
    }

    fn remove(&self, id: usize) {
        let mut guard = self.clients.lock().unwrap();
        let before = guard.len();
        guard.retain(|(cid, _)| *cid != id);
        if guard.len() < before {
            let prev = self.active_count.fetch_sub(1, Ordering::SeqCst);
            if prev <= 1 {
                self.last_disconnect_ms.store(now_ms(), Ordering::SeqCst);
            }
        }
    }

    fn broadcast(&self, text: &str) {
        let snapshot: Vec<Arc<Mutex<TcpStream>>> = self
            .clients
            .lock()
            .unwrap()
            .iter()
            .map(|(_, s)| s.clone())
            .collect();
        for s in snapshot {
            if let Ok(mut guard) = s.lock() {
                let _ = write_text(&mut guard, text);
            }
        }
    }
}

struct WatcherState {
    matched_process: Option<String>,
    active_profile: Option<String>,
}

struct AppState {
    web_dir: PathBuf,
    logger: Logger,
    hid: Arc<HidManager>,
    storage: Arc<Storage>,
    smart: Arc<SmartManager>,
    effects: Arc<EffectsEngine>,
    mouse: Arc<MouseManager>,
    controller: Arc<ControllerManager>,
    registry: DeviceRegistry,
    hub: ClientHub,
    watcher_state: Mutex<WatcherState>,
    tray_mode: bool,
    shutdown: Arc<AtomicBool>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn resolve_default_paths() -> (PathBuf, PathBuf, PathBuf) {
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));

    let mut candidates = Vec::new();
    if let Some(ref d) = exe_dir {
        candidates.push(d.clone());
        if let Some(p1) = d.parent() {
            candidates.push(p1.to_path_buf());
            if let Some(p2) = p1.parent() {
                candidates.push(p2.to_path_buf());
            }
        }
    }
    if let Ok(cwd) = env::current_dir() {
        candidates.push(cwd);
    }

    for cand in candidates {
        let web = cand.join("web");
        if web.join("index.html").is_file() {
            return (cand.clone(), web, cand.join("evofox-ronin.log"));
        }
    }

    let fallback_root = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    (
        fallback_root.clone(),
        fallback_root.join("web"),
        fallback_root.join("evofox-ronin.log"),
    )
}

fn parse_args() -> Config {
    let (default_root, default_web, default_log) = resolve_default_paths();
    let mut cfg = Config {
        port: DEFAULT_PORT,
        app_root: default_root,
        web_dir: default_web,
        log_path: default_log,
        open_browser: true,
        auto_shutdown: false, // Unified app: stays alive in GNOME tray when tab closes
        tray_mode: true,      // Always launch GNOME tray alongside the UI
        browser_cmd: None,
    };

    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<u16>().ok()) {
                    cfg.port = v;
                    i += 1;
                }
            }
            "--web-dir" => {
                if let Some(v) = args.get(i + 1) {
                    cfg.web_dir = PathBuf::from(v);
                    i += 1;
                }
            }
            "--log" => {
                if let Some(v) = args.get(i + 1) {
                    cfg.log_path = PathBuf::from(v);
                    i += 1;
                }
            }
            "--browser" => {
                if let Some(v) = args.get(i + 1) {
                    cfg.browser_cmd = Some(v.clone());
                    i += 1;
                }
            }
            "--tray" => {
                // Silent tray-only startup (used for login autostart)
                cfg.tray_mode = true;
                cfg.open_browser = false;
                cfg.auto_shutdown = false;
            }
            "--no-tray" => {
                cfg.tray_mode = false;
                cfg.auto_shutdown = true;
            }
            "--no-open" => cfg.open_browser = false,
            "--no-autoshutdown" => cfg.auto_shutdown = false,
            "--help" | "-h" => {
                println!(
                    "EvoFox Ronin Rust App\n\
                     Usage: evofox-ronin-app [OPTIONS]\n\n\
                     Options:\n\
                       --port <PORT>         Local port (default: 3477)\n\
                       --web-dir <DIR>       Path to frontend web directory\n\
                       --log <FILE>          Path to log file (default: ./evofox-ronin.log)\n\
                       --browser <CMD>       Browser command (default: xdg-open)\n\
                       --tray                Run with GNOME system tray icon & background auto-switcher\n\
                       --no-open             Do not automatically open the browser\n\
                       --no-autoshutdown     Keep running after browser tab closes\n"
                );
                std::process::exit(0);
            }
            _ => {}
        }
        i += 1;
    }
    cfg
}

fn open_in_browser(url: &str, browser_cmd: Option<&str>, logger: &Logger) {
    let cmd_name = browser_cmd.unwrap_or("xdg-open");
    logger.info(&format!("Launching UI in browser via '{} {}'", cmd_name, url));
    if let Err(e) = Command::new(cmd_name).arg(url).spawn() {
        logger.warn(&format!(
            "Could not auto-launch browser with '{}': {}. Open {} manually.",
            cmd_name, e, url
        ));
    }
}

fn main() {
    let cfg = parse_args();
    let logger = Logger::new(&cfg.log_path).expect("Failed to initialize log file");

    logger.log(
        "SYSTEM",
        "================================================================",
    );
    logger.log(
        "SYSTEM",
        &format!(
            "Starting evofox-ronin-app v1.1.0 | port={} | tray={} | auto_shutdown={} | log_file={}",
            cfg.port,
            cfg.tray_mode,
            cfg.auto_shutdown,
            logger.path().display()
        ),
    );

    if !cfg.web_dir.join("index.html").is_file() {
        logger.error(&format!(
            "Frontend index.html not found in {}",
            cfg.web_dir.display()
        ));
        std::process::exit(1);
    }

    let bind_addr = format!("127.0.0.1:{}", cfg.port);
    let listener = match TcpListener::bind(&bind_addr) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            let url = format!("http://127.0.0.1:{}", cfg.port);
            logger.info(&format!(
                "KBM Driver is already running on {}.",
                bind_addr
            ));
            if cfg.open_browser {
                open_in_browser(&url, cfg.browser_cmd.as_deref(), &logger);
            }
            return;
        }
        Err(e) => {
            logger.error(&format!("Failed to bind {}: {}", bind_addr, e));
            std::process::exit(1);
        }
    };

    let actual_port = listener.local_addr().map(|a| a.port()).unwrap_or(cfg.port);
    let url = format!("http://127.0.0.1:{}", actual_port);
    logger.info(&format!(
        "Listening on {} (WebSocket at ws://127.0.0.1:{}/ws)",
        url, actual_port
    ));

    let storage = Arc::new(Storage::new(&cfg.app_root, logger.clone()));
    let hid = Arc::new(HidManager::new(logger.clone()));
    let smart = Arc::new(SmartManager::new(&cfg.app_root, &cfg.web_dir, logger.clone()));
    let effects = Arc::new(EffectsEngine::new(logger.clone()));
    let mouse = Arc::new(MouseManager::new(&cfg.app_root, logger.clone()));
    let controller = Arc::new(ControllerManager::new(logger.clone()));
    let registry = DeviceRegistry::new(&cfg.app_root, logger.clone());
    let shutdown = Arc::new(AtomicBool::new(false));
    let state = Arc::new(AppState {
        web_dir: cfg.web_dir.clone(),
        logger: logger.clone(),
        hid: hid.clone(),
        storage: storage.clone(),
        smart: smart.clone(),
        effects: effects.clone(),
        mouse,
        controller: controller.clone(),
        registry,
        hub: ClientHub::new(),
        watcher_state: Mutex::new(WatcherState {
            matched_process: None,
            active_profile: None,
        }),
        tray_mode: cfg.tray_mode,
        shutdown: shutdown.clone(),
    });

    // Spawn Smart Automation, Chroma FX Studio, & GameSir Cyclone 2 workers
    smart::spawn_smart_workers(smart, hid.clone(), storage.clone(), logger.clone(), shutdown.clone());
    effects::spawn_effects_worker(effects, hid, storage, logger.clone(), shutdown.clone());
    controller.spawn_worker(shutdown);

    // Initial HID scan on startup
    let _ = state.hid.list_devices();

    // Hotplug watcher thread (checks /sys/class/hidraw every 1.5s)
    {
        let st = state.clone();
        thread::spawn(move || {
            let mut known: HashSet<String> = scan_devices(&st.logger)
                .into_iter()
                .map(|d| d.id)
                .collect();

            while !st.shutdown.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(1500));
                if st.shutdown.load(Ordering::Relaxed) {
                    break;
                }
                let current_devs = scan_devices(&st.logger);
                let current_ids: HashSet<String> =
                    current_devs.iter().map(|d| d.id.clone()).collect();

                for dev in &current_devs {
                    if !known.contains(&dev.id) {
                        st.logger.log(
                            "HID",
                            &format!(
                                "Hotplug CONNECT: {} ({} VID=0x{:04X} PID=0x{:04X})",
                                dev.path, dev.product_name, dev.vendor_id, dev.product_id
                            ),
                        );
                        let msg =
                            format!("{{\"event\":\"connect\",\"device\":{}}}", dev.to_json());
                        st.hub.broadcast(&msg);
                    }
                }

                for old_id in &known {
                    if !current_ids.contains(old_id) {
                        st.logger
                            .log("HID", &format!("Hotplug DISCONNECT: /dev/{}", old_id));
                        if st.hid.current_device_id().as_deref() == Some(old_id.as_str()) {
                            st.hid.close();
                        }
                        let msg = format!(
                            "{{\"event\":\"disconnect\",\"deviceId\":\"{}\"}}",
                            json_escape(old_id)
                        );
                        st.hub.broadcast(&msg);
                    }
                }

                known = current_ids;
            }
        });
    }

    // Game & App Process Auto-Switcher thread (scans /proc every 2s)
    {
        let st = state.clone();
        thread::spawn(move || {
            let mut last_matched_proc: Option<String> = None;
            let icon_path = st.web_dir.join("assets").join("icon-192.png");

            while !st.shutdown.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_secs(2));
                if st.shutdown.load(Ordering::Relaxed) {
                    break;
                }

                let rules = st.storage.get_rules();
                if !rules.enabled || rules.rules.is_empty() {
                    if last_matched_proc.is_some() {
                        last_matched_proc = None;
                        let mut ws_st = st.watcher_state.lock().unwrap();
                        ws_st.matched_process = None;
                    }
                    continue;
                }

                let matched = watcher::find_matching_rule(&rules)
                    .map(|(p, prof)| (p.to_string(), prof.to_string()));

                match matched {
                    Some((proc_name, target_profile)) => {
                        if last_matched_proc.as_deref() != Some(proc_name.as_str()) {
                            last_matched_proc = Some(proc_name.clone());
                            {
                                let mut ws_st = st.watcher_state.lock().unwrap();
                                ws_st.matched_process = Some(proc_name.clone());
                                ws_st.active_profile = Some(target_profile.clone());
                            }
                            st.logger.log(
                                "WATCHER",
                                &format!(
                                    "Detected '{}' -> auto-switching to profile '{}'",
                                    proc_name, target_profile
                                ),
                            );
                            trigger_profile_switch(
                                &st,
                                &target_profile,
                                Some(&proc_name),
                                Some(&icon_path),
                            );
                        }
                    }
                    None => {
                        if let Some(prev_proc) = last_matched_proc.take() {
                            let fallback = rules.default_profile.clone();
                            {
                                let mut ws_st = st.watcher_state.lock().unwrap();
                                ws_st.matched_process = None;
                                ws_st.active_profile = Some(fallback.clone());
                            }
                            st.logger.log(
                                "WATCHER",
                                &format!(
                                    "'{}' exited -> restoring default profile '{}'",
                                    prev_proc, fallback
                                ),
                            );
                            trigger_profile_switch(&st, &fallback, None, Some(&icon_path));
                        }
                    }
                }
            }
        });
    }

    // On-demand auto-shutdown watchdog (disabled in --tray mode)
    if cfg.auto_shutdown {
        let st = state.clone();
        let started_ms = now_ms();
        thread::spawn(move || loop {
            thread::sleep(Duration::from_millis(500));
            if st.shutdown.load(Ordering::Relaxed) {
                break;
            }
            let active = st.hub.active_count.load(Ordering::SeqCst);
            let ever = st.hub.ever_connected.load(Ordering::SeqCst);
            let now = now_ms();

            if ever && active == 0 {
                let last_dc = st.hub.last_disconnect_ms.load(Ordering::SeqCst);
                if last_dc > 0 && now.saturating_sub(last_dc) >= GRACE_SHUTDOWN_SECS * 1000 {
                    st.logger.log(
                        "SYSTEM",
                        "All browser tabs closed and grace period elapsed. Shutting down cleanly (0 background resources).",
                    );
                    st.shutdown.store(true, Ordering::SeqCst);
                    st.hid.close();
                    std::process::exit(0);
                }
            } else if !ever && now.saturating_sub(started_ms) >= INITIAL_CONNECT_TIMEOUT_SECS * 1000
            {
                st.logger.log(
                    "SYSTEM",
                    "No browser client connected within 60s. Exiting cleanly.",
                );
                st.shutdown.store(true, Ordering::SeqCst);
                st.hid.close();
                std::process::exit(0);
            }
        });
    }

    // Launch GNOME AppIndicator tray helper AND optionally open UI
    if cfg.tray_mode {
        let tray_script = cfg.app_root.join("tray.py");
        if tray_script.is_file() {
            logger.info(&format!(
                "Launching GNOME system tray helper: python3 {} --port {}",
                tray_script.display(),
                actual_port
            ));
            if let Err(e) = Command::new("python3")
                .arg(&tray_script)
                .arg("--port")
                .arg(actual_port.to_string())
                .spawn()
            {
                logger.warn(&format!("Failed to launch tray.py: {}", e));
            }
        }
    }
    if cfg.open_browser {
        open_in_browser(&url, cfg.browser_cmd.as_deref(), &logger);
    }

    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                let st = state.clone();
                thread::spawn(move || handle_connection(s, st));
            }
            Err(e) => {
                logger.warn(&format!("TCP accept error: {}", e));
            }
        }
    }
}

fn trigger_profile_switch(
    st: &Arc<AppState>,
    profile_key: &str,
    matched_proc: Option<&str>,
    icon_path: Option<&Path>,
) {
    let active_ws = st.hub.active_count.load(Ordering::SeqCst);
    if active_ws > 0 {
        // Broadcast to open UI tabs so full profile (lighting + custom RGB + remaps) applies
        let proc_json = match matched_proc {
            Some(p) => format!("\"{}\"", json_escape(p)),
            None => "null".to_string(),
        };
        let msg = format!(
            "{{\"event\":\"autoSwitchProfile\",\"profile\":\"{}\",\"process\":{}}}",
            json_escape(profile_key),
            proc_json
        );
        st.hub.broadcast(&msg);
    } else if let Some(latest_json) = st.storage.read_latest_backup() {
        // Headless / tray mode: apply lighting directly over HID
        match watcher::apply_profile_direct_hid(&st.hid, &latest_json, profile_key, &st.logger) {
            Ok(name) => {
                let body = match matched_proc {
                    Some(p) => format!("Switched to \"{}\" for {}", name, p),
                    None => format!("Restored \"{}\" profile", name),
                };
                watcher::send_desktop_notification("EvoFox Ronin", &body, icon_path);
            }
            Err(e) => {
                st.logger
                    .warn(&format!("Headless profile switch skipped: {}", e));
            }
        }
    }
}

fn handle_connection(mut stream: TcpStream, state: Arc<AppState>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let raw_path = parts[1];

    let mut upgrade_ws = false;
    let mut ws_key = String::new();
    let mut content_length: usize = 0;

    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            let lname = name.trim().to_ascii_lowercase();
            let v = val.trim();
            if lname == "upgrade" && v.eq_ignore_ascii_case("websocket") {
                upgrade_ws = true;
            } else if lname == "sec-websocket-key" {
                ws_key = v.to_string();
            } else if lname == "content-length" {
                content_length = v.parse::<usize>().unwrap_or(0);
            }
        }
    }

    let (path_only, query) = match raw_path.split_once('?') {
        Some((p, q)) => (p, q),
        None => (raw_path, ""),
    };

    if upgrade_ws && path_only == "/ws" && !ws_key.is_empty() {
        let accept = compute_accept_key(&ws_key);
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {}\r\n\r\n",
            accept
        );
        if stream.write_all(resp.as_bytes()).is_err() {
            return;
        }
        let _ = stream.flush();
        let _ = stream.set_read_timeout(None);
        handle_websocket(stream, state);
        return;
    }

    // Read HTTP request body for POST requests (capped at 2 MiB)
    let mut body_str = String::new();
    if method == "POST" && content_length > 0 && content_length <= 2 * 1024 * 1024 {
        let mut body_buf = vec![0u8; content_length];
        if reader.read_exact(&mut body_buf).is_ok() {
            body_str = String::from_utf8_lossy(&body_buf).into_owned();
        }
    }

    // REST API routes
    if path_only.starts_with("/api/") {
        handle_api(&mut stream, method, path_only, query, &body_str, &state);
        return;
    }

    if method != "GET" && method != "HEAD" {
        send_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain",
            b"Method Not Allowed",
        );
        return;
    }

    serve_static(&mut stream, path_only, &state);
}

fn handle_api(
    stream: &mut TcpStream,
    method: &str,
    path: &str,
    query: &str,
    body: &str,
    state: &Arc<AppState>,
) {
    match (method, path) {
        ("GET", "/api/health") => {
            let resp = format!(
                "{{\"ok\":true,\"app\":\"evofox-ronin-app\",\"trayMode\":{},\"logFile\":\"{}\",\"backupsDir\":\"{}\"}}",
                state.tray_mode,
                json_escape(&state.logger.path().display().to_string()),
                json_escape(&state.storage.backups_dir().display().to_string()),
            );
            send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
        }
        ("GET", "/api/status") => {
            let force = query.contains("refresh=1");
            let snap = state.hid.query_live_status(force);
            let rules = state.storage.get_rules();
            let ws_st = state.watcher_state.lock().unwrap();
            let matched = match &ws_st.matched_process {
                Some(p) => format!("\"{}\"", json_escape(p)),
                None => "null".to_string(),
            };
            let active_prof = match &ws_st.active_profile {
                Some(p) => format!("\"{}\"", json_escape(p)),
                None => "null".to_string(),
            };
            let resp = format!(
                "{{\"ok\":true,\"trayMode\":{},\"device\":{},\"watcher\":{{\"enabled\":{},\"matchedProcess\":{},\"activeProfile\":{}}}}}",
                state.tray_mode,
                snap.to_json(),
                rules.enabled,
                matched,
                active_prof
            );
            send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
        }
        ("POST", "/api/keyboard/reset-usb") => {
            match state.hid.reset_usb_dongle() {
                Ok(path) => {
                    let snap = state.hid.query_live_status(true);
                    let resp = format!(
                        "{{\"ok\":true,\"usbPath\":\"{}\",\"device\":{}}}",
                        json_escape(&path),
                        snap.to_json()
                    );
                    send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
                }
                Err(e) => {
                    let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                    send_http_response(stream, "500 Internal Server Error", "application/json; charset=utf-8", resp.as_bytes());
                }
            }
        }
        ("GET", "/api/logs") => {
            let tail = state.logger.read_tail(64 * 1024);
            send_http_response(stream, "200 OK", "text/plain; charset=utf-8", tail.as_bytes());
        }
        ("GET", "/api/backups") => {
            let list = state.storage.list_backups();
            let items: Vec<String> = list.iter().map(|b| b.to_json()).collect();
            let resp = format!(
                "{{\"ok\":true,\"dir\":\"{}\",\"backups\":[{}]}}",
                json_escape(&state.storage.backups_dir().display().to_string()),
                items.join(",")
            );
            send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
        }
        ("POST", "/api/backups") => {
            let reason = if query.contains("reason=manual") {
                "manual"
            } else {
                "auto"
            };
            match state.storage.save_backup(body, reason) {
                Ok(meta) => {
                    let resp = format!("{{\"ok\":true,\"backup\":{}}}", meta.to_json());
                    send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
                }
                Err(e) => {
                    let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                    send_http_response(stream, "400 Bad Request", "application/json; charset=utf-8", resp.as_bytes());
                }
            }
        }
        ("GET", p) if p.starts_with("/api/backups/") => {
            let file = p.trim_start_matches("/api/backups/");
            match state.storage.read_backup(file) {
                Ok(content) => {
                    send_http_response(stream, "200 OK", "application/json; charset=utf-8", content.as_bytes());
                }
                Err(e) => {
                    let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                    send_http_response(stream, "404 Not Found", "application/json; charset=utf-8", resp.as_bytes());
                }
            }
        }
        ("GET", "/api/rules") => {
            let rules = state.storage.get_rules();
            let ws_st = state.watcher_state.lock().unwrap();
            let matched = match &ws_st.matched_process {
                Some(p) => format!("\"{}\"", json_escape(p)),
                None => "null".to_string(),
            };
            let resp = format!(
                "{{\"ok\":true,\"rules\":{},\"matchedProcess\":{}}}",
                rules.to_json(),
                matched
            );
            send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
        }
        ("POST", "/api/rules") => match state.storage.save_rules(body) {
            Ok(saved) => {
                let resp = format!("{{\"ok\":true,\"rules\":{}}}", saved.to_json());
                send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
            }
            Err(e) => {
                let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                send_http_response(stream, "400 Bad Request", "application/json; charset=utf-8", resp.as_bytes());
            }
        },
        ("GET", "/api/smart") => {
            let cfg = state.smart.get();
            let resp = format!("{{\"ok\":true,\"smart\":{}}}", cfg.to_json());
            send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
        }
        ("POST", "/api/smart") => match state.smart.update(body) {
            Ok(saved) => {
                let resp = format!("{{\"ok\":true,\"smart\":{}}}", saved.to_json());
                send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
            }
            Err(e) => {
                let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                send_http_response(stream, "400 Bad Request", "application/json; charset=utf-8", resp.as_bytes());
            }
        },
        ("GET", "/api/controller/status") => {
            let resp = state.controller.status_json();
            send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
        }
        ("POST", "/api/controller/profile") => {
            let prof = json::get_u64(body, "profile").unwrap_or(1) as u8;
            match state.controller.set_profile(prof) {
                Ok(()) => send_http_response(stream, "200 OK", "application/json; charset=utf-8", b"{\"ok\":true}"),
                Err(e) => {
                    let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                    send_http_response(stream, "400 Bad Request", "application/json; charset=utf-8", resp.as_bytes());
                }
            }
        }
        ("POST", "/api/controller/rumble") => {
            let left = json::get_u64(body, "left").unwrap_or(192) as u8;
            let right = json::get_u64(body, "right").unwrap_or(192) as u8;
            match state.controller.rumble_test(left, right) {
                Ok(()) => send_http_response(stream, "200 OK", "application/json; charset=utf-8", b"{\"ok\":true}"),
                Err(e) => {
                    let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                    send_http_response(stream, "400 Bad Request", "application/json; charset=utf-8", resp.as_bytes());
                }
            }
        }
        ("POST", "/api/controller/rgb") => {
            let bri = json::get_u64(body, "brightness").unwrap_or(100) as u8;
            let arr = json::get_u8_array(body, "colors").unwrap_or_default();
            if arr.len() < 12 {
                send_http_response(stream, "400 Bad Request", "application/json; charset=utf-8", b"{\"ok\":false,\"error\":\"Expected 12 RGB bytes (4 lights x 3)\"}");
                return;
            }
            let colors = [
                (arr[0], arr[1], arr[2]),
                (arr[3], arr[4], arr[5]),
                (arr[6], arr[7], arr[8]),
                (arr[9], arr[10], arr[11]),
            ];
            match state.controller.set_rgb(colors, bri) {
                Ok(()) => send_http_response(stream, "200 OK", "application/json; charset=utf-8", b"{\"ok\":true}"),
                Err(e) => {
                    let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                    send_http_response(stream, "400 Bad Request", "application/json; charset=utf-8", resp.as_bytes());
                }
            }
        }
        ("POST", "/api/controller/rgb-live") => {
            let bri = json::get_u64(body, "brightness").map(|v| v as u8);
            let spd = json::get_u64(body, "speed").map(|v| v as u8);
            let play = if body.contains("\"playing\":true") || body.contains("\"playing\": true") {
                Some(true)
            } else if body.contains("\"playing\":false") || body.contains("\"playing\": false") {
                Some(false)
            } else {
                None
            };
            match state.controller.set_rgb_live(bri, spd, play) {
                Ok(()) => send_http_response(stream, "200 OK", "application/json; charset=utf-8", b"{\"ok\":true}"),
                Err(e) => {
                    let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                    send_http_response(stream, "400 Bad Request", "application/json; charset=utf-8", resp.as_bytes());
                }
            }
        }
        ("POST", "/api/controller/rgb-pattern") => {
            let pattern = json::get_string(body, "pattern").unwrap_or_else(|| "flow".to_string());
            let bri = json::get_u64(body, "brightness").unwrap_or(100) as u8;
            let spd = json::get_u64(body, "speed").unwrap_or(10) as u8;
            match state.controller.set_pattern(&pattern, bri, spd) {
                Ok(()) => send_http_response(stream, "200 OK", "application/json; charset=utf-8", b"{\"ok\":true}"),
                Err(e) => {
                    let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                    send_http_response(stream, "400 Bad Request", "application/json; charset=utf-8", resp.as_bytes());
                }
            }
        }
        ("POST", "/api/controller/power") => {
            let pw = if body.contains("\"pickupWake\":true") || body.contains("\"pickupWake\": true") {
                Some(true)
            } else if body.contains("\"pickupWake\":false") || body.contains("\"pickupWake\": false") {
                Some(false)
            } else {
                None
            };
            let ar = if body.contains("\"audioReactive\":true") || body.contains("\"audioReactive\": true") {
                Some(true)
            } else if body.contains("\"audioReactive\":false") || body.contains("\"audioReactive\": false") {
                Some(false)
            } else {
                None
            };
            let sleep = json::get_u64(body, "sleepMinutes").map(|v| v as u8);
            match state.controller.set_power(pw, sleep, ar) {
                Ok(()) => send_http_response(stream, "200 OK", "application/json; charset=utf-8", b"{\"ok\":true}"),
                Err(e) => {
                    let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                    send_http_response(stream, "400 Bad Request", "application/json; charset=utf-8", resp.as_bytes());
                }
            }
        }
        ("GET", "/api/effects") => {
            let resp = state.effects.status_json();
            send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
        }
        ("POST", "/api/effects") => {
            let eff = json::get_string(body, "effect");
            let speed = json::get_u64(body, "speed").map(|v| v as u8);
            state.effects.set(eff, speed);
            let resp = state.effects.status_json();
            send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
        }
        ("GET", "/api/devices") => {
            let resp = state.registry.list_json();
            send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
        }
        ("GET", "/api/mouse/dpi") => {
            let resp = state.mouse.get_dpi_json();
            send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
        }
        ("POST", "/api/mouse/dpi") => {
            let dpi = json::get_u64(body, "dpi").unwrap_or(1200) as u32;
            let raw_fps = if body.contains("\"rawFps\":true") || body.contains("\"rawFps\": true") {
                Some(true)
            } else if body.contains("\"rawFps\":false") || body.contains("\"rawFps\": false") {
                Some(false)
            } else {
                None
            };
            match state.mouse.set_dpi(dpi, raw_fps) {
                Ok(resp) => send_http_response(
                    stream,
                    "200 OK",
                    "application/json; charset=utf-8",
                    resp.as_bytes(),
                ),
                Err(e) => {
                    let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                    send_http_response(stream, "400 Bad Request", "application/json; charset=utf-8", resp.as_bytes());
                }
            }
        }
        ("GET", "/api/mouse/status") => {
            let resp = state.mouse.status_json();
            send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
        }
        ("POST", "/api/mouse/probe") => match state.mouse.probe_readonly() {
            Ok(resp) => {
                send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
            }
            Err(e) => {
                let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                send_http_response(stream, "400 Bad Request", "application/json; charset=utf-8", resp.as_bytes());
            }
        },
        ("POST", "/api/mouse/buttons") => {
            let layer = json::get_u64(body, "layer").unwrap_or(1) as u8;
            let bytes = json::get_u8_array(body, "table").unwrap_or_default();
            if bytes.len() != 64 {
                send_http_response(
                    stream,
                    "400 Bad Request",
                    "application/json; charset=utf-8",
                    b"{\"ok\":false,\"error\":\"Button table must be 64 bytes\"}",
                );
                return;
            }
            let mut arr = [0u8; 64];
            arr.copy_from_slice(&bytes);
            match state.mouse.write_layer(layer, &arr) {
                Ok(()) => send_http_response(
                    stream,
                    "200 OK",
                    "application/json; charset=utf-8",
                    b"{\"ok\":true}",
                ),
                Err(e) => {
                    let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                    send_http_response(stream, "400 Bad Request", "application/json; charset=utf-8", resp.as_bytes());
                }
            }
        }
        ("POST", "/api/mouse/reset") => {
            let layer = json::get_u64(body, "layer").unwrap_or(1) as u8;
            match state.mouse.reset_layer(layer) {
                Ok(()) => send_http_response(
                    stream,
                    "200 OK",
                    "application/json; charset=utf-8",
                    b"{\"ok\":true}",
                ),
                Err(e) => {
                    let resp = format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e));
                    send_http_response(stream, "400 Bad Request", "application/json; charset=utf-8", resp.as_bytes());
                }
            }
        }
        ("POST", "/api/switch-profile") => {
            let prof_key = json::get_string(body, "profile").unwrap_or_default();
            if prof_key.is_empty() {
                send_http_response(
                    stream,
                    "400 Bad Request",
                    "application/json; charset=utf-8",
                    b"{\"ok\":false,\"error\":\"Missing profile\"}",
                );
                return;
            }
            let icon_path = state.web_dir.join("assets").join("icon-192.png");
            {
                let mut ws_st = state.watcher_state.lock().unwrap();
                ws_st.active_profile = Some(prof_key.clone());
            }
            trigger_profile_switch(state, &prof_key, None, Some(&icon_path));
            let resp = format!(
                "{{\"ok\":true,\"profile\":\"{}\"}}",
                json_escape(&prof_key)
            );
            send_http_response(stream, "200 OK", "application/json; charset=utf-8", resp.as_bytes());
        }
        ("POST", "/api/quit") => {
            state
                .logger
                .log("SYSTEM", "Quit requested via /api/quit. Shutting down cleanly.");
            send_http_response(
                stream,
                "200 OK",
                "application/json; charset=utf-8",
                b"{\"ok\":true}",
            );
            let st = state.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(120));
                st.shutdown.store(true, Ordering::SeqCst);
                st.hid.close();
                std::process::exit(0);
            });
        }
        _ => {
            send_http_response(
                stream,
                "404 Not Found",
                "application/json; charset=utf-8",
                b"{\"ok\":false,\"error\":\"Not found\"}",
            );
        }
    }
}

fn handle_websocket(stream: TcpStream, state: Arc<AppState>) {
    let mut read_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let write_arc = Arc::new(Mutex::new(stream));
    let client_id = state.hub.add(write_arc.clone());
    state.logger.log(
        "WS",
        &format!(
            "Client #{} connected (active={})",
            client_id,
            state.hub.active_count.load(Ordering::SeqCst)
        ),
    );

    loop {
        match read_frame(&mut read_stream) {
            Ok(Some(WsMessage::Text(text))) => {
                handle_ws_command(&text, &write_arc, &state);
            }
            Ok(Some(WsMessage::Ping(payload))) => {
                if let Ok(mut w) = write_arc.lock() {
                    let _ = write_pong(&mut w, &payload);
                }
            }
            Ok(Some(WsMessage::Close)) | Ok(None) => {
                if let Ok(mut w) = write_arc.lock() {
                    let _ = write_close(&mut w);
                }
                break;
            }
            Err(e) => {
                state
                    .logger
                    .log("WS", &format!("Client #{} read ended: {}", client_id, e));
                break;
            }
        }
    }

    state.hub.remove(client_id);
    let remaining = state.hub.active_count.load(Ordering::SeqCst);
    state.logger.log(
        "WS",
        &format!("Client #{} disconnected (active={})", client_id, remaining),
    );
    // Close HID handle when the last browser tab disconnects so hidraw0 doesn't stay open idle
    if remaining == 0 {
        state.hid.close();
    }
}

fn handle_ws_command(text: &str, writer: &Arc<Mutex<TcpStream>>, state: &Arc<AppState>) {
    let cmd = json::get_string(text, "cmd").unwrap_or_default();
    let req_id = json::get_u64(text, "reqId");

    let reply = match cmd.as_str() {
        "ping" => Some("{\"event\":\"pong\"}".to_string()),
        "uiLog" => {
            let level = json::get_string(text, "level").unwrap_or_else(|| "info".to_string());
            let msg = json::get_string(text, "message").unwrap_or_default();
            state
                .logger
                .log(&format!("UI:{}", level.to_uppercase()), &msg);
            None
        }
        "list" => {
            let devs = state.hid.list_devices();
            let items: Vec<String> = devs.iter().map(|d| d.to_json()).collect();
            Some(format!(
                "{{\"reqId\":{},\"ok\":true,\"devices\":[{}]}}",
                req_id.unwrap_or(0),
                items.join(",")
            ))
        }
        "open" => {
            let dev_id = json::get_string(text, "deviceId").unwrap_or_default();
            let st_report = state.clone();
            let on_report = Arc::new(move |id: &str, report_id: u8, data: &[u8]| {
                let nums: Vec<String> = data.iter().map(|b| b.to_string()).collect();
                let ev = format!(
                    "{{\"event\":\"inputreport\",\"deviceId\":\"{}\",\"reportId\":{},\"data\":[{}]}}",
                    json_escape(id),
                    report_id,
                    nums.join(",")
                );
                st_report.hub.broadcast(&ev);
            });

            let st_dc = state.clone();
            let on_disconnect = Arc::new(move |id: &str| {
                let ev = format!(
                    "{{\"event\":\"disconnect\",\"deviceId\":\"{}\"}}",
                    json_escape(id)
                );
                st_dc.hub.broadcast(&ev);
            });

            match state.hid.open(&dev_id, on_report, on_disconnect) {
                Ok(info) => Some(format!(
                    "{{\"reqId\":{},\"ok\":true,\"device\":{}}}",
                    req_id.unwrap_or(0),
                    info.to_json()
                )),
                Err(err) => Some(format!(
                    "{{\"reqId\":{},\"ok\":false,\"error\":\"{}\"}}",
                    req_id.unwrap_or(0),
                    json_escape(&err)
                )),
            }
        }
        "close" => {
            state.hid.close();
            Some(format!("{{\"reqId\":{},\"ok\":true}}", req_id.unwrap_or(0)))
        }
        "sendReport" => {
            let dev_id = json::get_string(text, "deviceId").unwrap_or_default();
            let report_id = json::get_u64(text, "reportId").unwrap_or(0) as u8;
            let data = json::get_u8_array(text, "data").unwrap_or_default();
            // Auto-stop Chroma Studio loop if user applies a hardware lighting effect (0x07 or 0x05)
            if data.len() >= 5 && data[0] == 0xAA && (data[4] == 0x07 || data[4] == 0x05) {
                state.effects.stop();
            }
            match state.hid.send_report(&dev_id, report_id, &data) {
                Ok(()) => Some(format!("{{\"reqId\":{},\"ok\":true}}", req_id.unwrap_or(0))),
                Err(err) => Some(format!(
                    "{{\"reqId\":{},\"ok\":false,\"error\":\"{}\"}}",
                    req_id.unwrap_or(0),
                    json_escape(&err)
                )),
            }
        }
        other => Some(format!(
            "{{\"reqId\":{},\"ok\":false,\"error\":\"Unknown command: {}\"}}",
            req_id.unwrap_or(0),
            json_escape(other)
        )),
    };

    if let Some(payload) = reply {
        if let Ok(mut w) = writer.lock() {
            let _ = write_text(&mut w, &payload);
        }
    }
}

fn serve_static(stream: &mut TcpStream, req_path: &str, state: &AppState) {
    let rel = if req_path == "/" || req_path.is_empty() {
        "index.html"
    } else {
        req_path.trim_start_matches('/')
    };

    if rel.contains("..") {
        send_http_response(stream, "403 Forbidden", "text/plain", b"403 Forbidden");
        return;
    }

    let decoded = percent_decode(rel);
    let full_path = state.web_dir.join(&decoded);
    if !full_path.is_file() {
        state.logger.log("HTTP", &format!("404 GET {}", req_path));
        send_http_response(stream, "404 Not Found", "text/plain", b"404 Not Found");
        return;
    }

    let mut file = match fs::File::open(&full_path) {
        Ok(f) => f,
        Err(_) => {
            send_http_response(
                stream,
                "500 Internal Server Error",
                "text/plain",
                b"Read error",
            );
            return;
        }
    };
    let mut body = Vec::new();
    if file.read_to_end(&mut body).is_err() {
        send_http_response(
            stream,
            "500 Internal Server Error",
            "text/plain",
            b"Read error",
        );
        return;
    }

    let mime = guess_mime(&full_path);
    send_http_response(stream, "200 OK", mime, &body);
}

fn send_http_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {}\r\n\
         Content-Type: {}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-cache, no-store, must-revalidate\r\n\
         Connection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn guess_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        _ => "application/octet-stream",
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
