#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

const ENGINE_ADDR: &str = "127.0.0.1:8081";
const ENGINE_URL: &str = "http://127.0.0.1:8081/";

fn is_engine_listening() -> bool {
    let Ok(addr) = ENGINE_ADDR.parse::<SocketAddr>() else {
        return false;
    };
    TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok()
}

fn find_engine_binary() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(repo_root) = exe
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
        {
            let candidate = repo_root
                .join("rust-engine")
                .join("target")
                .join("release")
                .join("metube-rust-engine");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let fallback = PathBuf::from("/home/junhee/projects/video-downloader/rust-engine/target/release/metube-rust-engine");
    if fallback.is_file() {
        Some(fallback)
    } else {
        None
    }
}

fn ensure_engine_running() {
    if is_engine_listening() {
        return;
    }
    let Some(bin) = find_engine_binary() else {
        return;
    };

    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let dl_dir = std::env::var("DOWNLOAD_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("{home}/Downloads/metube"));
    let state_dir = std::env::var("STATE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("{dl_dir}/.metube"));

    let _ = std::fs::create_dir_all(&dl_dir);
    let _ = std::fs::create_dir_all(&state_dir);

    let mut cmd = Command::new(bin);
    cmd.env("HOST", "127.0.0.1")
        .env("PORT", "8081")
        .env("DOWNLOAD_DIR", &dl_dir)
        .env("STATE_DIR", &state_dir)
        .env("CORS_ALLOWED_ORIGINS", "*")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            let _ = libc_setsid();
            Ok(())
        });
    }
    let _ = cmd.spawn();

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if is_engine_listening() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn libc_setsid() -> i32 {
    unsafe extern "C" {
        fn setsid() -> i32;
    }
    unsafe { setsid() }
}

fn stop_background_engine() {
    for pattern in ["metube-rust-engine", "app/main.py"] {
        let _ = Command::new("pkill")
            .args(["-TERM", "-f", pattern])
            .status();
    }
}

fn open_download_folder() {
    if let Ok(addr) = ENGINE_ADDR.parse::<SocketAddr>() {
        if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(400)) {
            let req = format!(
                "POST /open-folder HTTP/1.1\r\nHost: {ENGINE_ADDR}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            if stream.write_all(req.as_bytes()).is_ok() {
                return;
            }
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let dl_dir = std::env::var("DOWNLOAD_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("{home}/Downloads/metube"));
    let _ = std::fs::create_dir_all(&dl_dir);
    let _ = Command::new("xdg-open").arg(&dl_dir).spawn();
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

fn main() {
    let start_minimized = std::env::args().any(|a| a == "--minimized");
    ensure_engine_running();

    tauri::Builder::default()
        .setup(move |app| {
            let url = ENGINE_URL.parse().expect("valid engine url");
            let win = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                .title("MeTube")
                .inner_size(980.0, 740.0)
                .min_inner_size(680.0, 520.0)
                .visible(!start_minimized)
                .build()?;

            let win_clone = win.clone();
            win.on_window_event(move |event| {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = win_clone.hide();
                }
            });

            let show_item = MenuItem::with_id(app, "show", "창 열기", true, None::<&str>)?;
            let folder_item =
                MenuItem::with_id(app, "folder", "저장 폴더 열기", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let quit_item =
                MenuItem::with_id(app, "quit", "종료 (백그라운드 포함)", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_item, &folder_item, &sep, &quit_item])?;

            let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))?;

            TrayIconBuilder::with_id("metube-tray")
                .icon(icon)
                .tooltip("MeTube 백그라운드 다운로더")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show_main_window(app),
                    "folder" => open_download_folder(),
                    "quit" => {
                        stop_background_engine();
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                })
                .build(app)?;

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running MeTube desktop");
}
