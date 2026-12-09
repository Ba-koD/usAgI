<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/logo-dark.png">
  <img src="docs/images/logo-light.png" width="80" alt="usAgI 로고">
</picture>

# usAgI

**Claude Code, Codex, Antigravity의 구독 한도를 Windows 작업 표시줄과 macOS 메뉴 막대에서 확인**

[**최신 릴리스**](https://github.com/Ba-koD/usAgI/releases/latest) · [Windows 다운로드](https://github.com/Ba-koD/usAgI/releases/latest/download/usagi.exe) · [macOS 다운로드](https://github.com/Ba-koD/usAgI/releases/latest/download/usAgI-mac.zip) · [변경 내역](CHANGELOG.md)

Windows 10/11 · macOS 11 이상 (Apple Silicon·Intel)

<img src="docs/images/widget.png" alt="Claude와 Codex의 사용량을 표시한 작업 표시줄 위젯" width="840">

</div>

## 설치

**Windows** — 릴리스의 [`usagi.exe`](https://github.com/Ba-koD/usAgI/releases/latest/download/usagi.exe)를 받아 실행하세요. 직접 받은 파일은 서명이 자동 검증되지 않습니다. 서명 확인까지 하려면 [minisign](https://jedisct1.github.io/minisign/)을 설치하고 아래 PowerShell 명령을 사용하세요.

```powershell
$installer = Join-Path $env:TEMP 'usagi-install.ps1'
$url = 'https://raw.githubusercontent.com/Ba-koD/usAgI/main/scripts/install-windows.ps1'
Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $installer
if ($?) { powershell.exe -NoProfile -ExecutionPolicy Bypass -File $installer }
```

**macOS** — 터미널 설치를 권장합니다. 먼저 `brew install minisign`을 실행하세요. [`usAgI-mac.zip`](https://github.com/Ba-koD/usAgI/releases/latest/download/usAgI-mac.zip)을 직접 받아 설치할 수도 있지만, 그 경로는 서명이 자동 검증되지 않습니다.

```sh
curl -fsSL https://raw.githubusercontent.com/Ba-koD/usAgI/main/scripts/install-mac.sh | bash
```

설치 스크립트는 고정된 공개 키로 릴리스 서명을 확인합니다. `minisign`이 없거나 서명 확인에 실패하면 설치를 중단합니다. 설치한 뒤 업데이트는 앱에 맡기세요(자동 업데이트 기본 켜짐).

## 시작하기

1. 사용할 공급자의 프로그램을 준비하세요. 없으면 계정을 추가할 때 앱이 설치를 안내합니다.

   | 공급자 | 필요한 프로그램 |
   | --- | --- |
   | Claude | [Claude Code CLI](https://code.claude.com/docs/en/setup#install-claude-code) |
   | ChatGPT · Codex | [Codex CLI](https://developers.openai.com/codex/cli) |
   | Antigravity | [Antigravity 앱](https://antigravity.google/download) 2.0 이상 |

2. 설정의 **사용량 → 추가**에서 공급자를 고르고 로그인하세요. 이미 로그인한 계정을 가져오려면 **기존 로그인 우선**을 선택합니다.

설치 명령과 Antigravity 계정 안내는 [사용 안내](docs/GUIDE.md#공급자별-설치)에 있습니다.

## 주요 기능

- **사용량 확인** — 5시간·주간·모델별 한도와 리셋 시각, 지금 속도로 쓸 때의 소진 예상, 크레딧, 리필권, 쿠폰을 확인합니다.
- **위젯·메뉴 막대** — 표시할 계정과 그래프를 고릅니다. 우클릭하면 퍼센트와 리셋까지 남은 시간을 전환합니다.
- **화면 위젯** — 다른 창 위에 항상 떠 있는 사용량 카드입니다. 끌어서 옮기고 모서리를 끌어 크기를 바꿉니다. 바탕 색(투명 포함)과 불투명도를 고르며, 로고를 누르면 설정이 열립니다. 기본은 꺼져 있습니다.
- **위젯별 설정** — 작업 표시줄 위젯(메뉴 막대)과 화면 위젯의 그래프, 표시 값, 글자 색, 막대를 따로 정하고 미리 봅니다. 계정이나 그래프 하나만 다르게 할 수도 있습니다. 처음에는 모든 계정과 그래프를 표시합니다.
- **계정 보기** — 위젯마다 모든 계정을 함께 보거나 하나씩 봅니다. 화면 위젯은 계정을 세로나 가로로 놓습니다. 하나씩 볼 때는 클릭하면 다음 계정으로 넘어갑니다. 화면 위젯은 아래 아이콘을 누르면 그 계정으로 갑니다.
- **알림** — 사용량 기준, 리셋 전 시점, 로그인·리필권·쿠폰·구독 만료를 알립니다.
- **가벼움** — 대기 중 앱 메모리는 Windows 약 5 MB, macOS 약 15 MB입니다([0.8.0 측정](docs/GUIDE.md#리소스-사용량)).

로그인과 토큰 갱신은 각 회사의 공식 CLI나 앱이 관리합니다.

## 도움말

[사용 안내](docs/GUIDE.md) · [문제 제보·기능 제안](https://github.com/Ba-koD/usAgI/issues) · [개발 문서](docs/DEVELOPMENT.md)

문제를 제보할 때는 usAgI 버전, OS와 재현 방법을 함께 적어 주세요.
