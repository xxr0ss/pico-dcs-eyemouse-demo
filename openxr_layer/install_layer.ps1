$jsonPath = Join-Path $PSScriptRoot "XR_APILAYER_PICO_dcs_eye_mouse.json"
$regPath = "HKCU:\SOFTWARE\Khronos\OpenXR\1\ApiLayers\Implicit"
if (-not (Test-Path $regPath)) {
    New-Item -Path $regPath -Force | Out-Null
}
New-ItemProperty -Path $regPath -Name $jsonPath -Value 0 -PropertyType DWord -Force | Out-Null
Write-Host "[OK] Registered OpenXR API Layer (HKCU, no admin needed):"
Write-Host "     $jsonPath = 0 (ENABLED)"
