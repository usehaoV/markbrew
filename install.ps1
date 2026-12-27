#Requires -Version 5.1
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Repo = 'usehaoV/markbrew'
$BinName = 'markbrew.exe'
$Target = 'x86_64-pc-windows-msvc'
$Variant = if ($env:MARKBREW_VARIANT) { $env:MARKBREW_VARIANT } else { 'default' }
$RequestedVersion = if ($env:MARKBREW_VERSION) { $env:MARKBREW_VERSION } else { 'latest' }
$InstallDir = if ($env:MARKBREW_INSTALL_DIR) { $env:MARKBREW_INSTALL_DIR } else { Join-Path $HOME '.local\bin' }

function Resolve-Tag {
    param([string]$Version)
    if ($Version -ne 'latest') {
        if ($Version.StartsWith('v')) { return $Version }
        return "v$Version"
    }

    $loc = $null
    $resp = $null
    try {
        $req = [System.Net.HttpWebRequest]::Create("https://github.com/$Repo/releases/latest")
        $req.Method = 'HEAD'
        $req.AllowAutoRedirect = $false
        $req.UserAgent = 'markbrew-install'
        $req.Timeout = 15000
        $resp = $req.GetResponse()
        $loc = $resp.Headers['Location']
    } catch {
        $respProp = $_.Exception.PSObject.Properties['Response']
        if ($respProp -and $respProp.Value) {
            $resp = $respProp.Value
            $hdrProp = $resp.PSObject.Properties['Headers']
            if ($hdrProp -and $hdrProp.Value) {
                $loc = $hdrProp.Value['Location']
            }
        }
    } finally {
        if ($resp) {
            $resp.Close()
        }
    }

    if ($loc) {
        $tag = ($loc.TrimEnd('/') -split '/')[-1]
        if ($tag -and $tag -ne 'latest') { return $tag }
    }

    $api = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" -UseBasicParsing
    $tagProp = $api.PSObject.Properties['tag_name']
    if (-not $tagProp -or -not $tagProp.Value) {
        throw 'Failed to resolve latest release tag from GitHub.'
    }
    return [string]$tagProp.Value
}

switch ($Variant) {
    'default' { $Prefix = 'markbrew' }
    'slim'    { $Prefix = 'markbrew-slim' }
    default   { throw "Invalid MARKBREW_VARIANT: $Variant (expected 'default' or 'slim')." }
}

if (-not [Environment]::Is64BitOperatingSystem) {
    throw 'Only 64-bit Windows (x86_64-pc-windows-msvc) is currently supported.'
}

$Tag = Resolve-Tag -Version $RequestedVersion
$ArchiveName = "$Prefix-$Tag-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Tag"

$TmpDir = Join-Path ([IO.Path]::GetTempPath()) ("markbrew-install-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $ArchivePath = Join-Path $TmpDir $ArchiveName
    $SumsPath = Join-Path $TmpDir 'SHA256SUMS.txt'

    Write-Host "Downloading $ArchiveName..."
    Invoke-WebRequest -Uri "$BaseUrl/$ArchiveName" -OutFile $ArchivePath -UseBasicParsing
    Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath -UseBasicParsing

    Write-Host 'Verifying SHA-256 checksum...'
    $Expected = $null
    foreach ($line in Get-Content -Path $SumsPath) {
        $parts = ($line.Trim() -split '\s+')
        if ($parts.Length -ge 2) {
            $name = $parts[1].TrimStart('*')
            if ($name -eq $ArchiveName) {
                $Expected = $parts[0].ToLowerInvariant()
                break
            }
        }
    }
    if (-not $Expected) {
        throw "Checksum entry not found for $ArchiveName in SHA256SUMS.txt."
    }

    $Actual = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected) {
        throw "SHA-256 mismatch for $ArchiveName (expected $Expected, got $Actual)."
    }

    $ExtractDir = Join-Path $TmpDir 'extract'
    Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force

    $SrcBin = Join-Path $ExtractDir $BinName
    if (-not (Test-Path $SrcBin)) {
        throw "Binary $BinName not found inside archive."
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Copy-Item -Path $SrcBin -Destination (Join-Path $InstallDir $BinName) -Force

    Write-Host "Installed markbrew $Tag ($Variant, $Target) to $(Join-Path $InstallDir $BinName)"
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not $userPath -or -not ($userPath -split ';' | Where-Object { $_.TrimEnd('\') -ieq $InstallDir.TrimEnd('\') })) {
        Write-Host "Note: add $InstallDir to your user PATH to run 'markbrew' directly."
    }
} finally {
    Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
