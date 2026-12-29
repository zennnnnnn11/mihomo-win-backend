#Requires -Version 7.4
[CmdletBinding()]
param([ValidatePattern('^[0-9A-Fa-f]{40}$')][string]$CertThumbprint)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = Split-Path $PSScriptRoot
$work = "$root\target\installer"
$cache = "$work\cache"
$stage = "$work\stage"
$output = "$work\release"
$installer = "$root\installer"
$lock = Get-Content "$installer\artifacts.lock.json" -Raw | ConvertFrom-Json

function Assert-Digest($Path, $Digest) {
    if ($Digest -notmatch '^[0-9a-f]{64}$' -or (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Digest) {
        throw "SHA-256 mismatch: $Path"
    }
}

function Get-Artifact($Name, $Url, $Digest) {
    $path = Join-Path $cache $Name
    if (!(Test-Path -LiteralPath $path)) {
        $tmp = "$path.$PID.tmp"
        try {
            Invoke-WebRequest -Uri $Url -Headers @{ Accept = 'application/octet-stream' } -OutFile $tmp
            Assert-Digest $tmp $Digest
            Move-Item -LiteralPath $tmp -Destination $path
        } finally {
            if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp }
        }
    }
    Assert-Digest $path $Digest
    return $path
}

# Render the SVG mark at each native icon size.
function New-MeridianIcon {
    Add-Type -AssemblyName PresentationCore, WindowsBase
    [xml]$svg = Get-Content "$installer\branding\Meridian.svg" -Raw
    $visual = [Windows.Media.DrawingVisual]::new()
    $context = $visual.RenderOpen()
    $ink = [Windows.Media.BrushConverter]::new().ConvertFromString($svg.svg.path.fill)
    $context.DrawGeometry($ink, $null, [Windows.Media.Geometry]::Parse($svg.svg.path.d))
    foreach ($dot in $svg.svg.g.circle) {
        $context.DrawEllipse([Windows.Media.Brushes]::White, $null, [Windows.Point]::new($dot.cx,$dot.cy), $dot.r, $dot.r)
    }
    $context.Close()
    $sizes = 16,20,24,32,40,48,64,128,256
    $offset = 6 + 16 * $sizes.Count
    $icon = [IO.BinaryWriter]::new([IO.File]::Create("$stage\Meridian.ico"))
    try {
        $icon.Write([uint16]0); $icon.Write([uint16]1); $icon.Write([uint16]$sizes.Count)
        foreach ($size in $sizes) {
            $dpi = 96 * $size / 64
            $image = [Windows.Media.Imaging.RenderTargetBitmap]::new($size,$size,$dpi,$dpi,[Windows.Media.PixelFormats]::Pbgra32)
            $image.Render($visual)
            $encoder = [Windows.Media.Imaging.PngBitmapEncoder]::new()
            $encoder.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($image))
            $data = [IO.MemoryStream]::new()
            $encoder.Save($data)
            $icon.Write([int]($size % 256 * 257))
            $icon.Write([uint16]1); $icon.Write([uint16]32)
            $icon.Write([int]$data.Length); $icon.Write([int]$offset)
            $position = $icon.BaseStream.Position
            $icon.BaseStream.Position = $offset
            $icon.Write($data.ToArray())
            $icon.BaseStream.Position = $position
            $offset += $data.Length
            $data.Dispose()
        }
    } finally { $icon.Dispose() }
}

function Set-ReleaseSignature($Path) {
    if ($CertThumbprint) {
        & $signTool sign /sha1 $CertThumbprint /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $Path
        & $signTool verify /pa $Path
    }
}

$previousPackages = $env:NUGET_PACKAGES
Push-Location $root
try {
    $env:NUGET_PACKAGES = "$work\nuget"
    New-Item -ItemType Directory -Force $cache,$stage,$output | Out-Null
    $sdk = 'wixtoolset.sdk.7.0.1.nupkg'
    Get-Artifact $sdk "https://api.nuget.org/v3-flatcontainer/wixtoolset.sdk/7.0.1/$sdk" '6bc22f2514f0893be3910f9fe8b4db7d38891f1e3ac99acf699d5ee148caa864' | Out-Null
    $archive = Get-Artifact 'mihomo.zip' $lock.core.url $lock.core.archive_sha256
    $country = Get-Artifact 'country.mmdb' $lock.country.url $lock.country.sha256
    $zip = [IO.Compression.ZipFile]::OpenRead($archive)
    try {
        if ($zip.Entries.Count -ne 1 -or $zip.Entries[0].FullName -cne $lock.core.member) { throw 'Unexpected kernel archive layout' }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($zip.Entries[0], "$stage\mihomo.exe", $true)
    } finally { $zip.Dispose() }
    Assert-Digest "$stage\mihomo.exe" $lock.core.sha256
    Copy-Item -LiteralPath $country -Destination "$stage\Country.mmdb"
    Assert-Digest "$stage\Country.mmdb" $lock.country.sha256
    New-MeridianIcon

    $programs = [Environment]::GetFolderPath('ProgramFilesX86')
    $vswhere = "$programs\Microsoft Visual Studio\Installer\vswhere.exe"
    $dumpbin = & $vswhere -latest -products '*' -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe' | Select-Object -First 1
    if (!$dumpbin) { throw 'MSVC x64 dumpbin required' }
    if ($CertThumbprint) {
        $signTool = Get-ChildItem "$programs\Windows Kits\10\bin\*\x64\signtool.exe" |
            Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
        if (!$signTool) { throw 'Windows SDK SignTool required' }
    }
    $metadata = cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json
    $version = ($metadata.packages | Where-Object name -eq 'mihomo-app').version
    if ($version -notmatch '^\d+\.\d+\.\d+$') { throw 'MSI requires a three-part release version' }
    cargo build --release --locked -p mihomo-app -p mihomo-service -p mihomo-ctl -p mihomo-provision
    cargo rustc --release --locked -p mihomo-platform --features msi --crate-type cdylib
    foreach ($name in 'mihomo-app.exe','mihomo-service.exe','mihomo-ctl.exe','mihomo-provision.exe','mihomo_platform.dll') {
        $path = "$stage\$name"
        Copy-Item -LiteralPath "$($metadata.target_directory)\release\$name" -Destination $path
        if (!((& $dumpbin /headers $path) -match '8664 machine')) { throw "Invalid PE: $name" }
        if ((& $dumpbin /dependents $path) -match 'VCRUNTIME140.*\.dll|MSVCP140.*\.dll') { throw "Dynamic CRT: $name" }
        Set-ReleaseSignature $path
    }
    Push-Location "$installer\package"
    try {
        dotnet build Meridian.wixproj -c Release --no-incremental "-p:MeridianVersion=$version"
    } finally { Pop-Location }
    $msi = "$output\Meridian-$version-win-x64.msi"
    Set-ReleaseSignature $msi
    $hash = (Get-FileHash -LiteralPath $msi).Hash.ToLowerInvariant()
    "$hash  $(Split-Path $msi -Leaf)" | Set-Content "$output\SHA256SUMS" -Encoding ascii
    Write-Host "$msi  $hash"
} finally {
    $env:NUGET_PACKAGES = $previousPackages
    Pop-Location
}
