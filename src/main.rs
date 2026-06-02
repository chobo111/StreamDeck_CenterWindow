#![windows_subsystem = "windows"]

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::collections::HashMap;
use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::{Arc, Mutex};
use tokio_tungstenite::{connect_async, tungstenite::protocol::Message};
use tokio::time::{sleep, Duration};
use tokio::sync::mpsc;
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowTextLengthW, IsWindowVisible, MoveWindow, SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, IsIconic, GetWindowLongW, GWL_STYLE, WS_CHILD
};

#[derive(Debug, Clone)]
struct Settings {
    short_press: String,
    long_press: String,
    hold_duration: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            short_press: "center_top".to_string(),
            long_press: "center_all".to_string(),
            hold_duration: 500,
        }
    }
}

fn log_msg(msg: &str) {
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open("plugin_debug.log")
    {
        let _ = writeln!(file, "{}", msg);
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = env::args().collect();
    let mut port = "28196".to_string();
    let mut plugin_uuid = "".to_string();
    let mut register_event = "".to_string();

    for i in 0..args.len() {
        if args[i] == "-port" && i + 1 < args.len() {
            port = args[i + 1].clone();
        } else if args[i] == "-pluginUUID" && i + 1 < args.len() {
            plugin_uuid = args[i + 1].clone();
        } else if args[i] == "-registerEvent" && i + 1 < args.len() {
            register_event = args[i + 1].clone();
        }
    }

    log_msg(&format!("Started with UUID: {}", plugin_uuid));

    if plugin_uuid.is_empty() {
        center_top_window();
        return;
    }

    let ws_url = format!("ws://127.0.0.1:{}", port);
    let ws_conn = connect_async(ws_url).await;
    if ws_conn.is_err() {
        log_msg("WebSocket connection failed");
        return;
    }
    let (ws_stream, _) = ws_conn.unwrap();
    let (mut write, mut read) = ws_stream.split();

    let reg_msg = format!(r#"{{"event":"{}","uuid":"{}"}}"#, register_event, plugin_uuid);
    let _ = write.send(Message::Text(reg_msg.into())).await;
    log_msg("Registered plugin");

    let contexts_settings: Arc<Mutex<HashMap<String, Settings>>> = Arc::new(Mutex::new(HashMap::new()));
    let cancel_senders: Arc<Mutex<HashMap<String, mpsc::Sender<()>>>> = Arc::new(Mutex::new(HashMap::new()));

    while let Some(msg) = read.next().await {
        if let Ok(Message::Text(text)) = msg {
            let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let event = parsed["event"].as_str().unwrap_or("");
            let context = parsed["context"].as_str().unwrap_or("").to_string();

            if event == "didReceiveSettings" || event == "willAppear" {
                let s = &parsed["payload"]["settings"];
                let short_press = s["shortPressAction"].as_str().unwrap_or("center_top").to_string();
                let long_press = s["longPressAction"].as_str().unwrap_or("center_all").to_string();
                let hold_duration = s["holdDuration"].as_u64().unwrap_or(500);
                
                let mut guard = contexts_settings.lock().unwrap();
                guard.insert(context.clone(), Settings { short_press, long_press, hold_duration });
                log_msg(&format!("Settings updated: {:?}", guard.get(&context)));
            } else if event == "keyDown" {
                log_msg("keyDown event");
                
                let settings = {
                    let guard = contexts_settings.lock().unwrap();
                    guard.get(&context).cloned().unwrap_or_default()
                };

                let (tx, mut rx) = mpsc::channel(1);
                {
                    let mut guard = cancel_senders.lock().unwrap();
                    guard.insert(context.clone(), tx);
                }

                let ctx_clone = context.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        _ = sleep(Duration::from_millis(settings.hold_duration)) => {
                            // Hold duration elapsed without cancellation
                            log_msg(&format!("Hold duration ({}ms) reached! Executing long_press: {}", settings.hold_duration, settings.long_press));
                            if settings.long_press == "center_top" {
                                center_top_window();
                            } else if settings.long_press == "center_all" {
                                center_all_windows();
                            }
                        }
                        _ = rx.recv() => {
                            // Cancelled by keyUp before duration elapsed
                            log_msg(&format!("Hold cancelled. Executing short_press: {}", settings.short_press));
                            if settings.short_press == "center_top" {
                                center_top_window();
                            } else if settings.short_press == "center_all" {
                                center_all_windows();
                            }
                        }
                    }
                });

            } else if event == "keyUp" {
                log_msg("keyUp event");
                let mut guard = cancel_senders.lock().unwrap();
                if let Some(tx) = guard.remove(&context) {
                    // Send cancellation signal. If it fails, it means the sleep task already finished.
                    let _ = tx.try_send(());
                }
            }
        }
    }
}

fn center_top_window() {
    log_msg("Executing center_top_window");
    unsafe {
        let hwnd = GetForegroundWindow();
        if !hwnd.is_invalid() {
            center_window(hwnd);
        }
    }
}

fn center_all_windows() {
    log_msg("Executing center_all_windows");
    unsafe {
        let _ = EnumWindows(Some(enum_windows_proc), LPARAM(0));
    }
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, _: LPARAM) -> BOOL {
    if IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        if (style & WS_CHILD.0) == 0 {
            let title_len = GetWindowTextLengthW(hwnd);
            if title_len > 0 {
                center_window(hwnd);
            }
        }
    }
    BOOL::from(true)
}

fn center_window(hwnd: HWND) {
    unsafe {
        let mut window_rect = RECT::default();
        if GetWindowRect(hwnd, &mut window_rect).is_err() {
            return;
        }

        let w = window_rect.right - window_rect.left;
        let h = window_rect.bottom - window_rect.top;

        if w >= 1920 && h >= 1080 { 
            // Skip maximized or full-screen windows
        }

        let mut work_area = RECT::default();
        let result = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work_area as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );

        if result.is_ok() {
            let screen_w = work_area.right - work_area.left;
            let screen_h = work_area.bottom - work_area.top;

            let new_x = work_area.left + (screen_w - w) / 2;
            let new_y = work_area.top + (screen_h - h) / 2;

            let _ = MoveWindow(hwnd, new_x, new_y, w, h, true);
        }
    }
}
