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
    $viewBox = [Windows.Rect]::Parse($svg.svg.viewBox)
    $brush = [Windows.Media.BrushConverter]::new()
    try {
        foreach ($path in $svg.svg.path) {
            $fill = $null
            $pen = $null
            if ($path.fill -ne 'none') {
                $fill = $brush.ConvertFromInvariantString($path.fill)
            }
            $stroke = $path.GetAttribute('stroke')
            if ($stroke -and $stroke -ne 'none') {
                $width = [double]::Parse($path.'stroke-width', [Globalization.CultureInfo]::InvariantCulture)
                $pen = [Windows.Media.Pen]::new($brush.ConvertFromInvariantString($stroke), $width)
                $pen.StartLineCap = [Windows.Media.PenLineCap]::Round
                $pen.EndLineCap = [Windows.Media.PenLineCap]::Round
                $pen.LineJoin = [Windows.Media.PenLineJoin]::Round
            }
            $context.DrawGeometry($fill, $pen, [Windows.Media.Geometry]::Parse($path.d))
        }
    } finally { $context.Close() }
    $sizes = 16,20,24,28,32,40,48,64,128,256
    $offset = 6 + 16 * $sizes.Count
    $icon = [IO.BinaryWriter]::new([IO.File]::Create("$stage\Meridian.ico"))
    try {
        $icon.Write([uint16]0); $icon.Write([uint16]1); $icon.Write([uint16]$sizes.Count)
        foreach ($size in $sizes) {
            $dpi = 96 * $size / $viewBox.Width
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
            if ($size -eq 128) { [IO.File]::WriteAllBytes("$stage\Mark.png", $data.ToArray()) }
            $icon.Write($data.ToArray())
            $icon.BaseStream.Position = $position
            $offset += $data.Length
            $data.Dispose()
        }
    } finally { $icon.Dispose() }
}

# WiX draws the localized label and keyboard focus over these DPI-scaled backgrounds.
function New-ButtonImage($Name, $Color) {
    $visual = [Windows.Media.DrawingVisual]::new()
    $context = $visual.RenderOpen()
    $brush = [Windows.Media.BrushConverter]::new()
    $rect = [Windows.Rect]::new(0,0,136,38)
    $context.DrawRectangle($brush.ConvertFromString('#F5F5F7'), $null, $rect)
    $context.DrawRoundedRectangle($brush.ConvertFromString($Color), $null, $rect, 10, 10)
    if ($Name -eq 'Focus') {
        $ring = [Windows.Media.Pen]::new($brush.ConvertFromString('#B8B8BC'), 1)
        $context.DrawRoundedRectangle($null, $ring, [Windows.Rect]::new(3,3,130,32), 7, 7)
    }
    $context.Close()
    $image = [Windows.Media.Imaging.RenderTargetBitmap]::new(408,114,288,288,[Windows.Media.PixelFormats]::Pbgra32)
    $image.Render($visual)
    $encoder = [Windows.Media.Imaging.PngBitmapEncoder]::new()
    $encoder.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($image))
    $file = [IO.File]::Create("$stage\$Name.png")
    try { $encoder.Save($file) } finally { $file.Dispose() }
}

function Set-ReleaseSignature($Path) {
    if ($CertThumbprint) {
        & $signTool sign /sha1 $CertThumbprint /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $Path
        & $signTool verify /pa $Path
    }
}

function Set-ReleaseBinary($Path) {
    if (!((& $dumpbin /headers $Path) -match '8664 machine')) { throw "Invalid PE: $Path" }
    if ((& $dumpbin /dependents $Path) -match 'VCRUNTIME140.*\.dll|MSVCP140.*\.dll') { throw "Dynamic CRT: $Path" }
    Set-ReleaseSignature $Path
}

$previousPackages = $env:NUGET_PACKAGES
Push-Location $root
try {
    $env:NUGET_PACKAGES = "$work\nuget"
    New-Item -ItemType Directory -Force $cache,$stage,$output | Out-Null
    $sdk = 'wixtoolset.sdk.7.0.1.nupkg'
    Get-Artifact $sdk "https://api.nuget.org/v3-flatcontainer/wixtoolset.sdk/7.0.1/$sdk" '6bc22f2514f0893be3910f9fe8b4db7d38891f1e3ac99acf699d5ee148caa864' | Out-Null
    $bal = 'wixtoolset.bal.wixext.7.0.1.nupkg'
    Get-Artifact $bal "https://api.nuget.org/v3-flatcontainer/wixtoolset.bal.wixext/7.0.1/$bal" 'b86e8c4e708b112ad9df250373158ef33e7857a25c98539260f3970ac57c9543' | Out-Null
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
    New-Item -ItemType Directory -Force "$stage\rules" | Out-Null
    foreach ($entry in $lock.rules.PSObject.Properties) {
        $name = $entry.Name
        $rule = $entry.Value
        if ($name -cnotmatch '^[a-z0-9][a-z0-9@!-]*\.mrs$') { throw "Invalid rule filename: $name" }
        $source = Get-Artifact "rules-$name" $rule.url $rule.sha256
        if ((Get-Item -LiteralPath $source).Length -gt 8MB) { throw "Oversize rule: $name" }
        Copy-Item -LiteralPath $source -Destination "$stage\rules\$name"
        Assert-Digest "$stage\rules\$name" $rule.sha256
    }
    New-MeridianIcon
    New-ButtonImage Primary '#1D1D1F'
    New-ButtonImage Focus '#1D1D1F'
    New-ButtonImage Hover '#323236'
    New-ButtonImage Pressed '#101012'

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
    # GPUI loads icon group 1 from the executable, including on direct Burn launches.
    $rc = Get-ChildItem "$programs\Windows Kits\10\bin\*\x64\rc.exe" |
        Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
    if (!$rc) { throw 'Windows SDK resource compiler required' }
    # Include the icon digest in the linker argument so Cargo relinks after artwork edits.
    $resource = "Meridian-$((Get-FileHash -LiteralPath "$stage\Meridian.ico").Hash).res"
    Push-Location $stage
    try {
        '1 ICON "Meridian.ico"' | Set-Content -LiteralPath Meridian.rc -Encoding ascii
        & $rc /nologo /fo $resource Meridian.rc
    } finally { Pop-Location }
    cargo build --release --locked -p mihomo-service -p mihomo-ctl -p mihomo-provision
    cargo rustc --release --locked -p mihomo-app --bin mihomo-app -- -C "link-arg=$stage\$resource"
    foreach ($name in 'mihomo-app.exe','mihomo-service.exe','mihomo-ctl.exe','mihomo-provision.exe') {
        Copy-Item -LiteralPath "$($metadata.target_directory)\release\$name" -Destination $stage
        Set-ReleaseBinary "$stage\$name"
    }
    $icon = [System.Drawing.Icon]::ExtractIcon("$stage\mihomo-app.exe", -1, 32)
    if (!$icon) { throw 'Missing Meridian window icon (resource ID 1) in mihomo-app.exe' }
    $icon.Dispose()
    foreach ($feature in 'msi','burn') {
        cargo rustc --release --locked -p mihomo-platform --features $feature --crate-type cdylib
        $dll = if ($feature -eq 'msi') { 'mihomo_platform.dll' } else { 'Meridian.BAFunctions.dll' }
        Copy-Item -LiteralPath "$($metadata.target_directory)\release\mihomo_platform.dll" -Destination "$stage\$dll"
        $entry = if ($feature -eq 'msi') { 'MeridianTransaction' } else { 'BAFunctionsCreate' }
        if (!((& $dumpbin /exports "$stage\$dll") -match $entry)) { throw "Missing export: $entry" }
        Set-ReleaseBinary "$stage\$dll"
    }
    Push-Location "$installer\package"
    try {
        dotnet build Meridian.wixproj -c Release --no-incremental "-p:MeridianVersion=$version"
    } finally { Pop-Location }
    $msi = "$output\Meridian-$version-win-x64.msi"
    Set-ReleaseSignature $msi
    Push-Location "$installer\bundle"
    try {
        dotnet build Meridian.wixproj -c Release --no-incremental "-p:MeridianVersion=$version"
    } finally { Pop-Location }
    $setup = "$output\Meridian-$version-win-x64-Setup.exe"
    if ($CertThumbprint) {
        $wix = "$env:NUGET_PACKAGES\wixtoolset.sdk\7.0.1\tools\net8.0\wix.dll"
        $engine = "$stage\Engine.exe"
        dotnet $wix burn detach $setup -engine $engine -acceptEula wix7
        Set-ReleaseSignature $engine
        dotnet $wix burn reattach $setup -engine $engine -o "$stage\Setup.exe" -acceptEula wix7
        Set-ReleaseSignature "$stage\Setup.exe"
        Copy-Item -LiteralPath "$stage\Setup.exe" -Destination $setup
    }
    $sums = foreach ($path in $msi,$setup) {
        $hash = (Get-FileHash -LiteralPath $path).Hash.ToLowerInvariant()
        Write-Host "$path  $hash"
        "$hash  $(Split-Path $path -Leaf)"
    }
    $sums | Set-Content "$output\SHA256SUMS" -Encoding ascii
} finally {
    $env:NUGET_PACKAGES = $previousPackages
    Pop-Location
}
