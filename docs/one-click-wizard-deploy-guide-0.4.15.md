# 0.4.15 一键优化向导与全局部署引导

## 做了什么

### 1. 一键优化向导（网络体检页）

- 体检页主按钮 `#ncWizardBtn` 动态显示可自动修复项数量；弹窗 `#ncWizardModal` 列出当前 `report.checks` 中 `fix != null` 且未处于待重启状态的项。
- 每项来自既有体检视图 `ncCheckView(item)`（标题+说明），并显示 `ncFixLabel(item.fix)` 动作；复选框默认全选、可逐项取消；特别提示「乐观缓存」是可选风险项、热点缓存不在向导里（设置页单独开关）。
- 点击「开始优化」后按顺序 `POST /api/network/fix {action}`；逐行显示切换：
  - `nc_wiz_status_pending` → `nc_wiz_status_ok` / `nc_wiz_status_restart` / `nc_wiz_status_fail`；
  - `restart_required` 为真的项加入 `state.networkPending`（用于顶部待重启提示）；
  - 每项请求失败会自动重试一次（间隔 350ms，防止连续写入/热重载瞬间的偶发 400）；完成后 `await loadNetworkCheckup(true)` 重新体检，汇总成功/失败/需重启并在页脚显示「完成」；失败或部分完成不会阻止其余项（逐项 catch）。静默失败项会在结果中以「失败 N 项：…」列出。
- 复用现有 5 个修复动作：`add_router_dns`、`prune_domestic`、`apply_cn_cdn`、`enable_filter_aaaa`、`enable_optimistic`；后端零新增接口，所有校验/原子写入/热重载/清缓存行为不变。

### 2. 全局部署引导（网络体检页）

- 体检页新增 `#ncDeployCard` 摘要卡（当前覆盖范围 + 监听）与 `#ncDeployBtn`/`#ncDeployOpenBtn` 按钮；弹窗 `#ncDeployModal` 打开时 `GET /api/system` 读取 `platform`、`home.listen`、`home.dns_port`、`home.addresses`、`openwrt_setup.mode`。
- 平台分支：
  - **OpenWrt**：按 mode 渲染 `dnsmasq` / `direct` / `unknown` 说明；未知模式给出 `nsgogogo-home-setup apply`（默认/OpenClash）与 `apply-direct`（Passwall）及 `status`/`logread` 命令，并提示 DHCP DNS=路由器自身 IP、设备重连、Passwall/OpenClash 模式切换注意。
  - **Windows/Linux**：方案 A OpenWrt 一键安装命令（`wget -qO- https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/openwrt/install-online.sh | sh`）、面板配置、`apply`/`apply-direct`、DHCP/重连验证；方案 B 本机作局域网 DNS（监听回环时提示改 `[home] listen=0.0.0.0` 并重启；Windows PowerShell 防火墙 53 命令；Linux ufw 示例；当前局域网 IP 列表；路由器 DHCP DNS 指向本机；代理/安全 DNS 提示）；方案 C Linux 小主机/NAS/软路由。
  - 所有命令块带 `data-copy` 复制按钮（复用全局点击处理器）；引导只展示步骤，不自动修改防火墙/路由器/DHCP，避免远程改坏网络。
- 范围判定：OpenWrt 看 `openwrt_setup.mode`（unknown 显示“路由器待接入”）；非 OpenWrt 从体检 `lan_listen.data`（回退 `/api/system`）取监听地址，回环=仅本机，非回环=局域网；摘要卡用同样来源显示当前监听，未知时显示 `—`；打开引导弹窗后重新渲染摘要卡。

## 静态检查与验收

- `node --check` 抽取的页面脚本通过；HTML 内中文/英文 i18n 各 503 键、无重复、无缺键（含 `nc_wiz_*` / `nc_deploy_*` 62 个引用键）。
- Rust 代码未改；沿用 0.4.14 的 160 passed，`Cargo.toml/Cargo.lock/install.sh` 版本升到 0.4.15；发布时按流程重建三平台并验证。
- 浏览器验收：办公室 Windows 11 的面板体检页会显示新按钮/卡片；发布后验证面板 HTML 含 `ncWizardBtn`、`ncDeployCard`、`ncWizardModal`、`ncDeployModal`，并通过既有 API 检查修复动作仍可用。
