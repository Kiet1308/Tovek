# Build only. The result stays under target/worker-bundle.
[CmdletBinding()]
param([string]$WorkerBuild = "worker-build")

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$toolDir = Join-Path $root "target/worker-tools"
$pin = Select-String -LiteralPath (Join-Path $root "rust-toolchain.toml") -Pattern '^channel\s*=\s*"(nightly-\d{4}-\d{2}-\d{2})"'
if (-not $pin) { throw "Expected a dated Rust nightly in rust-toolchain.toml" }
$builder = (Get-Command -Name $WorkerBuild -CommandType Application).Source
$settings = @{
    TOVEK_TOOLCHAIN = $pin.Matches[0].Groups[1].Value
    TOVEK_CARGO = (Get-Command cargo.exe -CommandType Application).Source
    TOVEK_RUSTC = (Get-Command rustc.exe -CommandType Application).Source
    TOVEK_RUSTUP = (Get-Command rustup.exe -CommandType Application).Source
    CARGO_TARGET_DIR = (Join-Path $root "target/worker-compiler")
    # Windows rustc for the pinned toolchain crashes linking the unwind
    # runtime with both full and thin LTO. Keep the native profile intact.
    CARGO_PROFILE_RELEASE_LTO = "off"
    CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
    RUST_MIN_STACK = "134217728"
}
$previous = @{ PATH = $env:PATH }
Push-Location -LiteralPath $root
try {
    foreach ($entry in $settings.GetEnumerator()) {
        $previous[$entry.Key] = [Environment]::GetEnvironmentVariable($entry.Key, "Process")
        [Environment]::SetEnvironmentVariable($entry.Key, $entry.Value, "Process")
    }
    New-Item -ItemType Directory -Path $toolDir -Force | Out-Null
    $shim = Join-Path $toolDir "cargo.exe"
    & $settings.TOVEK_RUSTC --edition 2024 (Join-Path $PSScriptRoot "worker_toolchain.rs") -o $shim
    if ($LASTEXITCODE) { throw "Compiling the pinned toolchain shim failed" }
    foreach ($name in "rustc.exe", "rustup.exe") {
        Copy-Item -LiteralPath $shim -Destination (Join-Path $toolDir $name) -Force
    }
    $env:PATH = "$toolDir;$env:PATH"
    Set-Location -LiteralPath (Join-Path $root "luau-worker")
    & $builder --release --panic-unwind --no-opt --out-dir ../target/worker-bundle -- --locked
    if ($LASTEXITCODE) { throw "Worker build failed" }
} finally {
    foreach ($entry in $previous.GetEnumerator()) {
        [Environment]::SetEnvironmentVariable($entry.Key, $entry.Value, "Process")
    }
    Pop-Location
}
