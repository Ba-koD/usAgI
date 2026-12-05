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

최신 버전은 [GitHub Releases](https://github.com/Ba-koD/usAgI/releases/latest)에서 받을 수 있습니다.

설치한 뒤 업데이트는 앱에 맡기세요(**설정 → 정보**, 자동 업데이트 기본 켜짐). 앱은 내장된 공개 키로 업데이트의 Minisign 서명을 늘 확인합니다. 아래 설치 스크립트는 [minisign](https://jedisct1.github.io/minisign/)이 설치되어 있을 때만 서명을 확인하고, 없으면 같은 릴리스의 SHA-256만 확인합니다(처음 받은 파일을 그대로 믿는 설치). 그래서 업데이트할 때 스크립트를 다시 실행하는 것보다 앱 업데이트가 안전합니다.

### Windows

릴리스의 `usagi.exe`를 받아 실행하세요. PowerShell로 설치할 수도 있습니다.

```powershell
$installer = Join-Path $env:TEMP 'usagi-install.ps1'
$url = 'https://raw.githubusercontent.com/Ba-koD/usAgI/main/scripts/install-windows.ps1'
Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $installer
if ($?) { powershell.exe -NoProfile -ExecutionPolicy Bypass -File $installer }
```

### macOS

**처음 설치는 터미널 설치를 권장합니다.** 아래 명령으로 최신 버전을 설치하세요. 이후 업데이트는 앱이 합니다. ZIP으로 설치하려면 릴리스에서 `usAgI-mac.zip`을 받으세요.

```sh
curl -fsSL https://raw.githubusercontent.com/Ba-koD/usAgI/main/scripts/install-mac.sh | bash
```

## 주요 기능

설정의 **사용량 → 추가**에서 공급자를 고른 뒤 브라우저에서 연결할 계정으로 로그인합니다. 이미 로그인한 CLI 계정을 가져오려면 **기존 로그인 우선**을 선택합니다. CLI가 필요하면 앱에서 설치를 안내합니다([공급자별 설치](#공급자별-설치)).

- **사용량 확인** — 5시간·주간·모델별 한도, 리셋 시각, 제공되는 크레딧, 리필권, Claude 쿠폰과 잔액·자동 충전 상태를 확인합니다.
- **위젯·메뉴 막대 설정** — 표시할 계정과 그래프를 고릅니다. Windows 위젯이나 macOS 메뉴 막대 항목을 우클릭하면 퍼센트와 리셋까지 남은 시간을 전환합니다. **모양**에서 바뀐 표시를 미리 볼 수 있습니다.
- **알림** — 그래프마다 사용량 기준(100%는 한도 도달), 리셋 전 시점을 추가합니다. 계정 카드의 **만료 알림**에서 로그인·리필권·쿠폰·구독 기간을 종류별로 켜고 며칠 전에 알릴지 정합니다. 사용량 알림과 만료 알림은 따로 켜고 끕니다.

## 공급자별 설치

usAgI는 각 회사의 공식 CLI나 앱으로 로그인 상태와 사용량을 확인합니다. 필요한 프로그램이 없으면 계정을 추가할 때 **공식 설치 안내** 단추가 나타납니다. 직접 설치하려면 아래 명령을 사용하세요. Windows에서는 WSL이 아닌 PowerShell에서 설치해야 usAgI가 찾을 수 있습니다. 설치한 뒤 **사용량 → 추가**에서 공급자를 다시 고르세요. 공급자마다 첫 번째 명령은 Windows PowerShell, 두 번째 명령은 macOS 터미널용입니다.

### Claude

Claude Code CLI가 필요합니다. [공식 설치 안내](https://code.claude.com/docs/en/setup#install-claude-code)

```powershell
irm https://claude.ai/install.ps1 | iex
```

```sh
curl -fsSL https://claude.ai/install.sh | bash
```

### ChatGPT · Codex

Codex CLI가 필요합니다. [공식 설치 안내](https://developers.openai.com/codex/cli)

```powershell
irm https://chatgpt.com/codex/install.ps1 | iex
```

```sh
curl -fsSL https://chatgpt.com/codex/install.sh | sh
```

### Antigravity

[Antigravity 앱](https://antigravity.google/download)(2.0 이상)을 설치하고 로그인하세요. 사용량은 실행 중인 앱에서 읽습니다. 2.0 이전 앱은 읽을 수 없어 카드에 **Antigravity 앱 업데이트 필요**가 표시됩니다.

Antigravity 로그인은 앱·CLI가 함께 쓰는 PC 하나당 하나뿐이라 계정은 **하나만** 추가됩니다. 카드는 지금 이 PC에 로그인된 계정을 따라가며, 앱에서 계정을 바꾸면 그 계정의 사용량으로 바뀝니다. 다른 계정의 사용량은 로그인 없이 확인할 수 없어 표시하지 않습니다. 계정을 추가할 때 **기존 로그인 우선**은 바로 추가합니다. **새 로그인**은 실행 중인 앱이 이미 로그인돼 있으면 바로 추가하고, 아니면 Antigravity 앱(로그인 창)을 열어 로그인하면 추가합니다. 카드에 **로그인 필요**가 표시되면 카드의 **로그인** 버튼으로 같은 로그인 창을 엽니다.

앱이 꺼져 있을 때도 확인하려면 agy CLI(1.1.11 이상, 1.5.23 이상 권장)를 함께 설치하세요. agy CLI는 앱과 같은 로그인을 씁니다. CLI는 계정 이름을 알려 주지 않아, 카드에는 앱에서 마지막으로 확인한 계정 이름이 표시됩니다. [공식 설치 안내](https://antigravity.google/docs/getting-started?tab=cli)

```powershell
irm https://antigravity.google/cli/install.ps1 | iex
```

```sh
curl -fsSL https://antigravity.google/cli/install.sh | bash
```

agy 설치 프로그램이 PATH를 바꾸지 않아도 usAgI는 기본 설치 위치(Windows `%LOCALAPPDATA%\agy\bin`, macOS `~/.local/bin`)를 찾습니다.

## 리소스 사용량

설정 창은 열 때 별도 프로세스로 실행됩니다. 창을 닫으면 설정 화면에 사용한 메모리가 반환됩니다.

| 측정 환경 | 다운로드 크기¹ | 앱 메모리 부담² | 전체 상주 메모리³ | 대기 CPU 시간⁴ |
| --- | ---: | ---: | ---: | ---: |
| Windows 11 · 작업 표시줄 위젯 | **약 9.9 MB** | **4.27 MB** | 29.00 MB | 94 ms/분 |
| macOS · 메뉴 막대 | **약 15.3 MB** | **15.43 MB** | 78.28 MB | 23.82 ms/분 |

¹ **작을수록 다운로드 부담이 적습니다.** 0.4.2 릴리스 첨부 파일 기준입니다. Windows는 `usagi.exe`, macOS는 Apple Silicon과 Intel을 모두 포함한 `usAgI-mac.zip`입니다.

² **작을수록 앱의 메모리 부담이 적습니다.** Windows는 **전용 작업 집합**, macOS는 **Physical Footprint**입니다.

³ **작을수록 상주량이 적습니다.** 공유 라이브러리와 파일 매핑을 포함한 Windows **전체 작업 집합**과 macOS **RSS**입니다. 앱 자체의 메모리 부담은 ²를 참고하세요.

⁴ **같은 기기와 조건에서 작을수록 좋습니다.** 본체 프로세스가 사용한 CPU 시간을 1분 기준으로 환산했습니다.

대기 수치는 0.4.2 릴리스 파일로 측정했습니다. 설정 창을 닫고 위젯 또는 메뉴 막대를 켠 상태에서, 같은 테스트 계정 2개와 로그 3,001개로 130초씩 두 번 측정한 평균입니다. 정기 사용량 조회와 업데이트 확인은 대기시켰으며, 메모리는 1초 간격 샘플의 중앙값입니다.

## 사용량 갱신과 업데이트

사용 가능한 로컬 로그인이 있으면 공급자의 사용량을 HTTPS로 조회합니다. 기본 갱신 주기는 5분입니다(1·3·5·10·15분 또는 1~60분 직접 입력). 필요할 때 공식 CLI로 조회합니다. 로그인과 토큰 갱신은 공식 CLI가 관리합니다. Antigravity는 실행 중인 Antigravity 앱에서 읽고, 앱이 꺼져 있으면 agy CLI로 확인합니다. Antigravity의 Google 로그인 정보는 읽지 않습니다.

확인에 실패하면 예전 값 대신 이유를 표시하고, 1분부터 간격을 두 배씩 늘려 다시 확인합니다(최대 갱신 주기).

사용량 API가 요청 제한(429)을 걸면 API만 기다리고 다른 경로로 계속 확인합니다. Claude는 Claude Code가 최근에 받아 둔 값과 공식 CLI `/usage`, Codex는 공식 CLI(app-server)를 씁니다. 받은 시각이 확인된 값만 표시합니다. 다른 경로로도 새 값이 없으면 마지막으로 받은 정확한 값을 그대로 두고 설정 창·툴팁에 **조회 제한 · n분 전 기준**으로 알리며(리셋 시각이 지난 그래프는 –), 받아 둔 값이 없을 때만 값 자리에 **조회 제한**을 표시합니다. 요청 제한이 이어지면 API 대기 시간을 5분에서 60분까지 늘립니다. Claude CLI도 요청 제한으로 새 값을 받지 못하면 같은 방식으로 기다립니다.

Claude 사용량 서버는 로그인마다 요청 수를 제한합니다(문서화되지 않음). 2026년 12월 측정에서는 1분 주기면 10분마다 요청 제한에 걸렸고 3분 주기에서는 걸리지 않았습니다. 그래서 앱을 다시 시작해도 갱신 주기 안에 받은 값이 있으면 바로 다시 묻지 않고, 사용 크레딧·쿠폰은 다시 시작과 상관없이 1시간에 한 번만 조회합니다.

사용량 요청 기록은 설정 폴더(Windows `%APPDATA%\usAgI`, macOS `~/Library/Application Support/usAgI`)의 `usagi.log`에 남습니다. 시각·계정 번호(claude-1 등)·요청 이름·HTTP 상태·대기 시간만 기록하며 이메일·조직 ID·토큰·파일 경로·응답 내용은 남기지 않습니다. 앱 패닉도 같은 파일에 위치(크레이트 안 파일·줄)와 경로·주소·이메일을 가린 문구 한 줄만 남깁니다. 512KB를 넘으면 `usagi.log.1`로 옮겨 두 파일까지만 보관합니다.

설정 창 계정 카드의 상태 점에 마우스를 올리면 지금 값을 받은 경로와 경로별 상태(사용량 기록 기반·사용량 API·Claude Code 저장 값·공식 CLI·Antigravity 앱)를 볼 수 있습니다. 점을 누르면 말풍선이 고정됩니다.

| 표시 | 상황 |
| --- | --- |
| **로그인 필요** | 공식 CLI나 앱에서 로그아웃됨 |
| **연결 오류** | 네트워크·서버 오류, 시간 초과, 응답 형식 변경, CLI 실행 실패, Antigravity 앱과 agy CLI를 모두 쓸 수 없음 |
| **조회 제한** | 공급자가 조회를 잠시 제한했고 다른 경로로도 새 값을 받지 못함. 받아 둔 값이 있으면 그 값과 받은 시점을 그대로 보이고, 없을 때만 값 대신 표시. 설정 창에 다음 확인 시각 표시 |
| **다시 연결 필요** | 연결한 폴더가 다른 계정으로 로그인됨 |
| **–** | 리셋 시각이 지나 새 값을 기다리는 중이거나, 공급자가 값을 주지 않음 |

앱 업데이트는 **설정 → 정보**에서 확인합니다. GitHub 릴리스의 SHA-256과 Minisign 서명을 검증한 뒤 설치하며, 설치 스크립트를 다시 실행하는 것보다 이 방법을 권장합니다. 검증에 실패한 버전은 바로 다시 받지 않고 간격을 늘려 다시 시도합니다. 최신 릴리스가 0.3.1 이상일 때 0.2.1 이하를 쓰고 있다면 앱 파일을 내려받아 한 번 업데이트하세요.

## 도움말

[문제 제보·기능 제안](https://github.com/Ba-koD/usAgI/issues) · [개발 문서](docs/DEVELOPMENT.md) · [릴리스](https://github.com/Ba-koD/usAgI/releases)

문제를 제보할 때는 usAgI 버전, OS와 재현 방법을 함께 적어 주세요.
