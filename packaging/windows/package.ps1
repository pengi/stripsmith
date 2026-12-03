# Builds Windows packages of stripsmith into dist/.
#
# Usage: pwsh packaging/windows/package.ps1 "<formats>" <version> <target>
#   formats  space-separated list of msi, zip
#   version  semantic version, equal to [workspace.package] version
#   target   Rust target triple of the release build
#
# Expects, relative to the repository root:
#   target/<target>/release/{stripsmith,stripsmith-gui,stripsmith-mcp}.exe
#       from `cargo build --release --locked --target <target>`
#   THIRD-PARTY-LICENSES.html
#       from `cargo about generate --locked --fail --target <target> -o THIRD-PARTY-LICENSES.html about.hbs`
#   assets/icon/stripsmith.ico
#
# msi needs WiX Toolset v5 (`wix` on PATH) with the extension
# WixToolset.UI.wixext in the global extension cache:
#   dotnet tool install --global wix --version 5.0.2
#   wix extension add --global WixToolset.UI.wixext/5.0.2

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Fail([string]$Message) {
    [Console]::Error.WriteLine($Message)
    exit 1
}

# Runs a native command and fails on a non-zero exit code.
function Invoke-Native([string]$Command, [string[]]$Arguments) {
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        Fail "[package error]: Command failed with exit code ${LASTEXITCODE}: $Command $($Arguments -join ' ')"
    }
}

# Returns `text` as an RTF document in a monospaced font, for the licence
# dialog of the installer.
function ConvertTo-Rtf([string]$Text) {
    $sb = [System.Text.StringBuilder]::new()
    [void]$sb.Append('{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\fmodern Consolas;}}\f0\fs16' + "`n")
    foreach ($line in ($Text -replace "`r", '') -split "`n") {
        foreach ($c in $line.ToCharArray()) {
            $code = [int]$c
            if ($c -eq '\' -or $c -eq '{' -or $c -eq '}') {
                [void]$sb.Append('\').Append($c)
            } elseif ($code -gt 126) {
                # \uN takes a signed 16-bit value; `?` is the fallback for
                # readers without Unicode support.
                if ($code -gt 32767) { $code -= 65536 }
                [void]$sb.Append("\u$code?")
            } else {
                [void]$sb.Append($c)
            }
        }
        [void]$sb.Append("\par`n")
    }
    [void]$sb.Append('}')
    return $sb.ToString()
}

# Returns `name` as a WiX identifier: letters, digits, `_` and `.`, at most
# 72 characters.
function ConvertTo-WixId([string]$Prefix, [string]$Name) {
    $id = $Prefix + ($Name -replace '[^A-Za-z0-9_.]', '_')
    if ($id.Length -gt 72) {
        Fail "[package error]: File name too long for WiX identifier: ``$Name``"
    }
    return $id
}

if ($args.Count -ne 3) {
    Fail '[usage error]: Expected 3 arguments: "<formats>" <version> <target>'
}
$formats = @(([string]$args[0]).Split(' ', [StringSplitOptions]::RemoveEmptyEntries))
$version = [string]$args[1]
$target = [string]$args[2]

$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
Set-Location $root

$bins = @('stripsmith', 'stripsmith-gui', 'stripsmith-mcp')
$bindir = Join-Path $root "target/$target/release"
$icon = Join-Path $root 'assets/icon/stripsmith.ico'

foreach ($f in $formats) {
    if ($f -notin @('msi', 'zip')) {
        Fail "[package error]: Unknown format ``$f``"
    }
}

# The executables carry the version from Cargo.toml, the package names the
# version from the argument; a mismatch would publish files with different
# versions.
$pkgid = (& cargo pkgid --offline -p stripsmith-gui)
if ($LASTEXITCODE -ne 0) {
    Fail '[package error]: Cannot read package ID of `stripsmith-gui`'
}
$cargoVersion = ($pkgid -split '[#@]')[-1]
if ($cargoVersion -ne $version) {
    Fail "[package error]: Version mismatch, argument ``$version``, Cargo.toml ``$cargoVersion``"
}

# Architecture name of the package (as in the Linux tarball) and of WiX.
switch ($target) {
    'x86_64-pc-windows-msvc' { $arch = 'x86_64'; $wixArch = 'x64' }
    'aarch64-pc-windows-msvc' { $arch = 'aarch64'; $wixArch = 'arm64' }
    default { Fail "[package error]: Unsupported target ``$target``" }
}

foreach ($b in $bins) {
    if (-not (Test-Path -PathType Leaf (Join-Path $bindir "$b.exe"))) {
        Fail "[package error]: Missing binary ``target/$target/release/$b.exe``"
    }
}
foreach ($f in @('THIRD-PARTY-LICENSES.html', 'LICENSE', 'README.md', 'assets/icon/stripsmith.ico')) {
    if (-not (Test-Path -PathType Leaf (Join-Path $root $f))) {
        Fail "[package error]: Missing ``$f``"
    }
}

# Staged package contents, laid out as in the zip. LICENSE gets an
# extension so that Explorer opens it.
$name = "stripsmith-$version-windows-$arch"
$work = Join-Path $root 'target/stripsmith-windows'
$stage = Join-Path $work $name
if (Test-Path $work) {
    Remove-Item -Recurse -Force $work
}
New-Item -ItemType Directory -Force (Join-Path $stage 'licenses') | Out-Null
foreach ($b in $bins) {
    Copy-Item (Join-Path $bindir "$b.exe") $stage
}
Copy-Item (Join-Path $root 'LICENSE') (Join-Path $stage 'LICENSE.txt')
Copy-Item (Join-Path $root 'THIRD-PARTY-LICENSES.html') $stage
Copy-Item (Join-Path $root 'README.md') $stage
Copy-Item (Join-Path $root 'licenses/*') (Join-Path $stage 'licenses')

$dist = Join-Path $root 'dist'
New-Item -ItemType Directory -Force $dist | Out-Null

foreach ($f in $formats) {
    switch ($f) {
        'zip' {
            $zip = Join-Path $dist "$name.zip"
            if (Test-Path $zip) {
                Remove-Item -Force $zip
            }
            # .NET writes `/` separators; the archive holds one top-level
            # directory, $name.
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            [System.IO.Compression.ZipFile]::CreateFromDirectory(
                $stage, $zip, [System.IO.Compression.CompressionLevel]::Optimal, $true)
        }
        'msi' {
            if (-not (Get-Command wix -ErrorAction SilentlyContinue)) {
                Fail '[package error]: Missing `wix` on PATH, WiX Toolset v5 required'
            }
            # MSI versions are numeric major.minor.build with major and minor
            # up to 255 and build up to 65535. Pre-release and build metadata
            # are dropped: 0.1.0-rc.1 becomes 0.1.0.
            $core = ($version -split '[-+]')[0]
            $parts = @($core.Split('.') | ForEach-Object { [int]$_ })
            if ($parts.Count -ne 3 -or $parts[0] -gt 255 -or $parts[1] -gt 255 -or $parts[2] -gt 65535) {
                Fail "[package error]: Invalid MSI version ``$core``, expected major and minor up to 255, patch up to 65535"
            }

            $msiWork = Join-Path $work 'msi'
            New-Item -ItemType Directory -Force $msiWork | Out-Null
            $rtf = Join-Path $msiWork 'LICENSE.rtf'
            $licenseText = Get-Content -Raw -Encoding utf8 (Join-Path $root 'LICENSE')
            Set-Content -NoNewline -Encoding ascii -Path $rtf -Value (ConvertTo-Rtf $licenseText)

            # Component group `Documents`: every staged file besides the
            # executables, so a new file in licenses/ needs no change here.
            $xml = [System.Text.StringBuilder]::new()
            [void]$xml.Append("<?xml version=`"1.0`" encoding=`"UTF-8`"?>`n")
            [void]$xml.Append("<Wix xmlns=`"http://wixtoolset.org/schemas/v4/wxs`">`n  <Fragment>`n")
            [void]$xml.Append("    <ComponentGroup Id=`"Documents`">`n")
            $docs = @(Get-ChildItem -File $stage | Where-Object { $_.Extension -ne '.exe' } |
                    ForEach-Object { @{ File = $_; Dir = 'INSTALLFOLDER'; Prefix = 'Doc_' } })
            $docs += @(Get-ChildItem -File (Join-Path $stage 'licenses') |
                    ForEach-Object { @{ File = $_; Dir = 'LICENSESFOLDER'; Prefix = 'Lic_' } })
            foreach ($d in $docs) {
                $id = ConvertTo-WixId $d.Prefix $d.File.Name
                $src = [System.Security.SecurityElement]::Escape($d.File.FullName)
                [void]$xml.Append("      <Component Id=`"$id`" Directory=`"$($d.Dir)`">`n")
                [void]$xml.Append("        <File Id=`"$id`" Source=`"$src`" KeyPath=`"yes`" />`n")
                [void]$xml.Append("      </Component>`n")
            }
            [void]$xml.Append("    </ComponentGroup>`n  </Fragment>`n</Wix>`n")
            $fragment = Join-Path $msiWork 'documents.wxs'
            Set-Content -NoNewline -Encoding utf8 -Path $fragment -Value $xml.ToString()

            # Built outside dist/ so that the .wixpdb next to the MSI is not
            # published.
            $msi = Join-Path $msiWork "$name.msi"
            Invoke-Native wix @(
                'build', '-arch', $wixArch,
                '-ext', 'WixToolset.UI.wixext',
                '-d', "Version=$version",
                '-d', "ProductVersion=$core",
                '-d', "StageDir=$stage",
                '-d', "IconFile=$icon",
                '-d', "LicenseRtf=$rtf",
                '-o', $msi,
                (Join-Path $root 'packaging/windows/stripsmith.wxs'),
                $fragment
            )
            Copy-Item $msi $dist
        }
    }
}

Get-ChildItem $dist | Format-Table -AutoSize Name, Length
