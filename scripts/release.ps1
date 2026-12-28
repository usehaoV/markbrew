<#
.SYNOPSIS
  One-shot preflight, version bump check, tag push, Release watch, and asset verification for markbrew.

.DESCRIPTION
  Default mode is strictly read-only preflight and prints a single Release Gate Card.
  Use -Bump to update Cargo.toml workspace version and markbrew-core dependency pin.
  Use -Publish ONLY after explicit confirmation to create/push tag vX.Y.Z, watch release.yml,
  and verify published GitHub Release assets.
  Add -UpgradeLocal with -Publish to run install.ps1 and verify `markbrew --version` after Release is live.
  This script never runs `git commit`, never pushes branches, and never enables external registry publishing.

.EXAMPLE
  powershell -File scripts/release.ps1 -Version 0.4.0
  powershell -File scripts/release.ps1 -Version 0.4.0 -Bump
  powershell -File scripts/release.ps1 -Version 0.4.0 -Publish -UpgradeLocal
#>

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Version,

    [switch]$Bump,
    [switch]$Publish,
    [switch]$UpgradeLocal,
    [switch]$AllowDirty,
    [switch]$SkipCiCheck,
    [switch]$SkipRemoteCheck
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot

function Write-Pass([string]$Message) {
    Write-Host "[OK]   $Message" -ForegroundColor Green
}

function Write-WarnLine([string]$Message) {
    Write-Host "[WARN] $Message" -ForegroundColor Yellow
}

function Write-Fail([string]$Message) {
    Write-Host "[FAIL] $Message" -ForegroundColor Red
}

function Invoke-Git([string[]]$GitArgs) {
    $output = & git @GitArgs 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "git $($GitArgs -join ' ') failed: $($output -join [Environment]::NewLine)"
    }
    return ($output -join [Environment]::NewLine).Trim()
}

try {
    $Normalized = $Version.Trim()
    if ($Normalized.StartsWith("v")) {
        $Normalized = $Normalized.Substring(1)
    }
    if ($Normalized -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z\.-]+)?$') {
        throw "Invalid SemVer version '$Version'. Expected e.g. 0.4.0 or v0.4.0."
    }
    $Tag = "v$Normalized"

    $RootCargoPath = Join-Path $RepoRoot "Cargo.toml"
    $CliCargoPath = Join-Path $RepoRoot "crates\markbrew-cli\Cargo.toml"
    $ChangelogPath = Join-Path $RepoRoot "CHANGELOG.md"

    if ($Bump) {
        $rootText = [System.IO.File]::ReadAllText($RootCargoPath, [System.Text.Encoding]::UTF8)
        $rootPattern = '(?ms)(\[workspace\.package\].*?^version\s*=\s*")[^"]+(")'
        if ($rootText -notmatch $rootPattern) {
            throw "Could not find [workspace.package] version in Cargo.toml."
        }
        $rootUpdated = [System.Text.RegularExpressions.Regex]::Replace($rootText, $rootPattern, "`${1}$Normalized`${2}", 1)
        [System.IO.File]::WriteAllText($RootCargoPath, $rootUpdated, (New-Object System.Text.UTF8Encoding($false)))

        $cliText = [System.IO.File]::ReadAllText($CliCargoPath, [System.Text.Encoding]::UTF8)
        $cliPattern = '(?m)^(markbrew-core\s*=\s*\{[^}]*version\s*=\s*")[^"]+(")'
        if ($cliText -notmatch $cliPattern) {
            throw "Could not find markbrew-core version pin in crates/markbrew-cli/Cargo.toml."
        }
        $cliUpdated = [System.Text.RegularExpressions.Regex]::Replace($cliText, $cliPattern, "`${1}$Normalized`${2}", 1)
        [System.IO.File]::WriteAllText($CliCargoPath, $cliUpdated, (New-Object System.Text.UTF8Encoding($false)))

        Write-Pass "Bumped Cargo.toml [workspace.package] version and crates/markbrew-cli markbrew-core pin to $Normalized"
        Write-WarnLine "Next: run cargo check --workspace to refresh Cargo.lock, ensure CHANGELOG.md has ## [$Normalized], verify dual-track checks, and commit before -Publish."
        exit 0
    }

    $Failures = New-Object System.Collections.Generic.List[string]

    # 1. Version checks (Cargo.toml + markbrew-cli pin + CHANGELOG.md)
    $rootText = [System.IO.File]::ReadAllText($RootCargoPath, [System.Text.Encoding]::UTF8)
    $rootMatch = [System.Text.RegularExpressions.Regex]::Match($rootText, '(?ms)\[workspace\.package\].*?^version\s*=\s*"([^"]+)"')
    $rootVer = if ($rootMatch.Success) { $rootMatch.Groups[1].Value } else { "" }
    if ($rootVer -eq $Normalized) {
        Write-Pass "Cargo.toml [workspace.package] version == $Normalized"
    } else {
        Write-Fail "Cargo.toml [workspace.package] version is '$rootVer', expected '$Normalized'"
        $Failures.Add("Cargo.toml version mismatch")
    }

    $cliText = [System.IO.File]::ReadAllText($CliCargoPath, [System.Text.Encoding]::UTF8)
    $cliMatch = [System.Text.RegularExpressions.Regex]::Match($cliText, '(?m)^markbrew-core\s*=\s*\{[^}]*version\s*=\s*"([^"]+)"')
    $cliPin = if ($cliMatch.Success) { $cliMatch.Groups[1].Value } else { "" }
    if ($cliPin -eq $Normalized) {
        Write-Pass "crates/markbrew-cli/Cargo.toml markbrew-core pin == $Normalized"
    } else {
        Write-Fail "markbrew-core version pin is '$cliPin', expected '$Normalized'"
        $Failures.Add("markbrew-core pin mismatch")
    }

    $clText = [System.IO.File]::ReadAllText($ChangelogPath, [System.Text.Encoding]::UTF8)
    $escVer = [System.Text.RegularExpressions.Regex]::Escape($Normalized)
    $clMatch = [System.Text.RegularExpressions.Regex]::Match($clText, "(?ms)^## \[$escVer\][^\r\n]*\r?\n(.*?)(?=^## |\z)")
    if ($clMatch.Success -and $clMatch.Groups[1].Value.Trim().Length -gt 0) {
        Write-Pass "CHANGELOG.md contains non-empty [$Normalized] section"
    } else {
        Write-Fail "CHANGELOG.md is missing a non-empty '## [$Normalized]' section"
        $Failures.Add("CHANGELOG.md section missing")
    }

    # 2. Git state
    $Branch = Invoke-Git @("rev-parse", "--abbrev-ref", "HEAD")
    $HeadSha = Invoke-Git @("rev-parse", "HEAD")
    $ShortSha = Invoke-Git @("rev-parse", "--short", "HEAD")
    if ($Branch -eq "main") {
        Write-Pass "On branch main ($ShortSha)"
    } else {
        Write-Fail "Current branch is '$Branch', expected 'main'"
        $Failures.Add("Not on main branch")
    }

    $Dirty = & git status --porcelain
    if (-not $Dirty) {
        Write-Pass "Working tree is clean"
    } elseif ($AllowDirty -and -not $Publish) {
        Write-WarnLine "Working tree has uncommitted changes (allowed in preview mode only)"
    } else {
        Write-Fail "Working tree is dirty; commit or stash changes before tagging"
        $Failures.Add("Dirty working tree")
    }

    $LocalTag = & git tag -l $Tag
    if (-not $LocalTag) {
        Write-Pass "Local tag $Tag does not exist"
    } else {
        Write-Fail "Local tag $Tag already exists"
        $Failures.Add("Local tag exists")
    }

    if (-not $SkipRemoteCheck) {
        $RemoteHead = Invoke-Git @("ls-remote", "origin", "refs/heads/main")
        $RemoteSha = if ($RemoteHead) { ($RemoteHead -split '\s+')[0] } else { "" }
        if ($RemoteSha -eq $HeadSha) {
            Write-Pass "origin/main matches HEAD ($ShortSha)"
        } else {
            Write-Fail "origin/main ($RemoteSha) does not match HEAD ($HeadSha)"
            $Failures.Add("HEAD not pushed to origin/main")
        }

        $RemoteTag = Invoke-Git @("ls-remote", "--tags", "origin", "refs/tags/$Tag")
        if (-not $RemoteTag) {
            Write-Pass "Remote tag $Tag does not exist on origin"
        } else {
            Write-Fail "Remote tag $Tag already exists on origin"
            $Failures.Add("Remote tag exists")
        }
    } else {
        Write-WarnLine "Skipped remote checks (-SkipRemoteCheck)"
    }

    # 3. CI status for HEAD commit
    $CiSummary = "skipped"
    if (-not $SkipCiCheck) {
        $ghCmd = Get-Command gh -ErrorAction SilentlyContinue
        if (-not $ghCmd) {
            Write-Fail "gh CLI not found in PATH"
            $Failures.Add("gh CLI missing")
        } else {
            $runsRaw = & gh run list --workflow=ci.yml --commit $HeadSha --limit 5 --json databaseId,status,conclusion,url 2>&1
            if ($LASTEXITCODE -ne 0) {
                Write-Fail "Failed to query CI runs via gh: $($runsRaw -join ' ')"
                $Failures.Add("gh run list failed")
            } else {
                $runs = ($runsRaw -join [Environment]::NewLine) | ConvertFrom-Json
                if (-not $runs -or $runs.Count -eq 0) {
                    Write-Fail "No CI run found for HEAD $ShortSha (if docs-only, paths-ignore skipped it; verify last code commit)"
                    $Failures.Add("No CI run for HEAD")
                } else {
                    $latest = $runs[0]
                    $CiSummary = "run $($latest.databaseId) ($($latest.status)/$($latest.conclusion))"
                    if ($latest.status -eq "completed" -and $latest.conclusion -eq "success") {
                        Write-Pass "CI green for $ShortSha : $CiSummary"
                    } else {
                        Write-Fail "Latest CI run for $ShortSha is not green: $CiSummary"
                        $Failures.Add("CI not green")
                    }
                }
            }
        }
    } else {
        Write-WarnLine "Skipped CI check (-SkipCiCheck)"
    }

    Write-Host ""
    Write-Host "================ RELEASE GATE CARD ================" -ForegroundColor Cyan
    Write-Host "Version  : $Normalized (tag: $Tag)"
    Write-Host "Commit   : $ShortSha ($HeadSha)"
    Write-Host "Branch   : $Branch"
    Write-Host "CI       : $CiSummary"
    Write-Host "Assets   : 6 targets x (default + slim + .mcpb) + server.json + SHA256SUMS.txt"
    Write-Host "External : crates.io & MCP Registry stay gated by default-off repo vars"
    Write-Host "Rollback : git tag -d $Tag ; git push origin :refs/tags/$Tag"
    Write-Host "===================================================" -ForegroundColor Cyan
    Write-Host ""

    if ($Failures.Count -gt 0) {
        Write-Fail "Preflight failed ($($Failures.Count) issue(s)): $($Failures -join ', ')"
        exit 1
    }

    if (-not $Publish) {
        Write-Pass "Preflight passed. Re-run with -Publish after owner confirmation to create/push $Tag."
        exit 0
    }

    # 4. Tag, push, watch Release, and verify published assets
    Invoke-Git @("tag", "-a", $Tag, $HeadSha, "-m", "markbrew $Tag") | Out-Null
    Write-Pass "Created annotated tag $Tag at $ShortSha"

    Invoke-Git @("push", "origin", $Tag) | Out-Null
    Write-Pass "Pushed tag $Tag to origin"

    $ReleaseRunId = $null
    for ($attempt = 1; $attempt -le 12; $attempt++) {
        Start-Sleep -Seconds 5
        $relRaw = & gh run list --workflow=release.yml --commit $HeadSha --limit 5 --json databaseId,headBranch,status,conclusion 2>&1
        if ($LASTEXITCODE -eq 0) {
            $relRuns = ($relRaw -join [Environment]::NewLine) | ConvertFrom-Json
            foreach ($r in $relRuns) {
                if ($r.headBranch -eq $Tag) {
                    $ReleaseRunId = $r.databaseId
                    break
                }
            }
        }
        if ($ReleaseRunId) { break }
    }

    if (-not $ReleaseRunId) {
        throw "Could not find triggered release.yml run for tag $Tag after 60s. Check GitHub Actions UI."
    }

    Write-Pass "Watching release.yml run $ReleaseRunId ..."
    & gh run watch $ReleaseRunId --exit-status
    if ($LASTEXITCODE -ne 0) {
        throw "Release workflow run $ReleaseRunId failed or was cancelled."
    }
    Write-Pass "Release workflow run $ReleaseRunId succeeded"

    $viewRaw = & gh release view $Tag --json url,assets,isDraft,isPrerelease 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to inspect GitHub Release $Tag : $($viewRaw -join ' ')"
    }
    $release = ($viewRaw -join [Environment]::NewLine) | ConvertFrom-Json
    $assetNames = @($release.assets | ForEach-Object { $_.name })

    $RequiredPatterns = @(
        "^SHA256SUMS\.txt$",
        "^server\.json$",
        "^markbrew-mcp-$Tag-.*\.mcpb$"
    )
    foreach ($pat in $RequiredPatterns) {
        $matched = @($assetNames | Where-Object { $_ -match $pat })
        if ($matched.Count -eq 0) {
            throw "Release $Tag missing required asset matching '$pat'."
        }
    }

    Write-Pass "Verified Release $Tag ($($assetNames.Count) assets): $($release.url)"

    if ($UpgradeLocal) {
        $installScript = Join-Path $RepoRoot "install.ps1"
        if (-not (Test-Path $installScript)) {
            throw "install.ps1 not found at $installScript"
        }
        & powershell -ExecutionPolicy Bypass -File $installScript
        if ($LASTEXITCODE -ne 0) {
            throw "install.ps1 exited with code $LASTEXITCODE"
        }
        $verOut = & markbrew --version 2>&1
        Write-Pass "Local upgrade complete: $($verOut -join ' ')"
    }

    Write-Host ""
    Write-Pass "Release $Tag complete! Remember to record the timestamp and Release URL in ROADMAP.md."
}
finally {
    Pop-Location
}
