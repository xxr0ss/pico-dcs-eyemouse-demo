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
    foreach ($fileName in @("pico-dcs-gaze-cockpit.lua", "pico-eyemouse-cockpit.lua")) {
        $dst = Join-Path $profile "Scripts\Hooks\$fileName"
        if (Test-Path $dst) {
            Remove-Item -Path $dst -Force
            Write-Host "[OK] Removed DCS Lua hook: $dst"
            $removed++
        }
    }
}

if ($removed -eq 0) {
    Write-Host "[INFO] No installed pico-dcs-gaze-cockpit.lua hook found."
}
