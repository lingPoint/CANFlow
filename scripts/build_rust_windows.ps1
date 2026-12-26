# Build the GPUI Windows zip (canflow-rs.exe) as canflow-rs-windows-x86_64.zip.
# This does not build or publish the Python CANFlow.exe.

param(
    [string]$OutputDirectory = ''
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

if ($env:OS -ne 'Windows_NT') {
    throw 'canflow-rs.exe is built on Windows (fxc.exe and the MSVC linker). Run .github/workflows/build-rust-windows.yml on windows-latest. A Linux build is not this EXE.'
}

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $OutputDirectory) {
    $OutputDirectory = Join-Path $root 'rust\dist'
}
$stageName = 'canflow-rs-windows-x86_64'
$stage = Join-Path $OutputDirectory $stageName
$zipPath = Join-Path $OutputDirectory "$stageName.zip"
$target = 'x86_64-pc-windows-msvc'
$builtExe = Join-Path $root "rust\target\$target\release\canflow.exe"
$cargoToml = Join-Path $root 'rust\crates\canflow-app\Cargo.toml'
$versionMatch = Select-String -LiteralPath $cargoToml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
if (-not $versionMatch) {
    throw "Could not read the GPUI version from $cargoToml"
}
$packageVersion = $versionMatch.Matches[0].Groups[1].Value

function Invoke-Native {
    param(
        [Parameter(Mandatory)][string]$File,
        [Parameter(Mandatory)][string[]]$CommandArgs
    )
    & $File @CommandArgs
    if ($LASTEXITCODE -ne 0) {
        throw "$File $($CommandArgs -join ' ') failed with exit code $LASTEXITCODE"
    }
}

function Find-Fxc {
    if ($env:GPUI_FXC_PATH) {
        if (Test-Path -LiteralPath $env:GPUI_FXC_PATH) {
            return (Resolve-Path -LiteralPath $env:GPUI_FXC_PATH).Path
        }
        throw "GPUI_FXC_PATH is set but does not exist: $env:GPUI_FXC_PATH"
    }
    $roots = @(
        "${env:ProgramFiles(x86)}\Windows Kits\10\bin",
        "$env:ProgramFiles\Windows Kits\10\bin"
    )
    $found = foreach ($sdkRoot in $roots) {
        if (Test-Path -LiteralPath $sdkRoot) {
            Get-ChildItem -Path $sdkRoot -Filter fxc.exe -Recurse -ErrorAction SilentlyContinue |
                Where-Object { $_.FullName -match '\\x64\\fxc\.exe$' }
        }
    }
    $fxc = $found |
        Sort-Object {
            $versionText = $_.Directory.Parent.Name
            try { [version]$versionText } catch { [version]'0.0' }
        } -Descending |
        Select-Object -First 1
    if (-not $fxc) {
        throw 'fxc.exe was not found. Install the Windows 10/11 SDK (Visual Studio Build Tools, Desktop development with C++) or set GPUI_FXC_PATH to x64\fxc.exe.'
    }
    return $fxc.FullName
}

function Get-PeImage {
    param([Parameter(Mandatory)][string]$Path)
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    function Read-U16([int64]$Offset) {
        if ($Offset -lt 0 -or ($Offset + 1) -ge $bytes.LongLength) { throw "PE truncated at $Offset in $Path" }
        return [BitConverter]::ToUInt16($bytes, [int]$Offset)
    }
    function Read-U32([int64]$Offset) {
        if ($Offset -lt 0 -or ($Offset + 3) -ge $bytes.LongLength) { throw "PE truncated at $Offset in $Path" }
        return [BitConverter]::ToUInt32($bytes, [int]$Offset)
    }
    function Read-CString([int64]$Offset) {
        $end = [int]$Offset
        $start = $end
        while ($end -lt $bytes.Length -and $bytes[$end] -ne 0) { $end++ }
        if ($end -eq $start) { return '' }
        return [System.Text.Encoding]::ASCII.GetString($bytes, $start, $end - $start)
    }
    if ($bytes.LongLength -lt 64 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) {
        throw "Not a PE file: $Path"
    }
    $lfanew = [int64](Read-U32 0x3C)
    if ((Read-U32 $lfanew) -ne 0x4550) { throw "Missing PE signature: $Path" }
    $coff = $lfanew + 4
    $machine = Read-U16 $coff
    $sectionCount = Read-U16 ($coff + 2)
    $optionalSize = Read-U16 ($coff + 16)
    $optional = $coff + 20
    $magic = Read-U16 $optional
    $pe32Plus = ($magic -eq 0x20B)
    if (-not $pe32Plus -and $magic -ne 0x10B) { throw ("Unknown PE magic 0x{0:X}" -f $magic) }
    $subsystem = Read-U16 ($optional + 68)
    $dataDirectory = if ($pe32Plus) { $optional + 112 } else { $optional + 96 }
    $numberOfRva = if ($pe32Plus) { Read-U32 ($optional + 108) } else { Read-U32 ($optional + 92) }
    $sectionTable = $optional + $optionalSize
    $sections = @()
    for ($index = 0; $index -lt $sectionCount; $index++) {
        $entry = $sectionTable + ($index * 40)
        $sections += [pscustomobject]@{
            VirtualSize    = [int64](Read-U32 ($entry + 8))
            VirtualAddress = [int64](Read-U32 ($entry + 12))
            RawSize        = [int64](Read-U32 ($entry + 16))
            RawPointer     = [int64](Read-U32 ($entry + 20))
        }
    }
    function ConvertTo-Offset([int64]$Rva) {
        foreach ($section in $sections) {
            $span = [Math]::Max($section.VirtualSize, $section.RawSize)
            if ($Rva -ge $section.VirtualAddress -and $Rva -lt ($section.VirtualAddress + $span)) {
                $offset = $section.RawPointer + ($Rva - $section.VirtualAddress)
                if ($offset -ge 0 -and $offset -lt $bytes.LongLength) { return $offset }
            }
        }
        throw ("RVA 0x{0:X} is not in any section of {1}" -f $Rva, $Path)
    }
    $imports = New-Object System.Collections.Generic.List[string]
    if ($numberOfRva -ge 2) {
        $importRva = [int64](Read-U32 ($dataDirectory + 8))
        $importSize = Read-U32 ($dataDirectory + 12)
        if ($importRva -ne 0 -and $importSize -ne 0) {
            $cursor = ConvertTo-Offset $importRva
            for ($index = 0; $index -lt 256; $index++) {
                $nameRva = Read-U32 ($cursor + 12)
                $originalThunk = Read-U32 $cursor
                $firstThunk = Read-U32 ($cursor + 16)
                if ($nameRva -eq 0 -and $originalThunk -eq 0 -and $firstThunk -eq 0) { break }
                if ($nameRva -ne 0) {
                    $imports.Add((Read-CString (ConvertTo-Offset ([int64]$nameRva))))
                }
                $cursor += 20
            }
        }
    }
    if ($numberOfRva -ge 14) {
        $delayRva = [int64](Read-U32 ($dataDirectory + 104))
        $delaySize = Read-U32 ($dataDirectory + 108)
        if ($delayRva -ne 0 -and $delaySize -ne 0) {
            $cursor = ConvertTo-Offset $delayRva
            for ($index = 0; $index -lt 64; $index++) {
                $zero = $true
                for ($word = 0; $word -lt 8; $word++) {
                    if ((Read-U32 ($cursor + (4 * $word))) -ne 0) { $zero = $false }
                }
                if ($zero) { break }
                $attributes = Read-U32 $cursor
                $nameRva = Read-U32 ($cursor + 4)
                if (($attributes -band 1) -eq 0) {
                    throw "Delay-load directory stores a VA. Rebuild with the MSVC linker."
                }
                if ($nameRva -ne 0) {
                    $imports.Add((Read-CString (ConvertTo-Offset ([int64]$nameRva))))
                }
                $cursor += 32
            }
        }
    }
    if ($imports.Count -eq 0) { throw "No DLL imports found in $Path" }
    [pscustomobject]@{
        Machine   = [int]$machine
        Subsystem = [int]$subsystem
        Imports   = @($imports | Sort-Object -Unique)
    }
}

function Test-VcRuntimeName {
    param([string]$Name)
    $leaf = [System.IO.Path]::GetFileName($Name).ToLowerInvariant()
    return $leaf -match '^(vcruntime140(_1)?|msvcp140(_1|_2|_atomic_wait|_codecvt_ids)?|concrt140|vccorlib140)\.dll$'
}

function Find-VcCrtDirectory {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (-not (Test-Path -LiteralPath $vswhere)) { return $null }
    $install = @(& $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath) |
        Select-Object -First 1
    if (-not $install) { return $null }
    $dll = Get-ChildItem -Path (Join-Path $install 'VC\Redist\MSVC') -Filter vcruntime140.dll -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\Microsoft\.VC\d+\.CRT\\vcruntime140\.dll$' } |
        Sort-Object FullName -Descending |
        Select-Object -First 1
    if ($dll) { return $dll.DirectoryName }
    return $null
}

function Assert-PreviewExit {
    param(
        [string]$Exe,
        [string]$Arguments,
        [int]$Expected
    )
    $start = New-Object System.Diagnostics.ProcessStartInfo
    $start.FileName = $Exe
    $start.Arguments = $Arguments
    $start.WorkingDirectory = Split-Path -Parent $Exe
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $process = New-Object System.Diagnostics.Process
    $process.StartInfo = $start
    if (-not $process.Start()) { throw "Failed to start $Exe" }
    if (-not $process.WaitForExit(20000)) {
        try { $process.Kill() } catch { }
        throw "$Exe $Arguments did not exit within 20 seconds"
    }
    $process.WaitForExit()
    if ($process.ExitCode -ne $Expected) {
        throw "$Exe $Arguments exited $($process.ExitCode), expected $Expected"
    }
}

function Assert-PackageVersion {
    param(
        [Parameter(Mandatory)][string]$Exe,
        [Parameter(Mandatory)][string]$Expected
    )
    $info = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($Exe)
    $fileVersion = [string]$info.FileVersion
    $productVersion = [string]$info.ProductVersion
    $ok = @($Expected, "$Expected.0")
    if ($ok -notcontains $fileVersion -and $ok -notcontains $productVersion) {
        throw "canflow-rs.exe version resource is FileVersion='$fileVersion' ProductVersion='$productVersion', expected $Expected from canflow-app"
    }
    if ($fileVersion -and $ok -notcontains $fileVersion) {
        throw "canflow-rs.exe FileVersion is '$fileVersion', expected $Expected from canflow-app"
    }
    if ($productVersion -and $ok -notcontains $productVersion) {
        throw "canflow-rs.exe ProductVersion is '$productVersion', expected $Expected from canflow-app"
    }
}

$fxc = Find-Fxc
$env:GPUI_FXC_PATH = $fxc
Write-Host "GPUI_FXC_PATH=$fxc"
$crtStatic = '-C target-feature=+crt-static'
if ($env:RUSTFLAGS -and $env:RUSTFLAGS -notmatch 'crt-static') {
    $env:RUSTFLAGS = "$($env:RUSTFLAGS) $crtStatic"
} elseif (-not $env:RUSTFLAGS) {
    $env:RUSTFLAGS = $crtStatic
}

Invoke-Native rustup @('target', 'add', $target)
Push-Location (Join-Path $root 'rust')
try {
    Invoke-Native cargo @(
        'rustc', '--release', '--locked', '--target', $target,
        '-p', 'canflow-app', '--bin', 'canflow',
        '--', '-C', 'strip=symbols'
    )
} finally {
    Pop-Location
}
if (-not (Test-Path -LiteralPath $builtExe)) {
    throw "cargo did not produce $builtExe"
}

$image = Get-PeImage $builtExe
if ($image.Machine -ne 0x8664) {
    throw ("Expected x64 (machine 0x8664), got 0x{0:X}" -f $image.Machine)
}
if ($image.Subsystem -ne 2) {
    throw "Expected the Windows GUI subsystem (2) so the preview does not open a console. Got $($image.Subsystem)."
}
Write-Host ("Imports: " + ($image.Imports -join ', '))

$systemRoot = Join-Path $env:SystemRoot 'System32'
$runtimeNeeded = New-Object System.Collections.Generic.List[string]
foreach ($dll in $image.Imports) {
    $leaf = [System.IO.Path]::GetFileName($dll)
    $lower = $leaf.ToLowerInvariant()
    if ($lower -match '^(api|ext)-ms-') { continue }
    if (Test-VcRuntimeName $leaf) {
        $runtimeNeeded.Add($leaf)
        continue
    }
    $allowed = @(
        'kernel32.dll', 'kernelbase.dll', 'ntdll.dll', 'user32.dll', 'gdi32.dll', 'gdiplus.dll',
        'advapi32.dll', 'shell32.dll', 'ole32.dll', 'oleaut32.dll', 'comdlg32.dll', 'comctl32.dll',
        'combase.dll', 'shlwapi.dll', 'shcore.dll', 'imm32.dll', 'uxtheme.dll', 'dwmapi.dll',
        'd3d11.dll', 'dxgi.dll', 'dcomp.dll', 'dwrite.dll', 'd2d1.dll', 'd3dcompiler_47.dll',
        'windowscodecs.dll', 'propsys.dll', 'userenv.dll', 'version.dll', 'winmm.dll', 'hid.dll',
        'setupapi.dll', 'cfgmgr32.dll', 'powrprof.dll', 'iphlpapi.dll', 'dnsapi.dll', 'mswsock.dll',
        'nsi.dll', 'rpcrt4.dll', 'ws2_32.dll', 'bcrypt.dll', 'bcryptprimitives.dll', 'crypt32.dll',
        'secur32.dll', 'ncrypt.dll', 'wtsapi32.dll', 'netapi32.dll', 'pdh.dll', 'psapi.dll',
        'dbghelp.dll', 'winhttp.dll', 'wininet.dll', 'urlmon.dll', 'oleacc.dll', 'usp10.dll',
        'mpr.dll', 'normaliz.dll', 'ucrtbase.dll', 'msvcrt.dll', 'credui.dll', 'authz.dll',
        'msimg32.dll', 'wintrust.dll', 'cryptbase.dll', 'imm32.dll', 'ninput.dll', 'wldp.dll'
    )
    if ($allowed -contains $lower) { continue }
    $systemDll = Join-Path $systemRoot $leaf
    if (Test-Path -LiteralPath $systemDll) {
        Write-Warning "$leaf is imported from System32 and was not in the explicit allowlist. It is not copied into the zip."
        continue
    }
    throw "canflow-rs.exe imports $leaf, which is not a known Windows DLL. Refusing to ship an incomplete package."
}

if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item -LiteralPath $builtExe -Destination (Join-Path $stage 'canflow-rs.exe')
Copy-Item -LiteralPath (Join-Path $root 'LICENSE.md') -Destination (Join-Path $stage 'LICENSE.md')
Copy-Item -LiteralPath (Join-Path $root 'rust\packaging\README.txt') -Destination (Join-Path $stage 'README.txt')

if ($runtimeNeeded.Count -gt 0) {
    $crtDir = Find-VcCrtDirectory
    if (-not $crtDir) {
        throw "The executable imports $($runtimeNeeded -join ', ') but the x64 VC++ redistributable directory was not found."
    }
    foreach ($name in ($runtimeNeeded | Sort-Object -Unique)) {
        $match = Get-ChildItem -LiteralPath $crtDir -Filter $name | Select-Object -First 1
        if (-not $match) { throw "Missing $name in $crtDir" }
        Copy-Item -LiteralPath $match.FullName -Destination (Join-Path $stage $match.Name)
        Write-Host "Bundled VC runtime $($match.Name)"
    }
}

$sha = $env:GITHUB_SHA
if (-not $sha) {
    $sha = (& git -C $root rev-parse HEAD 2>$null)
    if ($LASTEXITCODE -ne 0 -or -not $sha) { $sha = 'unknown' }
}
$utf8 = New-Object System.Text.UTF8Encoding $false
[System.IO.File]::AppendAllText(
    (Join-Path $stage 'README.txt'),
    "Built from commit: $sha`r`n",
    $utf8
)

$allowedNames = @(
    'canflow-rs.exe', 'license.md', 'readme.txt',
    'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll', 'msvcp140_1.dll', 'msvcp140_2.dll',
    'msvcp140_atomic_wait.dll', 'msvcp140_codecvt_ids.dll', 'concrt140.dll', 'vccorlib140.dll'
)
$staged = Get-ChildItem -LiteralPath $stage -File -Recurse
foreach ($file in $staged) {
    $lowerName = $file.Name.ToLowerInvariant()
    if ($file.Extension -match '^(?i)\.(blf|dbc)$' -or $lowerName -eq 'canflow.exe') {
        throw "Refusing to package $($file.FullName). The GPUI package contains no BLF/DBC and is not CANFlow.exe."
    }
    if ($allowedNames -notcontains $lowerName) {
        throw "Unexpected file in the GPUI package: $($file.Name)"
    }
}
foreach ($required in @('canflow-rs.exe', 'LICENSE.md', 'README.txt')) {
    if (-not (Test-Path -LiteralPath (Join-Path $stage $required))) {
        throw "Package is missing $required"
    }
}

$stagedExe = Join-Path $stage 'canflow-rs.exe'
Assert-PackageVersion $stagedExe $packageVersion
Assert-PreviewExit $stagedExe '--help' 0
Assert-PreviewExit $stagedExe '--version' 0
Assert-PreviewExit $stagedExe '--not-a-real-flag' 2

if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
Compress-Archive -Path $stage -DestinationPath $zipPath -CompressionLevel Optimal

Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [System.IO.Compression.ZipFile]::OpenRead($zipPath)
try {
    $sawExe = $false
    foreach ($entry in $archive.Entries) {
        $name = $entry.FullName.Replace('\', '/')
        if ($name -match '(?i)\.(blf|dbc)$' -or $name -match '(?i)(^|/)CANFlow\.exe$') {
            throw "Zip contains forbidden entry $name"
        }
        if ($name -match '(?i)canflow-rs\.exe$') { $sawExe = $true }
    }
    if (-not $sawExe) { throw 'Zip is missing canflow-rs.exe' }
} finally {
    $archive.Dispose()
}

Write-Host "Wrote $zipPath"
if ($env:GITHUB_STEP_SUMMARY) {
    $dllLine = if ($runtimeNeeded.Count -gt 0) { ($runtimeNeeded | Sort-Object -Unique) -join ', ' } else { 'none (C runtime linked statically)' }
    @"
## CANFlow GPUI Windows package

Formal ``v*`` tags publish this zip as the latest release when the tag matches GPUI version ``$packageVersion``.

- Zip: ``canflow-rs-windows-x86_64.zip``
- Binary: ``canflow-rs.exe``
- Version: ``$packageVersion``
- Commit: ``$sha``
- VC++ DLLs copied into the zip: $dllLine
"@ | Out-File -FilePath $env:GITHUB_STEP_SUMMARY -Append -Encoding utf8
}
