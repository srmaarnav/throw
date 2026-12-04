param(
    [Parameter(Mandatory = $true)]
    [string]$Repository,
    [string]$InstallDirectory = (Join-Path $env:LOCALAPPDATA "Throw")
)

$ErrorActionPreference = "Stop"

$architecture = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture
switch ($architecture) {
    "X64" { $asset = "throw-windows-amd64.exe" }
    "Arm64" { $asset = "throw-windows-arm64.exe" }
    default { throw "Unsupported Windows architecture: $architecture" }
}

$base = "https://github.com/$Repository/releases/latest/download"
$destination = Join-Path $InstallDirectory "throw.exe"
$binaryTemp = "$destination.download"
$checksumTemp = "$destination.checksums"

try {
    New-Item -ItemType Directory -Force -Path $InstallDirectory | Out-Null
    Invoke-WebRequest -Uri "$base/$asset" -OutFile $binaryTemp
    Invoke-WebRequest -Uri "$base/checksums.txt" -OutFile $checksumTemp

    $expected = $null
    foreach ($line in Get-Content $checksumTemp) {
        if ($line -match '^([0-9a-fA-F]+)\s+\*?(.+)$' -and $Matches[2].Trim() -eq $asset) {
            $expected = $Matches[1].ToLowerInvariant()
            break
        }
    }
    if (-not $expected) {
        throw "checksums.txt does not contain $asset"
    }
    $actual = (Get-FileHash -Path $binaryTemp -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        throw "Checksum verification failed; Throw was not installed."
    }

    Move-Item -Force $binaryTemp $destination
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $pathEntries = @($userPath -split ";" | Where-Object { $_ })
    if ($pathEntries -notcontains $InstallDirectory) {
        [Environment]::SetEnvironmentVariable(
            "Path",
            (($pathEntries + $InstallDirectory) -join ";"),
            "User"
        )
        Write-Host "Added $InstallDirectory to your user PATH. Open a new terminal to use it."
    }
    Write-Host "Installed Throw to $destination"
}
finally {
    Remove-Item -Force -ErrorAction SilentlyContinue $binaryTemp, $checksumTemp
}
