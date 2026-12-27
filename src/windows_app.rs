//! Windows 版入口：
//! - 默认：无控制台的小型原生窗口（设置网页端口、开机自启、打开网页、重启服务）；
//! - `--server`：由小窗口以隐藏子进程拉起的后台 DNS/网页面板服务（无窗口）；
//! - 所有 DNS、上游、缓存、ECS、日志、调试与完整配置都在网页面板中完成。

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect, HBRUSH,
    HDC, HGDIOBJ, InvalidateRect, PAINTSTRUCT, PS_SOLID, RoundRect, SRCCOPY, SelectObject,
    SetBkColor, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    CreateMutexW, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows_sys::Win32::UI::Controls::{
    DRAWITEMSTRUCT, EM_SETLIMITTEXT, EM_SETMARGINS, ODS_DISABLED, ODS_SELECTED,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    ShellExecuteW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, AppendMenuW, BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX,
    BS_OWNERDRAW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, ES_AUTOHSCROLL, ES_NUMBER, ES_READONLY,
    FindWindowW, GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowTextLengthW,
    GetWindowTextW, HICON, ICON_BIG, ICON_SMALL, IDC_ARROW, IDI_APPLICATION, IMAGE_ICON, IsIconic,
    IsWindowVisible, KillTimer, LR_DEFAULTCOLOR, LoadCursorW, LoadIconW, LoadImageW, MB_ICONERROR,
    MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO, MF_SEPARATOR, MF_STRING, MSG, MessageBoxW, PostMessageW,
    PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SIZE_MINIMIZED, SM_CXICON,
    SM_CXSCREEN, SM_CXSMICON, SM_CYICON, SM_CYSCREEN, SM_CYSMICON, SW_HIDE, SW_RESTORE, SW_SHOW,
    SW_SHOWNORMAL, SendMessageW, SetForegroundWindow, SetProcessDPIAware, SetTimer, SetWindowTextW,
    ShowWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
    WNDCLASSEXW, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_CTLCOLORBTN, WM_CTLCOLOREDIT,
    WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM, WM_ERASEBKGND, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
    WM_NULL, WM_PAINT, WM_RBUTTONUP, WM_SETICON, WM_SETFONT, WM_SIZE, WM_TIMER, WS_CAPTION,
    WS_CHILD, WS_CLIPCHILDREN, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

use crate::Cli;
use crate::autostart;
use crate::config::{self, Config};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const TIMER_ID: usize = 1;
const TRAY_RETRY_TIMER: usize = 2;
const ID_OPEN: usize = 1001;
const ID_APPLY_PORT: usize = 1002;
const ID_AUTOSTART: usize = 1003;
const ID_RESTART: usize = 1004;
const ID_HIDE_ON_START: usize = 1005;
const ID_PORT_EDIT: usize = 1101;
const ID_URL_EDIT: usize = 1102;
const ID_TRAY_SHOW: u32 = 2001;
const ID_TRAY_WEB: u32 = 2002;
const ID_TRAY_EXIT: u32 = 2003;
const TRAY_ICON_ID: u32 = 1;
const WM_TRAYICON: u32 = WM_APP + 1;
const TRAY_TOOLTIP: &str = "NSGoGoGo Home - 本地 DNS 网关";

const COLOR_BG: u32 = 0xFBF7F4; // #F4F7FB
const COLOR_CARD: u32 = 0xFFFFFF;
const COLOR_BORDER: u32 = 0xF0E8E2; // #E2E8F0
const COLOR_TEXT: u32 = 0x2A170F; // #0F172A
const COLOR_MUTED: u32 = 0x8B7464; // #64748B
const COLOR_GREEN: u32 = 0x16804E;
const COLOR_RED: u32 = 0xB42318;
const COLOR_BLUE: u32 = 0xEB6325; // #2563EB
const COLOR_BLUE_PRESSED: u32 = 0xD84E1D; // #1D4ED8
const COLOR_BLUE_SOFT: u32 = 0xFFF6EF; // #EFF6FF
const COLOR_APPLY_BG: u32 = 0xFFF6EF; // #EFF6FF
const COLOR_APPLY_PRESSED: u32 = 0xFEEADB; // #DBEAFE
const COLOR_APPLY_BORDER: u32 = 0xFEDBBF; // #BFDBFE
const COLOR_APPLY_TEXT: u32 = 0xD84E1D; // #1D4ED8
const COLOR_SECONDARY_BG: u32 = 0xF9F5F1; // #F1F5F9
const COLOR_SECONDARY_PRESSED: u32 = 0xF0E8E2; // #E2E8F0
const COLOR_SECONDARY_BORDER: u32 = 0xE1D5CB; // #CBD5E1
const COLOR_SECONDARY_TEXT: u32 = 0x554133; // #334155
const COLOR_HEADER: u32 = 0x2A170F; // #0F172A
const COLOR_HEADER_PLATE: u32 = 0x3B2A1E; // #1E293B
const COLOR_HEADER_BORDER: u32 = 0x55433A; // #334155
const COLOR_HEADER_MUTED: u32 = 0xB8A394; // #94A3B8
const COLOR_HEADER_TEXT: u32 = 0xFFFFFF;
const COLOR_INPUT_BG: u32 = 0xFCF9F8; // #F8FAFC
const COLOR_WHITE: u32 = 0xFFFFFF;

const WIN_W: i32 = 580;
const WIN_H: i32 = 448;
const CARD1_Y: i32 = 114;
const CARD1_H: i32 = 166;
const CARD2_Y: i32 = 292;
const CARD2_H: i32 = 140;
const URL_BOX_X: i32 = 40;
const URL_BOX_Y: i32 = 156;
const URL_BOX_W: i32 = 372;
const URL_BOX_H: i32 = 40;
const OPEN_BTN_X: i32 = 422;
const OPEN_BTN_Y: i32 = 156;
const OPEN_BTN_W: i32 = 118;
const OPEN_BTN_H: i32 = 40;
const PORT_BOX_X: i32 = 110;
const PORT_BOX_Y: i32 = 206;
const PORT_BOX_W: i32 = 92;
const PORT_BOX_H: i32 = 38;
const APPLY_BTN_X: i32 = 212;
const APPLY_BTN_Y: i32 = 206;
const APPLY_BTN_W: i32 = 68;
const APPLY_BTN_H: i32 = 38;
const PORT_HINT_Y: i32 = 252;
const RESTART_BTN_X: i32 = 444;
const RESTART_BTN_Y: i32 = 302;
const RESTART_BTN_W: i32 = 96;
const RESTART_BTN_H: i32 = 32;
const AUTO_CHECK_X: i32 = 38;
const AUTO_CHECK_Y: i32 = 336;
const HIDDEN_CHECK_X: i32 = 38;
const HIDDEN_CHECK_Y: i32 = 366;
const CHECK_W: i32 = 500;
const CHECK_H: i32 = 28;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn msg_box(hwnd: isize, text: &str, title: &str, flags: u32) -> i32 {
    let text = wide(text);
    let title = wide(title);
    unsafe { MessageBoxW(hwnd as HWND, text.as_ptr(), title.as_ptr(), flags) }
}

/// 启动器自身诊断日志（`%LOCALAPPDATA%\\NSGoGoGo Home\\logs\\launcher.log`）。
fn launcher_log(message: &str) {
    let dir = config::windows_log_dir();
    if fs::create_dir_all(&dir).is_ok()
        && let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("launcher.log"))
    {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0);
        let _ = writeln!(file, "[{stamp}] {message}");
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct LauncherPrefs {
    #[serde(default)]
    hide_on_startup: bool,
}

fn launcher_prefs_path(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("launcher.json")
}

fn load_launcher_prefs(config_path: &Path) -> LauncherPrefs {
    fs::read_to_string(launcher_prefs_path(config_path))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_launcher_prefs(config_path: &Path, prefs: &LauncherPrefs) -> Result<(), String> {
    let data = serde_json::to_vec_pretty(prefs)
        .map_err(|err| format!("编码启动器设置失败：{err}"))?;
    crate::secure::write_atomic(&launcher_prefs_path(config_path), &data, 0o600)
        .map_err(|err| format!("保存启动器设置失败：{err}"))
}

struct Handles {
    hwnd: isize,
    url_edit: isize,
    port_edit: isize,
    auto_check: isize,
    hidden_check: isize,
    brush_bg: isize,
    brush_card: isize,
    brush_edit: isize,
    font_title: isize,
    font_sub: isize,
    font_section: isize,
    font_body: isize,
    font_button: isize,
    font_small: isize,
    font_status: isize,
    status_kind: u8,
    status_text: String,
    probe_failures: u8,
    dpi: f32,
}

struct Launcher {
    config_path: PathBuf,
    port: u16,
    child: Option<Child>,
    handles: Handles,
    hide_on_startup: bool,
    /// 启动时发现后台服务（开机计划任务）已在运行：不启动自己的子进程，只作为界面外壳接管显示。
    external: bool,
}

static LAUNCHER: Mutex<Option<Launcher>> = Mutex::new(None);
static SINGLE_INSTANCE: OnceLock<isize> = OnceLock::new();
static TRAY_ICON_ADDED: AtomicBool = AtomicBool::new(false);
static TRAY_ICON_HICON: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED_MESSAGE: AtomicU32 = AtomicU32::new(0);
static TRAY_RETRY_LEFT: AtomicU32 = AtomicU32::new(0);

pub fn entry(cli: Cli) -> i32 {
    if std::env::var_os("NSGG_FINISH_UPDATE").is_some() {
        return finish_update_process(cli);
    }
    if cli.install_service {
        return install_prelogin_task(cli);
    }
    if cli.uninstall_service {
        return uninstall_prelogin_task();
    }
    if cli.service {
        return run_background_service(cli);
    }
    if cli.server || cli.check {
        return run_server_process(cli);
    }
    run_launcher(cli)
}

const SERVICE_TASK_NAME: &str = "NSGoGoGoHomeService";

fn probe_home_health(port: u16) -> bool {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));
    let req = "GET /api/health HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 256];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() >= 4096 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&buf);
    text.contains("\"service\":\"NSGoGoGo Home\"") && text.contains("\"status\":\"ok\"")
}

fn configured_panel_port(config_path: &Path) -> u16 {
    let Ok(text) = fs::read_to_string(config_path) else {
        return 3000;
    };
    let base = config_path.parent().unwrap_or_else(|| Path::new("."));
    Config::parse_str(&text, base, false)
        .map(|cfg| if cfg.home.panel_port == 0 { 3000 } else { cfg.home.panel_port })
        .unwrap_or(3000)
}

fn detect_existing_home_service(config_path: &Path) -> Option<u16> {
    if !config_path.is_file() {
        return None;
    }
    let port = configured_panel_port(config_path);
    probe_home_health(port).then_some(port)
}

fn post_local_restart(port: u16) -> bool {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1200)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    let req = "POST /api/system/restart-local HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Requested-With: nsgogogo-home\r\nX-NSGG-Launcher: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 256];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() >= 2048 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).contains("\"ok\":true")
}

fn ensure_default_config_if_missing(config_path: &Path) -> Result<(), String> {
    if config_path.exists() {
        return Ok(());
    }
    if let Some(parent) = config_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| format!("创建配置目录失败：{err}"))?;
    }
    let text = config::windows_default_config_toml(3000);
    crate::secure::write_atomic(config_path, text.as_bytes(), 0o600)
        .map_err(|err| format!("写入默认配置失败：{err}"))
}

/// 开机前置后台服务监管模式（由计划任务在用户登录前以当前用户 S4U 启动）。
/// 无窗口：拉起 `--server` 子进程、子进程退出 75（网页重启/更新）时按需替换并重启，异常退出自动重启。
fn run_background_service(cli: Cli) -> i32 {
    let config_path = cli.config.unwrap_or_else(config::default_config_path);
    launcher_log(&format!(
        "service supervisor start pid={} config={}",
        std::process::id(),
        config_path.display()
    ));
    let name = wide("Global\\NSGoGoGoHomeService");
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) } as isize;
    if handle != 0 && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        launcher_log("service supervisor: another instance already running; exiting");
        return 0;
    }
    if let Err(err) = ensure_default_config_if_missing(&config_path) {
        launcher_log(&format!("service supervisor config init failed: {err}"));
        return 1;
    }
    loop {
        let port = configured_panel_port(&config_path);
        if probe_home_health(port) {
            launcher_log(&format!(
                "service supervisor: Home already serving on port {port}; exiting supervisor"
            ));
            return 0;
        }
        let log_dir = config::windows_log_dir();
        if let Err(err) = fs::create_dir_all(&log_dir) {
            launcher_log(&format!("service supervisor create log dir failed: {err}"));
            std::thread::sleep(Duration::from_secs(2));
            continue;
        }
        let log_path = log_dir.join("server.log");
        let file = match OpenOptions::new().create(true).append(true).open(&log_path) {
            Ok(file) => file,
            Err(err) => {
                launcher_log(&format!("service supervisor open server.log failed: {err}"));
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };
        let _ = writeln!(&file, "\n===== 后台服务启动 NSGoGoGo Home =====");
        let stdout = match file.try_clone() {
            Ok(clone) => clone,
            Err(err) => {
                launcher_log(&format!("service supervisor clone log handle failed: {err}"));
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };
        let exe = match std::env::current_exe() {
            Ok(path) => path,
            Err(err) => {
                launcher_log(&format!("service supervisor current_exe failed: {err}"));
                return 1;
            }
        };
        let mut cmd = Command::new(&exe);
        cmd.arg("--server")
            .arg("--config")
            .arg(&config_path)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(file))
            .creation_flags(CREATE_NO_WINDOW);
        if let Some(dir) = exe.parent() {
            cmd.current_dir(dir);
        }
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                launcher_log(&format!("service supervisor spawn server failed: {err}"));
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };
        launcher_log(&format!(
            "service supervisor started child pid={} port={}",
            child.id(),
            port
        ));
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code().unwrap_or(-1),
                Ok(None) => std::thread::sleep(Duration::from_millis(200)),
                Err(err) => {
                    launcher_log(&format!("service supervisor wait failed: {err}"));
                    let _ = child.kill();
                    let _ = child.wait();
                    break -1;
                }
            }
        };
        launcher_log(&format!("service supervisor child exited code={code}"));
        if code == 75 {
            if spawn_update_helper(&config_path, true) {
                return 0;
            }
            std::thread::sleep(Duration::from_millis(250));
        } else {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn current_user_sid() -> Option<String> {
    let output = Command::new("whoami.exe")
        .args(["/user", "/fo", "csv", "/nh"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.split([',', '"', '\r', '\n', ' '])
        .map(str::trim)
        .find(|part| part.starts_with("S-1-"))
        .map(ToString::to_string)
}

fn prelogin_task_xml(exe: &Path, config_path: &Path, sid: &str) -> String {
    let cmd = xml_escape(&format!("\"{}\"", exe.display()));
    let args = xml_escape(&format!("--service --config \"{}\"", config_path.display()));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n  <Triggers><BootTrigger><Enabled>true</Enabled><Delay>PT5S</Delay></BootTrigger></Triggers>\n  <Principals><Principal id=\"Author\"><UserId>{sid}</UserId><LogonType>S4U</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>\n  <Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><AllowHardTerminate>true</AllowHardTerminate><StartWhenAvailable>true</StartWhenAvailable><RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable><IdleSettings><StopOnIdleEnd>false</StopOnIdleEnd><RestartOnIdle>false</RestartOnIdle></IdleSettings><AllowStartOnDemand>true</AllowStartOnDemand><Enabled>true</Enabled><Hidden>false</Hidden><RunOnlyIfIdle>false</RunOnlyIfIdle><WakeToRun>false</WakeToRun><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>7</Priority></Settings>\n  <Actions Context=\"Author\"><Exec><Command>{cmd}</Command><Arguments>{args}</Arguments></Exec></Actions>\n</Task>\n"
    )
}

fn install_prelogin_task(cli: Cli) -> i32 {
    let config_path = cli.config.unwrap_or_else(config::default_config_path);
    if let Err(err) = ensure_default_config_if_missing(&config_path) {
        launcher_log(&format!("install service: {err}"));
        return 1;
    }
    let exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            launcher_log(&format!("install service: current_exe failed: {err}"));
            return 1;
        }
    };
    let Some(sid) = current_user_sid() else {
        launcher_log("install service: failed to resolve current user SID");
        return 1;
    };
    let xml = prelogin_task_xml(&exe, &config_path, &sid);
    let parent = config_path.parent().unwrap_or_else(|| Path::new("."));
    let xml_path = parent.join("service-task.xml");
    let mut bytes = Vec::with_capacity(xml.len() * 2 + 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in xml.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    if let Err(err) = fs::write(&xml_path, &bytes) {
        launcher_log(&format!("install service: write xml failed: {err}"));
        return 1;
    }
    let _ = Command::new("schtasks.exe")
        .args(["/End", "/TN", SERVICE_TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let output = Command::new("schtasks.exe")
        .args(["/Create", "/TN", SERVICE_TASK_NAME, "/XML"])
        .arg(&xml_path)
        .arg("/F")
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let _ = fs::remove_file(&xml_path);
    match output {
        Ok(out) if out.status.success() => {
            launcher_log(&format!(
                "install service: scheduled task {SERVICE_TASK_NAME} created for {} config={}",
                exe.display(),
                config_path.display()
            ));
            0
        }
        Ok(out) => {
            launcher_log(&format!(
                "install service: schtasks failed status={} stderr={} stdout={}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim(),
                String::from_utf8_lossy(&out.stdout).trim()
            ));
            1
        }
        Err(err) => {
            launcher_log(&format!("install service: spawn schtasks failed: {err}"));
            1
        }
    }
}

fn uninstall_prelogin_task() -> i32 {
    let _ = Command::new("schtasks.exe")
        .args(["/End", "/TN", SERVICE_TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match Command::new("schtasks.exe")
        .args(["/Delete", "/TN", SERVICE_TASK_NAME, "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        Ok(out) if out.status.success() => {
            launcher_log("uninstall service: scheduled task deleted");
            0
        }
        Ok(out) => {
            launcher_log(&format!(
                "uninstall service: schtasks failed status={} stderr={}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
            1
        }
        Err(err) => {
            launcher_log(&format!("uninstall service: spawn schtasks failed: {err}"));
            1
        }
    }
}

fn run_server_process(cli: Cli) -> i32 {
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("创建 Tokio runtime 失败: {err}");
            return 1;
        }
    };
    let result = rt.block_on(crate::server_main(cli));
    if let Err(err) = result {
        eprintln!("NSGoGoGo Home 服务异常退出: {err:#}");
        return 1;
    }
    if crate::take_restart_requested() {
        75
    } else {
        0
    }
}

fn create_ui_font(dpi: f32, px: f32, weight: i32, face: &str) -> isize {
    let face_w = wide(face);
    unsafe {
        CreateFontW(
            -(px * dpi).round() as i32,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            face_w.as_ptr(),
        ) as isize
    }
}

fn finish_update_process(cli: Cli) -> i32 {
    let config_path = cli.config.unwrap_or_else(config::default_config_path);
    let target = std::env::var_os("NSGG_UPDATE_TARGET").map(PathBuf::from);
    let wait_pid = std::env::var("NSGG_UPDATE_WAIT_PID")
        .ok()
        .and_then(|value| value.parse::<u32>().ok());
    let pending_path = std::env::var_os("NSGG_UPDATE_PENDING").map(PathBuf::from);
    let relaunch_service = std::env::var("NSGG_UPDATE_SERVICE").as_deref() == Ok("1");
    launcher_log(&format!(
        "update helper started pid={} target={:?} wait_pid={wait_pid:?} service={relaunch_service}",
        std::process::id(),
        target
    ));
    if let Some(pid) = wait_pid {
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if !handle.is_null() {
                let _ = WaitForSingleObject(handle, 15_000);
                CloseHandle(handle);
            }
        }
    }
    let Some(target) = target else {
        launcher_log("update helper missing NSGG_UPDATE_TARGET");
        return 1;
    };
    let this = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            launcher_log(&format!("update helper current_exe failed: {err}"));
            return 1;
        }
    };
    let result = (|| -> Result<(), String> {
        let bytes = fs::read(&this).map_err(|err| format!("读取暂存新版本失败：{err}"))?;
        if bytes.len() < 0x40 || &bytes[..2] != b"MZ" {
            return Err("暂存的新版本不是有效可执行文件".to_string());
        }
        let parent = target.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|err| format!("创建安装目录失败：{err}"))?;
        if target.exists() {
            let backup = parent.join(format!(
                "{}.previous",
                target
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("NSGoGoGo-Home.exe")
            ));
            let _ = fs::copy(&target, backup);
        }
        crate::secure::write_atomic(&target, &bytes, 0o755)
            .map_err(|err| format!("替换新版本 exe 失败：{err}"))
    })();
    if let Err(err) = result {
        launcher_log(&format!("update helper failed: {err}"));
        msg_box(0, &err, "NSGoGoGo Home 更新失败", MB_OK | MB_ICONERROR);
        return 1;
    }
    if let Some(path) = pending_path {
        let _ = fs::remove_file(path);
    }
    let mut cmd = Command::new(&target);
    if relaunch_service {
        cmd.arg("--service");
    }
    cmd.arg("--config")
        .arg(&config_path)
        .env_remove("NSGG_FINISH_UPDATE")
        .env_remove("NSGG_UPDATE_TARGET")
        .env_remove("NSGG_UPDATE_CONFIG")
        .env_remove("NSGG_UPDATE_WAIT_PID")
        .env_remove("NSGG_UPDATE_PENDING")
        .env_remove("NSGG_UPDATE_SERVICE");
    if !relaunch_service {
        cmd.env("NSGG_FORCE_SHOW", "1");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match cmd.spawn() {
        Ok(_) => {
            launcher_log(&format!(
                "update helper installed and relaunched {}{}",
                target.display(),
                if relaunch_service { " (service mode)" } else { "" }
            ));
            0
        }
        Err(err) => {
            launcher_log(&format!("update helper relaunch failed: {err}"));
            msg_box(
                0,
                &format!("新版本已替换，但重新启动失败：\n{err}\n请手动运行 NSGoGoGo-Home.exe。"),
                "NSGoGoGo Home",
                MB_OK | MB_ICONERROR,
            );
            1
        }
    }
}

fn run_launcher(cli: Cli) -> i32 {
    launcher_log(&format!(
        "launcher start pid={} hidden_arg={} config_arg={:?}",
        std::process::id(),
        cli.hidden,
        cli.config
    ));
    let hidden_arg = cli.hidden;
    unsafe {
        SetProcessDPIAware();
    }
    // 单实例：重复启动时优先唤起已有窗口；开机自启的备用脚本/重复触发若带 --hidden，则静默退出。
    if let Some(handle) = ensure_single_instance()
        && handle == 0
    {
        if !hidden_arg {
            let class_name = wide("NSGoGoGoHomeLauncher");
            let mut existing = std::ptr::null_mut();
            for _ in 0..20 {
                existing = unsafe { FindWindowW(class_name.as_ptr(), std::ptr::null()) };
                if !existing.is_null() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if !existing.is_null() {
                show_main_window(existing as isize);
                return 0;
            }
            msg_box(
                0,
                "NSGoGoGo Home 已经在启动中，请稍候查看桌面窗口或右下角系统托盘图标。",
                "NSGoGoGo Home",
                MB_OK | MB_ICONINFORMATION,
            );
        }
        return 0;
    }
    let config_path = cli
        .config
        .unwrap_or_else(config::default_config_path);
    // 开机前置后台服务已在运行时：只作为界面外壳附着，不再启动第二个服务进程，也不改写配置端口。
    let existing_service = detect_existing_home_service(&config_path);
    let (config_path, port, external) = if let Some(port) = existing_service {
        launcher_log(&format!(
            "existing background service detected on port {port}; attaching launcher UI"
        ));
        (config_path, port, true)
    } else {
        let (config_path, port) = match ensure_config_and_port(config_path) {
            Ok(value) => value,
            Err(err) => {
                launcher_log(&format!("init config failed: {err}"));
                msg_box(
                    0,
                    &format!("无法初始化 NSGoGoGo Home：\n{err}"),
                    "NSGoGoGo Home",
                    MB_OK | MB_ICONERROR,
                );
                return 1;
            }
        };
        (config_path, port, false)
    };
    // 已开启自启时自动修复过期的注册表命令行/备用启动脚本（程序路径变化、隐藏偏好变化等）。
    if let Some(message) = autostart::ensure_healthy(&config_path) {
        launcher_log(&message);
    }
    let prefs = load_launcher_prefs(&config_path);
    let force_show = std::env::var_os("NSGG_FORCE_SHOW").is_some();
    let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let (big_icon, small_icon) = load_app_icons(hinstance);
    TRAY_ICON_HICON.store(small_icon, Ordering::Relaxed);
    let taskbar_message = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
    TASKBAR_CREATED_MESSAGE.store(taskbar_message, Ordering::Relaxed);
    let class_name = wide("NSGoGoGoHomeLauncher");
    let cursor = unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) };
    let brush_bg = unsafe { CreateSolidBrush(COLOR_BG) };
    let brush_card = unsafe { CreateSolidBrush(COLOR_CARD) };
    let brush_edit = unsafe { CreateSolidBrush(COLOR_INPUT_BG) };
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: big_icon as HICON,
        hCursor: cursor,
        hbrBackground: brush_bg as HBRUSH,
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: small_icon as HICON,
    };
    unsafe {
        RegisterClassExW(&wc);
    }
    let dpi = unsafe { GetDpiForSystem() }.max(96) as f32 / 96.0;
    let s = |v: i32| -> i32 { (v as f32 * dpi).round() as i32 };
    let style = WS_OVERLAPPED
        | WS_CAPTION
        | WS_SYSMENU
        | WS_MINIMIZEBOX
        | WS_CLIPCHILDREN;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: s(WIN_W),
        bottom: s(WIN_H),
    };
    unsafe {
        AdjustWindowRectEx(&mut rect, style, 0, 0);
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let x = (screen_w - width) / 2;
    let y = (screen_h - height) / 2;
    let title = wide("NSGoGoGo Home");
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            style,
            x,
            y,
            width,
            height,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null_mut(),
        )
    };
    if hwnd.is_null() {
        msg_box(0, "创建启动窗口失败。", "NSGoGoGo Home", MB_OK | MB_ICONERROR);
        return 1;
    }
    let hwnd_isize = hwnd as isize;
    unsafe {
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, big_icon as LPARAM);
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, small_icon as LPARAM);
    }
    let font_title = create_ui_font(dpi, 23.0, 700, "Microsoft YaHei UI");
    let font_sub = create_ui_font(dpi, 12.0, 400, "Microsoft YaHei UI");
    let font_section = create_ui_font(dpi, 13.0, 600, "Microsoft YaHei UI");
    let font_body = create_ui_font(dpi, 13.5, 400, "Microsoft YaHei UI");
    let font_button = create_ui_font(dpi, 13.0, 600, "Microsoft YaHei UI");
    let font_small = create_ui_font(dpi, 11.5, 400, "Microsoft YaHei UI");
    let font_status = create_ui_font(dpi, 12.0, 600, "Microsoft YaHei UI");
    let handles = Handles {
        hwnd: hwnd_isize,
        url_edit: 0,
        port_edit: 0,
        auto_check: 0,
        hidden_check: 0,
        brush_bg: brush_bg as isize,
        brush_card: brush_card as isize,
        brush_edit: brush_edit as isize,
        font_title,
        font_sub,
        font_section,
        font_body,
        font_button,
        font_small,
        font_status,
        status_kind: 0,
        status_text: "正在启动服务…".to_string(),
        probe_failures: 0,
        dpi,
    };
    {
        let mut guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(Launcher {
            config_path: config_path.clone(),
            port,
            child: None,
            handles,
            hide_on_startup: prefs.hide_on_startup,
            external,
        });
    }
    create_controls(hwnd_isize, hinstance, dpi, port);
    {
        let mut guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(launcher) = guard.as_mut() {
            let auto = autostart::status(&launcher.config_path);
            unsafe {
                SendMessageW(
                    launcher.handles.auto_check as HWND,
                    BM_SETCHECK,
                    if auto.enabled { 1 } else { 0 },
                    0,
                );
                SendMessageW(
                    launcher.handles.hidden_check as HWND,
                    BM_SETCHECK,
                    if launcher.hide_on_startup { 1 } else { 0 },
                    0,
                );
            }
            update_url_locked(launcher);
            if launcher.external {
                set_status_locked(launcher, "服务运行中（后台）", 1);
            } else {
                match start_child_locked(launcher) {
                    Ok(()) => set_status_locked(launcher, "正在启动服务…", 0),
                    Err(_err) => set_status_locked(launcher, "启动失败", 2),
                }
            }
        }
    }
    let tray_ok = add_tray_icon(hwnd_isize);
    if !tray_ok {
        launcher_log("tray icon initial add failed; will retry");
    }
    let should_hide = (prefs.hide_on_startup || hidden_arg) && !force_show;
    if should_hide {
        // 登录自启可能在任务栏就绪前运行：先隐藏，后台每 1.5 秒验证/重试托盘图标（最多约 60 秒）；
        // 全部重试仍失败时再显示主窗口，避免用户在无托盘且无窗口的情况下找不到程序。
        TRAY_RETRY_LEFT.store(40, Ordering::Relaxed);
        unsafe {
            SetTimer(hwnd, TRAY_RETRY_TIMER, 1500, None);
        }
        if tray_ok {
            launcher_log("startup hidden to tray by preference");
        } else {
            launcher_log("hide_on_startup requested; tray not ready yet, retrying in background");
        }
    } else {
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
    }
    unsafe {
        SetTimer(hwnd, TIMER_ID, 500, None);
    }
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    remove_tray_icon(hwnd_isize);
    // 退出前优雅停止子进程，让它保存缓存快照。
    let mut guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(launcher) = guard.as_mut() {
        stop_child_locked(launcher, 4000);
    }
    *guard = None;
    0
}

fn ensure_single_instance() -> Option<isize> {
    let name = wide("Local\\NSGoGoGoHomeLauncher");
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) } as isize;
    if handle == 0 {
        return None;
    }
    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let _ = SINGLE_INSTANCE.set(handle);
    if already { Some(0) } else { Some(handle) }
}

fn ensure_config_and_port(requested_path: PathBuf) -> Result<(PathBuf, u16), String> {
    if let Some(parent) = requested_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| format!("创建配置目录失败：{err}"))?;
    }
    if !requested_path.exists() {
        let text = config::windows_default_config_toml(3000);
        crate::secure::write_atomic(&requested_path, text.as_bytes(), 0o600)
            .map_err(|err| format!("写入默认配置失败：{err}"))?;
    }
    let text = fs::read_to_string(&requested_path).map_err(|err| format!("读取配置失败：{err}"))?;
    let base = requested_path.parent().unwrap_or_else(|| Path::new("."));
    let cfg = Config::parse_str(&text, base, false)
        .map_err(|err| format!("配置文件有误（{}）：\n{err:#}", requested_path.display()))?;
    let start = if cfg.home.panel_port == 0 {
        3000
    } else {
        cfg.home.panel_port
    };
    let listen = "127.0.0.1";
    let actual = pick_panel_port(start, cfg.home.dns_port)?;
    if actual != start {
        launcher_log(&format!("panel port {start} occupied, auto shifted to {actual}"));
    } else {
        launcher_log(&format!("panel port {actual} ready"));
    }
    let text = if actual != start || cfg.home.panel_listen != listen {
        let updated = config::update_home_panel_toml(&text, listen, actual);
        Config::parse_str(&updated, base, false)
            .map_err(|err| format!("更新网页面板端口失败：{err:#}"))?;
        crate::secure::write_atomic(&requested_path, updated.as_bytes(), 0o600)
            .map_err(|err| format!("保存网页端口失败：{err}"))?;
        updated
    } else {
        text
    };
    let _ = text;
    Ok((requested_path, actual))
}

fn pick_panel_port(start: u16, dns_port: u16) -> Result<u16, String> {
    let host = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let mut next = start.max(1);
    loop {
        let port = crate::util::pick_available_port(host, next)?;
        if port != dns_port {
            return Ok(port);
        }
        if port == u16::MAX {
            return Err("没有可用的网页端口".to_string());
        }
        next = port + 1;
    }
}

fn wide_class(c: &str) -> Vec<u16> {
    wide(c)
}

fn create_controls(hwnd: isize, hinstance: *mut std::ffi::c_void, dpi: f32, port: u16) {
    let s = |v: i32| -> i32 { (v as f32 * dpi).round() as i32 };
    let (f_body, f_button, f_small) = {
        let guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(launcher) => (
                launcher.handles.font_body,
                launcher.handles.font_button,
                launcher.handles.font_small,
            ),
            None => (0, 0, 0),
        }
    };
    let add = |class: &str,
               text: &str,
               extra_style: u32,
               x: i32,
               y: i32,
               w: i32,
               h: i32,
               id: usize,
               font: isize|
     -> isize {
        let class_w = wide_class(class);
        let text_w = wide(text);
        let child = unsafe {
            CreateWindowExW(
                0,
                class_w.as_ptr(),
                text_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | extra_style,
                s(x),
                s(y),
                s(w),
                s(h),
                hwnd as HWND,
                id as *mut std::ffi::c_void,
                hinstance,
                std::ptr::null_mut(),
            )
        };
        if font != 0 {
            unsafe {
                SendMessageW(child, WM_SETFONT, font as usize, 1);
            }
        }
        child as isize
    };
    let url_edit = add(
        "EDIT",
        &format!("http://127.0.0.1:{port}"),
        WS_TABSTOP | ES_READONLY as u32 | ES_AUTOHSCROLL as u32,
        URL_BOX_X + 10,
        URL_BOX_Y + 8,
        URL_BOX_W - 20,
        24,
        ID_URL_EDIT,
        f_body,
    );
    unsafe {
        SendMessageW(
            url_edit as HWND,
            EM_SETMARGINS,
            3,
            0x0008_0008,
        );
    }
    let _ = add(
        "BUTTON",
        "打开网页",
        WS_TABSTOP | BS_OWNERDRAW as u32,
        OPEN_BTN_X,
        OPEN_BTN_Y,
        OPEN_BTN_W,
        OPEN_BTN_H,
        ID_OPEN,
        f_button,
    );
    let port_edit = add(
        "EDIT",
        &port.to_string(),
        WS_TABSTOP | ES_NUMBER as u32 | ES_AUTOHSCROLL as u32,
        PORT_BOX_X + 10,
        PORT_BOX_Y + 8,
        PORT_BOX_W - 20,
        22,
        ID_PORT_EDIT,
        f_body,
    );
    unsafe {
        SendMessageW(port_edit as HWND, EM_SETLIMITTEXT, 5, 0);
        SendMessageW(
            port_edit as HWND,
            EM_SETMARGINS,
            3,
            0x0008_0008,
        );
    }
    let _ = add(
        "BUTTON",
        "应用",
        WS_TABSTOP | BS_OWNERDRAW as u32,
        APPLY_BTN_X,
        APPLY_BTN_Y,
        APPLY_BTN_W,
        APPLY_BTN_H,
        ID_APPLY_PORT,
        f_button,
    );
    let auto_check = add(
        "BUTTON",
        "开机自启（登录 Windows 后自动启动）",
        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        AUTO_CHECK_X,
        AUTO_CHECK_Y,
        CHECK_W,
        CHECK_H,
        ID_AUTOSTART,
        f_body,
    );
    let hidden_check = add(
        "BUTTON",
        "启动时隐藏到托盘（后台运行，不显示窗口）",
        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        HIDDEN_CHECK_X,
        HIDDEN_CHECK_Y,
        CHECK_W,
        CHECK_H,
        ID_HIDE_ON_START,
        f_body,
    );
    let _ = add(
        "BUTTON",
        "重启服务",
        WS_TABSTOP | BS_OWNERDRAW as u32,
        RESTART_BTN_X,
        RESTART_BTN_Y,
        RESTART_BTN_W,
        RESTART_BTN_H,
        ID_RESTART,
        f_button,
    );
    let _ = f_small;
    let mut guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(launcher) = guard.as_mut() {
        launcher.handles.url_edit = url_edit;
        launcher.handles.port_edit = port_edit;
        launcher.handles.auto_check = auto_check;
        launcher.handles.hidden_check = hidden_check;
    }
}

fn start_child_locked(launcher: &mut Launcher) -> Result<(), String> {
    if launcher.child.is_some() {
        return Ok(());
    }
    let log_dir = config::windows_log_dir();
    fs::create_dir_all(&log_dir).map_err(|err| format!("创建日志目录失败：{err}"))?;
    let log_path = log_dir.join("server.log");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|err| format!("打开日志文件失败：{err}"))?;
    let _ = writeln!(file, "\n===== 启动 NSGoGoGo Home 服务 =====");
    let stdout = file
        .try_clone()
        .map_err(|err| format!("复制日志句柄失败：{err}"))?;
    let stderr = file;
    let exe = std::env::current_exe().map_err(|err| format!("获取程序路径失败：{err}"))?;
    let mut cmd = Command::new(&exe);
    cmd.arg("--server")
        .arg("--managed")
        .arg("--config")
        .arg(&launcher.config_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    let child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            launcher_log(&format!("start child failed: {err}"));
            return Err(format!("启动服务进程失败：{err}"));
        }
    };
    launcher_log(&format!(
        "started child pid={} port={} config={}",
        child.id(),
        launcher.port,
        launcher.config_path.display()
    ));
    launcher.child = Some(child);
    Ok(())
}

fn stop_child_locked(launcher: &mut Launcher, wait_ms: u64) {
    let Some(mut child) = launcher.child.take() else {
        return;
    };
    // 关闭 stdin 管道触发子进程优雅退出（保存缓存快照）。
    drop(child.stdin.take());
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
}

fn update_url_locked(launcher: &mut Launcher) {
    let url = format!("http://127.0.0.1:{}", launcher.port);
    unsafe {
        SetWindowTextW(launcher.handles.url_edit as HWND, wide(&url).as_ptr());
        SetWindowTextW(
            launcher.handles.port_edit as HWND,
            wide(&launcher.port.to_string()).as_ptr(),
        );
    }
}

fn set_status_locked(launcher: &mut Launcher, text: &str, kind: u8) {
    if launcher.handles.status_kind == kind && launcher.handles.status_text == text {
        return;
    }
    launcher.handles.status_kind = kind;
    launcher.handles.status_text = text.to_string();
    if launcher.handles.hwnd != 0 {
        let hwnd = launcher.handles.hwnd as HWND;
        // 最小化或隐藏到托盘期间不触发任何重绘，避免任务栏缩略图/窗口标题闪烁。
        let paintable = unsafe { IsIconic(hwnd) == 0 && IsWindowVisible(hwnd) != 0 };
        if paintable {
            unsafe {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
        }
    }
}

fn get_edit_text(hwnd: isize) -> String {
    let len = unsafe { GetWindowTextLengthW(hwnd as HWND) };
    if len <= 0 {
        return String::new();
    }
    // 多留一个字符空间，避免文本在查询长度后变化造成截断。
    let mut buf = vec![0u16; len as usize + 2];
    let written = unsafe { GetWindowTextW(hwnd as HWND, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..written.max(0) as usize])
}

fn apply_port_from_control(hwnd: isize) {
    let (port_edit, config_path, old_port, dns_port) = {
        let guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = guard.as_ref() else { return };
        let cfg_text = fs::read_to_string(&st.config_path).unwrap_or_default();
        let base = st.config_path.parent().unwrap_or_else(|| Path::new("."));
        let dns_port = Config::parse_str(&cfg_text, base, false)
            .map(|c| c.home.dns_port)
            .unwrap_or(53);
        (st.handles.port_edit, st.config_path.clone(), st.port, dns_port)
    };
    let input = get_edit_text(port_edit);
    let desired = match input.trim().parse::<u16>() {
        Ok(p) if p >= 1 => p,
        _ => {
            launcher_log(&format!("apply port: invalid input {input:?}"));
            msg_box(hwnd, "请输入 1–65535 之间的有效端口号。", "网页端口", MB_OK | MB_ICONERROR);
            return;
        }
    };
    launcher_log(&format!(
        "apply port: desired={desired} old_port={old_port} dns_port={dns_port} config={}",
        config_path.display()
    ));
    let mut guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
    let Some(launcher) = guard.as_mut() else { return };
    if launcher.external {
        if desired == launcher.port {
            set_status_locked(launcher, "服务运行中（后台）", 1);
            return;
        }
        let old_port = launcher.port;
        let actual = match pick_panel_port(desired, dns_port) {
            Ok(p) => p,
            Err(err) => {
                launcher_log(&format!("apply port (external): pick failed: {err}"));
                drop(guard);
                msg_box(hwnd, &err, "网页端口", MB_OK | MB_ICONERROR);
                return;
            }
        };
        let result = (|| -> Result<(), String> {
            let text = fs::read_to_string(&config_path).map_err(|err| format!("读取配置失败：{err}"))?;
            let updated = config::update_home_panel_toml(&text, "127.0.0.1", actual);
            let base = config_path.parent().unwrap_or_else(|| Path::new("."));
            Config::parse_str(&updated, base, false)
                .map_err(|err| format!("配置校验失败：{err:#}"))?;
            crate::secure::write_atomic(&config_path, updated.as_bytes(), 0o600)
                .map_err(|err| format!("保存配置失败：{err}"))
        })();
        if let Err(err) = result {
            launcher_log(&format!("apply port (external): save failed: {err}"));
            drop(guard);
            msg_box(hwnd, &err, "网页端口", MB_OK | MB_ICONERROR);
            return;
        }
        launcher.port = actual;
        launcher.handles.probe_failures = 0;
        update_url_locked(launcher);
        set_status_locked(launcher, "正在重启服务…", 0);
        launcher_log(&format!(
            "apply port (external): desired={desired} picked={actual} old_port={old_port}; requesting background restart"
        ));
        let _ = post_local_restart(old_port);
        return;
    }
    set_status_locked(launcher, "正在重启服务…", 0);
    // 先停掉自己的旧服务再探测端口：否则应用当前相同端口时会把自己的监听误判为“被占用”而每次 +1。
    stop_child_locked(launcher, 3500);
    launcher.handles.probe_failures = 0;
    let actual = match pick_panel_port(desired, dns_port) {
        Ok(p) => p,
        Err(err) => {
            launcher_log(&format!("apply port: pick failed: {err}"));
            let _ = start_child_locked(launcher);
            set_status_locked(launcher, "正在启动服务…", 0);
            drop(guard);
            msg_box(hwnd, &err, "网页端口", MB_OK | MB_ICONERROR);
            return;
        }
    };
    launcher_log(&format!("apply port: picked={actual}"));
    let result = (|| -> Result<(), String> {
        let text = fs::read_to_string(&config_path).map_err(|err| format!("读取配置失败：{err}"))?;
        let updated = config::update_home_panel_toml(&text, "127.0.0.1", actual);
        let base = config_path.parent().unwrap_or_else(|| Path::new("."));
        Config::parse_str(&updated, base, false)
            .map_err(|err| format!("配置校验失败：{err:#}"))?;
        crate::secure::write_atomic(&config_path, updated.as_bytes(), 0o600)
            .map_err(|err| format!("保存配置失败：{err}"))
    })();
    if let Err(err) = result {
        launcher_log(&format!("apply port: save failed: {err}"));
        let _ = start_child_locked(launcher);
        set_status_locked(launcher, "正在启动服务…", 0);
        drop(guard);
        msg_box(hwnd, &err, "网页端口", MB_OK | MB_ICONERROR);
        return;
    }
    launcher_log("apply port: config written, restarting child");
    launcher.port = actual;
    launcher.handles.probe_failures = 0;
    update_url_locked(launcher);
    if actual != desired {
        launcher_log(&format!("apply port: desired {desired} occupied, fallback {actual}"));
    }
    match start_child_locked(launcher) {
        Ok(()) => {
            launcher_log(&format!("apply port: restarted on {actual}"));
        }
        Err(err) => {
            launcher_log(&format!("apply port: start child failed: {err}"));
            set_status_locked(launcher, "启动失败", 2);
            drop(guard);
            msg_box(hwnd, &err, "网页端口", MB_OK | MB_ICONERROR);
        }
    }
}

fn restart_from_control(hwnd: isize) {
    let mut guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(launcher) = guard.as_mut() {
        set_status_locked(launcher, "正在重启服务…", 0);
        if launcher.external {
            let port = launcher.port;
            drop(guard);
            if post_local_restart(port) {
                launcher_log(&format!(
                    "restart from launcher requested background service restart on port {port}"
                ));
            } else {
                launcher_log(&format!(
                    "restart from launcher failed to contact background service on port {port}"
                ));
            }
            return;
        }
        stop_child_locked(launcher, 3500);
        if let Err(err) = start_child_locked(launcher) {
            set_status_locked(launcher, "启动失败", 2);
            drop(guard);
            msg_box(hwnd, &err, "重启服务", MB_OK | MB_ICONERROR);
        }
    }
}

fn open_browser(hwnd: isize) {
    let url = {
        let guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(st) => format!("http://127.0.0.1:{}", st.port),
            None => return,
        }
    };
    let op = wide("open");
    let url_w = wide(&url);
    unsafe {
        ShellExecuteW(
            hwnd as HWND,
            op.as_ptr(),
            url_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn display_utf16(dst: &mut [u16], text: &str) {
    for (index, unit) in text.encode_utf16().enumerate() {
        if index + 1 >= dst.len() {
            break;
        }
        dst[index] = unit;
    }
}

fn icon_from_embedded_ico(desired_px: i32) -> isize {
    const ICO: &[u8] = include_bytes!("../windows/nsgogogo-home.ico");
    if ICO.len() < 6
        || u16::from_le_bytes([ICO[0], ICO[1]]) != 0
        || u16::from_le_bytes([ICO[2], ICO[3]]) != 1
    {
        return 0;
    }
    let count = u16::from_le_bytes([ICO[4], ICO[5]]) as usize;
    let mut best: Option<(u32, usize, usize, i32)> = None;
    for index in 0..count {
        let entry = 6 + index * 16;
        if entry + 16 > ICO.len() {
            break;
        }
        let width = if ICO[entry] == 0 {
            256
        } else {
            ICO[entry] as i32
        };
        let height = if ICO[entry + 1] == 0 {
            256
        } else {
            ICO[entry + 1] as i32
        };
        if width != height || width <= 0 {
            continue;
        }
        let bytes = u32::from_le_bytes([
            ICO[entry + 8],
            ICO[entry + 9],
            ICO[entry + 10],
            ICO[entry + 11],
        ]) as usize;
        let offset = u32::from_le_bytes([
            ICO[entry + 12],
            ICO[entry + 13],
            ICO[entry + 14],
            ICO[entry + 15],
        ]) as usize;
        let Some(end) = offset.checked_add(bytes) else {
            continue;
        };
        if bytes < 40 || end > ICO.len() {
            continue;
        }
        let score = (width - desired_px).unsigned_abs() * 4 + u32::from(width < desired_px);
        if best.is_none_or(|(best_score, ..)| score < best_score) {
            best = Some((score, offset, bytes, width));
        }
    }
    let Some((_, offset, bytes, dimension)) = best else {
        return 0;
    };
    unsafe {
        CreateIconFromResourceEx(
            ICO[offset..offset + bytes].as_ptr(),
            bytes as u32,
            1,
            0x0003_0000,
            dimension,
            dimension,
            LR_DEFAULTCOLOR,
        ) as isize
    }
}

#[allow(clippy::manual_dangling_ptr)]
fn load_app_icons(hinstance: *mut std::ffi::c_void) -> (isize, isize) {
    unsafe {
        let icon_name = 1 as *const u16;
        let big_px = GetSystemMetrics(SM_CXICON).max(16);
        let big_py = GetSystemMetrics(SM_CYICON).max(16);
        let small_px = GetSystemMetrics(SM_CXSMICON).max(16);
        let small_py = GetSystemMetrics(SM_CYSMICON).max(16);

        let mut big_source = "resource-image";
        let mut big = LoadImageW(
            hinstance,
            icon_name,
            IMAGE_ICON,
            big_px,
            big_py,
            LR_DEFAULTCOLOR,
        ) as isize;
        if big == 0 {
            big_source = "resource-icon";
            big = LoadIconW(hinstance, icon_name) as isize;
        }
        if big == 0 {
            big_source = "embedded-ico";
            big = icon_from_embedded_ico(big_px);
        }
        if big == 0 {
            big_source = "system-default";
            big = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) as isize;
        }

        let mut small_source = "resource-image";
        let mut small = LoadImageW(
            hinstance,
            icon_name,
            IMAGE_ICON,
            small_px,
            small_py,
            LR_DEFAULTCOLOR,
        ) as isize;
        if small == 0 {
            small_source = "resource-icon";
            small = LoadIconW(hinstance, icon_name) as isize;
        }
        if small == 0 {
            small_source = "embedded-ico";
            small = icon_from_embedded_ico(small_px);
        }
        if small == 0 {
            small_source = big_source;
            small = big;
        }
        launcher_log(&format!(
            "icons loaded big={big:#x}({big_source}) small={small:#x}({small_source}) big_px={big_px} small_px={small_px}"
        ));
        (big, small)
    }
}

fn make_tray_nid(hwnd: isize) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd as HWND,
        uID: TRAY_ICON_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAYICON,
        ..Default::default()
    };
    let mut icon = TRAY_ICON_HICON.load(Ordering::Relaxed);
    if icon == 0 {
        icon = unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) } as isize;
        TRAY_ICON_HICON.store(icon, Ordering::Relaxed);
    }
    nid.hIcon = icon as HICON;
    display_utf16(&mut nid.szTip, TRAY_TOOLTIP);
    nid
}

fn add_tray_icon(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let nid = make_tray_nid(hwnd);
    let was_added = TRAY_ICON_ADDED.load(Ordering::Relaxed);
    let operation = if was_added { NIM_MODIFY } else { NIM_ADD };
    let mut ok = unsafe { Shell_NotifyIconW(operation, &nid) } != 0;
    if !ok && was_added {
        // Explorer 重启或图标句柄失效时，尝试重新添加。
        ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) } != 0;
    }
    if ok {
        TRAY_ICON_ADDED.store(true, Ordering::Relaxed);
        if !was_added {
            launcher_log(&format!(
                "tray icon added hwnd={hwnd} hicon={}",
                nid.hIcon as isize
            ));
        }
        true
    } else {
        let err = unsafe { GetLastError() };
        launcher_log(&format!(
            "tray icon add failed hwnd={hwnd} hicon={} op={operation} err={err}",
            nid.hIcon as isize
        ));
        false
    }
}

fn remove_tray_icon(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    let nid = make_tray_nid(hwnd);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
    TRAY_ICON_ADDED.store(false, Ordering::Relaxed);
}

fn show_main_window(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let hwnd = hwnd as HWND;
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        } else {
            ShowWindow(hwnd, SW_SHOW);
        }
        SetForegroundWindow(hwnd);
        InvalidateRect(hwnd, std::ptr::null(), 0);
    }
    launcher_log("main window shown");
}

fn exit_launcher(hwnd: isize, confirm: bool) {
    let external = LAUNCHER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|launcher| launcher.external);
    if confirm {
        let question = if external {
            "退出启动窗口后，后台 DNS 服务会继续运行（适合系统 DNS 指向 127.0.0.1）。\n确定退出启动窗口吗？"
        } else {
            "退出 NSGoGoGo Home 将停止 DNS 服务。\n确定要退出吗？"
        };
        let answer = msg_box(
            hwnd,
            question,
            "NSGoGoGo Home",
            MB_YESNO | MB_ICONQUESTION,
        );
        if answer != 6 {
            return;
        }
    }
    if external {
        launcher_log("exit requested (background service remains)");
    } else {
        launcher_log("exit requested");
    }
    remove_tray_icon(hwnd);
    unsafe {
        KillTimer(hwnd as HWND, TIMER_ID);
        DestroyWindow(hwnd as HWND);
    }
}

fn hide_to_tray(hwnd: isize) {
    if !add_tray_icon(hwnd) {
        let answer = msg_box(
            hwnd,
            "系统托盘图标初始化失败，关闭窗口将退出 NSGoGoGo Home。\n确定要退出吗？",
            "NSGoGoGo Home",
            MB_YESNO | MB_ICONQUESTION,
        );
        if answer == 6 {
            exit_launcher(hwnd, false);
        }
        return;
    }
    unsafe {
        ShowWindow(hwnd as HWND, SW_HIDE);
    }
    launcher_log("main window hidden to tray");
}

fn show_tray_menu(hwnd: isize) {
    let external = LAUNCHER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|launcher| launcher.external);
    let show_text = wide("显示主窗口");
    let web_text = wide("打开网页面板");
    let exit_text = wide(if external {
        "退出启动窗口（后台 DNS 继续）"
    } else {
        "退出 NSGoGoGo Home"
    });
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        AppendMenuW(menu, MF_STRING, ID_TRAY_SHOW as usize, show_text.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_TRAY_WEB as usize, web_text.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, ID_TRAY_EXIT as usize, exit_text.as_ptr());
        let mut point = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut point);
        SetForegroundWindow(hwnd as HWND);
        let command = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            point.x,
            point.y,
            0,
            hwnd as HWND,
            std::ptr::null(),
        );
        DestroyMenu(menu);
        let _ = PostMessageW(hwnd as HWND, WM_NULL, 0, 0);
        match command as u32 {
            ID_TRAY_SHOW => show_main_window(hwnd),
            ID_TRAY_WEB => open_browser(hwnd),
            ID_TRAY_EXIT => exit_launcher(hwnd, true),
            _ => {}
        }
    }
}

fn handle_autostart_click(hwnd: isize, checked: bool) {
    let config_path = {
        let guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(st) => st.config_path.clone(),
            None => return,
        }
    };
    if let Err(err) = autostart::set(checked, &config_path) {
        launcher_log(&format!("autostart set({checked}) failed: {err}"));
        // 失败时恢复勾选状态并提示。
        if let Ok(guard) = LAUNCHER.lock()
            && let Some(st) = guard.as_ref()
        {
            unsafe {
                SendMessageW(
                    st.handles.auto_check as HWND,
                    BM_SETCHECK,
                    if checked { 0 } else { 1 },
                    0,
                );
            }
        }
        msg_box(hwnd, &err, "开机自启", MB_OK | MB_ICONERROR);
    } else {
        launcher_log(&format!("autostart set({checked}) ok"));
    }
}

fn handle_hide_toggle(hwnd: isize) {
    let (checked, config_path) = {
        let guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = guard.as_ref() else { return };
        let checked = unsafe {
            SendMessageW(st.handles.hidden_check as HWND, BM_GETCHECK, 0, 0) == 1
        };
        (checked, st.config_path.clone())
    };
    let prefs = LauncherPrefs {
        hide_on_startup: checked,
    };
    if let Err(err) = save_launcher_prefs(&config_path, &prefs) {
        launcher_log(&format!("save launcher prefs failed: {err}"));
        let guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) = guard.as_ref() {
            unsafe {
                SendMessageW(
                    st.handles.hidden_check as HWND,
                    BM_SETCHECK,
                    if checked { 0 } else { 1 },
                    0,
                );
            }
        }
        msg_box(hwnd, &err, "启动设置", MB_OK | MB_ICONERROR);
        return;
    }
    let mut guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(launcher) = guard.as_mut() {
        launcher.hide_on_startup = checked;
    }
    drop(guard);
    launcher_log(&format!("hide_on_startup set({checked}) ok"));
    // 如果已开启开机自启，同步更新 Run 键命令行中的 --hidden 标志。
    if autostart::status(&config_path).enabled {
        match autostart::set(true, &config_path) {
            Ok(_) => launcher_log("autostart command refreshed with hide_on_startup"),
            Err(err) => launcher_log(&format!("autostart command refresh failed: {err}")),
        }
    }
}

fn config_data_dir(config_path: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(config_path).ok()?;
    let base = config_path.parent()?;
    Config::parse_str(&text, base, false)
        .ok()
        .map(|cfg| cfg.home.data_dir)
}

/// 服务进程因更新请求退出（退出码 75）时，若存在待应用更新则启动新 exe 作为更新助手，
/// 由助手等待旧启动器退出后替换 exe 并重新拉起；成功接管时返回 true。
fn try_launch_update_helper(launcher: &mut Launcher) -> bool {
    spawn_update_helper(&launcher.config_path, false)
}

/// 启动已下载的暂存新版本作为更新助手；service_mode=true 时助手替换 exe 后以 `--service` 重新拉起后台服务。
fn spawn_update_helper(config_path: &Path, service_mode: bool) -> bool {
    let Some(data_dir) = config_data_dir(config_path) else {
        return false;
    };
    let Some(pending) = crate::update::read_pending_update(&data_dir) else {
        return false;
    };
    let staged = PathBuf::from(&pending.staged_exe);
    if !staged.is_file() {
        launcher_log(&format!(
            "pending update staged file missing: {}",
            staged.display()
        ));
        return false;
    }
    let bytes = match fs::read(&staged) {
        Ok(bytes) => bytes,
        Err(err) => {
            launcher_log(&format!("read staged update failed: {err}"));
            return false;
        }
    };
    let actual = crate::util::sha256_hex(&bytes);
    if !actual.eq_ignore_ascii_case(pending.sha256.trim()) {
        launcher_log("pending update sha256 mismatch; ignoring");
        return false;
    }
    let target = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            launcher_log(&format!("current_exe failed for update: {err}"));
            return false;
        }
    };
    let mut cmd = Command::new(&staged);
    cmd.arg("--config")
        .arg(config_path)
        .env("NSGG_FINISH_UPDATE", "1")
        .env("NSGG_UPDATE_TARGET", &target)
        .env("NSGG_UPDATE_CONFIG", config_path)
        .env("NSGG_UPDATE_WAIT_PID", std::process::id().to_string())
        .env(
            "NSGG_UPDATE_PENDING",
            crate::update::pending_update_path(&data_dir),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    if service_mode {
        cmd.env("NSGG_UPDATE_SERVICE", "1");
    }
    match cmd.spawn() {
        Ok(child) => {
            launcher_log(&format!(
                "update helper spawned pid={} version={} staged={} service={}",
                child.id(),
                pending.version,
                staged.display(),
                service_mode
            ));
            true
        }
        Err(err) => {
            launcher_log(&format!("spawn update helper failed: {err}"));
            false
        }
    }
}

/// 子进程退出（如网页修改网页端口后重启）时，从 config.toml 重新同步启动器显示的端口到小窗口，
/// 端口被占用时自动顺延并写回配置，保证网页与小窗口两处互通。
fn sync_port_from_config_locked(launcher: &mut Launcher) {
    let Ok(text) = fs::read_to_string(&launcher.config_path) else {
        launcher_log("sync port: read config failed");
        return;
    };
    let base = launcher
        .config_path
        .parent()
        .unwrap_or_else(|| Path::new("."));
    let cfg = match Config::parse_str(&text, base, false) {
        Ok(cfg) => cfg,
        Err(err) => {
            launcher_log(&format!("sync port: config invalid: {err:#}"));
            return;
        }
    };
    let desired = if cfg.home.panel_port == 0 {
        3000
    } else {
        cfg.home.panel_port
    };
    let actual = match pick_panel_port(desired, cfg.home.dns_port) {
        Ok(port) => port,
        Err(err) => {
            launcher_log(&format!("sync port: pick failed: {err}"));
            return;
        }
    };
    if actual != desired {
        launcher_log(&format!(
            "sync port: desired {desired} occupied, auto shifted to {actual}"
        ));
        let updated =
            config::update_home_panel_toml(&text, &cfg.home.panel_listen, actual);
        let base = launcher
            .config_path
            .parent()
            .unwrap_or_else(|| Path::new("."));
        if Config::parse_str(&updated, base, false).is_ok()
            && let Err(err) =
                crate::secure::write_atomic(&launcher.config_path, updated.as_bytes(), 0o600)
        {
            launcher_log(&format!("sync port: save failed: {err}"));
        }
    }
    if launcher.port != actual {
        launcher_log(&format!(
            "sync port: launcher port {} -> {} from config",
            launcher.port, actual
        ));
        launcher.port = actual;
        update_url_locked(launcher);
    }
    launcher.handles.probe_failures = 0;
}

fn timer_tick() {
    let mut guard = match LAUNCHER.try_lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    let Some(launcher) = guard.as_mut() else {
        return;
    };
    if launcher.external {
        if probe_home_health(launcher.port) {
            launcher.handles.probe_failures = 0;
            set_status_locked(launcher, "服务运行中（后台）", 1);
            return;
        }
        launcher.handles.probe_failures = launcher.handles.probe_failures.saturating_add(1);
        if launcher.handles.probe_failures >= 12 {
            // 后台服务长时间不可用（任务被删除/异常退出）：回退为启动器托管子进程，保证 DNS 不中断。
            launcher_log("background service unavailable; taking over with managed child");
            launcher.external = false;
            launcher.handles.probe_failures = 0;
            set_status_locked(launcher, "正在启动服务…", 0);
            if let Err(err) = start_child_locked(launcher) {
                launcher_log(&format!("takeover start child failed: {err}"));
                set_status_locked(launcher, "启动失败", 2);
            }
            return;
        }
        if launcher.handles.probe_failures >= 2 {
            set_status_locked(launcher, "正在重启服务…", 0);
        }
        return;
    }
    let mut restart = false;
    let mut exit_for_update = false;
    if let Some(child) = launcher.child.as_mut() {
        match child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code().unwrap_or(-1);
                launcher.child = None;
                launcher_log(&format!("child exited code={code}"));
                if code == 75 {
                    if try_launch_update_helper(launcher) {
                        exit_for_update = true;
                    } else {
                        restart = true;
                    }
                } else {
                    set_status_locked(launcher, &format!("服务已停止（退出码 {code}）"), 2);
                }
            }
            Ok(None) => {}
            Err(err) => {
                launcher.child = None;
                launcher_log(&format!("child wait failed: {err}"));
                set_status_locked(launcher, "服务状态异常", 2);
            }
        }
    }
    if exit_for_update {
        let hwnd = launcher.handles.hwnd;
        drop(guard);
        remove_tray_icon(hwnd);
        unsafe {
            KillTimer(hwnd as HWND, TIMER_ID);
            DestroyWindow(hwnd as HWND);
        }
        return;
    }
    if restart {
        // 网页或启动窗口可能在配置中改了网页面板端口：重启子进程前重新读取并同步到启动窗口。
        sync_port_from_config_locked(launcher);
        launcher.handles.probe_failures = 0;
        set_status_locked(launcher, "正在重启服务…", 0);
        if let Err(err) = start_child_locked(launcher) {
            launcher_log(&format!("restart child failed: {err}"));
            set_status_locked(launcher, "启动失败", 2);
        }
        return;
    }
    if launcher.child.is_some() {
        let hwnd = launcher.handles.hwnd as HWND;
        // 最小化/隐藏到托盘时不做 TCP 探测也不刷新界面：任务栏缩略图不会再周期性闪烁。
        let visible = !hwnd.is_null() && unsafe { IsIconic(hwnd) == 0 && IsWindowVisible(hwnd) != 0 };
        if !visible {
            launcher.handles.probe_failures = 0;
            return;
        }
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), launcher.port);
        let up = TcpStream::connect_timeout(&addr, Duration::from_millis(220)).is_ok();
        if up {
            launcher.handles.probe_failures = 0;
            if launcher.handles.status_kind != 1 {
                set_status_locked(launcher, "服务运行中", 1);
            }
        } else {
            // 连续两次探测失败才改状态，避免偶发超时让状态胶囊在“启动中/运行中”之间闪烁。
            launcher.handles.probe_failures = launcher.handles.probe_failures.saturating_add(1);
            if launcher.handles.probe_failures >= 2 && launcher.handles.status_kind == 1 {
                set_status_locked(launcher, "正在启动服务…", 0);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_round_rect(hdc: HDC, x: i32, y: i32, w: i32, h: i32, radius: i32, fill: u32, border: u32) {
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, 1, border);
        let old_brush = SelectObject(hdc, brush as HGDIOBJ);
        let old_pen = SelectObject(hdc, pen as HGDIOBJ);
        RoundRect(hdc, x, y, x + w, y + h, radius * 2, radius * 2);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        DeleteObject(pen as HGDIOBJ);
        DeleteObject(brush as HGDIOBJ);
    }
}

fn fill_rect_color(hdc: HDC, rect: &RECT, color: u32) {
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(hdc, rect, brush as HBRUSH);
        DeleteObject(brush as HGDIOBJ);
    }
}

fn draw_dot(hdc: HDC, cx: i32, cy: i32, radius: i32, color: u32) {
    unsafe {
        let brush = CreateSolidBrush(color);
        let pen = CreatePen(PS_SOLID, 1, color);
        let old_brush = SelectObject(hdc, brush as HGDIOBJ);
        let old_pen = SelectObject(hdc, pen as HGDIOBJ);
        Ellipse(hdc, cx - radius, cy - radius, cx + radius, cy + radius);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        DeleteObject(pen as HGDIOBJ);
        DeleteObject(brush as HGDIOBJ);
    }
}

fn draw_text_in(
    hdc: HDC,
    text: &str,
    mut rect: RECT,
    font: isize,
    color: u32,
    flags: u32,
) {
    let wide_text = wide(text);
    unsafe {
        let old = SelectObject(hdc, font as HGDIOBJ);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, color);
        DrawTextW(
            hdc,
            wide_text.as_ptr(),
            -1,
            &mut rect,
            flags,
        );
        SelectObject(hdc, old);
    }
}

fn paint_window(hwnd: isize) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd as HWND, &mut ps);
        if IsIconic(hwnd as HWND) != 0 {
            EndPaint(hwnd as HWND, &ps);
            return;
        }
        let mut client = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        GetClientRect(hwnd as HWND, &mut client);
        if client.right <= 0 || client.bottom <= 0 {
            EndPaint(hwnd as HWND, &ps);
            return;
        }
        let width = client.right;
        let height = client.bottom;
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, width, height);
        let old_bmp = SelectObject(mem, bmp as HGDIOBJ);

        let (dpi, f_title, f_sub, f_section, f_small, f_status, status_kind, status_text) = {
            let guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(st) => (
                    st.handles.dpi,
                    st.handles.font_title,
                    st.handles.font_sub,
                    st.handles.font_section,
                    st.handles.font_small,
                    st.handles.font_status,
                    st.handles.status_kind,
                    st.handles.status_text.clone(),
                ),
                None => (1.0, 0, 0, 0, 0, 0, 0, String::new()),
            }
        };
        let s = |v: i32| -> i32 { (v as f32 * dpi).round() as i32 };

        fill_rect_color(
            mem,
            &client,
            COLOR_BG,
        );
        let header = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: s(98),
        };
        fill_rect_color(mem, &header, COLOR_HEADER);
        let line = RECT {
            left: 0,
            top: s(97),
            right: width,
            bottom: s(98),
        };
        fill_rect_color(mem, &line, COLOR_HEADER_BORDER);

        // 品牌标牌与三个彩点
        fill_round_rect(mem, s(22), s(24), s(48), s(48), s(14), COLOR_HEADER_PLATE, COLOR_HEADER_BORDER);
        draw_dot(mem, s(37), s(39), s(5), rgb(255, 95, 87));
        draw_dot(mem, s(55), s(39), s(5), rgb(79, 140, 255));
        draw_dot(mem, s(46), s(57), s(5), rgb(52, 211, 153));

        let title_rect = RECT {
            left: s(84),
            top: s(19),
            right: width - s(176),
            bottom: s(52),
        };
        draw_text_in(
            mem,
            "NSGoGoGo Home",
            title_rect,
            f_title,
            COLOR_HEADER_TEXT,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        let sub_rect = RECT {
            left: s(84),
            top: s(52),
            right: width - s(176),
            bottom: s(78),
        };
        draw_text_in(
            mem,
            "加密 DNS 网关 · 本地网页管理",
            sub_rect,
            f_sub,
            COLOR_HEADER_MUTED,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        // 状态胶囊
        let pill_w = s(162);
        let pill_h = s(32);
        let pill_x = width - s(20) - pill_w;
        let pill_y = s(33);
        let (pill_bg, pill_border, pill_text, dot_color) = match status_kind {
            1 => (rgb(18, 59, 42), rgb(30, 122, 78), rgb(110, 231, 183), rgb(52, 211, 153)),
            2 => (rgb(59, 21, 21), rgb(153, 27, 27), rgb(252, 165, 165), rgb(248, 113, 113)),
            _ => (rgb(30, 41, 59), rgb(71, 85, 105), rgb(203, 213, 225), rgb(148, 163, 184)),
        };
        fill_round_rect(mem, pill_x, pill_y, pill_w, pill_h, pill_h / 2, pill_bg, pill_border);
        draw_dot(mem, pill_x + s(16), pill_y + pill_h / 2, s(4), dot_color);
        let pill_text_rect = RECT {
            left: pill_x + s(28),
            top: pill_y,
            right: pill_x + pill_w - s(10),
            bottom: pill_y + pill_h,
        };
        draw_text_in(
            mem,
            &status_text,
            pill_text_rect,
            f_status,
            pill_text,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        // 卡片 1：网页面板
        fill_round_rect(mem, s(20), s(CARD1_Y), s(540), s(CARD1_H), s(16), COLOR_CARD, COLOR_BORDER);
        let card1_title = RECT {
            left: s(40),
            top: s(CARD1_Y + 12),
            right: width - s(40),
            bottom: s(CARD1_Y + 36),
        };
        draw_text_in(
            mem,
            "网页面板",
            card1_title,
            f_section,
            COLOR_TEXT,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        let card1_hint = RECT {
            left: s(160),
            top: s(CARD1_Y + 12),
            right: width - s(40),
            bottom: s(CARD1_Y + 36),
        };
        draw_text_in(
            mem,
            "仅本机 127.0.0.1 访问",
            card1_hint,
            f_small,
            COLOR_MUTED,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        // URL 输入框底
        fill_round_rect(mem, s(URL_BOX_X), s(URL_BOX_Y), s(URL_BOX_W), s(URL_BOX_H), s(10), COLOR_INPUT_BG, COLOR_BORDER);
        // 端口输入框底与标签
        let port_label = RECT {
            left: s(40),
            top: s(PORT_BOX_Y),
            right: s(100),
            bottom: s(PORT_BOX_Y + PORT_BOX_H),
        };
        draw_text_in(
            mem,
            "网页端口",
            port_label,
            f_small,
            COLOR_MUTED,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        fill_round_rect(mem, s(PORT_BOX_X), s(PORT_BOX_Y), s(PORT_BOX_W), s(PORT_BOX_H), s(10), COLOR_INPUT_BG, COLOR_BORDER);
        let port_hint = RECT {
            left: s(40),
            top: s(PORT_HINT_Y),
            right: width - s(40),
            bottom: s(PORT_HINT_Y + 18),
        };
        draw_text_in(
            mem,
            "默认 3000，端口被占用时自动顺延；修改端口后服务会自动重启",
            port_hint,
            f_small,
            COLOR_MUTED,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        // 卡片 2：启动与后台
        fill_round_rect(mem, s(20), s(CARD2_Y), s(540), s(CARD2_H), s(16), COLOR_CARD, COLOR_BORDER);
        let card2_title = RECT {
            left: s(40),
            top: s(CARD2_Y + 12),
            right: s(RESTART_BTN_X - 10),
            bottom: s(CARD2_Y + 38),
        };
        draw_text_in(
            mem,
            "启动与后台",
            card2_title,
            f_section,
            COLOR_TEXT,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        let card2_hint = RECT {
            left: s(40),
            top: s(CARD2_Y + 102),
            right: width - s(40),
            bottom: s(CARD2_Y + 126),
        };
        draw_text_in(
            mem,
            "开机自启写入当前用户启动项，无需管理员权限；DNS、上游、缓存等均在网页中配置。",
            card2_hint,
            f_small,
            COLOR_MUTED,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        let _ = BitBlt(hdc, 0, 0, width, height, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old_bmp);
        DeleteObject(bmp as HGDIOBJ);
        DeleteDC(mem);
        EndPaint(hwnd as HWND, &ps);
    }
}

fn draw_owner_button(dis: &DRAWITEMSTRUCT) {
    let id = dis.CtlID as usize;
    let selected = (dis.itemState & ODS_SELECTED) != 0;
    let disabled = (dis.itemState & ODS_DISABLED) != 0;
    let (fill, border, text_color, label) = match id {
        ID_OPEN => (
            if selected { COLOR_BLUE_PRESSED } else { COLOR_BLUE },
            if selected { COLOR_BLUE_PRESSED } else { COLOR_BLUE },
            COLOR_WHITE,
            "打开网页",
        ),
        ID_APPLY_PORT => (
            if selected { COLOR_APPLY_PRESSED } else { COLOR_APPLY_BG },
            COLOR_APPLY_BORDER,
            COLOR_APPLY_TEXT,
            "应用",
        ),
        ID_RESTART => (
            if selected { COLOR_SECONDARY_PRESSED } else { COLOR_SECONDARY_BG },
            COLOR_SECONDARY_BORDER,
            COLOR_SECONDARY_TEXT,
            "重启服务",
        ),
        _ => (COLOR_WHITE, COLOR_BORDER, COLOR_TEXT, ""),
    };
    let (fill, text_color) = if disabled {
        (rgb(226, 232, 240), COLOR_MUTED)
    } else {
        (fill, text_color)
    };
    let rect = dis.rcItem;
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    // 先用卡片底色铺满整个按钮矩形，圆角外的四角不再露出系统按钮灰底/方块。
    fill_rect_color(dis.hDC, &rect, COLOR_CARD);
    fill_round_rect(dis.hDC, rect.left, rect.top, width, height, 9, fill, border);
    let font = {
        let guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .map(|st| st.handles.font_button)
            .unwrap_or(0)
    };
    let text_rect = rect;
    draw_text_in(
        dis.hDC,
        label,
        text_rect,
        font,
        text_color,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

fn handle_ctlcolor_button(wparam: WPARAM) -> LRESULT {
    let hdc = wparam as HDC;
    let mut brush = 0isize;
    if let Ok(guard) = LAUNCHER.try_lock()
        && let Some(launcher) = guard.as_ref()
    {
        brush = launcher.handles.brush_card;
    }
    unsafe {
        SetBkMode(hdc, TRANSPARENT as i32);
        SetBkColor(hdc, COLOR_CARD);
        SetTextColor(hdc, COLOR_TEXT);
    }
    brush as LRESULT
}

fn handle_ctlcolor(wparam: WPARAM, lparam: LPARAM, is_edit: bool) -> LRESULT {
    let hdc = wparam as HDC;
    let ctrl = lparam;
    let mut brush = 0isize;
    let mut bg = COLOR_BG;
    let fg = COLOR_TEXT;
    if let Ok(guard) = LAUNCHER.try_lock()
        && let Some(launcher) = guard.as_ref()
    {
        let h = &launcher.handles;
        if ctrl == h.url_edit || (is_edit && ctrl == h.port_edit) {
            brush = h.brush_edit;
            bg = COLOR_INPUT_BG;
        } else if ctrl == h.auto_check || ctrl == h.hidden_check {
            brush = h.brush_card;
            bg = COLOR_CARD;
        } else {
            brush = h.brush_bg;
            bg = COLOR_BG;
        }
    }
    unsafe {
        SetBkMode(hdc, TRANSPARENT as i32);
        SetBkColor(hdc, bg);
        SetTextColor(hdc, fg);
    }
    brush as LRESULT
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = wparam & 0xffff;
            let notification = (wparam >> 16) & 0xffff;
            if id == ID_OPEN && notification == BN_CLICKED as usize {
                open_browser(hwnd as isize);
            } else if id == ID_APPLY_PORT && notification == BN_CLICKED as usize {
                apply_port_from_control(hwnd as isize);
            } else if id == ID_RESTART && notification == BN_CLICKED as usize {
                restart_from_control(hwnd as isize);
            } else if id == ID_AUTOSTART && notification == BN_CLICKED as usize {
                let checked = {
                    let guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
                    match guard.as_ref() {
                        Some(st) => unsafe {
                            SendMessageW(st.handles.auto_check as HWND, BM_GETCHECK, 0, 0) == 1
                        },
                        None => false,
                    }
                };
                handle_autostart_click(hwnd as isize, checked);
            } else if id == ID_HIDE_ON_START && notification == BN_CLICKED as usize {
                handle_hide_toggle(hwnd as isize);
            }
            0
        }
        WM_DRAWITEM => {
            if lparam != 0 {
                let dis = unsafe { &*(lparam as *const DRAWITEMSTRUCT) };
                if dis.CtlType == 4 {
                    draw_owner_button(dis);
                }
            }
            1
        }
        WM_PAINT => {
            paint_window(hwnd as isize);
            0
        }
        WM_ERASEBKGND => 1,
        WM_CTLCOLORSTATIC => handle_ctlcolor(wparam, lparam, false),
        WM_CTLCOLOREDIT => handle_ctlcolor(wparam, lparam, true),
        WM_CTLCOLORBTN => handle_ctlcolor_button(wparam),
        WM_SIZE => {
            // 最小化时不重绘；恢复/最大化时统一刷新一次，避免持续刷新造成闪烁。
            if wparam as u32 != SIZE_MINIMIZED {
                unsafe {
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_ID {
                timer_tick();
            } else if wparam == TRAY_RETRY_TIMER {
                let left = TRAY_RETRY_LEFT.load(Ordering::Relaxed);
                let ok = add_tray_icon(hwnd as isize);
                if ok {
                    unsafe { KillTimer(hwnd, TRAY_RETRY_TIMER); }
                    launcher_log("tray icon ready/verified after startup check");
                } else {
                    let remaining = left.saturating_sub(1);
                    TRAY_RETRY_LEFT.store(remaining, Ordering::Relaxed);
                    if remaining == 0 {
                        unsafe {
                            KillTimer(hwnd, TRAY_RETRY_TIMER);
                            ShowWindow(hwnd, SW_SHOW);
                            InvalidateRect(hwnd, std::ptr::null(), 0);
                        }
                        launcher_log("tray icon unavailable after retries; showing main window");
                    }
                }
            }
            0
        }
        WM_TRAYICON => {
            let event = lparam as u32;
            if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                show_main_window(hwnd as isize);
            } else if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_tray_menu(hwnd as isize);
            }
            0
        }
        WM_CLOSE => {
            hide_to_tray(hwnd as isize);
            0
        }
        WM_DESTROY => {
            remove_tray_icon(hwnd as isize);
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        _ => {
            let taskbar_message = TASKBAR_CREATED_MESSAGE.load(Ordering::Relaxed);
            if taskbar_message != 0 && msg == taskbar_message {
                // 资源管理器崩溃/重启后重新注册托盘图标。
                TRAY_ICON_ADDED.store(false, Ordering::Relaxed);
                let _ = add_tray_icon(hwnd as isize);
                0
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
    }
}
