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

    cargo test -p usagi-core --locked
    if ($LASTEXITCODE -ne 0) { throw '공통 로직 테스트 실패' }

    cargo test -p usagi-settings --locked
    if ($LASTEXITCODE -ne 0) { throw '설정 창 테스트 실패' }

    cargo build -p usagi-win -p usagi-settings --locked
    if ($LASTEXITCODE -ne 0) { throw 'Windows 빌드 실패' }

    & (Join-Path $PSScriptRoot 'check-windows-pe.ps1') 'target\debug\usagi.exe' 'target\debug\usagi-settings.exe'
    if ($LASTEXITCODE -ne 0) { throw 'Windows DLL 검사 실패' }

    cargo test -p usagi-win --locked
    if ($LASTEXITCODE -ne 0) { throw 'Windows 테스트 실패' }

    $sha = (& git rev-parse --short HEAD).Trim()
    if ($LASTEXITCODE -ne 0) { throw '커밋 조회 실패' }
    $locale = [Globalization.CultureInfo]::CurrentUICulture.Name
    Write-Host "검사 완료: OS=Windows; locale=$locale; stages=5; commit=$sha"
}
finally {
    $env:TEMP = $oldTemp
    $env:TMP = $oldTmp
    Pop-Location
    Remove-Item -LiteralPath $testTmp -Recurse -Force -ErrorAction SilentlyContinue
}
