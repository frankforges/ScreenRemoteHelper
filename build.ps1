param([switch]$Offline)
$ErrorActionPreference='Stop'
Push-Location $PSScriptRoot
try {
    if (!$env:RC) {
        $env:RC=(Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin\*\x64\rc.exe' | Sort-Object FullName | Select-Object -Last 1).FullName
    }
    $env:RUSTFLAGS='-C target-feature=+crt-static'
    $flags=@('--release','--locked')
    if ($Offline) { $flags+='--offline' }
    cargo test @flags
    if ($LASTEXITCODE) { throw 'Tests failed' }
    cargo build @flags
    if ($LASTEXITCODE) { throw 'Build failed' }
} finally {Pop-Location}
