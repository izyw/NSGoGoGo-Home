NSGoGoGo Home（Windows x64）使用说明
=====================================

一、运行与安装
--------------
- 免安装：解压后直接双击 NSGoGoGo-Home.exe 即可运行（无需管理员权限）。
- 推荐安装：双击 install-windows.cmd，会把程序复制到
    %LOCALAPPDATA%\Programs\NSGoGoGo Home
  并创建开始菜单快捷方式、自动启动小窗口；不会写入系统目录，也不需要管理员权限。

二、启动后的桌面小窗口
--------------------
NSGoGoGo Home 没有独立的软件主界面，启动后只有一个现代卡片式“小型启动窗口”：
1. 显示当前网页管理地址（默认 http://127.0.0.1:3000）。
   · 默认端口为 3000；如果 3000 已被其他程序占用，会自动向后顺延（3001、3002…），
     实际端口会显示在窗口和网页地址中。
   · 修改“网页端口”后点击“应用”，服务会自动重启，并按第一个可用端口生效。
2. “打开网页”按钮：用默认浏览器打开管理页面。
3. “开机自启（登录 Windows 后自动启动）”：勾选后写入当前用户启动项
   （HKCU\Software\Microsoft\Windows\CurrentVersion\Run），登录 Windows 后自动运行，
   无需管理员权限；取消勾选即可关闭。
4. “启动时隐藏到托盘（后台运行，不显示窗口）”：勾选后下次启动（包括开机自启）只显示托盘图标，
   DNS 与网页面板继续运行；点击托盘图标或再次双击程序即可显示窗口。该偏好保存在
   %LOCALAPPDATA%\NSGoGoGo Home\launcher.json。
5. “重启服务”：保存缓存快照并重启后台 DNS/网页服务。
6. 点击窗口右上角 X 会隐藏到右下角系统托盘，DNS 服务继续运行；左键单击/双击托盘图标
   恢复窗口，右键菜单可选择“显示主窗口 / 打开网页面板 / 退出 NSGoGoGo Home”。退出前会
   确认，退出后停止 DNS 服务并保存缓存快照；再次双击程序也会唤起已有窗口。
   （Windows 11 若托盘图标默认收在“^”隐藏图标里，可拖动到任务栏固定显示。）

三、所有设置、调试、配置都在网页中完成
------------------------------------
在浏览器打开小窗口显示的地址（默认 http://127.0.0.1:3000），首次登录：
    用户名 admin，默认密码 admin（首次登录后请尽快修改密码）。
网页左侧导航“配置与调试”是全平台统一的配置中心：
- 快捷入口：上游 DNS、查询日志、自动更新、账号与外观；
- 启动与访问 / 运行诊断（版本、平台、架构、运行时长、配置路径、文件日志等）；
- 实时日志：进程最近日志（内存环形缓冲，可直接刷新/复制）；
- 完整配置（config.toml）：可修改全部配置项，保存前自动校验，合法配置立即热重载；
  监听地址/端口、缓存、查询日志等需要重启的设置会有提示，可点击“重启服务”。
Windows 版的“网页端口/监听地址”由桌面小窗口统一管理（避免端口冲突）；其余 DNS 设置
（局域网 DNS 监听、上游、缓存、ECS、ACL、分流、hosts、性能、日志等）都在网页里修改。

四、局域网设备如何使用
--------------------
- 设备 DNS 填这台 Windows 电脑的局域网 IP（DNS 默认监听 0.0.0.0:53，UDP/TCP）。
- 首次启动若 Windows 防火墙弹出提示，请允许“专用网络”；若局域网设备无法解析，
  请在 Windows 防火墙中放行该程序的 UDP/TCP 53 入站（或放行专用网络）。
- 网页管理面板只监听本机回环 127.0.0.1，不对局域网暴露。

五、国外上游与代理软件
------------------------
• 推荐使用网页里的显式「代理方式」预设：v2rayN（10808）、Clash Verge（7897）、
  Clash / Mihomo / FlClash / CMFA（7890）；如果代理端口改过，选「自定义代理地址」，
  填 socks5h://127.0.0.1:实际端口。
• 使用显式代理时不需要打开代理软件的“系统代理”或“TUN 模式”，只要代理软件在运行、
  选好可用节点并监听本地端口即可；Home 直连该本地端口，代理失败不会回退直连。
• 代理软件在手机或另一台电脑上：选「自定义代理地址」，填 socks5h://那台设备的局域网IP:端口，
  并在代理软件中允许局域网连接。
• DoT / DoQ / UDP / TCP 暂不支持单独代理；受限网络请改用 DoH。
• 详细分步步骤（v2rayN / Clash Verge / FlClash / CMFA）见网页「上游 DNS」页顶部的
  「不会设置代理软件？点这里看分步操作指南」。
• 上游“引导 IP”留空会自动使用推荐节点；填写的引导 IP 连不通时，测试/保存会自动探测候选
  IP 并修正（测试成功后弹窗里的引导 IP 会自动更新为可用值）。
• 让其他设备把本机当 DNS：把 Windows 网络设为「专用网络」，并以管理员身份在 PowerShell
  各执行一次：
    New-NetFirewallRule -DisplayName "NSGoGoGo Home DNS UDP" -Direction Inbound -Action Allow -Protocol UDP -LocalPort 53 -Profile Private
    New-NetFirewallRule -DisplayName "NSGoGoGo Home DNS TCP" -Direction Inbound -Action Allow -Protocol TCP -LocalPort 53 -Profile Private

六、数据与日志位置
-----------------
默认都在：%LOCALAPPDATA%\NSGoGoGo Home\
- config.toml                 配置文件（首次启动自动生成）
- data\admin.json             管理员账号（首次登录默认 admin/admin）
- data\home-settings.json     网页保存的上游/自动更新设置
- data\cache.bin              缓存快照（退出/重启时保存）
- logs\server.log             进程标准输出日志（网页“实时日志”读取的是同一进程内存日志）

七、开机前 DNS 后台服务（把系统 DNS 设为 127.0.0.1 时强烈建议）
--------------------------------------------------------------------
Windows 普通开机自启要等用户登录桌面才运行；如果系统 DNS 已指向 127.0.0.1，重启后在登录界面前
DNS 无法解析。可在“管理员 PowerShell”运行：

  & "$env:LOCALAPPDATA\Programs\NSGoGoGo Home\NSGoGoGo-Home.exe" --install-service

它注册计划任务 NSGoGoGoHomeService：开机 5 秒后在后台以当前用户启动 DNS 服务（不需要保存密码），
登录桌面后启动器会自动识别并只显示界面/托盘，不会再启动第二份服务；退出启动器不影响后台 DNS。
取消：把 --install-service 改为 --uninstall-service 后执行；也可用“任务计划程序”删除该任务。
说明：开机前 v2rayN 等代理软件尚未运行，需要代理的国外上游在登录前可能暂不可用；国内直连上游正常。

八、版本更新
------------
网页左侧“更新”页支持检查更新、自动更新设置与一键安装，默认使用 GitHub Releases 官方清单
（https://github.com/izyw/NSGoGoGo-Home/releases/latest/download/latest.json，也可填写自建清单）。
Windows 更新流程：下载并校验新版本 exe → 暂存 → 服务退出 → 启动器由更新助手替换安装目录
NSGoGoGo-Home.exe（旧版保留为 NSGoGoGo-Home.exe.previous）→ 自动重新启动并显示窗口。
配置、缓存、账号与数据都保存在 %LOCALAPPDATA%\NSGoGoGo Home\，更新不会丢失。
也可以在托盘菜单退出后，手动下载最新 Windows 压缩包并替换 exe。

九、卸载
--------
1. 取消窗口中的“开机自启”和“启动时隐藏到托盘”，再右键托盘图标选择“退出 NSGoGoGo Home”（仅点窗口 X 只会隐藏到托盘，服务仍运行）；如安装过开机前服务，请在管理员 PowerShell 运行 `"$env:LOCALAPPDATA\Programs\NSGoGoGo Home\NSGoGoGo-Home.exe" --uninstall-service` 并结束后台进程；
2. 删除 %LOCALAPPDATA%\Programs\NSGoGoGo Home 目录和开始菜单快捷方式；
3. 如需清除全部设置/缓存，再删除 %LOCALAPPDATA%\NSGoGoGo Home 目录。
