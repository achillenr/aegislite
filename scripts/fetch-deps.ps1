param(
    [switch]$SkipFfmpeg,
    [string]$MpvSha256 = '',
    [string]$FfmpegSha256 = '',
    [switch]$AllowUnverifiedLatest
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$VendorDir = Join-Path $Root 'vendor'
$MpvDir = Join-Path $VendorDir 'mpv'
$FfmpegDir = Join-Path $VendorDir 'ffmpeg'
$DownloadsDir = Join-Path $VendorDir '_downloads'

function Resolve-SevenZip {
    $cmd = Get-Command '7z' -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    foreach ($candidate in @(
        'C:\Program Files\7-Zip\7z.exe',
        'C:\Program Files (x86)\7-Zip\7z.exe'
    )) {
        if (Test-Path $candidate) { return $candidate }
    }
    return $null
}

function Assert-ArchiveIntegrity {
    param(
        [Parameter(Mandatory = $true)][string]$FilePath,
        [string]$ExpectedSha256,
        [switch]$AllowUnverified
    )
    $actual = (Get-FileHash -Path $FilePath -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Output "SHA-256 ($((Split-Path -Leaf $FilePath))): $actual"
    if (-not [string]::IsNullOrWhiteSpace($ExpectedSha256)) {
        $expected = $ExpectedSha256.Trim().ToLowerInvariant()
        if ($actual -ne $expected) {
            Remove-Item -Path $FilePath -Force -ErrorAction SilentlyContinue
            throw "SHA-256 mismatch for $FilePath! Expected $expected, got $actual."
        }
        Write-Output "SHA-256 verified OK."
    } elseif (-not $AllowUnverified) {
        Remove-Item -Path $FilePath -Force -ErrorAction SilentlyContinue
        throw "Refusing to extract unverified binary '$FilePath'. Pass -MpvSha256 / -FfmpegSha256 (recommended) or -AllowUnverifiedLatest to opt in."
    }
}

$SevenZip = Resolve-SevenZip
New-Item -ItemType Directory -Force -Path $MpvDir, $FfmpegDir, $DownloadsDir | Out-Null

# 1. Fetch libmpv-2.dll (shinchiro/mpv-winbuild-cmake)
$MpvDll = Join-Path $MpvDir 'libmpv-2.dll'
if (-not (Test-Path $MpvDll)) {
    if (-not $SevenZip) {
        throw "7-Zip is required to extract .7z libmpv archives. Install via 'winget install 7zip.7zip' or add 7z.exe to PATH."
    }
    $mpvUrl = 'https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261111/mpv-dev-x86_64-20261111-git-bcde6b93cc.7z'
    $mpvArchive = Join-Path $DownloadsDir 'mpv-dev-x86_64.7z'
    Write-Output "Downloading libmpv from $mpvUrl ..."
    try {
        Invoke-WebRequest -Uri $mpvUrl -OutFile $mpvArchive -UseBasicParsing
    } catch {
        if (-not $AllowUnverifiedLatest) {
            throw "Pinned libmpv release failed to download. Re-run with -AllowUnverifiedLatest (and pin the printed SHA-256) to fetch the latest release."
        }
        Write-Output "Pinned tag failed, querying latest release (explicit -AllowUnverifiedLatest)..."
        $rel = Invoke-RestMethod -Uri 'https://api.github.com/repos/shinchiro/mpv-winbuild-cmake/releases/latest' -Headers @{ 'User-Agent' = 'aegislite-setup' }
        $asset = $rel.assets | Where-Object { $_.name -match '^mpv-dev-x86_64-\d{8}-git-.*\.7z$' } | Select-Object -First 1
        if (-not $asset) { throw "No mpv-dev-x86_64 asset found in latest release" }
        Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $mpvArchive -UseBasicParsing
    }
    Assert-ArchiveIntegrity -FilePath $mpvArchive -ExpectedSha256 $MpvSha256 -AllowUnverified:$AllowUnverifiedLatest
    Write-Output "Extracting libmpv into $MpvDir ..."
    & $SevenZip x -y "-o$MpvDir" $mpvArchive | Out-Null
    if (-not (Test-Path $MpvDll)) {
        # Some archives unpack into a subdirectory
        $foundDll = Get-ChildItem -Path $MpvDir -Recurse -Filter 'libmpv-2.dll' | Select-Object -First 1
        if (-not $foundDll) { throw "libmpv-2.dll not found after extraction" }
        Copy-Item $foundDll.FullName $MpvDll -Force
    }
}
Write-Output "libmpv ready: $((Get-Item $MpvDll).FullName) ($([math]::Round((Get-Item $MpvDll).Length / 1MB, 2)) MB)"

# 2. Fetch portable ffmpeg for test video matrix generation
if (-not $SkipFfmpeg) {
    $FfmpegExe = Join-Path $FfmpegDir 'ffmpeg.exe'
    if (-not (Test-Path $FfmpegExe)) {
        $ffUrl = 'https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip'
        $ffArchive = Join-Path $DownloadsDir 'ffmpeg-win64.zip'
        Write-Output "Downloading portable ffmpeg from $ffUrl ..."
        Invoke-WebRequest -Uri $ffUrl -OutFile $ffArchive -UseBasicParsing
        Assert-ArchiveIntegrity -FilePath $ffArchive -ExpectedSha256 $FfmpegSha256 -AllowUnverified:$AllowUnverifiedLatest
        $ffExtract = Join-Path $DownloadsDir 'ff_extract'
        if (Test-Path $ffExtract) { Remove-Item -Recurse -Force $ffExtract }
        New-Item -ItemType Directory -Force -Path $ffExtract | Out-Null
        if ($SevenZip) {
            & $SevenZip x -y "-o$ffExtract" $ffArchive | Out-Null
        } else {
            Expand-Archive -Path $ffArchive -DestinationPath $ffExtract -Force
        }
        $binDir = Get-ChildItem -Path $ffExtract -Recurse -Directory -Filter 'bin' | Select-Object -First 1
        if (-not $binDir) { throw "ffmpeg bin directory not found" }
        Copy-Item (Join-Path $binDir.FullName 'ffmpeg.exe') $FfmpegDir -Force
        Copy-Item (Join-Path $binDir.FullName 'ffprobe.exe') $FfmpegDir -Force
        Remove-Item -Recurse -Force $ffExtract
    }
    Write-Output "ffmpeg ready: $FfmpegExe"
}
