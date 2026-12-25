//! Windows 版入口：
//! - 默认：无控制台的小型原生窗口（设置网页端口、开机自启、打开网页、重启服务）；
//! - `--server`：由小窗口以隐藏子进程拉起的后台 DNS/网页面板服务（无窗口）；
//! - 所有 DNS、上游、缓存、ECS、日志、调试与完整配置都在网页面板中完成。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{CreateFontW, CreateSolidBrush, SetBkMode, SetTextColor, TRANSPARENT};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    ShellExecuteW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, AppendMenuW, BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX,
    CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, ES_AUTOHSCROLL, ES_NUMBER, ES_READONLY, FindWindowW,
    GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW, HICON,
    ICON_BIG, ICON_SMALL, IDC_ARROW, IDI_APPLICATION, IMAGE_ICON, IsIconic, KillTimer,
    LR_DEFAULTCOLOR, LoadCursorW, LoadIconW, LoadImageW, MB_ICONERROR, MB_ICONQUESTION, MB_OK,
    MB_YESNO, MF_SEPARATOR,
    MF_STRING, MSG, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterWindowMessageW, SM_CXICON, SM_CXSCREEN, SM_CXSMICON, SM_CYICON, SM_CYSCREEN,
    SM_CYSMICON, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, SendMessageW, SetForegroundWindow,
    SetProcessDPIAware, SetTimer, SetWindowTextW, ShowWindow, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WNDCLASSEXW, WM_APP, WM_CLOSE,
    WM_COMMAND, WM_CONTEXTMENU, WM_CTLCOLORSTATIC, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
    WM_NULL, WM_RBUTTONUP, WM_SETICON, WM_SETFONT, WM_TIMER, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

use crate::Cli;
use crate::autostart;
use crate::config::{self, Config};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const TIMER_ID: usize = 1;
const ID_OPEN: usize = 1001;
const ID_APPLY_PORT: usize = 1002;
const ID_AUTOSTART: usize = 1003;
const ID_RESTART: usize = 1004;
const ID_PORT_EDIT: usize = 1101;
const ID_URL_EDIT: usize = 1102;
const ID_STATUS: usize = 1103;
const ID_TRAY_SHOW: u32 = 2001;
const ID_TRAY_WEB: u32 = 2002;
const ID_TRAY_EXIT: u32 = 2003;
const TRAY_ICON_ID: u32 = 1;
const WM_TRAYICON: u32 = WM_APP + 1;
const TRAY_TOOLTIP: &str = "NSGoGoGo Home - 本地 DNS 网关";

const COLOR_BG: u32 = 0xF8FAFC; // RGB(248,250,252)
const COLOR_TEXT: u32 = 0x1F2937;
const COLOR_MUTED: u32 = 0x64748B;
const COLOR_GREEN: u32 = 0x16804E;
const COLOR_RED: u32 = 0xB42318;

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
        let _ = writeln!(file, "{message}");
    }
}

struct Handles {
    hwnd: isize,
    status: isize,
    url_edit: isize,
    port_edit: isize,
    auto_check: isize,
    brush: isize,
    font_title: isize,
    font_body: isize,
    font_small: isize,
    status_kind: u8,
}

struct Launcher {
    config_path: PathBuf,
    port: u16,
    child: Option<Child>,
    handles: Handles,
}

static LAUNCHER: Mutex<Option<Launcher>> = Mutex::new(None);
static SINGLE_INSTANCE: OnceLock<isize> = OnceLock::new();
static TRAY_ICON_ADDED: AtomicBool = AtomicBool::new(false);
static TRAY_ICON_HICON: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED_MESSAGE: AtomicU32 = AtomicU32::new(0);

pub fn entry(cli: Cli) -> i32 {
    if cli.server || cli.check {
        return run_server_process(cli);
    }
    run_launcher(cli)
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

fn run_launcher(cli: Cli) -> i32 {
    unsafe {
        SetProcessDPIAware();
    }
    // 单实例：重复启动时优先唤起已有窗口；找不到窗口才提示。
    if let Some(handle) = ensure_single_instance()
        && handle == 0
    {
        let class_name = wide("NSGoGoGoHomeLauncher");
        let existing = unsafe { FindWindowW(class_name.as_ptr(), std::ptr::null()) };
        if !existing.is_null() {
            show_main_window(existing as isize);
            return 0;
        }
        msg_box(
            0,
            "NSGoGoGo Home 已经在运行。\n请查看桌面上的主窗口或右下角系统托盘图标。",
            "NSGoGoGo Home",
            MB_OK | MB_ICONERROR,
        );
        return 0;
    }
    let config_path = cli
        .config
        .unwrap_or_else(config::default_config_path);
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
    let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let (big_icon, small_icon) = load_app_icons(hinstance);
    TRAY_ICON_HICON.store(small_icon, Ordering::Relaxed);
    let taskbar_message = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
    TASKBAR_CREATED_MESSAGE.store(taskbar_message, Ordering::Relaxed);
    let class_name = wide("NSGoGoGoHomeLauncher");
    let cursor = unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) };
    let brush = unsafe { CreateSolidBrush(COLOR_BG) };
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: big_icon as HICON,
        hCursor: cursor,
        hbrBackground: brush,
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: small_icon as HICON,
    };
    unsafe {
        RegisterClassExW(&wc);
    }
    let dpi = unsafe { GetDpiForSystem() }.max(96) as f32 / 96.0;
    let s = |v: i32| -> i32 { (v as f32 * dpi).round() as i32 };
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: s(520),
        bottom: s(356),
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
    let font_title = unsafe {
        CreateFontW(
            -s(22),
            0,
            0,
            0,
            700,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            wide("Microsoft YaHei UI").as_ptr(),
        )
    } as isize;
    let font_body = unsafe {
        CreateFontW(
            -s(14),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            wide("Microsoft YaHei UI").as_ptr(),
        )
    } as isize;
    let font_small = unsafe {
        CreateFontW(
            -s(12),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            wide("Microsoft YaHei UI").as_ptr(),
        )
    } as isize;
    let handles = Handles {
        hwnd: hwnd_isize,
        status: 0,
        url_edit: 0,
        port_edit: 0,
        auto_check: 0,
        brush: brush as isize,
        font_title,
        font_body,
        font_small,
        status_kind: 0,
    };
    {
        let mut guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(Launcher {
            config_path: config_path.clone(),
            port,
            child: None,
            handles,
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
            }
            update_url_locked(launcher);
            match start_child_locked(launcher) {
                Ok(()) => set_status_locked(launcher, "● 正在启动服务…", 0),
                Err(err) => set_status_locked(launcher, &format!("● 启动失败：{err}"), 2),
            }
        }
    }
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        SetTimer(hwnd, TIMER_ID, 500, None);
    }
    if !add_tray_icon(hwnd_isize) {
        launcher_log("tray icon initial add failed; close button will retry");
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
    let (mut brush, mut f_title, mut f_body, mut f_small) = (0isize, 0isize, 0isize, 0isize);
    {
        let guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(launcher) = guard.as_ref() {
            brush = launcher.handles.brush;
            f_title = launcher.handles.font_title;
            f_body = launcher.handles.font_body;
            f_small = launcher.handles.font_small;
        }
    }
    let add = |class: &str,
               text: &str,
               style: u32,
               x: i32,
               y: i32,
               w: i32,
               h: i32,
               id: usize,
               font: isize|
     -> isize {
        let class = wide_class(class);
        let text = wide(text);
        let child = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                text.as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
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
    // Header
    add(
        "STATIC",
        "NSGoGoGo Home",
        0,
        24,
        20,
        470,
        30,
        0,
        f_title,
    );
    add(
        "STATIC",
        "加密 DNS 网关 · 本地网页管理",
        0,
        24,
        51,
        470,
        18,
        0,
        f_small,
    );
    // Error controls need IDs for GetDlgItem? We keep handles in state after creation.
    let status = add(
        "STATIC",
        "● 正在启动服务…",
        0,
        24,
        82,
        470,
        22,
        ID_STATUS,
        f_body,
    );
    add(
        "STATIC",
        "网页管理地址",
        0,
        24,
        116,
        470,
        16,
        0,
        f_small,
    );
    let url = add(
        "EDIT",
        &format!("http://127.0.0.1:{port}"),
        WS_BORDER | WS_TABSTOP | ES_READONLY as u32 | ES_AUTOHSCROLL as u32,
        24,
        135,
        356,
        28,
        ID_URL_EDIT,
        f_body,
    );
    let _ = add(
        "BUTTON",
        "打开网页",
        WS_TABSTOP,
        388,
        135,
        104,
        28,
        ID_OPEN,
        f_body,
    );
    add(
        "STATIC",
        "网页端口",
        0,
        24,
        180,
        470,
        16,
        0,
        f_small,
    );
    let port_edit = add(
        "EDIT",
        &port.to_string(),
        WS_BORDER | WS_TABSTOP | ES_NUMBER as u32 | ES_AUTOHSCROLL as u32,
        24,
        199,
        100,
        28,
        ID_PORT_EDIT,
        f_body,
    );
    let _ = add(
        "BUTTON",
        "应用",
        WS_TABSTOP,
        132,
        199,
        76,
        28,
        ID_APPLY_PORT,
        f_body,
    );
    add(
        "STATIC",
        "默认 3000；被占用时自动向后顺延。\n修改端口后服务会自动重启。",
        0,
        220,
        196,
        276,
        36,
        0,
        f_small,
    );
    let auto_check = add(
        "BUTTON",
        "开机自启（登录 Windows 后自动启动）",
        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        24,
        250,
        470,
        24,
        ID_AUTOSTART,
        f_body,
    );
    add(
        "STATIC",
        "开机自启写入当前用户启动项，无需管理员权限；可随时打开或关闭。",
        0,
        24,
        276,
        470,
        18,
        0,
        f_small,
    );
    let _ = add(
        "BUTTON",
        "重启服务",
        WS_TABSTOP,
        24,
        306,
        96,
        28,
        ID_RESTART,
        f_body,
    );
    add(
        "STATIC",
        "DNS、上游、缓存、ECS、日志、调试与完整配置均在网页中完成。",
        0,
        132,
        308,
        366,
        34,
        0,
        f_small,
    );
    let mut guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(launcher) = guard.as_mut() {
        launcher.handles.status = status;
        launcher.handles.url_edit = url;
        launcher.handles.port_edit = port_edit;
        launcher.handles.auto_check = auto_check;
        let _ = (brush, WM_SETFONT, WM_CTLCOLORSTATIC, WS_OVERLAPPED);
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
    launcher.handles.status_kind = kind;
    unsafe {
        SetWindowTextW(launcher.handles.status as HWND, wide(text).as_ptr());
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
    let actual = match pick_panel_port(desired, dns_port) {
        Ok(p) => p,
        Err(err) => {
            launcher_log(&format!("apply port: pick failed: {err}"));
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
        msg_box(hwnd, &err, "网页端口", MB_OK | MB_ICONERROR);
        return;
    }
    launcher_log("apply port: config written, restarting child");
    let mut guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(launcher) = guard.as_mut() {
        launcher.port = actual;
        update_url_locked(launcher);
        stop_child_locked(launcher, 3500);
        let note = if actual != desired {
            format!("端口 {desired} 已被占用，已自动改用 {actual}")
        } else {
            format!("网页端口已改为 {actual}")
        };
        set_status_locked(launcher, "● 正在重启服务…", 0);
        match start_child_locked(launcher) {
            Ok(()) => {
                let _ = note;
            }
            Err(err) => set_status_locked(launcher, &format!("● 启动失败：{err}"), 2),
        }
    }
    let _ = old_port;
}

fn restart_from_control(hwnd: isize) {
    let mut guard = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(launcher) = guard.as_mut() {
        set_status_locked(launcher, "● 正在重启服务…", 0);
        stop_child_locked(launcher, 3500);
        if let Err(err) = start_child_locked(launcher) {
            set_status_locked(launcher, &format!("● 启动失败：{err}"), 2);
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
    let mut index = 0;
    for unit in text.encode_utf16() {
        if index + 1 >= dst.len() {
            break;
        }
        dst[index] = unit;
        index += 1;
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
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd as HWND;
    nid.uID = TRAY_ICON_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAYICON;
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
    }
    launcher_log("main window shown");
}

fn exit_launcher(hwnd: isize, confirm: bool) {
    if confirm {
        let answer = msg_box(
            hwnd,
            "退出 NSGoGoGo Home 将停止 DNS 服务。\n确定要退出吗？",
            "NSGoGoGo Home",
            MB_YESNO | MB_ICONQUESTION,
        );
        if answer != 6 {
            return;
        }
    }
    launcher_log("exit requested");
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
    let show_text = wide("显示主窗口");
    let web_text = wide("打开网页面板");
    let exit_text = wide("退出 NSGoGoGo Home");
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

fn timer_tick() {
    let mut guard = match LAUNCHER.try_lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    let Some(launcher) = guard.as_mut() else {
        return;
    };
    let mut restart = false;
    if let Some(child) = launcher.child.as_mut() {
        match child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code().unwrap_or(-1);
                launcher.child = None;
                if code == 75 {
                    restart = true;
                } else {
                    set_status_locked(
                        launcher,
                        &format!("● 服务已停止（退出码 {code}）"),
                        2,
                    );
                }
            }
            Ok(None) => {}
            Err(err) => {
                launcher.child = None;
                set_status_locked(launcher, &format!("● 服务状态异常：{err}"), 2);
            }
        }
    }
    if restart {
        set_status_locked(launcher, "● 正在重启服务…", 0);
        if let Err(err) = start_child_locked(launcher) {
            set_status_locked(launcher, &format!("● 启动失败：{err}"), 2);
        }
        return;
    }
    if launcher.child.is_some() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), launcher.port);
        let up = TcpStream::connect_timeout(&addr, Duration::from_millis(80)).is_ok();
        if up && launcher.handles.status_kind != 1 {
            set_status_locked(launcher, "● 服务运行中", 1);
        } else if !up && launcher.handles.status_kind == 1 {
            set_status_locked(launcher, "● 正在启动服务…", 0);
        }
    }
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
            if id == ID_OPEN {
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
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_ID {
                timer_tick();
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
        WM_CTLCOLORSTATIC => {
            let hdc = wparam as *mut std::ffi::c_void;
            let ctrl = lparam as HWND;
            unsafe {
                SetBkMode(hdc, TRANSPARENT as i32);
            }
            let mut brush = 0isize;
            let mut color = COLOR_TEXT;
            if let Ok(guard) = LAUNCHER.try_lock()
                && let Some(launcher) = guard.as_ref()
            {
                brush = launcher.handles.brush;
                if ctrl as isize == launcher.handles.status {
                    color = match launcher.handles.status_kind {
                        1 => COLOR_GREEN,
                        2 => COLOR_RED,
                        _ => COLOR_MUTED,
                    };
                } else if ctrl as isize == launcher.handles.url_edit {
                    color = COLOR_TEXT;
                }
            }
            unsafe {
                SetTextColor(hdc, color);
            }
            brush as LRESULT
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

