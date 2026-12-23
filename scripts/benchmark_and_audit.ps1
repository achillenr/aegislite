param(
    [string]$BinPath = "$PSScriptRoot\..\target\release\aegislite.exe"
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Ffmpeg = Join-Path $Root 'vendor\ffmpeg\ffmpeg.exe'
$MpvDll = Join-Path $Root 'vendor\mpv\libmpv-2.dll'
$AssetsDir = Join-Path $Root 'test-assets'
$ResultsDir = Join-Path $AssetsDir 'results'

if (-not (Test-Path $BinPath)) { throw "Binary not found: $BinPath" }
if (-not (Test-Path $Ffmpeg)) { throw "ffmpeg not found: $Ffmpeg" }
if (-not (Test-Path $MpvDll)) { throw "libmpv-2.dll not found: $MpvDll" }

$BinDir = Split-Path -Parent $BinPath
$DestDll = Join-Path $BinDir 'libmpv-2.dll'
if (-not (Test-Path $DestDll)) {
    Copy-Item $MpvDll $DestDll -Force
}

New-Item -ItemType Directory -Force -Path $AssetsDir, $ResultsDir | Out-Null
$HlsDir = Join-Path $AssetsDir 'hls'
$DashDir = Join-Path $AssetsDir 'dash'
New-Item -ItemType Directory -Force -Path $HlsDir, $DashDir | Out-Null

# 1. Generate 6-format test media assets with ffmpeg
Write-Output "=== GENERATING 6-FORMAT TEST VIDEO MATRIX ==="
$Mp4Path = Join-Path $AssetsDir 'sample_h264.mp4'
if (-not (Test-Path $Mp4Path)) {
    & $Ffmpeg -y -v error -f lavfi -i "testsrc2=size=1920x1080:rate=30:duration=4" -f lavfi -i "sine=frequency=440:duration=4" -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac $Mp4Path
}

$SrtPath = Join-Path $AssetsDir 'subs.srt'
if (-not (Test-Path $SrtPath)) {
    @"
1
00:00:00,200 --> 00:00:03,800
AegisLite HEVC 10-bit Hardware Decode Test
"@ | Set-Content -Path $SrtPath -Encoding UTF8
}

$MkvPath = Join-Path $AssetsDir 'sample_hevc.mkv'
if (-not (Test-Path $MkvPath)) {
    & $Ffmpeg -y -v error -f lavfi -i "testsrc2=size=1920x1080:rate=30:duration=4" -f lavfi -i "sine=frequency=523:duration=4" -i $SrtPath -map 0:v -map 1:a -map 2:s -c:v libx265 -preset ultrafast -pix_fmt yuv420p10le -c:a libopus -c:s srt $MkvPath
}

$WebmPath = Join-Path $AssetsDir 'sample_av1.webm'
if (-not (Test-Path $WebmPath)) {
    & $Ffmpeg -y -v error -f lavfi -i "testsrc2=size=1280x720:rate=24:duration=3" -f lavfi -i "sine=frequency=660:duration=3" -c:v libsvtav1 -preset 10 -c:a libopus $WebmPath
}

$AviPath = Join-Path $AssetsDir 'sample_mpeg4.avi'
if (-not (Test-Path $AviPath)) {
    & $Ffmpeg -y -v error -f lavfi -i "testsrc2=size=1280x720:rate=24:duration=3" -f lavfi -i "sine=frequency=330:duration=3" -c:v mpeg4 -q:v 5 -c:a libmp3lame $AviPath
}

$HlsPlaylist = Join-Path $HlsDir 'index.m3u8'
if (-not (Test-Path $HlsPlaylist)) {
    & $Ffmpeg -y -v error -f lavfi -i "testsrc2=size=1280x720:rate=30:duration=4" -f lavfi -i "sine=frequency=440:duration=4" -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac -f hls -hls_time 1 -hls_list_size 0 -hls_segment_filename (Join-Path $HlsDir 'seg_%03d.ts') $HlsPlaylist
}

$DashManifest = Join-Path $DashDir 'manifest.mpd'
if (-not (Test-Path $DashManifest)) {
    Push-Location $DashDir
    try {
        & $Ffmpeg -y -v error -f lavfi -i "testsrc2=size=1280x720:rate=30:duration=4" -f lavfi -i "sine=frequency=440:duration=4" -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac -f dash -seg_duration 1 manifest.mpd
    } finally {
        Pop-Location
    }
}

# Create test HTML page with ad/tracker script to exercise adblock + anti-fingerprinting inside WebView2
$WebDir = Join-Path $AssetsDir 'web'
New-Item -ItemType Directory -Force -Path $WebDir | Out-Null
@"
<!doctype html>
<html>
<head><meta charset="utf-8"><title>AegisLite Test Page</title></head>
<body style="background:#12151f;color:#e5e9f0;font-family:sans-serif">
  <h1>AegisLite Web + Privacy Probe</h1>
  <pre id="out"></pre>
  <script src="https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js"></script>
  <script>
    const c = document.createElement('canvas');
    const gl = c.getContext('webgl');
    const dbg = gl && gl.getExtension('WEBGL_debug_renderer_info');
    const info = {
      cores: navigator.hardwareConcurrency,
      mem: navigator.deviceMemory,
      webglVendor: dbg ? gl.getParameter(dbg.UNMASKED_VENDOR_WEBGL) : 'none',
      webglRenderer: dbg ? gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) : 'none'
    };
    document.getElementById('out').textContent = JSON.stringify(info, null, 2);
    document.title = 'Probe:' + info.cores + '/' + info.webglVendor;
  </script>
</body>
</html>
"@ | Set-Content -Path (Join-Path $WebDir 'index.html') -Encoding UTF8

# 2. Pick free localhost port and start lightweight background HTTP test server via PowerShell runspace
$tcpTmp = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
$tcpTmp.Start()
$HttpPort = $tcpTmp.LocalEndpoint.Port
$tcpTmp.Stop()

$ServerJob = Start-Job -ScriptBlock {
    param($Port, $AssetsRoot)
    $listener = [System.Net.HttpListener]::new()
    $listener.Prefixes.Add("http://127.0.0.1:$Port/")
    $listener.Start()
    while ($listener.IsListening) {
        try {
            $ctx = $listener.GetContext()
            $rel = $ctx.Request.Url.AbsolutePath.TrimStart('/')
            if ([string]::IsNullOrEmpty($rel)) { $rel = 'web/index.html' }
            $full = Join-Path $AssetsRoot ($rel -replace '/', '\')
            if (Test-Path $full -PathType Leaf) {
                $bytes = [System.IO.File]::ReadAllBytes($full)
                $ext = [System.IO.Path]::GetExtension($full).ToLowerInvariant()
                $ct = switch ($ext) {
                    '.html' { 'text/html; charset=utf-8' }
                    '.m3u8' { 'application/vnd.apple.mpegurl' }
                    '.mpd'  { 'application/dash+xml' }
                    '.ts'   { 'video/mp2t' }
                    '.m4s'  { 'video/iso.segment' }
                    default { 'application/octet-stream' }
                }
                $ctx.Response.ContentType = $ct
                $ctx.Response.ContentLength64 = $bytes.Length
                $ctx.Response.OutputStream.Write($bytes, 0, $bytes.Length)
            } else {
                $ctx.Response.StatusCode = 404
            }
            $ctx.Response.Close()
        } catch {
            break
        }
    }
} -ArgumentList $HttpPort, $AssetsDir

Start-Sleep -Milliseconds 400
Write-Output "Local HTTP test server started on http://127.0.0.1:$HttpPort/"

try {
    function Run-Bench([string]$Name, [string]$ModeArg, [switch]$AuditNetwork) {
        $outFile = Join-Path $ResultsDir "$Name.json"
        if (Test-Path $outFile) { Remove-Item $outFile -Force }
        $proc = Start-Process -FilePath $BinPath -ArgumentList @('--ephemeral', '--benchmark-json', $ModeArg, '--benchmark-out', $outFile) -PassThru
        $externalConns = @()
        while (-not $proc.HasExited) {
            if ($AuditNetwork) {
                $conns = Get-NetTCPConnection -OwningProcess $proc.Id -ErrorAction SilentlyContinue |
                    Where-Object { $_.RemoteAddress -ne '127.0.0.1' -and $_.RemoteAddress -ne '::1' -and $_.RemoteAddress -ne '0.0.0.0' -and $_.RemoteAddress -ne '::' }
                if ($conns) {
                    foreach ($c in $conns) {
                        $externalConns += "$($c.RemoteAddress):$($c.RemotePort) ($($c.State))"
                    }
                }
            }
            Start-Sleep -Milliseconds 300
        }
        $proc.WaitForExit()
        if ($proc.ExitCode -ne 0) { throw "Benchmark '$Name' exited with code $($proc.ExitCode)" }
        if (-not (Test-Path $outFile)) { throw "Benchmark '$Name' did not write $outFile" }
        $json = Get-Content $outFile -Raw | ConvertFrom-Json
        if ($AuditNetwork) {
            $json | Add-Member -NotePropertyName 'os_socket_external_conns' -NotePropertyValue ($externalConns | Select-Object -Unique)
        }
        return $json
    }

    Write-Output "`n=== BENCHMARK 1: COLD START & ZERO-TELEMETRY IDLE (10s) ==="
    $idle = Run-Bench -Name 'idle' -ModeArg 'idle:10000' -AuditNetwork
    $idle | ConvertTo-Json -Depth 4

    Write-Output "`n=== BENCHMARK 2: ACTIVE WEB TAB + ADBLOCK + ANTI-FP ==="
    $web = Run-Bench -Name 'web' -ModeArg "web:http://127.0.0.1:$HttpPort/web/index.html"
    $web | ConvertTo-Json -Depth 4

    Write-Output "`n=== BENCHMARK 3: 10-TAB HIBERNATION (9 HIBERNATED) ==="
    $hib = Run-Bench -Name 'hibernation' -ModeArg "hibernation:http://127.0.0.1:$HttpPort/web/index.html"
    $hib | ConvertTo-Json -Depth 4

    Write-Output "`n=== BENCHMARK 4: 6-FORMAT VIDEO MATRIX (LIBMPV + D3D11VA) ==="
    $videoCases = @(
        @{ Name = 'vid_mp4';  Src = $Mp4Path },
        @{ Name = 'vid_mkv';  Src = $MkvPath },
        @{ Name = 'vid_webm'; Src = $WebmPath },
        @{ Name = 'vid_avi';  Src = $AviPath },
        @{ Name = 'vid_hls';  Src = "http://127.0.0.1:$HttpPort/hls/index.m3u8" },
        @{ Name = 'vid_dash'; Src = "http://127.0.0.1:$HttpPort/dash/manifest.mpd" }
    )
    $videoResults = @()
    foreach ($vc in $videoCases) {
        $res = Run-Bench -Name $vc.Name -ModeArg "video:$($vc.Src)"
        $videoResults += [PSCustomObject]@{
            Format         = $vc.Name
            Loaded         = $res.video_telemetry.file_loaded
            VideoCodec     = $res.video_telemetry.video_codec
            AudioCodec     = $res.video_telemetry.audio_codec
            Resolution     = "$($res.video_telemetry.width)x$($res.video_telemetry.height)"
            DurationSec    = [math]::Round($res.video_telemetry.duration_secs, 2)
            HwdecCurrent   = $res.video_telemetry.hwdec_current
            TotalPrivMB    = [math]::Round($res.total_private_mb, 2)
            WorkingSetMB   = [math]::Round($res.total_working_set_mb, 2)
            WebViewInit    = $res.webview_initialized
            TracksCount    = $res.video_telemetry.tracks.Count
        }
    }
    $videoResults | Format-Table -AutoSize
    $videoResults | ConvertTo-Json -Depth 4 | Set-Content (Join-Path $ResultsDir 'video_matrix.json')

    Write-Output "`n=== ORPHAN PROCESS & BINARY SIZE CHECK ==="
    $binSizeMB = [math]::Round((Get-Item $BinPath).Length / 1MB, 2)
    $lingering = Get-Process -Name 'aegislite' -ErrorAction SilentlyContinue
    Write-Output "Binary size: $binSizeMB MB"
    Write-Output "Lingering aegislite.exe processes: $(@($lingering).Count)"
} finally {
    Stop-Job $ServerJob -ErrorAction SilentlyContinue
    Remove-Job $ServerJob -ErrorAction SilentlyContinue
}
