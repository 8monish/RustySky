# Installs RustySky, starts it, upgrades it while it runs, and removes it.
param([string]$Setup, [string]$Version, [string]$Screenshots)
$ErrorActionPreference = 'Stop'
$folder = Join-Path $env:LOCALAPPDATA 'Programs\RustySky'
$shortcut = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\RustySky.lnk'
$quiet = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'

function Invoke-Setup($File, $Arguments) {
    $process = Start-Process $File $Arguments -PassThru
    if (-not $process.WaitForExit(120000)) { throw "$File did not finish" }
    if ($process.ExitCode) { throw "$File failed with $($process.ExitCode)" }
}

function Save-Screen($Name) {
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $area = [Windows.Forms.Screen]::PrimaryScreen.Bounds
    $image = New-Object Drawing.Bitmap $area.Width, $area.Height
    [Drawing.Graphics]::FromImage($image).CopyFromScreen($area.Location, [Drawing.Point]::Empty, $area.Size)
    $image.Save((Join-Path (Resolve-Path $Screenshots) "$Name.png"))
}

Invoke-Setup (Resolve-Path $Setup).Path ($quiet + '/LOG=setup.log')
$installed = & "$folder\rustysky.exe" --version
if ($installed -ne "rustysky $Version") { throw "Installed $installed" }
if (-not (Test-Path $shortcut)) { throw 'There is no Start menu entry' }

Invoke-Item $shortcut
Start-Sleep 6
Save-Screen 'started'
& "$folder\rustysky.exe" daemon status
if ($LASTEXITCODE) { throw 'It did not start from the Start menu' }
# Machines without graphics support get the terminal console instead.
if (-not (Get-Process rustysky-settings -ErrorAction Ignore)) {
    $console = Get-CimInstance Win32_Process -Filter "Name='rustysky.exe'" |
        Where-Object CommandLine -Match ' ui$'
    if (-not $console) { throw 'Neither the introduction nor the console opened' }
    Write-Output 'This machine opened the console instead of the window'
}

Invoke-Setup (Resolve-Path $Setup).Path ($quiet + '/LOG=upgrade.log')
if (Get-Process rustysky -ErrorAction Ignore) { throw 'The old version is still running' }
$installed = & "$folder\rustysky.exe" --version
if ($installed -ne "rustysky $Version") { throw "Upgraded to $installed" }

Invoke-Setup "$folder\unins000.exe" $quiet
Start-Sleep 3
if (Test-Path $folder) { throw "Left behind: $(Get-ChildItem $folder -Recurse -Name)" }
if (Test-Path $shortcut) { throw 'The Start menu entry is left behind' }
Write-Output 'Installed, started, upgraded and removed'
