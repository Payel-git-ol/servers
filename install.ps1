# Install the latest servers.exe for Windows and add it to the user PATH.
#   irm https://github.com/Payel-git-ol/servers/releases/latest/download/install.ps1 | iex
# Optional parameters when run from a file:
#   .\install.ps1 -Version v0.10.0 -InstallDir "$env:LOCALAPPDATA\Programs\servers"
#   .\install.ps1 -BinaryPath .\target\release\servers.exe

param(
    [string]$Version = "latest",
    [string]$InstallDir = $(Join-Path $env:LOCALAPPDATA "Programs\servers"),
    [string]$BinaryPath = ""
)

$ErrorActionPreference = "Stop"
$Repo = "Payel-git-ol/servers"
$Asset = "servers.exe"

if ($Version -eq "latest") {
    $BaseUrl = "https://github.com/$Repo/releases/latest/download"
} else {
    $Tag = if ($Version.StartsWith("v")) { $Version } else { "v$Version" }
    $BaseUrl = "https://github.com/$Repo/releases/download/$Tag"
}

[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$Temp = Join-Path ([IO.Path]::GetTempPath()) ("servers-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $Temp | Out-Null

try {
    $Downloaded = Join-Path $Temp $Asset
    if ($BinaryPath) {
        if (-not (Test-Path -LiteralPath $BinaryPath -PathType Leaf)) {
            throw "binary not found: $BinaryPath"
        }
        Copy-Item -LiteralPath $BinaryPath -Destination $Downloaded
    } else {
        Write-Host "Downloading $BaseUrl/$Asset ..."
        Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$Asset" -OutFile $Downloaded

        $SumsUrl = "$BaseUrl/SHA256SUMS"
        $SumsFile = Join-Path $Temp "SHA256SUMS"
        try {
            Invoke-WebRequest -UseBasicParsing -Uri $SumsUrl -OutFile $SumsFile
        } catch {
            throw "could not download checksums from $SumsUrl"
        }
        $Expected = $null
        foreach ($Line in Get-Content -LiteralPath $SumsFile) {
            $Parts = $Line -split '\s+', 2
            if ($Parts.Count -eq 2 -and $Parts[1].Trim().TrimStart('*') -eq $Asset) {
                $Expected = $Parts[0].Trim().ToLowerInvariant()
                break
            }
        }
        if (-not $Expected) {
            throw "no checksum for $Asset in SHA256SUMS"
        }
        $Actual = (Get-FileHash -LiteralPath $Downloaded -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($Actual -ne $Expected) {
            throw "checksum mismatch for $Asset (expected $Expected, got $Actual)"
        }
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $Target = Join-Path $InstallDir $Asset
    # Move through a temporary name so an old binary is replaced atomically.
    $Staged = Join-Path $InstallDir ".servers-install.tmp"
    Copy-Item -LiteralPath $Downloaded -Destination $Staged -Force
    Move-Item -LiteralPath $Staged -Destination $Target -Force

    # Add the install directory to the persistent user PATH (once).
    $NormalizedDir = $InstallDir.TrimEnd('\', '/')
    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $Parts = @()
    if ($UserPath) {
        $Parts = @($UserPath -split ';' | Where-Object { $_ -ne "" })
    }
    $AlreadyThere = $false
    foreach ($Part in $Parts) {
        if ($Part.TrimEnd('\', '/').Equals($NormalizedDir, [StringComparison]::OrdinalIgnoreCase)) {
            $AlreadyThere = $true
            break
        }
    }
    if (-not $AlreadyThere) {
        $NewPath = (@($Parts) + $NormalizedDir) -join ';'
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        Write-Host "Added $NormalizedDir to the user PATH."
    } else {
        Write-Host "$NormalizedDir is already on the user PATH."
    }

    # Make the binary usable in the current PowerShell session as well.
    $CurrentParts = @($env:Path -split ';' | Where-Object { $_ -ne "" })
    $OnCurrentPath = $false
    foreach ($Part in $CurrentParts) {
        if ($Part.TrimEnd('\', '/').Equals($NormalizedDir, [StringComparison]::OrdinalIgnoreCase)) {
            $OnCurrentPath = $true
            break
        }
    }
    if (-not $OnCurrentPath) {
        $env:Path = "$NormalizedDir;$env:Path"
    }

    Write-Host ""
    Write-Host "Installed servers to $Target"
    if (-not $BinaryPath) {
        Write-Host "SHA-256: $((Get-FileHash -LiteralPath $Target -Algorithm SHA256).Hash.ToLowerInvariant())"
    }
    & $Target agents --install-skill
    if ($LASTEXITCODE -ne 0) {
        throw "servers installed but skill installation failed. Retry with 'servers agents --install-skill'."
    }
    Write-Host "Open a new terminal (or run 'servers help' now): servers"
} finally {
    Remove-Item -LiteralPath $Temp -Recurse -Force -ErrorAction SilentlyContinue
}
