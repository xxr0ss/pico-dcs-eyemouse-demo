param(
    [string]$DcsProfilePath = ""
)

$ErrorActionPreference = "Stop"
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

$removed = 0
foreach ($profile in $targets) {
    $dst = Join-Path $profile "Scripts\Hooks\pico-eyemouse-cockpit.lua"
    if (Test-Path $dst) {
        Remove-Item -Path $dst -Force
        Write-Host "[OK] Removed DCS Lua hook: $dst"
        $removed++
    }
}

if ($removed -eq 0) {
    Write-Host "[INFO] No installed pico-eyemouse-cockpit.lua hook found."
}
