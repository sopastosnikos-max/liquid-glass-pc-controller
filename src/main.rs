use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::get,
    Router,
};
use base64::{engine::general_purpose, Engine as _};
use enigo::{Enigo, Keyboard, Mouse, Settings};
use image::{codecs::jpeg::JpegEncoder, DynamicImage};
use rand::{distributions::Alphanumeric, Rng};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::Cursor,
    net::SocketAddr,
    path::PathBuf,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use sysinfo::System;
use tokio::sync::broadcast;
use tower_http::cors::CorsLayer;
use xcap::Monitor;

static MOBILE_HTML: &str = include_str!("../mobile-v4.html");
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const APP_VALUE_NAME: &str = "LiquidGlassPCController";

#[derive(Deserialize)]
struct WsParams {
    token: Option<String>,
}

#[derive(Deserialize, Debug)]
#[serde(tag = "type")]
enum ClientMsg {
    #[serde(rename = "mouse_move")]
    MouseMove { dx: i32, dy: i32 },
    #[serde(rename = "click")]
    Click { button: String },
    #[serde(rename = "scroll")]
    Scroll { dx: i32, dy: i32 },
    #[serde(rename = "key_text")]
    KeyText { text: String },
    #[serde(rename = "shortcut")]
    Shortcut { combo: String },
    #[serde(rename = "media")]
    Media { action: String },
    #[serde(rename = "launch")]
    Launch { target: String },
    #[serde(rename = "power")]
    Power { mode: String },
    #[serde(rename = "screen_stream")]
    ScreenStream { enabled: bool },
    #[serde(rename = "set_autostart")]
    SetAutostart { enabled: bool },
    #[serde(rename = "get_autostart")]
    GetAutostart,
    #[serde(rename = "kvm_click")]
    KvmClick {
        nx: f64,
        ny: f64,
        button: String,
    },
    #[serde(rename = "kvm_move")]
    KvmMove { nx: f64, ny: f64 },
}

#[derive(Serialize, Clone)]
struct ServerPush {
    kind: String,
    cpu: Option<f32>,
    ram_used_gb: Option<f64>,
    ram_total_gb: Option<f64>,
    frame_b64: Option<String>,
    autostart: Option<bool>,
    message: Option<String>,
}

struct AppState {
    tx: broadcast::Sender<String>,
    stream_active: Arc<AtomicBool>,
    secret_token: String,
}

fn get_or_create_token() -> String {
    let mut path = env::current_exe().unwrap_or_else(|_| PathBuf::from("."));
    path.set_file_name("secret.token");
    if let Ok(existing) = fs::read_to_string(&path) {
        let trimmed = existing.trim().to_string();
        if trimmed.len() >= 16 {
            return trimmed;
        }
    }
    let generated: String = rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(32)
        .map(char::from)
        .collect();
    let _ = fs::write(&path, &generated);
    generated
}

fn detect_tailscale_ip() -> Option<String> {
    let out = Command::new("tailscale").args(["ip", "-4"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let ip = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if ip.is_empty() { None } else { Some(ip) }
}

fn print_banner(url: &str) {
    println!("============================================================");
    println!("  LIQUID GLASS PC CONTROLLER v0.7 (TinyDesk + Stream Deck)");
    println!("============================================================");
    println!("  Magic Link (ανοιξε το στο Samsung A57 5G):");
    println!("  {url}");
    println!("============================================================");
}

#[tokio::main]
async fn main() {
    if !query_windows_autostart() {
        let _ = set_windows_autostart(true);
    }

    let secret_token = get_or_create_token();
    let host_ip = detect_tailscale_ip().unwrap_or_else(|| "127.0.0.1".to_string());
    let magic_url = format!("http://{}:8000/?token={}", host_ip, secret_token);

    print_banner(&magic_url);

    if let Ok(mut p) = env::current_exe() {
        p.set_file_name("MAGIC_LINK.txt");
        let _ = fs::write(p, &magic_url);
    }

    let (tx, _) = broadcast::channel::<String>(32);
    let stream_active = Arc::new(AtomicBool::new(false));

    let state = Arc::new(AppState {
        tx: tx.clone(),
        stream_active: stream_active.clone(),
        secret_token,
    });

    let stats_tx = tx.clone();
    tokio::spawn(async move {
        let mut sys = System::new_all();
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            sys.refresh_cpu_usage();
            sys.refresh_memory();

            let cpu = sys.global_cpu_usage();
            let ram_used_gb = sys.used_memory() as f64 / 1_073_741_824.0;
            let ram_total_gb = sys.total_memory() as f64 / 1_073_741_824.0;

            let payload = ServerPush {
                kind: "stats".to_string(),
                cpu: Some(cpu),
                ram_used_gb: Some(ram_used_gb),
                ram_total_gb: Some(ram_total_gb),
                frame_b64: None,
                autostart: None,
                message: None,
            };

            if let Ok(json) = serde_json::to_string(&payload) {
                let _ = stats_tx.send(json);
            }
        }
    });

    let screen_tx = tx.clone();
    let screen_flag = stream_active.clone();
    tokio::spawn(async move {
        loop {
            if !screen_flag.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(400)).await;
                continue;
            }

            if let Some(b64) = capture_primary_jpeg_b64() {
                let payload = ServerPush {
                    kind: "screen".to_string(),
                    cpu: None,
                    ram_used_gb: None,
                    ram_total_gb: None,
                    frame_b64: Some(b64),
                    autostart: None,
                    message: None,
                };
                if let Ok(json) = serde_json::to_string(&payload) {
                    let _ = screen_tx.send(json);
                }
            }

            tokio::time::sleep(Duration::from_millis(240)).await;
        }
    });

    let app = Router::new()
        .route("/", get(index_handler))
        .route("/ws", get(ws_handler))
        .layer(CorsLayer::permissive())
        .with_state(state);

    let addr = SocketAddr::from(([0, 0, 0, 0], 8000));
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}

async fn index_handler(
    Query(params): Query<WsParams>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    if params.token.as_deref() != Some(state.secret_token.as_str()) {
        return (
            StatusCode::UNAUTHORIZED,
            Html("<h1>401 Unauthorized</h1><p>Απαιτείται το έγκυρο Magic Link του PC.</p>".to_string()),
        )
            .into_response();
    }
    Html(MOBILE_HTML).into_response()
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    Query(params): Query<WsParams>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    if params.token.as_deref() != Some(state.secret_token.as_str()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ws.on_upgrade(|socket| handle_socket(socket, state)).into_response()
}

async fn handle_socket(mut socket: WebSocket, state: Arc<AppState>) {
    let mut rx = state.tx.subscribe();
    let mut enigo = Enigo::new(&Settings::default()).expect("Failed to init Enigo");

    let initial_status = ServerPush {
        kind: "autostart".to_string(),
        cpu: None,
        ram_used_gb: None,
        ram_total_gb: None,
        frame_b64: None,
        autostart: Some(query_windows_autostart()),
        message: None,
    };
    if let Ok(json) = serde_json::to_string(&initial_status) {
        let _ = socket.send(Message::Text(json)).await;
    }

    loop {
        tokio::select! {
            Ok(msg_json) = rx.recv() => {
                if socket.send(Message::Text(msg_json)).await.is_err() {
                    break;
                }
            }
            Some(Ok(msg)) = socket.recv() => {
                if let Message::Text(text) = msg {
                    if let Ok(cmd) = serde_json::from_str::<ClientMsg>(&text) {
                        if let Some(reply) = execute_command(cmd, &mut enigo, &state.stream_active) {
                            if let Ok(json) = serde_json::to_string(&reply) {
                                let _ = socket.send(Message::Text(json)).await;
                            }
                        }
                    }
                } else if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
            else => break,
        }
    }

    state.stream_active.store(false, Ordering::Relaxed);
}

fn normalized_to_screen_xy(nx: f64, ny: f64) -> Option<(i32, i32)> {
    let cx = nx.clamp(0.0, 1.0);
    let cy = ny.clamp(0.0, 1.0);
    let monitors = Monitor::all().ok()?;
    let primary = monitors.into_iter().next()?;
    let w = primary.width().ok()? as f64;
    let h = primary.height().ok()? as f64;
    Some(((cx * w).round() as i32, (cy * h).round() as i32))
}

fn execute_command(
    cmd: ClientMsg,
    enigo: &mut Enigo,
    stream_active: &Arc<AtomicBool>,
) -> Option<ServerPush> {
    match cmd {
        ClientMsg::KvmMove { nx, ny } => {
            if let Some((x, y)) = normalized_to_screen_xy(nx, ny) {
                let _ = enigo.move_mouse(x, y, enigo::Coordinate::Abs);
            }
            None
        }
        ClientMsg::KvmClick { nx, ny, button } => {
            if let Some((x, y)) = normalized_to_screen_xy(nx, ny) {
                let _ = enigo.move_mouse(x, y, enigo::Coordinate::Abs);
                let btn = if button == "right" {
                    enigo::Button::Right
                } else {
                    enigo::Button::Left
                };
                let _ = enigo.button(btn, enigo::Direction::Click);
            }
            None
        }
        ClientMsg::MouseMove { dx, dy } => {
            let _ = enigo.move_mouse(dx, dy, enigo::Coordinate::Rel);
            None
        }
        ClientMsg::Click { button } => {
            let btn = if button == "right" {
                enigo::Button::Right
            } else {
                enigo::Button::Left
            };
            let _ = enigo.button(btn, enigo::Direction::Click);
            None
        }
        ClientMsg::Scroll { dx, dy } => {
            if dy != 0 {
                let _ = enigo.scroll(dy, enigo::Axis::Vertical);
            }
            if dx != 0 {
                let _ = enigo.scroll(dx, enigo::Axis::Horizontal);
            }
            None
        }
        ClientMsg::KeyText { text } => {
            let _ = enigo.text(&text);
            None
        }
        ClientMsg::Shortcut { combo } => {
            match combo.as_str() {
                "alt_tab" => {
                    let _ = enigo.key(enigo::Key::Alt, enigo::Direction::Press);
                    let _ = enigo.key(enigo::Key::Tab, enigo::Direction::Click);
                    let _ = enigo.key(enigo::Key::Alt, enigo::Direction::Release);
                }
                "win" => {
                    let _ = enigo.key(enigo::Key::Meta, enigo::Direction::Click);
                }
                "task_mgr" => {
                    let _ = Command::new("cmd").args(["/C", "start", "taskmgr"]).spawn();
                }
                "copy" => {
                    let _ = enigo.key(enigo::Key::Control, enigo::Direction::Press);
                    let _ = enigo.key(enigo::Key::Unicode('c'), enigo::Direction::Click);
                    let _ = enigo.key(enigo::Key::Control, enigo::Direction::Release);
                }
                "paste" => {
                    let _ = enigo.key(enigo::Key::Control, enigo::Direction::Press);
                    let _ = enigo.key(enigo::Key::Unicode('v'), enigo::Direction::Click);
                    let _ = enigo.key(enigo::Key::Control, enigo::Direction::Release);
                }
                "snip" => {
                    let _ = enigo.key(enigo::Key::Meta, enigo::Direction::Press);
                    let _ = enigo.key(enigo::Key::Shift, enigo::Direction::Press);
                    let _ = enigo.key(enigo::Key::Unicode('s'), enigo::Direction::Click);
                    let _ = enigo.key(enigo::Key::Shift, enigo::Direction::Release);
                    let _ = enigo.key(enigo::Key::Meta, enigo::Direction::Release);
                }
                "desktop" => {
                    let _ = enigo.key(enigo::Key::Meta, enigo::Direction::Press);
                    let _ = enigo.key(enigo::Key::Unicode('d'), enigo::Direction::Click);
                    let _ = enigo.key(enigo::Key::Meta, enigo::Direction::Release);
                }
                "enter" => {
                    let _ = enigo.key(enigo::Key::Return, enigo::Direction::Click);
                }
                "esc" => {
                    let _ = enigo.key(enigo::Key::Escape, enigo::Direction::Click);
                }
                _ => {}
            }
            None
        }
        ClientMsg::Media { action } => {
            let key = match action.as_str() {
                "play_pause" => Some(enigo::Key::MediaPlayPause),
                "next" => Some(enigo::Key::MediaNextTrack),
                "prev" => Some(enigo::Key::MediaPrevTrack),
                "mute" => Some(enigo::Key::VolumeMute),
                "vol_up" => Some(enigo::Key::VolumeUp),
                "vol_down" => Some(enigo::Key::VolumeDown),
                _ => None,
            };
            if let Some(k) = key {
                let _ = enigo.key(k, enigo::Direction::Click);
            }
            None
        }
        ClientMsg::Launch { target } => {
            match target.as_str() {
                "youtube" => {
                    let _ = Command::new("cmd")
                        .args(["/C", "start", "https://www.youtube.com"])
                        .spawn();
                }
                "browser" => {
                    let _ = Command::new("cmd").args(["/C", "start", "msedge"]).spawn();
                }
                "explorer" => {
                    let _ = Command::new("cmd").args(["/C", "start", "explorer"]).spawn();
                }
                "calc" => {
                    let _ = Command::new("cmd").args(["/C", "start", "calc"]).spawn();
                }
                "notepad" => {
                    let _ = Command::new("cmd").args(["/C", "start", "notepad"]).spawn();
                }
                _ => {}
            }
            None
        }
        ClientMsg::Power { mode } => match mode.as_str() {
            "lock" => {
                let _ = Command::new("rundll32.exe")
                    .args(["user32.dll,LockWorkStation"])
                    .spawn();
                None
            }
            "sleep" => {
                let _ = Command::new("rundll32.exe")
                    .args(["powrprof.dll,SetSuspendState", "0,1,0"])
                    .spawn();
                None
            }
            "restart" => {
                let _ = Command::new("shutdown").args(["/r", "/t", "5"]).spawn();
                None
            }
            "shutdown" => {
                let _ = Command::new("shutdown").args(["/s", "/t", "5"]).spawn();
                None
            }
            _ => None,
        },
        ClientMsg::ScreenStream { enabled } => {
            stream_active.store(enabled, Ordering::Relaxed);
            None
        }
        ClientMsg::SetAutostart { enabled } => {
            let ok = set_windows_autostart(enabled);
            let current = query_windows_autostart();
            Some(ServerPush {
                kind: "autostart".to_string(),
                cpu: None,
                ram_used_gb: None,
                ram_total_gb: None,
                frame_b64: None,
                autostart: Some(current),
                message: Some(if ok {
                    if current {
                        "Ενεργοποιήθηκε η εκκίνηση με τα Windows 11".to_string()
                    } else {
                        "Απενεργοποιήθηκε η εκκίνηση με τα Windows 11".to_string()
                    }
                } else {
                    "Σφάλμα αλλαγής ρύθμισης εκκίνησης".to_string()
                }),
            })
        }
        ClientMsg::GetAutostart => Some(ServerPush {
            kind: "autostart".to_string(),
            cpu: None,
            ram_used_gb: None,
            ram_total_gb: None,
            frame_b64: None,
            autostart: Some(query_windows_autostart()),
            message: None,
        }),
    }
}

#[cfg(target_os = "windows")]
fn query_windows_autostart() -> bool {
    Command::new("reg")
        .args(["query", RUN_KEY, "/v", APP_VALUE_NAME])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(not(target_os = "windows"))]
fn query_windows_autostart() -> bool {
    false
}

#[cfg(target_os = "windows")]
fn set_windows_autostart(enabled: bool) -> bool {
    if enabled {
        let Ok(exe_path) = env::current_exe() else {
            return false;
        };
        let quoted = format!("\"{}\"", exe_path.display());
        Command::new("reg")
            .args([
                "add",
                RUN_KEY,
                "/v",
                APP_VALUE_NAME,
                "/t",
                "REG_SZ",
                "/d",
                &quoted,
                "/f",
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    } else {
        Command::new("reg")
            .args(["delete", RUN_KEY, "/v", APP_VALUE_NAME, "/f"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
}

#[cfg(not(target_os = "windows"))]
fn set_windows_autostart(_enabled: bool) -> bool {
    false
}

fn capture_primary_jpeg_b64() -> Option<String> {
    let monitors = Monitor::all().ok()?;
    let primary = monitors.into_iter().next()?;
    let rgba = primary.capture_image().ok()?;
    let dyn_img = DynamicImage::ImageRgba8(rgba);
    let resized = dyn_img.resize(960, 540, image::imageops::FilterType::Nearest);

    let mut buf = Cursor::new(Vec::new());
    let mut enc = JpegEncoder::new_with_quality(&mut buf, 60);
    resized.write_with_encoder(&mut enc).ok()?;
    Some(general_purpose::STANDARD.encode(buf.into_inner()))
}
