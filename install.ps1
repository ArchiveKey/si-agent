# si 一键安装脚本 (Windows PowerShell)：测速选择 GitHub 镜像，下载最新版 si.exe 到 %LOCALAPPDATA%\si
$ErrorActionPreference = "Stop"
$repo = "ArchiveKey/si-agent"
$asset = "si-windows-x86_64.exe"
$dir = Join-Path $env:LOCALAPPDATA "si"
$dest = Join-Path $dir "si.exe"
$version = if ($env:SI_VERSION) { $env:SI_VERSION } else { "latest" }
if ($version -eq "latest") {
  $url = "https://github.com/$repo/releases/latest/download/$asset"
} else {
  $url = "https://github.com/$repo/releases/download/$version/$asset"
}

Write-Host "检测到 Windows x86_64，正在测速选择镜像..."
$mirrors = @("", "https://gh-proxy.com/", "https://ghfast.top/", "https://ghproxy.net/")
$best = ""
$bestT = [double]::MaxValue
foreach ($m in $mirrors) {
  $label = if ($m) { $m } else { "直连" }
  try {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $req = [Net.HttpWebRequest]::Create("$m$url")
    $req.Method = "HEAD"
    $req.Timeout = 6000
    $req.AllowAutoRedirect = $true
    $resp = $req.GetResponse()
    $resp.Close()
    $sw.Stop()
    $t = $sw.Elapsed.TotalSeconds
    Write-Host ("  {0} {1:N2}s" -f $label, $t)
    if ($t -lt $bestT) { $bestT = $t; $best = $m }
  } catch {
    Write-Host "  $label 不可用"
  }
}
if ($bestT -eq [double]::MaxValue) {
  Write-Host "所有镜像均不可用，请检查网络后重试"
  exit 1
}

New-Item -ItemType Directory -Force -Path $dir | Out-Null
$tmp = "$dest.download"
Write-Host "正在通过 $(if ($best) { $best } else { '直连' }) 下载: $best$url"
Invoke-WebRequest -Uri "$best$url" -OutFile $tmp -UseBasicParsing
Move-Item -Force -Path $tmp -Destination $dest

Write-Host "已安装到 $dest"
Write-Host "用法: si  （或把 $dir 加入 PATH 后任意目录运行）"
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($userPath -notlike "*$dir*") {
  [Environment]::SetEnvironmentVariable("Path", ("$userPath;$dir").TrimStart(";"), "User")
  Write-Host "已把 $dir 加入用户 PATH，重开终端生效"
}
& $dest --version
