param(
    [string]$DcsProfilePath = ""
)

$ErrorActionPreference = "Stop"
$src = Join-Path $PSScriptRoot "pico-dcs-gaze-cockpit.lua"
if (-not (Test-Path $src)) {
    throw "Hook script not found: $src"
}

$targets = @()
if ($DcsProfilePath -ne "") {
    $targets += $DcsProfilePath
} else {
    $savedGames = Join-Path $env:USERPROFILE "Saved Games"
    foreach ($name in @("DCS", "DCS.openbeta")) {
        $dir = Join-Path $savedGames $name
        if (Test-Path $dir) {
            $targets += $dir
        }
    }
}

if ($targets.Count -eq 0) {
    throw "No DCS Saved Games profile found under $env:USERPROFILE\Saved Games. Pass -DcsProfilePath explicitly."
}

foreach ($profile in $targets) {
    $hooksDir = Join-Path $profile "Scripts\Hooks"
    New-Item -ItemType Directory -Path $hooksDir -Force | Out-Null
    $legacyDst = Join-Path $hooksDir "pico-eyemouse-cockpit.lua"
    if (Test-Path $legacyDst) {
        Remove-Item -Path $legacyDst -Force
    }
    $dst = Join-Path $hooksDir "pico-dcs-gaze-cockpit.lua"
    Copy-Item -Path $src -Destination $dst -Force
    Write-Host "[OK] Installed DCS Lua hook -> $dst"
}
