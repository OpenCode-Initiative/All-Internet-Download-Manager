# Downloads yt-dlp, ffmpeg and deno to app/binaries, which the installer places
# next to aidm. yt-dlp comes as the folder build (yt-dlp_win.zip), which starts
# in under 1 s; the single-file build unpacks itself on every run and takes
# about 3 s. Each file is checked against the SHA-256 published with the same
# release. Files already present are not downloaded again; delete app/binaries
# to update them.
# Usage: scripts/fetch-tools.ps1 <triple>
param([Parameter(Mandatory)][string]$Triple)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
Set-Location (Join-Path $PSScriptRoot '..')

if ($Triple -ne 'x86_64-pc-windows-msvc') { throw "No tools for $Triple" }

$tools = @(
    @{ Name = 'yt-dlp'; Base = 'https://github.com/yt-dlp/yt-dlp/releases/latest/download'
       Asset = 'yt-dlp_win.zip'; Sums = 'SHA2-256SUMS'; Inner = 'yt-dlp.exe'; Folder = $true },
    @{ Name = 'ffmpeg'; Base = 'https://github.com/BtbN/FFmpeg-Builds/releases/download/latest'
       Asset = 'ffmpeg-master-latest-win64-lgpl.zip'; Sums = 'checksums.sha256'; Inner = 'ffmpeg.exe' },
    @{ Name = 'deno'; Base = 'https://github.com/denoland/deno/releases/latest/download'
       Asset = 'deno-x86_64-pc-windows-msvc.zip'; Sums = 'deno-x86_64-pc-windows-msvc.zip.sha256sum'; Inner = 'deno.exe' }
)

New-Item -ItemType Directory -Force app/binaries | Out-Null
$work = Join-Path ([IO.Path]::GetTempPath()) "aid-tools-$PID"
New-Item -ItemType Directory -Force $work | Out-Null
try {
    foreach ($tool in $tools) {
        $target = if ($tool.Folder) { "app/binaries/$($tool.Name)" } else { "app/binaries/$($tool.Name)-$Triple.exe" }
        if (Test-Path $target) { "$target already exists"; continue }
        $file = Join-Path $work $tool.Asset
        $sums = Join-Path $work "$($tool.Name).sums"
        "Downloading $($tool.Asset)..."
        Invoke-WebRequest "$($tool.Base)/$($tool.Asset)" -OutFile $file
        Invoke-WebRequest "$($tool.Base)/$($tool.Sums)" -OutFile $sums
        # The hash on the file's line, or the only hash of a single-file checksum.
        $lines = Get-Content $sums
        $hash = '\b[0-9a-fA-F]{64}\b'
        $line = $lines | Where-Object { $_ -match [regex]::Escape($tool.Asset) -and $_ -match $hash } |
            Select-Object -First 1
        if (-not $line) {
            $all = [regex]::Matches(($lines -join "`n"), $hash)
            if ($all.Count -eq 1) { $line = $all[0].Value }
        }
        $expected = ([regex]::Match("$line", $hash)).Value
        if (-not $expected) { throw "Hash of $($tool.Asset) not found in $($tool.Sums)" }
        $actual = (Get-FileHash $file -Algorithm SHA256).Hash
        if ($actual -ne $expected.ToUpper()) { throw "SHA-256 of $($tool.Asset) does not match" }
        if ($tool.Inner) {
            $unpacked = Join-Path $work $tool.Name
            Expand-Archive $file -DestinationPath $unpacked -Force
            $inner = Get-ChildItem $unpacked -Recurse -File -Filter $tool.Inner | Select-Object -First 1
            if (-not $inner) { throw "$($tool.Inner) is not in $($tool.Asset)" }
            if ($tool.Folder) {
                # The whole folder: the program and its _internal.
                Copy-Item $inner.Directory.FullName $target -Recurse
            } else {
                Copy-Item $inner.FullName $target
            }
        } else {
            Copy-Item $file $target
        }
        "$target ok"
    }
} finally {
    Remove-Item -Recurse -Force $work
}

# List for tauri-cli: the programs above plus the native host. Folders go as
# resources, in a subfolder of the same name next to aidm.
$bins = @('binaries/aidm-native-host') + ($tools | Where-Object { -not $_.Folder } | ForEach-Object { "binaries/$($_.Name)" })
$folders = [ordered]@{}
$tools | Where-Object { $_.Folder } | ForEach-Object { $folders["binaries/$($_.Name)/"] = "$($_.Name)/" }
@{ bundle = @{ externalBin = $bins; resources = $folders } } | ConvertTo-Json -Depth 3 |
    Set-Content -Encoding utf8NoBOM app/binaries/bundle-tools.json
