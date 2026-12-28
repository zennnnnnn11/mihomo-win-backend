#requires -Version 5.1
# Run from an elevated Hyper-V management session. The host never runs the harness.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [System.Management.Automation.PSCredential] $Credential,
    [switch] $Release
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$vm = Get-VM -Name 'mihomo'
if ($vm.State -ne 'Running') { throw 'Start the isolated mihomo guest first.' }

$root = Split-Path -Parent $PSScriptRoot
$build = if ($Release) { 'release' } else { 'debug' }
$files = @(
    "target\$build\mihomo-service.exe"
    "target\$build\mihomo-ctl.exe"
    'target\mihomo-m5-vm-tests.exe'
) | ForEach-Object { Get-Item -LiteralPath (Join-Path $root $_) }
$session = New-PSSession -VMId $vm.Id -Credential $Credential
try {
    Invoke-Command -Session $session -ScriptBlock {
        $ErrorActionPreference = 'Stop'
        if ([Environment]::MachineName -ne 'DESKTOP-1RDAL33' -or
            [Diagnostics.Process]::GetCurrentProcess().SessionId -ne 0) {
            throw 'Unexpected guest or session.'
        }
        $principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
        if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
            throw 'The guest account must be an elevated administrator.'
        }
        $dir = Get-Item -LiteralPath 'C:\mihomo-test'
        if (-not $dir.PSIsContainer -or ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Expected the protected M4 fixture directory.'
        }
        if (-not (Test-Path -LiteralPath 'C:\mihomo-test\mihomo.exe' -PathType Leaf)) {
            throw 'Missing the M4 pinned core.'
        }
        foreach ($name in 'mihomo-ctl.exe','mihomo-service.exe','mihomo-m5-vm-tests.exe') {
            $path = Join-Path $dir.FullName $name
            if ((Test-Path -LiteralPath $path) -and
                ((Get-Item -LiteralPath $path).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                throw "Refusing a linked destination $name"
            }
        }
    }
    foreach ($file in $files) {
        Copy-Item -LiteralPath $file.FullName -Destination 'C:\mihomo-test\' -ToSession $session -Force
    }
    Invoke-Command -Session $session -ScriptBlock {
        $ErrorActionPreference = 'Stop'
        if ([Environment]::MachineName -ne 'DESKTOP-1RDAL33') { throw 'Wrong guest.' }
        foreach ($name in 'mihomo-ctl.exe','mihomo-service.exe','mihomo-m5-vm-tests.exe') {
            $file = Get-Item -LiteralPath "C:\mihomo-test\$name"
            if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                throw "Refusing to reset ACLs on $name"
            }
            & "$env:SystemRoot\System32\icacls.exe" $file.FullName /reset /Q
            if ($LASTEXITCODE -ne 0) { throw "Cannot restore inherited ACLs for $name" }
        }
        $env:MIHOMO_VM_OS_TESTS = '1'
        # PS 5.1 can turn native stderr into a terminating remoting error.
        # Forward text on the output stream until Rust has finished unwinding.
        $previous = $ErrorActionPreference
        try {
            $ErrorActionPreference = 'Continue'
            & 'C:\mihomo-test\mihomo-m5-vm-tests.exe' --ignored --exact full_stack_windows_guest --test-threads=1 --nocapture 2>&1 |
                ForEach-Object { [string]$_ }
        } finally {
            $ErrorActionPreference = $previous
        }
        if ($LASTEXITCODE -ne 0) { throw "M5 guest test failed with exit code $LASTEXITCODE" }
    }
}
finally {
    Remove-PSSession -Session $session
}
