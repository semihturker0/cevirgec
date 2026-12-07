# Builds the Windows installer with Inno Setup 6.
#
#   ./packaging/windows/build-installer.ps1 -Version 0.5.0 -Name cevirgec-v0.5.0-windows-x64-setup
#
# Expects target/release/cevirgec.exe (cargo build --release). Collects it
# with the license files in a staging folder, then writes <Name>.exe next to
# this script. Used by both CI workflows; also works on a developer machine
# that has Inno Setup.
param(
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $Name
)
$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot/../.."

# The same files the zip carries: the app, its license, and the licenses of
# what is built into it (fonts: OFL; built-in term pack: CC BY-SA).
$stage = Join-Path $PSScriptRoot "stage"
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory $stage | Out-Null
Copy-Item "$root/target/release/cevirgec.exe", "$root/LICENSE", "$root/README.md", "$root/packs/ATTRIBUTION.md" $stage
Copy-Item "$root/crates/cevirgec-app/ui/fonts/*-OFL.txt" $stage

# Inno Setup comes with GitHub's Windows images; install it if it does not.
$iscc = (Get-Command iscc.exe -ErrorAction SilentlyContinue).Source
if (-not $iscc) {
    $iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
}
if (-not (Test-Path $iscc)) {
    choco install innosetup -y --no-progress
    $iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
}

# File version information takes numbers only: "0.5.0-rc1" -> "0.5.0".
$numeric = $Version -replace '-.*$', ''
& $iscc /Q "/DAppVersion=$Version" "/DNumericVersion=$numeric" "/DOutputName=$Name" "/DStageDir=$stage" "$PSScriptRoot/cevirgec.iss"
if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed ($LASTEXITCODE)" }
Remove-Item -Recurse -Force $stage
