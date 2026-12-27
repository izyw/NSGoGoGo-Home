$ErrorActionPreference = "Stop"
$source = Join-Path $PSScriptRoot "NSGoGoGo-Home.exe"
if (-not (Test-Path $source)) {
    Write-Host "未找到 NSGoGoGo-Home.exe，请在压缩包解压后的目录中运行安装脚本。"
    exit 1
}
$installDir = Join-Path $env:LOCALAPPDATA "Programs\NSGoGoGo Home"
New-Item -ItemType Directory -Force -Path $installDir | Out-Null
$target = Join-Path $installDir "NSGoGoGo-Home.exe"
$running = Get-Process -Name "NSGoGoGo-Home" -ErrorAction SilentlyContinue
if ($running) {
    Write-Host "NSGoGoGo Home 正在运行：请先右键系统托盘图标选择“退出 NSGoGoGo Home”（旧版或找不到托盘时可在任务管理器结束 NSGoGoGo-Home.exe），再重新运行安装脚本。"
    exit 1
}
Copy-Item -Force $source $target
$shortcutDir = Join-Path ([Environment]::GetFolderPath("StartMenu")) "Programs"
New-Item -ItemType Directory -Force -Path $shortcutDir | Out-Null
$shortcutPath = Join-Path $shortcutDir "NSGoGoGo Home.lnk"
$shell = New-Object -ComObject WScript.Shell
$shortcut = $shell.CreateShortcut($shortcutPath)
$shortcut.TargetPath = $target
$shortcut.WorkingDirectory = $installDir
$shortcut.Description = "NSGoGoGo Home - 本地加密 DNS 网关"
$shortcut.Save()
Write-Host "已安装到: $installDir"
Write-Host "已创建开始菜单快捷方式: $shortcutPath"
$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($isAdmin) {
    $svc = Start-Process -FilePath $target -ArgumentList "--install-service" -Wait -PassThru
    if ($svc.ExitCode -eq 0) {
        Write-Host "已注册开机前 DNS 后台服务（未登录桌面也可解析 DNS）。"
    } else {
        Write-Host "注册开机前后台服务失败（不影响正常使用）；可在管理员 PowerShell 运行 `"$target`" --install-service 重试。"
    }
} else {
    Write-Host "提示：如把系统 DNS 设为 127.0.0.1，建议以管理员身份运行 PowerShell 执行：`"$target`" --install-service"
    Write-Host "      这样注销/重启后未登录桌面时 DNS 仍可用；普通登录自启已自动配置。"
}
Write-Host "正在启动 NSGoGoGo Home 小型启动窗口..."
Start-Process -FilePath $target -WorkingDirectory $installDir
