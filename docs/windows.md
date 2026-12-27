# Windows 版（x64）：小型启动窗口 + 全网页管理

## 目标与形态（0.2.1）

Windows 版不提供传统“软件主界面”，只保留：

1. **小型原生启动窗口**（Win32，580×448，逻辑像素，高 DPI 自动缩放；现代卡片式自绘界面）：
   - 绿色/红色状态：`● 服务运行中` / `● 正在启动服务…` / `● 服务已停止（退出码 N）`；
   - 网页管理地址（只读输入框，可复制）与“打开网页”按钮；
   - 网页端口输入框（默认 **3000**，被占用自动顺延）与“应用”按钮；
   - “开机自启（登录 Windows 后自动启动）”复选框；
   - “重启服务”按钮；
   - 底部说明：所有 DNS、上游、缓存、ECS、日志、调试与完整配置都在网页中完成；
   - 右上角 X 隐藏到系统托盘（不停止服务）；托盘左键单击/双击恢复窗口，右键菜单：显示主窗口 / 打开网页面板 / 退出 NSGoGoGo Home；再次启动 exe 唤起已有窗口。
2. **后台隐藏子进程**（同一个 exe，`--server --managed --config <config.toml>`，`CREATE_NO_WINDOW`，stdout/stderr 追加到 `logs\server.log`）：
   - 由启动窗口用 stdin 管道管理生命周期；从托盘菜单退出/重启时先关 stdin → 子进程优雅退出并保存缓存快照；仅点击 X 隐藏到托盘时子进程继续运行；
   - 网页内“重启服务”由子进程退出码 **75** 通知启动窗口重新拉起；
   - 同一个 exe 带 `--check` 可作为配置校验工具（Windows GUI 子系统下可从重定向或日志查看输出）。

**不提供独立软件界面**：DNS 监听、上游管理、缓存、ECS、ACL、分流、hosts、查询日志、自动更新以及调试日志/配置编辑全部在网页完成。Windows 的“网页端口 + 开机自启 + 启动时隐藏到托盘”由小窗口管理（网页只读展示并隐藏不可用项），避免端口冲突与无管理员权限问题。

## 默认路径与端口

| 项目 | 默认值 |
| --- | --- |
| 配置/数据根目录 | `%LOCALAPPDATA%\NSGoGoGo Home\`（无需管理员写权限） |
| 配置文件 | `%LOCALAPPDATA%\NSGoGoGo Home\config.toml`（首次启动自动生成） |
| 数据目录 | `%LOCALAPPDATA%\NSGoGoGo Home\data\`（`admin.json`、`home-settings.json`、`cache.bin`） |
| 日志 | `%LOCALAPPDATA%\NSGoGoGo Home\logs\server.log`；启动器诊断 `logs\launcher.log` |
| 网页管理面板 | `http://127.0.0.1:3000`，**只监听 127.0.0.1**；3000 被占用则从 3000 起向后找第一个可用端口（3001、3002…），并把实际端口写回 `[home].panel_port`，`panel_listen` 固定 `127.0.0.1` |
| 局域网 DNS | `0.0.0.0:53`（UDP/TCP，`[home].listen` / `dns_port`），网页内可改（需重启；配置校验拒绝 DNS 与网页端口相同） |
| 管理员 | 首次登录 `admin` / `admin`，首次登录强制改密（`admin.json` 仅当前用户目录） |

端口顺延在启动器 `ensure_config_and_port()` / 修改端口时执行：从目标端口起尝试 `TcpListener::bind(127.0.0.1:port)`，跳过与 DNS 端口相同的值；实际端口写入配置 `[home].panel_port` 后重启子进程。网页“完整配置”编辑器在 Windows 上拒绝修改 `home.panel_listen` / `home.panel_port`（错误码 `panel_managed_by_window`），提示到小窗口修改。

开机自启：写入当前用户 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`（值 `NSGoGoGoHome` = `"<exe>" --config "<config>"`），登录 Windows 后自动启动小窗口，无需管理员权限；网页 `/api/system/autostart` 与启动窗口复选框共用同一实现（`src/autostart.rs`），调用 `reg.exe` 时 `CREATE_NO_WINDOW` 避免闪黑框。不支持系统级“未登录前”服务；个人桌面场景按登录自启实现。

## Windows 数据面

- **UDP**：`spawn_portable_udp_workers`（`src/home_dns.rs`）：每条线程一个阻塞 `std::net::UdpSocket::recv_from` 循环，复用 64 KiB 收包缓冲与回复缓冲；命中缓存走 `resolver.fast_udp_reply_into` 直接 `send_to`；慢路径交 Tokio `RequestCapture::handle_udp_to_bytes` 后从同一 socket 回包。Windows 默认启用；Linux/OpenWrt 默认仍用共享 socket + `recvmmsg/sendmmsg`。Linux 可设 `NSGG_PORTABLE_UDP=1` 强制走同一份代码做回归（0.2.1 已实测）。
- **TCP**：与 Linux 相同的 `TcpListener::accept` + 每连接阻塞线程 + `TCP_NODELAY` + wire 快路径（0.2.1 在 Wine 下验证 release 版 53 端口 TCP 查询正常）。
- **缓存**：与 0.2.0 相同的 wire-only 存储 + 惰性解码/日志；`persist_path` 默认 `data\cache.bin`；子进程优雅退出时保存、启动加载（Wine 实测 `cache snapshot loaded loaded=1`）。
- **日志**：`logbuf::LogWriter` 同时写 stdout（启动器重定向到 `server.log`）与 384 KiB/1500 行内存环形缓冲；网页“实时日志”读取缓冲，全部平台共用。

## 跨平台与打包

- `Cargo.toml` 仅在 `cfg(windows)` 引入 `windows-sys 0.61`（Win32 GUI/Shell/GDI/HiDpi/Threading/Security 特性）；Linux/OpenWrt 构建不拉入该依赖。
- Release 构建根属性：`#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]`（Release 为 Windows GUI 子系统，无控制台窗口）。
- 构建/打包命令：

```bash
cd /root/.hermes/workspace/NSGoGoGo-Home
CARGO_TARGET_DIR=/root/.hermes/workspace/NSGoGoGo/target CARGO_NET_OFFLINE=true ./scripts/build-windows.sh
# 产物:
#   dist/NSGoGoGo-Home-<ver>-windows-x86_64.zip (+ .sha256)
#   dist/NSGoGoGo-Home-<ver>-windows-x86_64.json
# zip 内: NSGoGoGo-Home.exe / install-windows.cmd / install-windows.ps1 / README-Windows.txt / LICENSE.txt
```

- 安装：`install-windows.cmd` 调用同目录 PowerShell 脚本，把 exe 复制到 `%LOCALAPPDATA%\Programs\NSGoGoGo Home\`、创建开始菜单快捷方式并启动小窗口；不写 Program Files/HKLM，无需管理员。也可直接双击 exe 便携运行。
- Windows 版**支持网页自动更新**：与 Linux/OpenWrt 共用“更新”页与官方 GitHub Release 清单（`latest.json`，留空或默认均回退官方地址）；Windows 清单项 `windows-x86_64` 为单文件 exe（`kind="exe"`），下载 SHA-256/PE 头校验后暂存到 `data_dir/updates`；服务以退出码 75 退出后，启动器拉起暂存 exe 作为更新助手，等待旧启动器退出后替换安装目录 exe（保留 `.previous`）并重新拉起（`NSGG_FORCE_SHOW=1` 显示窗口）。
- 首次启动若 Windows 防火墙弹窗，请允许“专用网络”；局域网其他设备需能访问本机 UDP/TCP 53。

## 0.2.3 修复：端口稳定、最小化防闪、按钮样式与上游自动修正（2026-12-25）

- **端口复用**：`util::bind_tcp_listener_reuse` 通过 socket2 设置 `SO_REUSEADDR`，`pick_available_port` 先用 `TcpStream::connect_timeout` 判断是否存在活跃监听者，再用复用绑定确认；面板监听改用同一绑定方法。点击“应用”先停旧子进程再探测，因此应用当前端口不再自增；启动日志记录 `panel port 3000 ready` 或 `panel port N occupied, auto shifted to M`。Wine 实测连续应用 3000、重启启动器后 `panel_port` 均保持 3000。
- **最小化防闪**：`timer_tick` 在 `IsIconic || !IsWindowVisible` 时跳过 TCP 探测并清零失败计数；`set_status_locked` 仅在可见且非最小化时 `InvalidateRect`；`WM_PAINT` 最小化时直接 `EndPaint` 返回；`WM_SIZE` 仅在非最小化时刷新一次；TCP 探测连续失败 2 次才把状态从“运行中”改成“正在启动服务…”。
- **启动器外观**：`draw_owner_button` 先用 `COLOR_CARD` 铺满 `rcItem` 再画圆角（同时处理 `WM_CTLCOLORBTN`），消除圆角外的系统灰方块；“应用”使用浅蓝底/蓝边/蓝字，“重启服务”使用中性浅灰底并右移 20px 贴边修复；端口说明独立一行；窗口 580×448。
- **上游引导 IP 自动修正**：`preset_bootstrap` 内置常用域名推荐 IP；`bootstrap_candidates` 按“用户填写 → 预设 → 系统解析”列出候选；`probe_upstream_query` 对每个候选执行真实 `example.com` 查询，测试与保存均选第一个可用引导 IP（Wine 实测 `119.29.29.29:443` → `1.12.12.12:443`，前端自动回填输入框）；错误响应包含完整原因链。
- **系统代理**：reqwest 增加 `system-proxy` feature，DoH（含测试与运行时）自动读取 Windows 系统代理。Wine 设置 WinINET `ProxyEnable=1 / ProxyServer=127.0.0.1:18888` 后，Cloudflare/Google/Quad9/AdGuard DoH 测试均 `reachable=true`，本地代理日志出现 `CONNECT cloudflare-dns.com:443` / `CONNECT dns.adguard-dns.com:443`；DoT/DoQ 不走系统代理，界面有提示。国外快捷预设调整为四个 DoH。

## 启动器界面重做、隐藏启动与自动更新（2026-12-25）

- **界面**：`src/windows_app.rs` 启动器改为 580×438 逻辑像素现代卡片式界面：深色品牌顶栏（三色圆点标牌 + 标题/副标题 + 状态胶囊）、两张白色圆角卡片（网页面板 / 启动与后台）、自绘圆角蓝色主按钮与浅色次级按钮；通过 `windows/nsgogogo-home.manifest`（RT_MANIFEST 资源 1）启用 Common Controls v6 与 PerMonitorV2 DPI。离屏双缓冲 `WM_PAINT`、`WS_CLIPCHILDREN`、`WM_ERASEBKGND=1`、状态仅在变化时 `InvalidateRect`，修复窗口/状态闪烁。
- **隐藏启动**：新增“启动时隐藏到托盘（后台运行，不显示窗口）”复选框，持久化到配置目录 `launcher.json`（`hide_on_startup`）；启动时先注册托盘，成功才隐藏窗口（失败回退显示），需要时点击托盘或再次运行 exe 唤起；`NSGG_FORCE_SHOW=1` 强制显示（更新后重启使用）。
- **Windows 更新链路**：`UpdateManager` 按平台选清单项（`windows-x86_64` / `linux-*` / `openwrt-*`；旧键 `x86_64`/`aarch64` 兼容），Windows 暂存 `data_dir/updates/NSGoGoGo-Home-<ver>.exe` 并写 `pending.json`；启动器收到子进程退出码 75 且有 pending 时拉起暂存 exe（环境变量 `NSGG_FINISH_UPDATE` 等），助手等待旧启动器退出后 `write_atomic` 替换 exe、保留 `.previous`、清除标记并启动新窗口。`scripts/update-manifest.py` 汇总各平台产物生成统一 `dist/latest.json`（真实 GitHub URL；含 `linux-*`、`windows-x86_64`、`openwrt-*` 与兼容键）。
- **Wine 实测**：新界面中文字体渲染清晰；隐藏偏好重启后无可见窗口、API 200、2 进程；二次启动唤起窗口；界面输入端口 13000→13001 + 应用后配置与 API 生效；`WM_CLOSE` 隐藏（`IsWindowVisible=0`）、托盘回调恢复；本地 0.2.2 清单 check/apply 后 `child exited code=75 → update helper spawned → installed and relaunched → API 200`，`NSGoGoGo-Home.exe.previous` 存在、pending.json 被清除。

## 系统托盘与关闭行为（2026-12-25 修复）

- 内嵌图标：`windows/nsgogogo-home.ico`（由 `icotool` 生成的 16/20/24/32/40/48 三色圆点简化版与 64/128/256 三色“go go go” logo），由 `build.rs` 在 Windows GNU 目标下调用 `windres` 编译 `windows/nsgogogo-home.rc` 并链接进 `.rsrc`；窗口大/小图标、托盘与资源管理器共用。
- 图标加载顺序：`LoadImageW`（按 `SM_CXICON/SM_CXSMICON` 取尺寸）→ `LoadIconW`（资源 ID 1）→ `CreateIconFromResourceEx`（从内嵌 ICO 原始数据直接创建，独立于 PE 资源）→ `IDI_APPLICATION`；创建窗口后再 `WM_SETICON(ICON_BIG/ICON_SMALL)`，`launcher.log` 记录 `icons loaded big=0x…(resource-image|embedded-ico|system-default) …` 便于确认。
- 托盘：`Shell_NotifyIconW` 注册（`NIM_ADD/NIM_MODIFY/NIM_DELETE`），回调消息 `WM_APP+1`；提示文本“NSGoGoGo Home - 本地 DNS 网关”；注册 `TaskbarCreated` 消息，资源管理器重启后自动重建图标。
- 关闭：`WM_CLOSE`（点右上角 X / `SC_CLOSE`）只执行 `ShowWindow(SW_HIDE)` 并保持子进程与定时器运行；仅当托盘图标无法注册时才弹出确认退出，避免窗口隐藏后无法找回。
- 恢复：托盘左键单击/双击或再次运行 exe（单实例查找已有窗口）调用 `show_main_window`（`SW_RESTORE`/`SW_SHOW` + `SetForegroundWindow`）。
- 菜单：右键托盘弹出“显示主窗口 / 打开网页面板 / 退出 NSGoGoGo Home”；退出项确认后移除托盘图标、`KillTimer`、`DestroyWindow`，消息循环退出并关闭 stdin，子进程优雅保存缓存快照后退出。
- 日志：`launcher.log` 记录 `tray icon added hwnd=… hicon=…` / `tray icon add failed …`、`main window hidden to tray`、`main window shown`、`exit requested`。

## 0.2.1 实测记录（Wine 10 + qemu-x86_64，Debian 13 arm64）

测试机没有物理 Windows；在 Linux 上使用 **Wine 10 (amd64) + qemu-x86_64 binfmt + Xvfb** 运行真实 Windows PE 发布构建，完成了端到端验证。Wine 前缀无微软雅黑，窗口截图里中文显示为方框（缺字），真实 Windows 10/11 自带 Microsoft YaHei UI；布局/坐标/控件行为可验证，字体渲染需在真机确认。

已实测：

- PE：`Subsystem 00000002 (Windows GUI)`，11 MB；release `--server --check --config C:\test\config.toml` 退出 0，输出有效配置摘要。
- 首次启动（先占用 127.0.0.1:3000）：启动器在 Wine 的 `%LOCALAPPDATA%\NSGoGoGo Home\` 生成 `config.toml`（`panel_port = 3001`、`panel_listen = "127.0.0.1"`、Windows 转义 `data_dir`/`persist_path`），启动窗口标题 `NSGoGoGo Home`，`xwininfo` 580×438；子进程监听 `0.0.0.0:53` UDP/TCP 与 `127.0.0.1:3001`，`server.log` 记录 `portable_udp=true`。
- 网页/API（3001）：登录成功；`/api/system` 返回 `platform=windows`、`panel_managed_by_launcher=true`、`autostart{mechanism:"hkcu-run",supported:true}`；`/api/logs` 返回日志环（含启动与 portable UDP 行）；`/api/config` 可读且含 3001/127.0.0.1。
- 配置保存：追加注释保存成功且 `restart_required=false`；改 `panel_port=3010` 被拒 `panel_managed_by_window`；写坏 TOML 被拒 `config_invalid`；恢复原配置成功。
- DNS：Windows 构建的 UDP 53 首次 `baidu.com` NOERROR 4 答案（qemu 下 127.8 ms），缓存命中 4.9 ms、91 B；TCP 首次 25.8 ms NOERROR 4 答案。
- 开机自启：小窗口点击复选框 → `launcher.log`: `autostart set(true) ok`，`/api/system` 显示 `enabled=true`；再次点击 → `autostart set(false) ok`、`enabled=false`。此前还验证了 API 开关读写。
- 网页“重启服务”：`/api/system/restart` 后子进程优雅退出（日志“收到退出信号，正在保存缓存快照并退出”）、重启加载 `cache snapshot loaded loaded=1`、新进程监听 3001，旧会话失效需重新登录；启动器在 ~1.5 s 内拉起新子进程。
- **小窗口实际改端口**：xdotool 点击端口输入框输入 3002 并点“应用” → `launcher.log` 依次 `apply port: desired=3002 old_port=3001 … picked=3002`、`config written, restarting child`、`started child pid=… port=3002`，配置写为 3002，监听切换到 3002；随后输入被占用的 3000 → `picked=3001`，配置/监听回到 3001，符合“默认 3000，占用自动顺延”。
- 退出/停止：启动器停止子进程通过关闭 stdin 触发优雅退出；网页重启路径已验证快照保存。
- 托盘与关闭修复（2026-12-25，同 Wine+qemu 环境）：
  - 启动日志：`icons loaded big=0x2004e(resource-image) small=0x20052(resource-image) big_px=32 small_px=16`、`tray icon added hwnd=65622 hicon=131154`（内置图标资源加载成功、`Shell_NotifyIconW(NIM_ADD)` 返回成功）；
  - 发送 `WM_SYSCOMMAND(SC_CLOSE)` 与 `WM_CLOSE` 后日志 `main window hidden to tray`，`IsWindowVisible=0`，启动器与子进程仍存活，面板 `http://127.0.0.1:3000/` 返回 200，DNS 端口继续监听；
  - 模拟托盘回调 `WM_APP+1` / `WM_LBUTTONUP` 后 `main window shown`、`IsWindowVisible=1`、窗口恢复 580×438；
  - 隐藏状态再次启动 exe：单实例路径唤起已有窗口，无第二个进程，日志 `main window shown`；
  - 右键托盘菜单键盘选择“显示主窗口”可恢复窗口；选择“退出”→ 确认框 → 启动器/子进程退出、3000/53 端口关闭、日志 `exit requested`；
  - `WM_CLOSE`/`SC_CLOSE` 隐藏、托盘回调恢复、二次启动、菜单选择与退出流程均通过；图标/托盘的视觉样式仍需真实 Windows 10/11 确认。

未在物理 Windows 上验证/已知限制：

- 真实 Windows 的字体/DPI（逻辑缩放按 `GetDpiForSystem/96` 处理，Wine 下 96 DPI）、Windows 防火墙弹窗、UAC/杀软提示、真实网卡多 IP、Windows 休眠/关机时的缓存快照（未处理 WM_QUERYENDSESSION）。
- 真实 Windows 10/11 的托盘视觉样式、Windows 11 新托盘图标默认折叠在“^”隐藏图标区（可拖到任务栏固定）以及真实 DPI 需真机确认；Wine 已验证 Shell_NotifyIcon 成功、隐藏/恢复、菜单与退出逻辑。
- 网页内 Windows 自动更新已实现并在 Wine 实测：本地 0.2.2 清单 check→apply→退出 75→helper→替换 exe（`.previous` 存在）→重启后 API 200；物理 Windows 真机仍需实测。
- 无代码签名；SmartScreen 可能提示未知发布者，需“更多信息→仍要运行”。

## 关键文件

- `src/windows_app.rs`：Win32 启动窗口、系统托盘/菜单/单实例唤起、配置/端口顺延与写回、子进程 stdin 生命周期、退出码 75 重启、HKCU 自启开关（调用 `autostart`）。
- `build.rs`、`windows/nsgogogo-home.rc`、`windows/nsgogogo-home.ico`：Windows 图标资源（windres 链接 `.rsrc`）。
- `src/autostart.rs`：`platform()`/`status()`/`set()`，Windows reg.exe 实现与命令行生成（非 Windows 返回 unsupported）。
- `src/logbuf.rs`：内存日志环形缓冲 + `LogWriter`；所有平台共用。
- `src/config.rs`：Windows 默认配置模板/路径、`update_home_panel_toml`、`pick_available_port`、默认官方更新清单、纯函数单测。
- `src/home_panel.rs` + `assets/home.html`：统一“配置与调试”页（见 `docs/unified-config-panel.md`）。
- `windows/` 安装脚本/说明、`scripts/build-windows.sh` 打包脚本。

## 0.4.4：Windows IPv6 DNS 与回环双监听（2026-12-26 真机）

- Windows 在路由器开启 IPv6 时会通过 RA 下发 IPv6 DNS（常见 `fe80::1`），系统解析会优先走 IPv6 DNS；只把 IPv4 DNS 设为 `127.0.0.1` 时 Home 可能完全收不到系统查询（办公室 Windows 11 真机实测）。
- 0.4.4 起当 `[home].listen = "127.0.0.1"` 时，Home 自动额外监听 `[::1]:53`（UDP/TCP），绑定失败只记录告警、不影响 IPv4。网络体检会读取活动网卡的 IPv4+IPv6 DNS：若仍有非 Home 的 IPv6 DNS（如 `fe80::1`）会提示把 IPv6 DNS 改为 `::1`（或暂时关闭该网卡的 IPv6 DNS），并给出 `ipconfig /flushdns` 步骤。
- 浏览器（Chrome/Edge）自己的「安全 DNS（DoH）」也会绕过系统 DNS；网络体检新增 `browser_doh` 检查，读取 `%LOCALAPPDATA%` 下 Chrome/Edge `Local State` 的 `dns_over_https`（`mode=secure`）并给出关闭步骤，不会自动修改浏览器配置。
- 办公室 Windows 11 实测：在 0.0.0.0:53 被 ICS svchost 占用时，`listen = "127.0.0.1"` 可同时绑定 `127.0.0.1:53` 与 `[::1]:53`；系统 DNS 设 IPv4 `127.0.0.1` + IPv6 `::1` 后 `nslookup` 默认服务器变为 `::1`，Home 查询数真实增加。


## 0.4.5 Windows 真机验收记录（2026-12-26，办公室 Windows 11 x64）

- **端口冲突自动回退**：把 `%LOCALAPPDATA%\NSGoGoGo Home\config.toml` 改为 `listen = "0.0.0.0"` 后用新 exe 启动；Windows 的 `0.0.0.0:53` 被系统进程占用，Home 自动改用 `127.0.0.1` 重试成功，并把配置写回 `listen = "127.0.0.1"`；`Get-NetUDPEndpoint -LocalPort 53` 显示 `127.0.0.1:53` 与 `::1:53` 均由 Home 进程监听，健康接口正常。
- **首次登录强制改密**：0.4.5 登录返回 `must_change_password=true`，改密前 `/api/overview` 403、改密后 200；弹窗表单与前端不可关闭。
- **交互式启动器/托盘**：用与启动项相同的可执行文件和 `--config` 在交互式用户会话启动（测试用计划任务模拟登录启动项）：日志出现 `launcher start ... hidden_arg=false`、`main window shown`、`tray icon added`、`started child ... port=3000`；对主窗口发 `WM_CLOSE` 后窗口隐藏（`visible=False`），子进程、面板与 DNS 继续工作；再次执行同一 exe，日志 `main window shown`，已有窗口重新可见，不会启动第二套服务。
- **面板重启**：`POST /api/system/restart` 后子进程退出（code=75），启动器重新拉起子进程，面板恢复健康。
- **自动更新 0.4.4 → 0.4.5**：0.4.4 面板把更新清单指向本机更新的 0.4.5 清单（HTTP 本机端口）并执行检查/安装：`/api/update/check` 返回 `has_update=true`、`latest_version=0.4.5`；`/api/update/apply` 返回 `updated=true`、`restart_required=true`；启动器日志记录 `child exited code=75` → `update helper spawned ... version=0.4.5` → `update helper installed and relaunched ...`；约 10 秒后 `/api/health` 返回 `version=0.4.5`，安装目录出现 `NSGoGoGo-Home.exe.previous`，配置、DNS 端口、开机自启和会话数据保留（`data/updates/` 中的暂存 exe 未自动删除，可手动清理）。
- **限制**：未执行实际重启/注销再登录（办公室电脑没有可用的控制台自动登录凭据，无法在不影响现有远程连接的情况下重新登录）；需要时请在本机注销/重启后确认登录桌面时托盘出现即可。Windows 版仍是“用户登录后启动”（HKCU Run），若系统 DNS 已指向 `127.0.0.1`，重启后请先登录 Windows 再上网；需要无人登录常驻时请使用 OpenWrt/Linux 版本。


## 0.4.6 开机前 DNS 后台服务（解决系统 DNS=127.0.0.1 时未登录无法解析）

背景：Windows 普通自启项（HKCU Run）要等用户登录桌面后才运行；如果 Wi-Fi/以太网的 DNS 指向 `127.0.0.1`，重启后在登录界面阶段 Home 尚未启动，DNS 不可用（代理软件也未启动，需要代理的国外上游同样不可用）。

用法（管理员 PowerShell）：

```powershell
& "$env:LOCALAPPDATA\Programs\NSGoGoGo Home\NSGoGoGo-Home.exe" --install-service
# 取消：
& "$env:LOCALAPPDATA\Programs\NSGoGoGo Home\NSGoGoGo-Home.exe" --uninstall-service
```

- 注册计划任务 `NSGoGoGoHomeService`：`BootTrigger`（延迟 5 秒）、当前用户 SID、`LogonType=S4U`（不保存密码）、`RunLevel=Limited`、无执行时间限制。
- 任务运行 `NSGoGoGo-Home.exe --service --config <config.toml>`：无窗口服务监管，负责拉起/自动重启 `--server` 子进程；网页「重启服务」退出码 75 由监管自动拉起；网页更新替换 exe 后更新助手以 `--service` 重新启动后台服务。
- 登录桌面后启动器（HKCU Run）检测 `127.0.0.1:<panel_port>/api/health` 已由后台服务响应时**自动附着**：不再启动第二个服务、不改配置端口，仅显示小窗口/托盘；日志记录 `existing background service detected on port ...; attaching launcher UI`。退出启动器不会停止后台 DNS；后台服务持续不可用时启动器 6 秒后自动回退为托管子进程。
- 实测（办公室 Windows 11，`Start-ScheduledTask` 模拟开机触发）：任务安装返回 0；启动后 `--service` 与 `--server` 均在 Session 0，`/api/health` 返回 0.4.6，DNS 端口 127.0.0.1:53 + [::1]:53；登录启动器附着后仅 1 个 `--server` 进程，托盘正常；结束启动器后健康继续；`POST /api/system/restart-local` 触发子进程退出 75、服务监管拉起新子进程；本地更新清单模拟升级后日志确认 `update helper ... service=true` → `relaunched ... (service mode)`，新监管/子进程健康。
- 托盘/退出：附着后台服务时托盘菜单显示「退出启动窗口（后台 DNS 继续）」，确认框说明退出后后台服务继续；无后台服务时仍显示「退出 NSGoGoGo Home」并提示会停止 DNS。`--uninstall-service` 可卸载计划任务（已验证返回 0 且任务删除）；卸载后在启动器启动会回退普通托管模式（`--server --managed`），实测 health 0.4.6、托盘正常。
- 注意：开机前 v2rayN/Clash 等代理软件尚未运行，国外上游若全部依赖代理在未登录阶段可能暂不可用；国内直连上游正常。若国外组需要登录前可用，请保留一个无需代理的直连上游（或待登录后代理启动自动恢复）。真实主机的重启/登录界面未在本轮自动化中执行（用 Boot 计划任务启动模拟）。
