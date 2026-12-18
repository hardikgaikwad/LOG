# Builds the shareable LOG zip: one exe that needs nothing but Windows 10/11 itself.
#
#   powershell -ExecutionPolicy Bypass -File scripts\package.ps1
#
# Output: dist\LOG-<version>-windows-x64.zip and its .sha256 file.
param([string]$TargetDir = "")

$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$cargo = Join-Path $cargoHome "bin\cargo.exe"
if (-not (Test-Path $cargo)) { $cargo = "cargo" }
if (-not $TargetDir) { $TargetDir = Join-Path $root "target" }

Push-Location $root
$savedFlags = $env:CARGO_ENCODED_RUSTFLAGS
$savedTarget = $env:CARGO_TARGET_DIR
try {
    # Link the C runtime in, and keep this PC's user name and folders out of the exe.
    $env:CARGO_TARGET_DIR = $TargetDir
    $env:CARGO_ENCODED_RUSTFLAGS = @(
        "-Ctarget-feature=+crt-static",
        "--remap-path-prefix=$cargoHome=cargo",
        "--remap-path-prefix=$root=timelog",
        "--remap-path-prefix=$TargetDir=target"
    ) -join [char]0x1f

    # cargo reports progress on stderr, which Windows PowerShell treats as an error.
    $ErrorActionPreference = "Continue"
    cmd /c "`"$cargo`" build --release --locked 2>&1"
    $code = $LASTEXITCODE
    $metaText = cmd /c "`"$cargo`" metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-gnu 2>nul"
    $treeText = cmd /c "`"$cargo`" tree --locked --target x86_64-pc-windows-gnu --edges normal --prefix none 2>nul"
    $ErrorActionPreference = "Stop"
    if ($code -ne 0) { throw "cargo build failed ($code)" }

    $meta = ($metaText -join "`n") | ConvertFrom-Json
    $version = ($meta.packages | Where-Object name -eq "timelog").version
    $exe = Join-Path $TargetDir "release\timelog.exe"

    # Refuse to ship an exe that leaks local paths.
    $text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($exe))
    foreach ($needle in @($env:USERPROFILE, $root)) {
        if ($text.Contains($needle) -or $text.Contains($needle.Replace('\', '/'))) { throw "the exe still contains a local path" }
    }

    if ([Diagnostics.FileVersionInfo]::GetVersionInfo($exe).ProductName -ne "LOG") { throw "the exe has no icon or name; is windres installed?" }

    $name = "LOG-$version-windows-x64"
    $dist = Join-Path $root "dist"
    $stage = Join-Path $dist $name
    New-Item -ItemType Directory -Force $stage | Out-Null
    Get-ChildItem $stage -Filter "*.exe" | Remove-Item
    $shipped = "LOG-$version.exe"
    Copy-Item $exe (Join-Path $stage $shipped) -Force
    $readme = [IO.File]::ReadAllText((Join-Path $PSScriptRoot "README-bundle.txt")).Replace("LOG.exe", $shipped)
    [IO.File]::WriteAllText((Join-Path $stage "README.txt"), $readme)
    if (Test-Path (Join-Path $root "LICENSE")) { Copy-Item (Join-Path $root "LICENSE") (Join-Path $stage "LICENSE.txt") -Force }

    # The libraries' licences ask for their notices to travel with the exe.
    $used = $treeText | ForEach-Object { $p = $_ -split ' '; "$($p[0]) $($p[1])" } | Sort-Object -Unique
    $notices = New-Object Text.StringBuilder
    [void]$notices.AppendLine("LOG includes the open-source libraries below, under their own licences.")
    foreach ($pkg in ($meta.packages | Sort-Object name, version)) {
        if ($pkg.name -eq "timelog" -or $used -notcontains "$($pkg.name) v$($pkg.version)") { continue }
        [void]$notices.AppendLine("`r`n" + ("=" * 78) + "`r`n$($pkg.name) $($pkg.version)  -  $($pkg.license)  -  $($pkg.repository)")
        Get-ChildItem (Split-Path $pkg.manifest_path) -File | Where-Object Name -match '^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)' | ForEach-Object {
            [void]$notices.AppendLine("`r`n--- $($_.Name)`r`n" + [IO.File]::ReadAllText($_.FullName))
        }
    }
    [IO.File]::WriteAllText((Join-Path $stage "THIRD-PARTY-LICENSES.txt"), $notices.ToString(), (New-Object Text.UTF8Encoding $false))

    $zip = Join-Path $dist "$name.zip"
    Compress-Archive -Path $stage -DestinationPath $zip -Force
    $hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
    [IO.File]::WriteAllText("$zip.sha256", "$hash  $name.zip`n")
    "Packaged $zip ({0:N1} MB)" -f ((Get-Item $zip).Length / 1MB)
    "SHA-256  $hash"
}
finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $savedFlags
    $env:CARGO_TARGET_DIR = $savedTarget
    Pop-Location
}
