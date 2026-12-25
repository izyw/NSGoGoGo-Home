# 全平台统一“配置与调试”网页（0.2.1）

目标：Windows、Linux、OpenWrt 共用同一套面板 HTML/CSS/JS。Windows 只多一个小型原生启动窗口负责网页端口和开机自启；其余设置、调试、配置都在这个网页里完成。Linux/OpenWrt 重打包后自动获得同一页面。

## 页面设计

左侧导航新增“配置与调试”（`nav_config`，中英双语），页面 `#page-config` 从上到下：

1. **统一配置中心横幅**：平台徽章（Windows/Linux/OpenWrt）、当前网页管理地址（大号等宽、可选中复制）、一句话说明、Windows 下显示“重启服务”主按钮（非 Windows 隐藏）。
2. **四个快捷入口卡片**：上游 DNS → 查询日志 → 自动更新 → 账号与外观；`data-jump` 复用已有切页逻辑。
3. **启动与访问 / 运行诊断**双栏卡片：
   - 启动与访问：运行平台、DNS 监听、运行方式（Windows 后台服务+小窗口 / Linux 系统服务 / OpenWrt procd + dnsmasq）、开机自启状态与开关（仅 supported 平台显示开关）、平台提示（Windows 端口由小窗口管理；其他平台监听/端口在完整配置修改且需重启）。
   - 运行诊断：版本、架构、运行时长、上游数、国内规则数、查询日志、自动更新、配置文件路径（独立灰底行展示）；“复制诊断”复制 `/api/system` JSON。
4. **实时日志**：`<pre>` 展示最近 300 行（刷新/复制日志），数据来自进程内日志环。
5. **完整配置（config.toml）**：单文件等宽编辑框（可拖拽调整高度）+“重新读取”“验证并保存”；顶部说明覆盖全部配置项；保存成功显示提示，`restart_required` 时显示黄色提示条列出字段；保存失败在红色提示框展示后端校验错误（含 TOML 行号）。

交互细节：

- 编辑框输入即标记 dirty；`重新读取` 在 dirty 时弹确认框；保存后刷新系统诊断但不覆盖编辑框。
- 语言切换调用 `renderConfig()`：动态标签重置为当前语言，dirty 的编辑器内容不丢失。
- 页面融入已有 light/dark/auto 主题（CSS 变量）；窄屏快捷入口 4→2→1 列。
- Windows 更新页：顶部横幅说明自动更新暂不可用；隐藏“检查更新/立即更新”和自动更新设置卡，避免误操作。

## 新增/扩展 API

所有 `/api/*` 仍要求登录会话；POST 仍要求 `X-Requested-With: nsgogogo-home`，不改变认证模型。

| 方法 | 路径 | 行为 |
| --- | --- | --- |
| GET | `/api/system` | 增加 `platform`、`autostart`、`panel_managed_by_launcher`、`config_path` |
| GET | `/api/config` | `{ok, content, config_path, platform, panel_managed_by_launcher}`，读取 `[home]` 实际配置文件原文 |
| POST | `/api/config` | `{content}` ≤200 KiB；`Config::parse_str` 校验（TOML+业务规则）；Windows 拒绝改 `home.panel_listen/panel_port`（400 `panel_managed_by_window`）；`secure::write_atomic(..., 0o600)` 写回原文并 `reload_notify` 触发热重载；返回 `restart_required` 与 `restart_required_fields` |
| GET | `/api/logs?lines=N` | `N` 1..=1000（默认 200），返回 `{ok, lines, count, source:"memory-ring"}` |
| GET | `/api/system/autostart` | `{ok, autostart:{supported, enabled, mechanism}, platform}` |
| POST | `/api/system/autostart` | `{enabled}`；Windows 写/删 HKCU Run 值并返回最新状态；其他平台 400 `autostart_failed`（“仅 Windows 版支持…”） |
| POST | `/api/system/restart` | 仅 Windows：延迟 350 ms 后 `request_restart()+request_shutdown()`，子进程退出码 75 由小窗口重新拉起；其他平台 400 `unsupported` 并提示用 systemd/procd 重启 |
| GET | `/api/update` | 增加 `platform`；Windows 前端据此隐藏更新控件 |
| POST | `/api/update/{check,apply,settings}` | Windows 返回 400 `unsupported`；Linux/OpenWrt 行为不变 |

`restart_required_fields` 覆盖当前需要进程重启的配置：`home.listen/dns_port/panel_listen/panel_port/data_dir/trust_ecs_client/udp_workers/settings_file`、`cache.*`（全部字段）、`query_log.*`。其余如 ACL、ECS、上游、路由、hosts、视图、性能（`apply_runtime`）、`fastest_ip`、更新设置由现有 3 秒 reload loop 热重载。

## 后端实现要点

- **日志环**（`src/logbuf.rs`）：`LogWriter` 实现 `std::io::Write`，`tracing_subscriber::fmt().with_ansi(false).with_writer(|| LogWriter)` 同时写 stdout 与内存环（1500 行 / 384 KiB 上限，超长行 4096 字符截断）；Windows 启动器再把子进程 stdout/stderr 追加到 `logs\server.log`。启动器自身的端口/自启诊断写独立 `launcher.log`。
- **配置校验**：`Config::parse_str(text, base, apply_saved_settings)` 与 `Config::load` 共用同一解析/路径解析/上游覆盖/校验流程（`false` 用于编辑器预检，避免套用 home-settings 覆盖造成误判）。Windows 分支强制关闭 update enabled/auto_install。
- **原子写**：`secure::write_atomic`（Unix 保留 0600 原子 rename；Windows 先写临时文件再替换，沿用 0.2.0 跨平台补丁）。
- **Windows 小窗口与网页协作**：端口/自启仍归小窗口；网页 API 对小窗口写的配置只读展示（实际端口由 `info.home.panel_port` 返回）；网页重启由启动器监督退出码 75，小窗口无需重启自身。
- **OpenWrt**：与 Linux 相同二进制配置模型（`/etc/nsgogogo-home/config.toml`、面板 `0.0.0.0:8080`），`autostart::platform()` 读取 `/etc/openwrt_release` 返回 `openwrt`；页面显示 procd/dnsmasq 运行方式；日志环/配置编辑器/诊断全部可用，修改端口/监听后需重启 procd 服务（页面提示，不自带重启按钮）。

## 测试记录（Linux 0.2.1 构建，容器 4 vCPU）

- API（127.0.0.1:18093）：`/api/system` 返回 `platform=linux`、`autostart.supported=false`、`panel_managed_by_launcher=false`；`/api/logs?lines=60` 返回 memory-ring 日志；保存仅追加注释 → 200 `restart_required=false`；把 `cache.max_entries` +1 → 200 `restart_required=true fields=["cache"]`；恢复 → 200；非法 TOML → 400 `config_invalid`（带行号）；缺失 `X-Requested-With` → 403；`POST /api/system/autostart` / `/api/system/restart` 在 Linux 返回 400 + 中文说明。
- 浏览器（Browser Use，1360×950 桌面视口 + 780×380 小视口）：登录 → 配置与调试页正常加载；4 个快捷入口单行、无折行；平台徽章 Linux、Linux 下隐藏自启开关和重启按钮；运行诊断长配置路径通栏灰底显示；日志刷新/复制正常；在编辑器追加非法 TOML 点保存 → 红色错误框显示 `TOML parse error at line ...`、文件未变；恢复合法文本并追加注释保存 → 错误消失、toast“配置已保存并触发热重载”、文件更新；更新页在 Linux 仍显示检查/更新按钮和设置卡。
- 单元测试：默认 `cargo test --locked` **100 passed**（0.2.0 的 92 + Windows 配置模板/端口写回/原样单测 4 + 日志环/自启动/URL 等新增 4）；默认与 Windows 目标 `clippy -D warnings` 均无警告。
- 完整配置项（查询日志/缓存/性能/ECS/ACL/路由/hosts）走同一 `Config::parse_str` 与 `Config::load` 路径，热重载由既有 reload loop 负责；未新增旁路配置源。
- OpenWrt 0.2.1 构建使用同一 `assets/home.html`，构建产物与 Linux 发布包分别重新生成（见 CHANGELOG / dist）。
