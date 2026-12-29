<#
.SYNOPSIS
  One-shot preflight, version bump check, tag push, Release watch, and asset verification for markbrew.

.DESCRIPTION
  Default mode is strictly read-only preflight and prints a single Release Gate Card.
  Use -Bump to update Cargo.toml workspace version and markbrew-core dependency pin.
  Use -Publish ONLY after explicit confirmation to create/push tag vX.Y.Z, watch release.yml,
  and verify published GitHub Release assets.
  Use -VerifyOnly to resume watching an existing tag's release.yml run, print per-job durations,
  and verify published assets (without creating or pushing tags).
  Add -UpgradeLocal with -Publish or -VerifyOnly to run install.ps1 and verify `markbrew --version` after Release is live.
  This script never runs `git commit`, never pushes branches, and never enables external registry publishing.

.EXAMPLE
  powershell -File scripts/release.ps1 -Version 0.4.0
  powershell -File scripts/release.ps1 -Version 0.4.0 -Bump
  powershell -File scripts/release.ps1 -Version 0.4.0 -Publish -UpgradeLocal
  powershell -File scripts/release.ps1 -Version 0.4.0 -VerifyOnly -UpgradeLocal
#>

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Version,

    [switch]$Bump,
    [switch]$Publish,
    [switch]$VerifyOnly,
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

function Invoke-NativeCapture([string]$FilePath, [string[]]$CommandArgs) {
    # PowerShell 5.1 treats native stderr lines as ErrorRecord under $ErrorActionPreference = "Stop" when redirected via 2>&1.
    $prevPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = "Continue"
        $raw = & $FilePath @CommandArgs 2>&1
        $exitCode = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $prevPreference
    }
    $lines = @($raw | ForEach-Object {
        if ($_ -is [System.Management.Automation.ErrorRecord]) {
            $_.Exception.Message
        } else {
            [string]$_
        }
    })
    return [pscustomobject]@{
        ExitCode = $exitCode
        Output   = ($lines -join [Environment]::NewLine).Trim()
    }
}

function Invoke-Git([string[]]$GitArgs) {
    $res = Invoke-NativeCapture -FilePath "git" -CommandArgs $GitArgs
    if ($res.ExitCode -ne 0) {
        throw "git $($GitArgs -join ' ') failed (exit $($res.ExitCode)): $($res.Output)"
    }
    return $res.Output
}

function ConvertFrom-JsonArray([string]$JsonText) {
    if (-not $JsonText) { return @() }
    $parsed = $JsonText | ConvertFrom-Json
    if ($null -eq $parsed) { return @() }
    return @($parsed)
}

function Get-RepoPublishVars {
    $vars = @{
        PUBLISH_CRATES       = "false"
        PUBLISH_MCP_REGISTRY = "false"
    }
    $ghCmd = Get-Command gh -ErrorAction SilentlyContinue
    if (-not $ghCmd) { return $vars }
    $res = Invoke-NativeCapture -FilePath "gh" -CommandArgs @("variable", "list", "--json", "name,value")
    if ($res.ExitCode -ne 0 -or -not $res.Output) { return $vars }
    try {
        foreach ($item in @(ConvertFrom-JsonArray -JsonText $res.Output)) {
            if ($null -eq $item) { continue }
            $hasName = $null -ne $item.PSObject.Properties["name"]
            $hasVal = $null -ne $item.PSObject.Properties["value"]
            if ($hasName -and $hasVal -and $vars.ContainsKey([string]$item.name)) {
                $vars[[string]$item.name] = [string]$item.value
            }
        }
    }
    catch {
        Write-WarnLine "Could not parse GitHub repository variables: $($_.Exception.Message)"
    }
    return $vars
}

function Test-ExternalRegistries([string]$ExpectedVersion, [hashtable]$PublishVars) {
    if ($PublishVars["PUBLISH_CRATES"] -eq "true") {
        foreach ($crate in @("markbrew-core", "markbrew")) {
            $ok = $false
            for ($attempt = 1; $attempt -le 4; $attempt++) {
                try {
                    $meta = Invoke-RestMethod -Headers @{ "User-Agent" = "markbrew-release-verify/$ExpectedVersion" } -Uri "https://crates.io/api/v1/crates/$crate"
                    if ($meta.crate.max_version -eq $ExpectedVersion) {
                        Write-Pass "Verified crates.io: $crate == $ExpectedVersion"
                        $ok = $true
                        break
                    }
                }
                catch {
                    # Retry transient network/indexing lag below
                }
                if ($attempt -lt 4) { Start-Sleep -Seconds 5 }
            }
            if (-not $ok) {
                Write-WarnLine "crates.io did not yet report $crate == $ExpectedVersion (check API or indexing lag)."
            }
        }
    }
    if ($PublishVars["PUBLISH_MCP_REGISTRY"] -eq "true") {
        $ok = $false
        for ($attempt = 1; $attempt -le 3; $attempt++) {
            try {
                $reg = Invoke-RestMethod -Uri "https://registry.modelcontextprotocol.io/v0/servers?search=markbrew"
                $hits = @($reg.servers | Where-Object {
                    $_.server.name -eq "io.github.usehaoV/markbrew" -and $_.server.version -eq $ExpectedVersion
                })
                if ($hits.Count -gt 0) {
                    $status = $hits[0]._meta."io.modelcontextprotocol.registry/official".status
                    Write-Pass "Verified MCP Registry: io.github.usehaoV/markbrew == $ExpectedVersion (status: $status)"
                    $ok = $true
                    break
                }
            }
            catch {
                # Retry transient network errors below
            }
            if ($attempt -lt 3) { Start-Sleep -Seconds 5 }
        }
        if (-not $ok) {
            Write-WarnLine "Official MCP Registry did not yet report io.github.usehaoV/markbrew == $ExpectedVersion."
        }
    }
}

function Format-Duration([double]$TotalSeconds) {
    if ($TotalSeconds -lt 0) { return "n/a" }
    $ts = [TimeSpan]::FromSeconds([Math]::Round($TotalSeconds))
    if ($ts.TotalHours -ge 1) {
        return "{0}h {1}m {2}s" -f [int][Math]::Floor($ts.TotalHours), $ts.Minutes, $ts.Seconds
    }
    if ($ts.TotalMinutes -ge 1) {
        return "{0}m {1}s" -f [int][Math]::Floor($ts.TotalMinutes), $ts.Seconds
    }
    return "{0}s" -f $ts.Seconds
}

function Show-ReleaseJobTimings([string]$RunId) {
    $res = Invoke-NativeCapture -FilePath "gh" -CommandArgs @(
        "run", "view", $RunId, "--json", "jobs"
    )
    if ($res.ExitCode -ne 0 -or -not $res.Output) {
        Write-WarnLine "Could not fetch job timings for release run $RunId."
        return
    }
    try {
        $data = $res.Output | ConvertFrom-Json
        if (-not $data.jobs) { return }
        Write-Host ""
        Write-Host "Release job timings (run $RunId):" -ForegroundColor Cyan
        foreach ($job in @($data.jobs)) {
            $status = if ($job.conclusion) { $job.conclusion } else { $job.status }
            $dur = "n/a"
            if ($job.startedAt -and $job.completedAt) {
                $start = [DateTimeOffset]::Parse([string]$job.startedAt)
                $end = [DateTimeOffset]::Parse([string]$job.completedAt)
                $dur = Format-Duration ($end - $start).TotalSeconds
            }
            Write-Host ("  - {0}: {1} ({2})" -f $job.name, $status, $dur)
        }
        Write-Host ""
    }
    catch {
        Write-WarnLine "Failed to parse job timings JSON for run $RunId : $($_.Exception.Message)"
    }
}

function Watch-And-VerifyRelease([string]$Tag, [string]$HeadSha, [bool]$RunUpgradeLocal, [string]$RepoRoot) {
    $ghCmd = Get-Command gh -ErrorAction SilentlyContinue
    if (-not $ghCmd) {
        throw "gh CLI not found in PATH"
    }

    $ReleaseRunId = $null
    for ($attempt = 1; $attempt -le 12; $attempt++) {
        $listArgs = @("run", "list", "--workflow=release.yml", "--limit", "10", "--json", "databaseId,headBranch,headSha,status,conclusion")
        if ($HeadSha) {
            $listArgs = @("run", "list", "--workflow=release.yml", "--commit", $HeadSha, "--limit", "10", "--json", "databaseId,headBranch,headSha,status,conclusion")
        }
        $relRes = Invoke-NativeCapture -FilePath "gh" -CommandArgs $listArgs
        if ($relRes.ExitCode -eq 0 -and $relRes.Output) {
            $relRuns = @(ConvertFrom-JsonArray -JsonText $relRes.Output)
            foreach ($r in $relRuns) {
                if ($null -ne $r -and ($null -ne $r.PSObject.Properties["headBranch"]) -and $r.headBranch -eq $Tag) {
                    $ReleaseRunId = [string]$r.databaseId
                    break
                }
            }
        }
        if ($ReleaseRunId) { break }
        Start-Sleep -Seconds 5
    }

    if (-not $ReleaseRunId) {
        throw "Could not find triggered release.yml run for tag $Tag after 60s. Check GitHub Actions UI."
    }

    Write-Pass "Polling release.yml run $ReleaseRunId via gh run view (EOF-resilient) ..."
    $watchSucceeded = $false
    $runConclusion = ""
    $lastSummary = ""
    $consecutiveErrors = 0
    $maxConsecutiveErrors = 12
    $pollDeadline = (Get-Date).AddMinutes(90)
    $lastHeartbeat = Get-Date
    while ((Get-Date) -lt $pollDeadline) {
        $statusRes = Invoke-NativeCapture -FilePath "gh" -CommandArgs @(
            "run", "view", $ReleaseRunId, "--json", "status,conclusion,jobs"
        )
        if ($statusRes.ExitCode -ne 0 -or -not $statusRes.Output) {
            $consecutiveErrors++
            if ($consecutiveErrors -ge $maxConsecutiveErrors) {
                Write-WarnLine "gh run view failed $consecutiveErrors consecutive times; aborting poll."
                break
            }
            $backoffSec = [Math]::Min(15 * $consecutiveErrors, 60)
            Write-WarnLine "Transient gh error ($consecutiveErrors/$maxConsecutiveErrors); retrying in ${backoffSec}s..."
            Start-Sleep -Seconds $backoffSec
            continue
        }
        $consecutiveErrors = 0
        $state = $statusRes.Output | ConvertFrom-Json
        $jobs = @()
        if ($null -ne $state.PSObject.Properties["jobs"] -and $null -ne $state.jobs) {
            $jobs = @($state.jobs)
        }
        $doneCount = @($jobs | Where-Object { $_.status -eq "completed" }).Count
        $activeJobs = @($jobs | Where-Object { $_.status -ne "completed" } | ForEach-Object {
            "$($_.name)=$($_.status)"
        })
        $summary = "status=$($state.status) ($doneCount/$($jobs.Count))"
        if ($activeJobs.Count -gt 0) {
            $summary += " | active: $($activeJobs -join ', ')"
        }
        $now = Get-Date
        if ($summary -ne $lastSummary -or ($now - $lastHeartbeat).TotalSeconds -ge 120) {
            Write-Host "  [$($now.ToString('HH:mm:ss'))] $summary" -ForegroundColor DarkGray
            $lastSummary = $summary
            $lastHeartbeat = $now
        }
        if ($state.status -eq "completed") {
            $runConclusion = [string]$state.conclusion
            $watchSucceeded = ($runConclusion -eq "success")
            break
        }
        Start-Sleep -Seconds 30
    }
    Show-ReleaseJobTimings -RunId $ReleaseRunId
    if (-not $watchSucceeded) {
        $detail = if ($runConclusion) { "conclusion=$runConclusion" } else { "poll interrupted/timed out" }
        throw "Release workflow run $ReleaseRunId did not succeed ($detail). Re-run with -VerifyOnly to resume."
    }
    Write-Pass "Release workflow run $ReleaseRunId succeeded"

    $viewRes = Invoke-NativeCapture -FilePath "gh" -CommandArgs @(
        "release", "view", $Tag, "--json", "url,assets,isDraft,isPrerelease"
    )
    if ($viewRes.ExitCode -ne 0) {
        throw "Failed to inspect GitHub Release $Tag : $($viewRes.Output)"
    }
    $release = $viewRes.Output | ConvertFrom-Json
    $assetNames = @($release.assets | ForEach-Object { $_.name })

    $RequiredPatterns = @(
        "^SHA256SUMS\.txt$",
        "^server\.json$",
        "^markbrew-mcp-$Tag-.*\.mcpb$",
        "^markbrew-$Tag-x86_64-unknown-linux-gnu\.tar\.gz$",
        "^markbrew-slim-$Tag-x86_64-unknown-linux-gnu\.tar\.gz$",
        "^markbrew-$Tag-x86_64-unknown-linux-musl\.tar\.gz$",
        "^markbrew-slim-$Tag-x86_64-unknown-linux-musl\.tar\.gz$",
        "^markbrew-$Tag-aarch64-unknown-linux-gnu\.tar\.gz$",
        "^markbrew-slim-$Tag-aarch64-unknown-linux-gnu\.tar\.gz$",
        "^markbrew-$Tag-x86_64-apple-darwin\.tar\.gz$",
        "^markbrew-slim-$Tag-x86_64-apple-darwin\.tar\.gz$",
        "^markbrew-$Tag-aarch64-apple-darwin\.tar\.gz$",
        "^markbrew-slim-$Tag-aarch64-apple-darwin\.tar\.gz$",
        "^markbrew-$Tag-x86_64-pc-windows-msvc\.zip$",
        "^markbrew-slim-$Tag-x86_64-pc-windows-msvc\.zip$"
    )
    foreach ($pat in $RequiredPatterns) {
        $matched = @($assetNames | Where-Object { $_ -match $pat })
        if ($matched.Count -eq 0) {
            throw "Release $Tag missing required asset matching '$pat'. Actual assets: $($assetNames -join ', ')"
        }
    }

    $ExpectedAssetCount = 20
    if ($assetNames.Count -ne $ExpectedAssetCount) {
        throw "Release $Tag expected $ExpectedAssetCount assets, found $($assetNames.Count): $($assetNames -join ', ')"
    }

    $mcpbCount = @($assetNames | Where-Object { $_ -match "^markbrew-mcp-$Tag-.*\.mcpb$" }).Count
    if ($mcpbCount -ne 6) {
        throw "Release $Tag expected 6 .mcpb assets, found $mcpbCount."
    }

    if ($release.isDraft -or $release.isPrerelease) {
        Write-WarnLine "Release $Tag flags: isDraft=$($release.isDraft), isPrerelease=$($release.isPrerelease)"
    }

    Write-Pass "Verified Release $Tag ($($assetNames.Count)/$ExpectedAssetCount assets, $mcpbCount .mcpb): $($release.url)"

    $winDefaultAsset = $release.assets | Where-Object { $_.name -eq "markbrew-$Tag-x86_64-pc-windows-msvc.zip" } | Select-Object -First 1
    $winSlimAsset = $release.assets | Where-Object { $_.name -eq "markbrew-slim-$Tag-x86_64-pc-windows-msvc.zip" } | Select-Object -First 1
    if ($winDefaultAsset -and $winSlimAsset) {
        $defZipMiB = [Math]::Round($winDefaultAsset.size / 1MB, 2)
        $slimZipMiB = [Math]::Round($winSlimAsset.size / 1MB, 2)
        Write-Host "  Windows x64 zip sizes: default=$($winDefaultAsset.size) bytes ($defZipMiB MiB), slim=$($winSlimAsset.size) bytes ($slimZipMiB MiB)" -ForegroundColor DarkGray
    }

    $pubVars = Get-RepoPublishVars
    Test-ExternalRegistries -ExpectedVersion ($Tag.TrimStart("v")) -PublishVars $pubVars

    if ($RunUpgradeLocal) {
        $installScript = Join-Path $RepoRoot "install.ps1"
        if (-not (Test-Path $installScript)) {
            throw "install.ps1 not found at $installScript"
        }
        & powershell -ExecutionPolicy Bypass -File $installScript
        if ($LASTEXITCODE -ne 0) {
            throw "install.ps1 exited with code $LASTEXITCODE"
        }
        $verRes = Invoke-NativeCapture -FilePath "markbrew" -CommandArgs @("--version")
        if ($verRes.ExitCode -ne 0) {
            throw "markbrew --version failed after local upgrade: $($verRes.Output)"
        }
        Write-Pass "Local upgrade complete: $($verRes.Output)"
        $installedExe = Join-Path $env:USERPROFILE ".local\bin\markbrew.exe"
        if (Test-Path $installedExe) {
            $exeBytes = (Get-Item $installedExe).Length
            $exeMiB = [Math]::Round($exeBytes / 1MB, 2)
            Write-Host "  Installed default binary: $exeBytes bytes ($exeMiB MiB)" -ForegroundColor DarkGray
        }
        if ($winSlimAsset) {
            $tmpSlimZip = Join-Path ([System.IO.Path]::GetTempPath()) "markbrew-slim-size-$([guid]::NewGuid().ToString('N')).zip"
            try {
                Invoke-WebRequest -Uri $winSlimAsset.url -OutFile $tmpSlimZip -UseBasicParsing | Out-Null
                Add-Type -AssemblyName System.IO.Compression.FileSystem
                $zip = [System.IO.Compression.ZipFile]::OpenRead($tmpSlimZip)
                try {
                    $exeEntry = $zip.Entries | Where-Object { $_.Name -eq "markbrew.exe" } | Select-Object -First 1
                    if ($exeEntry) {
                        $slimExeMiB = [Math]::Round($exeEntry.Length / 1MB, 2)
                        Write-Host "  Slim archive binary: $($exeEntry.Length) bytes ($slimExeMiB MiB)" -ForegroundColor DarkGray
                    }
                } finally {
                    $zip.Dispose()
                }
            } catch {
                Write-WarnLine "Could not inspect slim binary uncompressed size: $($_.Exception.Message)"
            } finally {
                Remove-Item -Force -ErrorAction SilentlyContinue $tmpSlimZip
            }
        }
    }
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

    if ($Publish -and $VerifyOnly) {
        throw "Parameters -Publish and -VerifyOnly are mutually exclusive."
    }
    if ($Bump -and ($Publish -or $VerifyOnly)) {
        throw "Parameter -Bump cannot be combined with -Publish or -VerifyOnly."
    }

    $RootCargoPath = Join-Path $RepoRoot "Cargo.toml"
    $CliCargoPath = Join-Path $RepoRoot "crates\markbrew-cli\Cargo.toml"
    $ChangelogPath = Join-Path $RepoRoot "CHANGELOG.md"

    if ($VerifyOnly) {
        $tagSha = ""
        $lsRes = Invoke-NativeCapture -FilePath "git" -CommandArgs @("rev-list", "-n", "1", $Tag)
        if ($lsRes.ExitCode -eq 0 -and $lsRes.Output) {
            $tagSha = $lsRes.Output
        }
        Watch-And-VerifyRelease -Tag $Tag -HeadSha $tagSha -RunUpgradeLocal ([bool]$UpgradeLocal) -RepoRoot $RepoRoot
        Write-Host ""
        Write-Pass "Verify-only check for $Tag complete!"
        exit 0
    }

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
            $runsRes = Invoke-NativeCapture -FilePath "gh" -CommandArgs @(
                "run", "list", "--workflow=ci.yml", "--commit", $HeadSha, "--limit", "5", "--json", "databaseId,status,conclusion,url"
            )
            if ($runsRes.ExitCode -ne 0) {
                Write-Fail "Failed to query CI runs via gh: $($runsRes.Output)"
                $Failures.Add("gh run list failed")
            } else {
                $runs = @(ConvertFrom-JsonArray -JsonText $runsRes.Output)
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

    $PublishVars = Get-RepoPublishVars
    $ExternalSummary = "PUBLISH_CRATES=$($PublishVars['PUBLISH_CRATES']), PUBLISH_MCP_REGISTRY=$($PublishVars['PUBLISH_MCP_REGISTRY'])"

    Write-Host ""
    Write-Host "================ RELEASE GATE CARD ================" -ForegroundColor Cyan
    Write-Host "Version  : $Normalized (tag: $Tag)"
    Write-Host "Commit   : $ShortSha ($HeadSha)"
    Write-Host "Branch   : $Branch"
    Write-Host "CI       : $CiSummary"
    Write-Host "Assets   : 6 targets x (default + slim + .mcpb) + server.json + SHA256SUMS.txt"
    Write-Host "External : $ExternalSummary"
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

    Watch-And-VerifyRelease -Tag $Tag -HeadSha $HeadSha -RunUpgradeLocal ([bool]$UpgradeLocal) -RepoRoot $RepoRoot

    Write-Host ""
    Write-Pass "Release $Tag complete! Remember to record the timestamp and Release URL in ROADMAP.md."
}
finally {
    Pop-Location
}
