$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$version = if ($env:RUSTYSKY_VERSION) { $env:RUSTYSKY_VERSION } else { 'latest' }
$repo = 'https://github.com/8monish/rustysky'
$base = if ($env:RUSTYSKY_BASE_URL) {
    $env:RUSTYSKY_BASE_URL.TrimEnd('/')
} elseif ($version -eq 'latest') {
    "$repo/releases/latest/download"
} else {
    "$repo/releases/download/$version"
}
$bin = if ($env:RUSTYSKY_INSTALL_DIR) {
    $env:RUSTYSKY_INSTALL_DIR
} else {
    Join-Path $env:LOCALAPPDATA 'RustySky\bin'
}
$asset = 'rustysky-x86_64-pc-windows-msvc.zip'
$bin = [IO.Directory]::CreateDirectory($bin).FullName
$stage = [IO.Directory]::CreateDirectory((Join-Path $bin ([IO.Path]::GetRandomFileName()))).FullName
try {
    $archive = Join-Path $stage $asset
    $manifest = Join-Path $stage 'SHA256SUMS'
    Invoke-WebRequest -UseBasicParsing -Uri "$base/$asset" -OutFile $archive
    Invoke-WebRequest -UseBasicParsing -Uri "$base/SHA256SUMS" -OutFile $manifest
    $pattern = '^([0-9a-fA-F]{64})\s+\*?(?:\./)?' + [regex]::Escape($asset) + '$'
    $expected = @(foreach ($line in Get-Content -LiteralPath $manifest) {
        if ($line -cmatch $pattern) { $Matches[1] }
    })
    if ($expected.Count -ne 1) { throw "Missing or invalid SHA256SUMS entry for $asset." }
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $archive).Hash
    if ($hash -ne $expected[0]) { throw "SHA256 mismatch for $asset." }
    Write-Output "SHA256 verified: $asset"

    $unpacked = Join-Path $stage 'unpacked'
    Expand-Archive -LiteralPath $archive -DestinationPath $unpacked
    # Older release ZIPs contain only the executables and license material.
    $source = Join-Path $unpacked 'engine\freefall'
    $plannerFiles = @()
    if (Test-Path -LiteralPath $source -PathType Container) {
        $plannerFiles = foreach ($name in 'bridge.py', 'setup.py', 'requirements.txt', 'upstream.zip', 'README.md') {
            Get-Item -LiteralPath (Join-Path $source $name)
        }
    }
    foreach ($program in 'rustysky-app.exe', 'rustysky-settings.exe', 'rustysky.exe') {
        $files = @(Get-ChildItem -LiteralPath $unpacked -Recurse -File -Filter $program)
        if ($files.Count -ne 1 -or $files[0].Length -eq 0) {
            throw "Expected one $program in $asset."
        }
        $destination = Join-Path $bin $program
        if ([IO.File]::Exists($destination)) {
            [IO.File]::Replace($files[0].FullName, $destination, (Join-Path $stage "previous-$program"))
        } else {
            [IO.File]::Move($files[0].FullName, $destination)
        }
        Write-Output "Installed $destination"
    }
    if ($plannerFiles.Count -gt 0) {
        $planner = [IO.Directory]::CreateDirectory((Join-Path $bin 'engine\freefall')).FullName
        foreach ($file in $plannerFiles) {
            Copy-Item -LiteralPath $file.FullName -Destination $planner -Force
        }
        $setup = Join-Path $planner 'setup.py'
        Write-Output 'Use Python 3.11 or newer to set up or refresh the local Freefall planner.'
        Write-Output ('py -3 -I "' + $setup + '"')
    }
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force
}
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if (($userPath -split ';') -notcontains $bin) {
    Write-Warning 'The install directory is not on your user PATH. For this session, run:'
    Write-Output ('$env:Path = ''' + $bin.Replace("'", "''") + ';'' + $env:Path')
}
Write-Output 'Start it with: rustysky-app'
Write-Output 'Check it with: rustysky doctor'
