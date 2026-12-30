# OpenWrt + PassWall 一键接入（0.4.17）

## 背景

0.4.16 实测 OpenWrt 24.10 + PassWall 证明 `apply-direct` + 国外 DoH 走 `socks5h://127.0.0.1:1070` 可用，但需要用户 SSH 执行命令、在面板逐个改国外上游，步骤偏多。0.4.17 将这些动作合到网络体检页一个按钮。

## 行为

- 体检页加载时同时请求 `/api/network/checkup` 与 `/api/system`；若平台为 `openwrt` 且 `/etc/init.d/passwall` 存在，显示 `#ncPasswallCard`。
- 卡片状态由 `/api/system.openwrt_setup` 的 `mode`、`passwall_proxy_ready` 决定：
  - 未接直连：说明当前模式并提示点击；
  - 直连但国外 DoH 未全部走 1070：提示补全；
  - 直连且全部国外 DoH 代理为 `socks5h://127.0.0.1:1070`：显示「已接入」并禁用按钮。
- 点击按钮调用 `POST /api/network/fix {"action":"openwrt_passwall_oneclick"}`：
  1. 仅将 `group=foreign` 且 `protocol=doh` 的上游写为 `proxy=socks5h://127.0.0.1:1070`（国内上游、非 DoH 国外上游不动），校验并保存；若没有国外 DoH 返回 400。
  2. 若 `nsgg-dns-preempt.nft` 不存在，后台启动 `sh -c "(sleep 1; nsgogogo-home-setup apply-direct) > /tmp/nsgogogo-home-passwall-oneclick.log 2>&1"`，返回 `restart_required=true`；否则只热重载，不重启。
  3. 前端轮询 `/api/health`，等 Home 重启完成后自动刷新（会话会失效，需要重新登录一次，账号密码不变）。
- 手动命令仍保留在全局部署引导和文档中，作为排错/回退后备。

## 测试

- Rust 单测：`passwall_oneclick_sets_only_foreign_doh_proxies` 验证仅改国外 DoH、跳过非 DoH 国外上游、幂等；`cargo test --locked` **161 passed**；Linux clippy 0。
- JS `node --check` 通过；i18n 中英各 518 键无重复、引用键齐全。
## 真实 OpenWrt 一键接入复测（0.4.17）

环境：OpenWrt 24.10.4 armsr/armv8（Docker privileged，lan0 192.168.99.1，宿主机 LAN 客户端 192.168.99.2，WAN 经 Docker bridge 出网），实际安装 `luci-app-passwall 26.12.26-r1`（init 脚本存在；本次一键接入只用其存在性检测，PassWall 运行态与代理链路已由 0.4.16 实测覆盖），并安装 `nsgogogo-home_0.4.17-1_aarch64_generic.ipk`。

- 初始 `/api/system.openwrt_setup = {mode:"dnsmasq", passwall_installed:true, passwall_proxy_ready:false}`；`/api/upstreams` 的 `cloudflare/google` 代理为空。
- 浏览器（headless Chrome，session cookie 注入）进入网络体检页：`#ncPasswallCard` 可见，显示「当前为 dnsmasq 转发模式；点击右侧按钮会自动切换为直连模式（nft 优先收回 LAN:53），并把国外 DoH 设为走 PassWall 1070」，按钮「一键接入 PassWall」可点。
- 点击按钮：按钮变「正在接入…」禁用、状态变「正在切换并重启 Home，请稍候…」；约 10 秒后页面自动重载到登录页（Home 重启后会话失效，符合预期）。
- 重新登录后验证：`/api/health` = 0.4.17；`/api/system.openwrt_setup = {mode:"direct", passwall_installed:true, passwall_proxy_ready:true}`，`home.listen=192.168.99.1`、`dns_port=53`；`/api/upstreams` 中 `cloudflare`/`google` 均为 `socks5h://127.0.0.1:1070`，国内 `alidns`/`dnspod` 仍为空；Home 监听 `192.168.99.1:53`、系统 dnsmasq 转到 127.0.0.1 对应端口，`table inet nsgg_dns_preempt` 已加载；LAN 客户端查询 `www.baidu.com`/`example.com` 返回 NOERROR。
- 再次进入体检页：卡片显示「已接入 PassWall：Home 直连模式 + 国外 DoH 走 1070 代理」，按钮「已接入」禁用。

结论：一键接入在真实 OpenWrt + PassWall 已安装环境下通过；用户只需安装后点一次按钮（Home 重启后重新登录），PassWall 内部节点选择/主开关仍需用户在 PassWall 面板操作。
