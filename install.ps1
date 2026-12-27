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

function Remove-StaleBackups {
    param([string]$Dir)
    $backups = Get-ChildItem -Path $Dir -Filter 'markbrew*.bak' -File -ErrorAction SilentlyContinue
    if (-not $backups) { return }
    foreach ($file in $backups) {
        try {
            Remove-Item -Path $file.FullName -Force -ErrorAction Stop
        } catch {
            # Still locked by a running process; skip silently.
        }
    }
}

function Install-BinaryWithHotSwap {
    param(
        [string]$SourcePath,
        [string]$DestDir,
        [string]$BinaryName
    )
    $destPath = Join-Path $DestDir $BinaryName
    $stagedPath = Join-Path $DestDir ("$BinaryName.new." + [Guid]::NewGuid().ToString('N'))
    $backupPath = $null

    try {
        Copy-Item -Path $SourcePath -Destination $stagedPath -Force

        if (-not (Test-Path -LiteralPath $destPath)) {
            Move-Item -Path $stagedPath -Destination $destPath -Force
            return $null
        }

        try {
            Move-Item -Path $stagedPath -Destination $destPath -Force -ErrorAction Stop
            return $null
        } catch [System.IO.IOException], [System.UnauthorizedAccessException] {
            $stamp = Get-Date -Format 'yyyyMMddHHmmss'
            $backupName = "markbrew.old.$stamp.bak"
            $backupPath = Join-Path $DestDir $backupName
            if (Test-Path -LiteralPath $backupPath) {
                $backupName = "markbrew.old.$stamp." + [Guid]::NewGuid().ToString('N').Substring(0, 6) + '.bak'
                $backupPath = Join-Path $DestDir $backupName
            }
            Move-Item -Path $destPath -Destination $backupPath -Force -ErrorAction Stop
            try {
                Move-Item -Path $stagedPath -Destination $destPath -Force -ErrorAction Stop
            } catch {
                # Roll back the renamed original if placing the new binary fails.
                if (Test-Path -LiteralPath $backupPath) {
                    Move-Item -Path $backupPath -Destination $destPath -Force -ErrorAction SilentlyContinue
                }
                throw
            }
            return $backupName
        }
    } finally {
        if (Test-Path -LiteralPath $stagedPath) {
            Remove-Item -Path $stagedPath -Force -ErrorAction SilentlyContinue
        }
    }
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
    Remove-StaleBackups -Dir $InstallDir
    $BackupName = Install-BinaryWithHotSwap -SourcePath $SrcBin -DestDir $InstallDir -BinaryName $BinName

    Write-Host "Installed markbrew $Tag ($Variant, $Target) to $(Join-Path $InstallDir $BinName)"
    if ($BackupName) {
        Write-Host "Note: existing $BinName is in use; moved to $BackupName and replaced in place."
        Write-Host 'Restart running MCP clients to switch; the next install will remove unlocked .bak files automatically.'
    }
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not $userPath -or -not ($userPath -split ';' | Where-Object { $_.TrimEnd('\') -ieq $InstallDir.TrimEnd('\') })) {
        Write-Host "Note: add $InstallDir to your user PATH to run 'markbrew' directly."
    }
} finally {
    Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
