$jsonPath = Join-Path $PSScriptRoot "XR_APILAYER_PICO_dcs_eye_mouse.json"
$regPath = "HKCU:\SOFTWARE\Khronos\OpenXR\1\ApiLayers\Implicit"
if (Test-Path $regPath) {
    Remove-ItemProperty -Path $regPath -Name $jsonPath -ErrorAction SilentlyContinue
}
Write-Host "[OK] Unregistered OpenXR API Layer: $jsonPath"
