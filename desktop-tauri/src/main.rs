#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::{Read, Write};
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

/// Looks beside this app (installed layout), then in the repository's build output.
fn find_engine_binary() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let beside = exe.with_file_name("mangogreen-engine");
    // <repo>/desktop-tauri/target/release/metube-desktop
    let in_repo = exe
        .ancestors()
        .nth(4)
        .map(|repo| repo.join("target/release/mangogreen-engine"));
    std::iter::once(beside).chain(in_repo).find(|p| p.is_file())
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
        .unwrap_or_else(|| format!("{home}/Downloads/mangogreen"));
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
    // The second name is the engine's old one, which may still be running after an update.
    let _ = Command::new("pkill")
        .args(["-TERM", "-f", "mangogreen-engine|metube-rust-engine"])
        .status();
}

fn open_download_folder() {
    if let Ok(addr) = ENGINE_ADDR.parse::<SocketAddr>() {
        if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(400)) {
            let req = format!(
                "POST /open-folder HTTP/1.1\r\nHost: {ENGINE_ADDR}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut status = [0; 12];
            // An engine with a password refuses this.
            if stream.write_all(req.as_bytes()).is_ok()
                && stream.read_exact(&mut status).is_ok()
                && status.ends_with(b" 200")
            {
                return;
            }
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let dl_dir = std::env::var("DOWNLOAD_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("{home}/Downloads/mangogreen"));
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
                .title("MangoGreen Downloader")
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
                .tooltip("MangoGreen Downloader")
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
