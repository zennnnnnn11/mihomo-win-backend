[CmdletBinding()]
param(
    [switch]$SkipVisual
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($env:MIHOMO_VM_OS_TESTS) {
    throw 'MIHOMO_VM_OS_TESTS is set. Check-All.ps1 is for host-safe verification only (W-005).'
}

$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
$previousRustdocFlags = $env:RUSTDOCFLAGS
try {
    function Invoke-Gate {
        param(
            [string]$Title,
            [scriptblock]$Action
        )
        Write-Host "==> $Title" -ForegroundColor Cyan
        & $Action
        if ($LASTEXITCODE -ne 0) {
            throw "Gate failed ($LASTEXITCODE): $Title"
        }
    }

    Invoke-Gate 'Outbound generator check' { python crates/outbound/tools/generate.py --check }
    Invoke-Gate 'Workspace formatting' { cargo fmt --all -- --check }
    Invoke-Gate 'Workspace clippy (-D warnings)' { cargo clippy --workspace --all-targets -- -D warnings }
    Invoke-Gate 'App visual-tests clippy (-D warnings)' { cargo clippy -p mihomo-app --all-targets --features visual-tests -- -D warnings }
    Invoke-Gate 'Workspace tests (--locked, host-safe)' { cargo test --workspace --locked }
    if (-not $SkipVisual) {
        Invoke-Gate 'App D3D11 visual tests' { cargo test -p mihomo-app --features visual-tests }
    }
    Invoke-Gate 'Workspace rustdoc (-D warnings)' {
        $env:RUSTDOCFLAGS = '-D warnings'
        cargo doc --workspace --no-deps
    }
    Invoke-Gate 'Git whitespace check' { git diff --check }

    Write-Host 'All host-safe gates passed.' -ForegroundColor Green
} finally {
    if ($null -eq $previousRustdocFlags) {
        Remove-Item Env:RUSTDOCFLAGS -ErrorAction SilentlyContinue
    } else {
        $env:RUSTDOCFLAGS = $previousRustdocFlags
    }
    Pop-Location
}
