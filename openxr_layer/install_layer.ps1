$jsonPath = Join-Path $PSScriptRoot "XR_APILAYER_PICO_dcs_gaze.json"
$legacyJsonPath = Join-Path $PSScriptRoot "XR_APILAYER_PICO_dcs_eye_mouse.json"
$regPath = "HKCU:\SOFTWARE\Khronos\OpenXR\1\ApiLayers\Implicit"
if (-not (Test-Path $regPath)) {
    New-Item -Path $regPath -Force | Out-Null
}
# Clean up legacy pre-rename registration if present so no duplicate layer loads
Remove-ItemProperty -Path $regPath -Name $legacyJsonPath -ErrorAction SilentlyContinue
New-ItemProperty -Path $regPath -Name $jsonPath -Value 0 -PropertyType DWord -Force | Out-Null
Write-Host "[OK] Registered OpenXR API Layer (HKCU, no admin needed):"
Write-Host "     $jsonPath = 0 (ENABLED)"
