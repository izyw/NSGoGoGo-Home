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
Write-Host "正在启动 NSGoGoGo Home 小型启动窗口..."
Start-Process -FilePath $target -WorkingDirectory $installDir
