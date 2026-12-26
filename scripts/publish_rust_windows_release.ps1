# Publish canflow-rs-windows-x86_64.zip.
# A v* tag that matches the canflow-app version becomes the latest GPUI release.
# Push-to-main and workflow_dispatch builds stay prereleases and can become a
# later formal GPUI release. Never updates the existing Python v3.1.4 release.

param(
    [Parameter(Mandatory = $true)]
    [string]$ZipPath
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

if ($env:OS -ne 'Windows_NT') {
    throw 'Publish the Windows zip from the windows-latest job.'
}
if (-not $env:GH_TOKEN -and -not $env:GITHUB_TOKEN) {
    throw 'GH_TOKEN is required'
}
if (-not $env:GITHUB_SHA -or $env:GITHUB_SHA.Length -lt 40) {
    throw 'GITHUB_SHA is missing. This script publishes from GitHub Actions only.'
}

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$cargoToml = Join-Path $root 'rust\crates\canflow-app\Cargo.toml'
$versionMatch = Select-String -LiteralPath $cargoToml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
if (-not $versionMatch) {
    throw "Could not read the GPUI version from $cargoToml"
}
$version = $versionMatch.Matches[0].Groups[1].Value
if ($version -notmatch '^\d+\.\d+\.\d+$') {
    throw "GPUI app version '$version' is not a formal x.y.z version"
}

$formal = $env:GITHUB_REF_TYPE -eq 'tag' -and $env:GITHUB_REF_NAME -like 'v*'
if ($formal) {
    if ($env:GITHUB_REF_NAME -ne "v$version") {
        throw "Version tag $($env:GITHUB_REF_NAME) does not match GPUI canflow-app version $version"
    }
    if ($env:GITHUB_REF_NAME -eq 'v3.1.4') {
        throw 'Refusing to update the existing Python v3.1.4 release.'
    }
    $tag = $env:GITHUB_REF_NAME
} else {
    $tag = "canflow-rs-$($env:GITHUB_SHA)"
    if ($tag -like 'v*' -or $env:GITHUB_REF_NAME -like 'v*') {
        throw "Preview publish refuses tag '$tag' for ref '$($env:GITHUB_REF_NAME)'. Formal v* tags use the matching GPUI version."
    }
}

$zipItem = Get-Item -LiteralPath $ZipPath
if ($zipItem.Name -ne 'canflow-rs-windows-x86_64.zip') {
    throw "Unexpected archive name $($zipItem.Name). Expected canflow-rs-windows-x86_64.zip."
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [System.IO.Compression.ZipFile]::OpenRead($zipItem.FullName)
try {
    $bad = @()
    $hasExe = $false
    foreach ($entry in $archive.Entries) {
        $name = $entry.FullName.Replace('\', '/')
        if ($name -match '(?i)(^|/)CANFlow\.exe$') { $bad += $name }
        if ($name -match '(?i)\.(blf|dbc)$') { $bad += $name }
        if ($name -match '(?i)canflow-rs\.exe$') { $hasExe = $true }
    }
    if ($bad.Count -gt 0) { throw "Refusing to publish: $($bad -join ', ')" }
    if (-not $hasExe) { throw 'Zip is missing canflow-rs.exe' }
} finally {
    $archive.Dispose()
}

if ($formal) {
    $notesPath = Join-Path $root "docs\releases\$version.md"
    if (-not (Test-Path -LiteralPath $notesPath)) {
        throw "Formal release notes are missing: docs/releases/$version.md"
    }
    $title = "CANFlow $tag"
    $releaseFlags = @('--verify-tag', '--latest')
    $notesFlags = @('--notes-file', $notesPath)
} else {
    $notes = @"
Windows zip of the GPUI desktop app (``canflow-rs.exe``) from commit ``$env:GITHUB_SHA``.

This preview is a prerelease. A later ``v*`` tag that matches the GPUI app version publishes this same zip as the formal latest release.

The previous Python product release stays at https://github.com/lingPoint/CANFlow/releases/tag/v3.1.4

Offline replay only. The zip contains no BLF or DBC files.
License: PolyForm Noncommercial 1.0.0.
"@
    $title = "CANFlow GPUI preview $($env:GITHUB_SHA.Substring(0, 7))"
    $releaseFlags = @('--prerelease', '--latest=false')
    $notesFlags = @('--notes', $notes)
}

gh release view $tag *> $null
if ($LASTEXITCODE -ne 0) {
    gh release create $tag $zipItem.FullName `
        --repo $env:GITHUB_REPOSITORY `
        --target $env:GITHUB_SHA `
        --title $title `
        @notesFlags `
        @releaseFlags
    if ($LASTEXITCODE -ne 0) { throw "gh release create failed for $tag" }
} else {
    if ($tag -eq 'v3.1.4') {
        throw 'Refusing to update the existing Python v3.1.4 release.'
    }
    gh release upload $tag $zipItem.FullName --clobber --repo $env:GITHUB_REPOSITORY
    if ($LASTEXITCODE -ne 0) { throw "gh release upload failed for $tag" }
    if ($formal) {
        # Upload does not publish a draft, clear prerelease, or mark latest.
        gh release edit $tag `
            --repo $env:GITHUB_REPOSITORY `
            --draft=false `
            --prerelease=false `
            --latest `
            --title $title `
            @notesFlags
        if ($LASTEXITCODE -ne 0) { throw "gh release edit failed for $tag" }
    }
}

$url = gh release view $tag --repo $env:GITHUB_REPOSITORY --json url,isPrerelease,isDraft,tagName --jq '{url:.url,tag:.tagName,prerelease:.isPrerelease,draft:.isDraft}'
if ($LASTEXITCODE -ne 0) { throw "gh release view failed for $tag" }
if ($formal) {
    $state = gh release view $tag --repo $env:GITHUB_REPOSITORY --json isDraft,isPrerelease,tagName | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw "gh release view failed for $tag" }
    if ($state.isDraft -or $state.isPrerelease) {
        throw "Formal release $tag is still draft=$($state.isDraft) prerelease=$($state.isPrerelease)"
    }
    $latestTag = gh api "repos/$($env:GITHUB_REPOSITORY)/releases/latest" --jq .tag_name
    if ($LASTEXITCODE -ne 0) { throw "Could not read the latest release after publishing $tag" }
    if ($latestTag -ne $tag) {
        throw "Formal release $tag is published but latest is $latestTag"
    }
}
Write-Host $url
if ($env:GITHUB_STEP_SUMMARY) {
    $kind = if ($formal) { "Formal latest GPUI release" } else { "Prerelease preview (can become a formal GPUI release)" }
    @"

$kind`: $url
"@ | Out-File -FilePath $env:GITHUB_STEP_SUMMARY -Append -Encoding utf8
}
