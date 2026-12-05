# Publish canflow-rs-windows-x86_64.zip as a prerelease.
# Never creates a v* tag and never updates the Python CANFlow 3.1.4 release.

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

$tag = "canflow-rs-$($env:GITHUB_SHA)"
if ($tag -like 'v*' -or $env:GITHUB_REF_NAME -like 'v*' -or $tag -eq 'v3.1.4' -or $env:GITHUB_REF_NAME -eq 'v3.1.4') {
    throw "Refusing to publish tag '$tag' for ref '$($env:GITHUB_REF_NAME)'. Python v* releases, including v3.1.4, stay untouched."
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

$notes = @"
Windows zip of the Rust/GPUI desktop app (``canflow-rs.exe``).

This is not CANFlow 3.1.4 and it does not replace ``CANFlow.exe``.
The Python product release stays at https://github.com/lingPoint/CANFlow/releases/tag/v3.1.4

Offline replay only. The zip contains no BLF or DBC files.
License: PolyForm Noncommercial 1.0.0.
"@

gh release view $tag *> $null
if ($LASTEXITCODE -ne 0) {
    gh release create $tag $zipItem.FullName `
        --repo $env:GITHUB_REPOSITORY `
        --target $env:GITHUB_SHA `
        --title "CANFlow Rust preview $($env:GITHUB_SHA.Substring(0, 7)) (not 3.1.4)" `
        --notes $notes `
        --prerelease `
        --latest=false
    if ($LASTEXITCODE -ne 0) { throw "gh release create failed for $tag" }
} else {
    gh release upload $tag $zipItem.FullName --clobber --repo $env:GITHUB_REPOSITORY
    if ($LASTEXITCODE -ne 0) { throw "gh release upload failed for $tag" }
}

$url = gh release view $tag --repo $env:GITHUB_REPOSITORY --json url,isPrerelease,isDraft,tagName --jq '{url:.url,tag:.tagName,prerelease:.isPrerelease,draft:.isDraft}'
if ($LASTEXITCODE -ne 0) { throw "gh release view failed for $tag" }
Write-Host $url
if ($env:GITHUB_STEP_SUMMARY) {
    @"

Prerelease (not latest, not v3.1.4): $url
"@ | Out-File -FilePath $env:GITHUB_STEP_SUMMARY -Append -Encoding utf8
}
