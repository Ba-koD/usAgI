param()

$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Split-Path -Parent $PSScriptRoot))
$testTmp = [IO.Path]::GetFullPath((Join-Path $root 'target/tmp-test'))
if (-not $testTmp.StartsWith($root + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
    throw '임시 디렉터리 경로 오류'
}
if (Test-Path -LiteralPath $testTmp) { throw '기존 target/tmp-test 정리 필요' }

$oldTemp = $env:TEMP
$oldTmp = $env:TMP
New-Item -ItemType Directory -Path $testTmp -Force | Out-Null
Push-Location $root
try {
    $env:TEMP = $testTmp
    $env:TMP = $testTmp
    cargo test -p usagi-core --features mock --locked
    if ($LASTEXITCODE -ne 0) { throw '공통 mock 테스트 실패' }
}
finally {
    $env:TEMP = $oldTemp
    $env:TMP = $oldTmp
    Pop-Location
    Remove-Item -LiteralPath $testTmp -Recurse -Force -ErrorAction SilentlyContinue
}
