# usAgI 개발 문서

코드 구조와 빌드, 사용량을 어디서 받는지, 업데이트와 보안 처리, 리소스 측정과 릴리스 방법.
프로그램 소개와 설치는 [README](../README.md), 사용법은 [사용 안내](GUIDE.md) 참고.

[구조](#구조) · [빌드](#빌드) · [사용량 출처](#사용량-출처) · [로그](#로그) · [업데이트](#업데이트) · [보안](#보안) · [리소스 측정](#리소스-측정) · [릴리스 만들기](#릴리스-만들기)

## 구조

```
crates/usagi-core       공통 로직 (사용량 읽기, 계정, 알림 판단, 문구, 상태 표시줄 명령)
                        + 설정 화면 컨트롤러(controller.rs): 화면 상태와 모든 명령 처리
                        + 업데이트 확인·받기·서명 검증(update), OS 프록시를 따르는 HTTPS(net)
crates/usagi-settings   Windows·macOS 공용 Slint 설정 화면과 호스트 통신
apps/usagi-win          Windows 앱 (작업 표시줄 위젯, 화면 위젯, 알림 영역, 받은 exe 바꾸기)
apps/usagi-mac          macOS 앱 (메뉴 막대 로고 + 사용량 막대, 화면 위젯, 앱 자체 알림, 받은 .app 바꾸기)
tools/usagi-sign        릴리스 서명 도구 (키 만들기, 서명, 확인)
scripts                 포터블 패키지 · macOS 앱 묶기 · 설치 · 릴리스 · 서명 · 리소스 측정 스크립트
packaging               업데이트 서명 공개 키, Homebrew Cask 틀
vendor/parley           Slint가 쓰는 글자 배치 라이브러리(parley) 사본. 단어 사전 기능만 끔 (설정 창 크기)
```

- 설정 화면: `crates/usagi-settings/ui/settings.slint`와 공용 컴포넌트
- 명령 처리: 화면에서 온 명령은 모두 `usagi-core`의 `Controller`가 처리
- 플랫폼 앱: 컨트롤러가 돌려준 일(`Effect`: 주소 열기, 알림, 시작 시 실행, 위젯·메뉴 막대 다시 그리기, 업데이트 받기·적용)만 실행
- 화면 위젯: 설정과 자리 계산은 `usagi-core`의 `screen_widget.rs`, 창과 그림은 두 앱의 `screen_widget.rs`
- Linux 추가 시 플랫폼 앱 부분만 구현

## 빌드

```powershell
cargo test -p usagi-core
cargo test -p usagi-core real_release -- --ignored  # 실제 GitHub 릴리스로 확인·받기·서명 검증 (네트워크)
cargo build -p usagi-win -p usagi-settings  # 개발용(디버그), 두 파일을 같은 폴더에서 실행
scripts\package-portable.ps1              # 로컬 포터블 묶음 dist\usAgI-portable-x.y.z.zip
```

Windows 배포용 `dist/release/usagi.exe`는 포터블 패키지 스크립트가 설정 실행 파일을 압축해 내장함. 릴리스 프로필로 빌드한 `usagi.exe`는 옆의 `usagi-settings.exe`를 실행하지 않으므로 패키지 스크립트로 묶어서 확인. macOS는 `bash scripts/package-mac.sh`가 본체와 설정 실행 파일을 같은 앱에 넣고 `dist/release/usAgI-mac.zip`을 생성함.

빌드 프로필 (`Cargo.toml`)
- `release`: 로컬 개발용. thin LTO라 다시 빌드가 빠름
- 디버그 빌드와 `release` 빌드는 개발 빌드: 데이터 폴더(`usAgI-dev`), 로그인할 때 실행 등록 이름, 중복 실행 잠금이 실제 앱과 달라 함께 실행 가능하고, Claude Code 상태 표시줄은 바꾸지 않음 (Windows는 시작 메뉴·알림 등록도 하지 않고 설치 위치도 `usAgI-dev`). `dist`·`settings-release`는 `usagi-core`의 `debug-assertions`를 꺼서 실제 앱으로 빌드
- `dist`: 배포용 본체. fat LTO + `codegen-units = 1`로 가장 작게 (패키지 스크립트·CI가 사용)
- `settings-release`: 설정 창. 크기 우선(`opt-level = "z"`), 코드는 16개로 나눠 병렬 생성하고 링크 때 fat LTO로 다시 최적화

테스트 빌드
- 포터블 사본(exe 옆 `data\usagi.portable`)은 데이터 폴더마다 따로 실행되므로, 설치형을 그대로 둔 채 옆에서 띄워 확인 가능. data 폴더는 이 사용자만 쓸 수 있는 NTFS 폴더여야 함 (보안 참고)
- `cargo build --release -p usagi-win --features mock`: 가짜 사용량만 보내는 화면 확인용 빌드 (CLI·네트워크·로그 읽기 없음, 자동 실행·알림 등록·업데이트·설치 위치로 옮기기는 건드리지 않음, 포터블 data 폴더가 있어야 실행. 옆의 `usagi-settings.exe` 사용)
- `cargo build --release -p usagi-mac -p usagi-settings --features usagi-mac/mock`: 같은 화면 확인용 macOS 빌드. `<이름>.app` 옆 `<이름>.data` 폴더에 `usagi.portable`이 있어야 실행

`USAGI_UPDATE_REPO=owner/name`을 지정하고 빌드하면 그 저장소에서 업데이트 수신 (릴리스 빌드는 자동 지정).

고친 의존성 (`vendor/parley`)
- Slint(`i-slint-core`)가 parley의 `complex-scripts`를 항상 켜서, 설정 창에 중국어·일본어 단어 사전(2.01 MB)과 태국어·라오어·크메르어·미얀마어 사전(1.04 MB)이 들어감. 설정 창 글자는 한국어·영어라 쓰지 않는 데이터
- 그 기능을 비운 사본을 `Cargo.toml`의 `[patch.crates-io]`로 대신 사용. 설정 창 실행 파일 Windows 13.72 → 10.67 MB (gzip 6.57 → 4.39 MB), macOS arm64 9.95 → 6.88 MB
- 사본에서 바꾼 곳은 `Cargo.toml`의 두 군데(사전 기능 비움, `[lints]` 표 제거)뿐이고 `src`는 원본과 같음. 사전을 읽는 `parley_engine`은 crates.io 원래 판 그대로
- 사전이 없을 때의 동작: 중국어·일본어는 글자 단위로, 띄어쓰기가 없는 동남아 문자는 공백에서만 줄바꿈 (parley가 원래 지원하는 설정)
- 사본은 원본의 수정을 자동으로 받지 않음. Slint를 올릴 때 `vendor/parley/USAGI.md` 순서대로 다시 만듦
- Slint가 쓰는 parley 버전이 바뀌면 Cargo는 경고만 내고 원래 판(사전 포함)을 사용. `usagi-core`의 `vendor_patch` 테스트가 실패해서 알림

## 사용량 출처

공급자가 제공하는 수치를 그대로 표시.

| 공급자 | 출처 | 비용 |
|---|---|---|
| Claude | 파일 로그인으로 HTTPS 사용량 조회 또는 Claude Code의 `/usage`, 상태 표시줄 연결(사용 중 실시간) | 토큰 0, 5시간 창을 열지 않음 |
| ChatGPT (Codex) | 파일 로그인으로 HTTPS 사용량 조회 또는 `codex app-server`의 `account/rateLimits/read`, `account/read` | 토큰 0 |
| Antigravity | 실행 중인 Antigravity 앱이나 agy CLI의 로컬 서버, 없으면 `agy usage` | 모델 호출 없음 |
| GitHub Copilot | `gh auth token --hostname github.com` 또는 로컬 Copilot OAuth 파일의 `github.com` 호스트 → `GET https://api.github.com/copilot_internal/user` (`quota_snapshots`) | 토큰 0 |
| Cursor | 로컬 `state.vscdb`의 `cursorAuth/accessToken` (설치된 `sqlite3`로 읽음) 또는 Cursor Agent 로컬 로그인 → `POST https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage` | 토큰 0 |
| Grok | 공식 Grok Build CLI의 `grok agent stdio` ACP `initialize` → `_x.ai/billing`; `~/.grok/auth.json`/`GROK_OAUTH_TOKEN`은 로그인 존재 여부 확인에만 사용 | 모델 호출 없음 |
| Gemini CLI | `~/.gemini/oauth_creds.json`의 유효한 OAuth 액세스 토큰 → 필요하면 `POST https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist`로 프로젝트 확인 → `POST https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota` | 토큰 0 |
| OpenRouter | API 키로 `GET https://openrouter.ai/api/v1/key`, 한도 없을 때 `GET https://openrouter.ai/api/v1/credits` | 모델 호출 0 |
| DeepSeek | API 키로 `GET https://api.deepseek.com/user/balance` | 모델 호출 0 |
| Kimi | API 키로 `GET https://api.moonshot.ai/v1/users/me/balance`, 인증 거부 때 중국 계정 주소 `api.moonshot.cn` 재시도 | 모델 호출 0 |
| Z.ai | API 키로 `GET https://api.z.ai/api/monitor/usage/quota/limit` | 모델 호출 0 |

### API 키 계정과 IPC

- `secret_store.rs`: Windows DPAPI 사용자 범위 암호문을 `<config_dir>/secrets/<계정 ID>.dpapi`에 소유자 전용 DACL로 저장, macOS Security.framework Keychain의 `me.intp.usagi.apikey` 서비스에 기기 전용 항목 저장
- 환경 변수 모드: `OPENROUTER_API_KEY`, `DEEPSEEK_API_KEY`, `MOONSHOT_API_KEY`, `ZAI_API_KEY`에서 읽기만 하는 키 저장 0건. 계정 메타데이터의 `key_mode: "env"`와 사용량 스냅숏만 저장
- 입력 검증: 앞뒤 공백 제거, 빈 키·512바이트 초과·내부 공백·제어 문자 거부. 계정 ID는 영문·숫자·`-`·`_`만 허용. 저장 상태의 `key_hint`는 끝 4글자 이하
- 검증 경로: 모델 요청이 없는 읽기 전용 HTTPS GET, 리다이렉트 0건, 응답 상한 512 KiB, OS 프록시 적용. 키의 HTTP 헤더만 민감 정보로 설정, 진단 기록·IPC 응답·`state.json`·`history.jsonl`에 원문 키 없음
- `addNew`와 기존 계정의 `login`: `state.loginSession`에 `id`, `provider`, `message`, `canOpen: false`, `acceptsCode: false`, `done: false`, `failed`, `acceptsKey: true`, `keyBusy`, `envVar`, `envDetected`, `keyStorageNote` 제공
- `submitApiKey`: `{ "cmd": "submitApiKey", "id": "pending-openrouter", "provider": "openrouter", "key": "<원문>" }` 형식의 요청. 백그라운드 검증 성공 후 OS 암호화 저장과 계정 등록, 실패 시 키 미저장
- `useEnvApiKey`: `{ "cmd": "useEnvApiKey", "id": "pending-openrouter", "provider": "openrouter" }` 형식의 요청. 환경 변수 읽기와 같은 비동기 검증, 암호화 키에서 전환할 때 이전 키 삭제
- `loginCancel`: 진행 중 검증 결과 무효화. 계정 JSON의 API 키 카드에 `authKind: "apiKey"`, `keySource`(환경 변수 이름 또는 암호화 저장 힌트) 제공. 일반 계정에는 두 필드 생략

Cursor 3.x가 `cursor-safe-storage:v1:`로 암호화한 토큰은 복호화하지 않고 카드에 보안 안내를 표시한다. 브라우저 쿠키 DB는 어떤 공급자에서도 읽지 않으며, API 키나 토큰은 사용량 캐시와 `history.jsonl`에 저장하지 않는다. Grok ACP가 billing 메서드를 제공하지 않으면 값을 추측하지 않고 조회 불가로 표시한다. Gemini CLI 액세스 토큰이 만료되면 CLI에서 다시 로그인하거나 갱신해야 한다.

- 요금제 표시: Claude는 Claude Code 프로필의 `organizationRateLimitTier`(예: Max 5x), ChatGPT는 Codex의 요금제 ID(prolite/pro/promax → Pro 100/200/500)
- 로그인: 공식 `claude auth login`과 `codex login`이 처리. 세션이 만료되면 계정 카드의 **다시 로그인**으로 다시 연결
- Codex 파일 로그인은 `chatgpt.com`의 Codex 백엔드에서 한 번에 사용량 조회. 사용 가능한 리필권의 만료 정보가 빠져 있으면 세부 정보도 읽음
- ChatGPT 구독 기간: 사용량을 받은 같은 로그인으로 `backend-api/accounts/check/v4-2023-04-27`의 이 계정 `entitlement` (해지 예정이면 `cancels_at`, 아니면 `renews_at`, 없으면 `expires_at`). 6시간마다, 실패했거나 받은 기간이 지났으면 1시간마다 확인. 받기 전에만 ID 토큰 클레임 `chatgpt_subscription_active_until`을 씀 (토큰을 새로 받아도 로그인할 때 값이 남아 구독 갱신 뒤에는 지난 날짜가 됨). 올바른 날짜이고 아직 지나지 않았을 때만 표시·알림
- Claude Code 파일 로그인은 `user:profile` 권한이 있는 액세스 토큰으로 `api.anthropic.com`의 OAuth 사용량 응답을 한 번 읽음
- 유효한 Claude 파일 세션이 있으면 시작과 설정창 열기 시 로그인 상태를 로컬에서 확인. 서버가 세션을 거부하면 CLI로 전환하고, 요청 제한 응답의 대기 시간 동안 사용량 갱신을 보류
- OS 보안 저장소, 만료된 파일 로그인, 별도 백엔드 설정은 CLI 경로로 처리
- Codex 대체 프로필은 이메일과 ChatGPT 워크스페이스 ID가 모두 일치할 때 사용
- Codex에서 기록된 연결 시각이 있으면 그 이후 시작된 세션의 로그만 사용. 세션 헤더로 시작 시각을 확인하고 현재 로그가 바뀌면 전체 탐색 사이에 그 파일만 다시 읽음
- Claude 대체 프로필은 계정·조직을 조회 전후에 확인. 파일 로그인 경로는 확인한 액세스 토큰으로 요청하고, 대체 폴더의 로컬 기록은 합치지 않음

### Antigravity

- Google 로그인 토큰은 읽지 않음 (Antigravity 로그인을 다른 도구에서 쓰는 것은 Google 약관 위반)
- 로컬 서버: localhost로만 연결. 포트와 CSRF 키는 `~/.gemini/antigravity/daemon/hub_*.json`
- agy CLI: 떠 있는 서버가 없을 때만 실행 (한 번에 약 5초, 프로세스 약 170 MB). 1.5.23부터 `agy usage --output-format json`, 그 전 버전은 `agy -p /usage` (최소 1.1.11)
- 한도는 모델 그룹마다 5시간·주간
- 두 경로 모두 실패하면 **연결 오류**, 앱이나 CLI가 로그아웃 상태라고 답하면 **로그인 필요**

### 요청 제한

- HTTP 429는 계정별로 대기 시각을 저장. 첫 대기는 `Retry-After`(최대 1시간), 유효한 값이 없거나 0이면 5분. 제한이 이어지면 10분 → 20분 → 40분 → 60분. 값을 받으면 다시 5분부터
- 기다리는 것은 사용량 API뿐이고 계정은 갱신 주기대로 계속 확인. Codex는 공식 CLI(app-server)로 이어서 확인
- Claude는 API가 기다리는 동안 요청 없는 경로만 확인: 상태 표시줄 기록과 Claude Code가 최근(10분 안)에 받아 둔 값. 공식 CLI `/usage`는 같은 로그인으로 같은 사용량 서버에 묻기 때문에 이때 실행하지 않음. 받은 시각이 확인된 값만 표시
- Claude CLI `/usage`는 사용량 API를 쓸 수 없을 때(로그인 파일 없음·만료·인증 거부)만 실행. CLI도 요청 제한으로 새 값을 받지 못하면 같은 방식으로 대기. 사용량 API가 다시 값을 받으면 CLI의 대기와 횟수도 지움
- Claude 사용량 서버는 로그인마다 요청 수를 제한 (문서화되지 않음). 2026년 12월 측정: 1분 주기는 10분마다 제한, 3분 주기는 제한 없음. 429는 모두 `retry-after=0`
- 그래서 앱을 다시 시작해도 갱신 주기 안에 받은 값이 있으면 바로 다시 묻지 않고, 사용 크레딧·쿠폰은 다시 시작과 상관없이 1시간에 한 번만 조회
- **지금 확인·새로고침**: 사용량과 로그인 정보, 시간 간격을 두는 부가 정보(Claude 쿠폰·잔액, Codex 구독 기간)도 다시 받음 (`manual_check`). Claude 사용량은 직전 확인 1분, 쿠폰·잔액은 5분, Codex 구독 기간은 1분 안이면 다시 묻지 않음. 429 대기 중인 계정은 누르더라도 대기가 끝난 뒤 확인
- API 대기 중 CLI로 계속 물으면 대기가 끝난 뒤 0~11번 만에 다시 제한, 5분 동안 아무것도 묻지 않으면 26~54번 연속 성공 (1분 주기, 2026년 12월 약 9.5시간 기록)

## 로그

설정 폴더의 `usagi.log` (`usagi-core`의 `event_log.rs`).

- 기록: 시각, 계정 번호(`claude-1` 등), 요청 이름, HTTP 상태, 대기 시간, 걸린 시간
- 기록하지 않음: 이메일, 이름, 조직 ID, 토큰, 파일 경로, 주소(URL), 서버 응답 내용, CLI 출력, 오류 문구
- 앱 패닉: 위치(크레이트 안 파일·줄)와 경로·주소·이메일을 가린 문구 한 줄
- 512KB를 넘으면 `usagi.log.1`로 옮겨 두 파일까지만 보관

## 사용량 기록

설정 폴더의 `history.jsonl` (`usagi-core`의 `history.rs`). 설정 `history`가 켜졌을 때만 기록 (기본 꺼짐).

- 한 줄에 값 하나: `ts`(확인 시각), `account_id`(`claude-1` 등), `meter`(그래프 이름), `ratio`(0~1), `resets_at`. 이메일·조직 ID·토큰·경로는 넣지 않음. 계정 번호와 그래프 이름도 형식이 맞을 때만 저장
- 마일스톤 줄: `{"kind":"event","ts","account_id","event":"refill|coupon|credit", "count" | "amount"[, "currency"]}`. `refill`은 `count`(1~100장)만, `coupon`은 `amount`와 `currency`(영문 대문자 세 글자), `credit`은 `amount`와 통화(Claude 잔액, 없으면 Codex 크레딧). 금액은 0 초과 1천만 이하, 소수 둘째 자리. 다른 키가 있거나(`deny_unknown_fields`) 종류·통화·계정 번호 형식이 다르면 읽지 않음. 쿠폰 이름 같은 글자는 저장하지 않음. 마일스톤 줄이 없는 예전 파일도 그대로 읽음
- 마일스톤 찾기 (`Recorder::record`): 계정마다 직전 스냅숏의 리필권(장 수·가장 빠른 만료)·쿠폰(금액·통화·만료)·잔액·Codex 크레딧(무제한이 아닐 때)을 메모리에만 두고 비교. 리필권은 줄었고 직전 만료가 지나지 않았을 때, 쿠폰은 통화마다 직전의 만료 전 쿠폰 합보다 줄어든 만큼, Claude 잔액은 줄어든 금액에서 쿠폰이 줄어든 만큼(만료 포함)을 뺀 나머지, Codex 크레딧은 줄어든 만큼. 처음 본 계정·확인 실패·로그아웃 계정은 비교하지 않고 잊음 (다시 보일 때 처음부터). 시각은 공급자 값을 받은 시각
  - 리필권만 마지막으로 본 값(장 수, 가장 빠른 만료)을 기록 옆 `history-refills.json`(`{"refills":{"<계정 번호>":[장 수, 만료 또는 null]}}`, 100장까지)에 둠. 바뀔 때만 씀. 앱을 다시 켰거나 확인이 막혔던 뒤 처음 보는 계정은 이 값과 비교: 줄었고 그 만료가 지나지 않았으며, 마지막으로 적은 값 뒤에 원래 리셋 시각보다 일찍 새로 시작한 창이 있을 때만 그 창의 시작 시각(리셋 시각 − 창 길이)에 기록. 그런 창이 없으면 때를 몰라 적지 않음. 계정 제거는 그 계정 값을, `clearHistory`는 파일을 지움
- `meter`는 정해진 창 이름과 알려진 모델·묶음 이름만: `5시간`, `주간`, `Fable 주간`, `Opus 4.5 주간`, `Claude·GPT 5시간` (`[이름 ]창`, 40자까지). 창은 `주간` 또는 0으로 시작하지 않는 1~4자리 숫자 + `시간`·`일`·`분`. 모델·묶음 이름은 공급자가 준 글자라 `·`·`-`·`_`·띄어쓰기로 나눈 낱말이 모두 알려진 낱말이어야 함: 첫 낱말은 모델 계열(Claude·Fable·Opus·Sonnet·Haiku·GPT·Codex·o1·o3·o4·Gemini·Gemma·Copilot·Cursor·Grok·Premium·Chat·Completions·Auto·API), 나머지는 계열·등급(Pro·Flash·Mini 등) 낱말이나 버전 번호(1~2자리 숫자 셋까지, `4.5`·`4o`). 목록은 `history.rs`의 `MODEL_FAMILIES`·`MODEL_GRADES`. 사람 이름(`John Smith 5시간`), 처음 보는 낱말(코드명 포함)·한글 이름, 긴 숫자, 이메일·주소·경로, 따옴표·괄호 같은 기호가 있으면 그 그래프는 저장하지 않고, 파일에서 읽을 때도 버림 (화면의 막대는 그대로, 기록만 빠짐)
- 스냅샷에서 정확한 값만 (`exact`, 리셋 시각이 확인 시각 뒤). 로그인 필요·오류·추정 값 제외. 확인 시각은 공급자 값을 받은 시각(`updated_at`)
- 같은 그래프의 이전 값과 비교해 저장: 첫 값, 리셋 주기 바뀜(리셋 시각 120초 넘게 차이), 0.5%p 이상 변화, 15분 지남. 55초 안의 값과 시각이 거꾸로 간 값은 버림 (시계가 10분 넘게 되돌아가면 저장)
  - 시작 전 창: 사용률 0이고 리셋 시각이 확인 시각 + 창 길이(±120초)인 값. 첫 사용 때 창이 시작되므로 그 전에는 공급자가 리셋 시각을 확인할 때마다 밀어서 줌 (Codex·Antigravity 주간). 그 뒤 리셋 시각이 앞 값의 리셋 시각 이후, 이번 확인 시각 + 창 길이 이전이면 같은 주기 (밀려 왔거나 그사이 창이 시작됨). 그래서 시작 전 창은 15분마다만 저장
  - 옛 창 값: 마지막으로 저장한 값보다 리셋 시각이 120초 넘게 이르고, 그 값을 저장한 지 10분 안이면 저장하지 않음 (리셋 직후 옛 창의 값이 한 번 섞여 오는 경우). 10분이 지나도 계속 이르면 저장 (잘못 본 새 창 하나에 기록이 막히지 않게)
- 보관 기간 `historyRetention`: `30d`(기본), `90d`, `1y`, `all` 중 선택. 기록·6시간 간격 정리에 선택한 기간 적용, `all`은 기간 만료 없음. 읽기 한도는 각각 4/8/16/32 MiB, 값 상한은 16,000/32,000/64,000/200,000개이며 이벤트도 기간별 상한 적용. 최근 2일은 원본, 2~30일은 시간별 최솟값·첫 최고값·마지막 값, 30일 이후는 계정·그래프별 UTC 날짜마다 같은 세 값으로 정리. 파일 전체를 스트리밍으로 읽고 원자적으로 교체.
- 기록 끄기는 메모리만 비우고 파일 유지. 꺼진 동안에도 6시간마다 선택한 보관 기간으로 정리. `historyRetention` 변경 시 `storage`는 파일 크기만 즉시 갱신하고, `storagePreview` IPC (`{"cmd":"storagePreview"}`)를 보내면 선택한 보관 기간의 예상 절약량을 계산해 설정 상태를 다시 보냄. `compactHistory` 실행 또는 다음 주기 정리까지 파일 유지. `compactHistory`는 전체 파일을 즉시 정리하며 남는 값·이벤트가 없으면 파일 삭제. `clearHistory`는 파일 삭제, 계정 제거는 선택한 보관 기간 안의 다른 계정 기록 유지. 일반 설정 초기화는 `history.jsonl`과 `historyRetention` 모두 유지.
- 그래프의 가중 평균·최고값·빈 구간은 보관된 값으로 계산. `Recorder::view`는 파일 버전·보기 설정·보관 기간·분·언어·계정별 캐시 사용. 기록 JSON에 `frameStart`·`frameEnd`(epoch 초), `retention`, `storage` 포함. 평소 `storage`는 파일 크기(`bytes`, `sizeText`)만 조회하고 `ready: false`로 표시하며 파일 전체를 읽지 않음. 보관·정리 팝오버에서 `storagePreview` IPC를 보내면 실제 파일 크기와 정리 후 직렬화 크기를 비교해 `points`, `events`, `afterBytes`, `afterSizeText`, `savedBytes`, `savedText`, `removed`, `canCompact`를 채우고 `ready: true`로 표시. 파일 버전·보관 기간·시간·언어별 캐시가 유효하면 계산 결과를 재사용함.
- 보기 범위 `historyRange`: `cycle`, `24h`, `7d`, `30d`, `90d`, `1y`, `all`, `custom`. 보관 기간보다 긴 범위는 가능한 최장 범위로 조정. `all`은 선택한 그래프의 첫 값부터, 값이 없으면 최근 30일부터 표시하며 최소 24시간 확보. 장기 그래프는 약 150개 표본과 간격을 둔 `MM/DD`·`YY/MM` 날짜 눈금 사용. `historySpan`은 epoch 초 두 값이나 시작·끝 날짜와 시각을 저장하며 선택한 보관 기간으로 제한(`all`은 실제 가장 오래된 저장값의 날짜까지, 최소 30일 전), 최소 길이는 1시간. `custom` 최초 선택 시 최근 24시간 표시.
- 주기(`cycles`): 같은 주기는 위의 저장 기준과 같음. 시작 전 창으로 이어지다 창이 시작되면 주기는 창이 시작된 시각(리셋 시각 − 창 길이)부터. 아직 시작 전이면 마지막 값의 리셋 시각 − 창 길이부터 (처음 본 때부터로 두면 쓰지 않은 동안 주기가 창보다 길어짐). 앞뒤 값보다 리셋 시각이 이른 값 하나(이미 저장된 옛 창 값)는 그래프·주기에서 뺌. 맨 끝 값은 다음 값을 보기 전까지 그대로. 다음 주기가 있는 주기는 그 리셋 경계에서 끝남 (`cycles`의 `period`·`span`·`endAt`; `ongoing`은 경계가 없고 리셋 시각이 지나지 않은 마지막 주기만)
- 리셋 경계(`drops`): 앞 주기의 리셋 시각(리필권·요금제 변경으로 일찍 끝났으면 새 창이 열린 시각(앱이 꺼진 동안 열렸으면 처음 본 때보다 이름), 시작 전 창으로 먼저 보였으면 처음 본 시각). 앞 주기의 마지막 값보다 이르지는 않음. 경계 10분 안에 리필권 사용이 없고 앞 주기의 마지막 값과 다음 주기를 처음 본 때 사이에 있으면 그 시각이 경계 (앱이 꺼진 동안 쓴 리필권). 보이는 리셋(리필권 제외)이 12개 이하이고 선 그래프 점 하나가 창보다 짧을 때만 선을 경계마다 끊음 (점 값은 점 가운데가 속한 주기의 값만). 설정 창은 끝난 주기를 경계까지 늘이고 기준선까지 점선, 새 주기는 경계의 기준선에서 시작. 끊어 그릴 때 빈칸이 리셋에 걸치면 점선으로 잇지 않음. 추이만 그릴 때(`drops` 없음, 7일·30일 × 5시간)는 점이 여러 주기의 최고값 추이라 빈칸을 리셋과 상관없이 이음 (일부러: 리셋마다 끊으면 5시간 넘는 빈칸은 이어질 수 없음)
- 마일스톤(`markers`): `historyMsReset`·`historyMsRefill`·`historyMsCoupon`·`historyMsAlerts`(기본 켜짐). 한도 리셋은 선을 끊을 때만, 리필권 사용 10분 안의 리셋은 리필권으로만. 알림 기준선(`alertLines`)은 컨트롤러가 그 그래프의 사용량 알림 기준(1~99%, 알림을 끈 그래프는 없음, 남은 양이면 100 − 기준)으로 붙이고, 기준이 없으면 빈 배열. `hasAlerts`는 기준선 표시 설정과 무관하게 사용량 알림 기준이 있는지 나타냄
- 모의 실행(`mock` 기능)은 기록을 켰을 때 파일이 비어 있으면 30일치 가짜 기록(마일스톤 포함: Claude·Codex 리필권, Claude 쿠폰, Codex 크레딧)을 만듦. 테스트는 실제 설정 폴더 대신 임시 파일 사용

## 업데이트

단추와 자동 업데이트의 동작은 [사용 안내](GUIDE.md#업데이트) 참고. 받고 설치하는 순서:

1. GitHub 최신 릴리스 확인 (`releases/latest`). 베타 포함(`betaUpdates`)이면 최근 릴리스 20개(`releases?per_page=20`)에서 받을 수 있는 가장 새 버전. 골라 설치할 버전 목록도 같은 릴리스 목록에서 (베타 포함이 꺼져 있으면 목록을 한 번 더 받음, 목록을 받지 못해도 새 버전 확인은 그대로)
2. 새 버전이면 이 저장소의 릴리스 파일 내려받기 (Windows `usagi.exe`, macOS `usAgI-mac.zip`)
3. 릴리스 본문의 **파일 검증 정보**에서 SHA-256과 Minisign 서명 읽기. 이전 릴리스의 검증 정보는 첨부에서 읽음
4. 체크섬과 서명을 검증. 서명은 앱에 들어 있는 공개 키(`packaging/usagi-update.pub`)로 확인하며 서명 안의 버전과 파일 이름도 일치해야 함
5. 실행 파일을 바꾸고 다시 시작 (자동으로 받았고 설정 창이 열려 있으면 닫을 때까지 대기)
6. Windows: 새 버전이 뜨면 exe 옆의 `usagi.exe.old`(바꾸기 전 exe)를 지움. 받아 두고 적용하지 못한 `usagi.exe.new`도 다음 실행 때 지움

확인과 내려받기는 Windows·macOS가 같은 코드(`usagi-core`의 `update`)로 하고, 실행 파일 바꾸기만 플랫폼마다 다름.
처음 주소는 GitHub의 https만 허용하고, GitHub이 파일 서버로 넘기는 리다이렉트도 https만 최대 5번 따라감.

체크섬이나 서명이 없거나 맞지 않으면 설치하지 않음. 서명 비밀 키는 저장소에 두지 않고 `main`에서만 쓰이는 GitHub 환경의 비밀값으로만 보관하므로, 릴리스 파일만 바꿔서는 통과할 수 없음 (아래 [업데이트 서명이 막는 것과 못 막는 것](#업데이트-서명이-막는-것과-못-막는-것)).
(공개 키 파일이 비어 있는 빌드는 체크섬만 확인. 릴리스 워크플로는 빈 공개 키로 빌드하지 않음.)

- 베타(미리보기: `0.9.0-beta.1` 같은 태그나 GitHub에서 미리보기로 표시한 릴리스)는 설정 `betaUpdates`(**정보 → 업데이트 줄의 베타 포함**)가 켜졌을 때만 받음. 정하지 않았으면 지금 빌드를 따름 (정식 빌드 끔, 베타 빌드 켬). 끈 베타 빌드는 다음 정식 버전까지 지금 베타에 머묾
- 베타 포함 확인: 초안과 지금보다 새 버전이 아닌 릴리스는 건너뛰고, 정식·베타 중 가장 높은 버전 (베타 사용자도 정식 버전이 나오면 그쪽으로). 릴리스마다 검증은 `releases/latest`와 같고, 파일·체크섬·서명이 없거나 다른 주소인 새 릴리스는 건너뜀. 받을 수 있는 것이 없으면 건너뛴 것 중 가장 새 버전의 오류
- 베타 포함을 끄면 알고 있던 베타 새 버전과 받아 둔 베타, 지난 확인 오류를 버림 (설치하지 않음, 정식 새 버전은 그대로). 켜면 지난 결과와 받아 둔 파일을 지우고 바로 확인만 (받지 않음). 확인 중에 바꾸면 그 결과를 버리고 바뀐 설정으로 다시 확인, 받기·설치 중에 켜면 끝난 뒤 바로 확인만. **모든 설정 초기화**는 기본값으로
- 받아 둔 파일은 버전과 베타 여부를 함께 기억하고, 화면에 보이는 새 버전과 같을 때만 설치. 확인 결과가 다른 버전이거나 새 버전이 없어지면 그 파일을 버림 (자동 업데이트면 새 버전을 다시 받음)
- 같은 버전의 받기·검증이 실패하면 그 버전을 기억해(`state.json`의 `updateFailure`) 다음 자동 시도까지 6시간 → 1일 → 3일 → 7일 기다림. 새 버전이 나오면 바로 받고, **지금 업데이트**·**다시 시도**를 누르면 바로 다시 시도
- 릴리스 정보(`releases/latest`, 릴리스 목록 응답)는 1 MiB까지만 받음 (새 버전 파일은 64 MiB)
- **설치할 버전** (`update::parse_choices`): 릴리스 목록에서 지금 버전을 뺀 새 버전·이전 버전 중, 초안이 아니고 베타 포함 설정에 맞고 파일·체크섬·서명이 있는 릴리스만, 새 버전부터. 받을 수 없는 릴리스는 오류 없이 뺌. 목록을 받지 못한 확인은 지난 목록 유지, 베타 포함을 끄면 베타를 뺌
  - 지금 계정의 공급자를 불러오지 못하는 버전은 뺌 (`update::keeps_accounts`, 공급자마다 첫 지원 버전은 `ProviderId::since`: Claude·Codex 0.3.1, Antigravity 0.6.0, Copilot·Cursor·Grok·Gemini 0.9.0-beta.1, 나머지 0.9.0-beta.3). 예전 버전의 `accounts::load`는 모르는 공급자의 계정을 버리고 그대로 저장하기 때문. 뺀 개수는 `choicesNote`
  - 설정 JSON `update.choices`: `version`, `label`(베타 표시), `title`(`v… 설치 확인`), `detail`(이전 버전 안내, 자동 업데이트를 끄는지, 다시 시작). 지금 버전도 버전 순서 자리에 한 줄 (`current: true`, `label` 끝에 `(현재)`, `title`·`detail` 없음, 다른 버전이 하나도 없으면 빼고 빈 목록). 설정 창은 고르기 전 상자에 그 줄을 표시하고 [설치]를 끔, 본체도 지금 버전의 `installVersion`은 무시. 확인 창의 [설치]는 `{"cmd":"installVersion","id":"<버전>"}`
  - `installVersion`은 목록에 있고 계정을 모두 불러오는 버전만 받음 (화면이 보낸 글자를 그대로 쓰지 않음). 가장 새 버전이 아니고 자동 업데이트가 켜져 있으면 먼저 `autoUpdate`를 끄고 저장, 저장하지 못하면 설치하지 않음. 받아 둔 다른 버전은 버리고 고른 버전을 받아 검증한 뒤 바로 설치 (설정 창이 열려 있어도). 받는 중·패키지 관리자 설치·mock 빌드는 무시
  - 고른 이전 버전을 받다 실패하면 오류와 **다시 시도**. 이전 버전은 "새 버전"으로 표시하지 않음

내려받은 파일을 직접 확인하려면 본문의 서명을 `usagi.exe.minisig`에 저장하고 [minisign](https://jedisct1.github.io/minisign/) 사용:

```bash
minisign -Vm usagi.exe -p packaging/usagi-update.pub
```

## 업데이트 서명이 막는 것과 못 막는 것

목표: 저장소나 릴리스를 손에 넣었더라도 서명 비밀 키가 없으면 설치된 앱에 코드를 보낼 수 없게.

| 손에 넣은 것 | 할 수 있는 일 | 막는 것 |
|---|---|---|
| 릴리스 편집 (파일 교체·본문 수정, 예: `contents: write` 토큰) | 파일과 체크섬, 본문의 서명 바꾸기 | **서명**. 비밀 키 없이는 맞는 서명을 만들 수 없어 앱이 설치하지 않음. 변경 불가 릴리스를 켜면 게시된 파일과 태그 자체를 바꿀 수 없음 (본문은 바꿀 수 있지만 서명은 위조 불가) |
| `main`에 푸시 (버전 올리기, 워크플로 수정) | 원하는 코드를 빌드시켜 서명·게시까지 진행 | 막지 못함 (2026-12-05부터 승인 없이 자동 게시). `main`이 아닌 브랜치의 실행은 `release-signing` 환경을 쓸 수 없음. `main`에 푸시할 수 있는 계정·토큰을 지키는 것이 전부. 승인을 다시 켜려면 [저장소 설정](#저장소-설정) 1 |
| 저장소 관리자 계정 (설정 변경) | 환경 규칙·비밀값 바꾸기 | 막지 못함. 계정을 2단계 인증(가능하면 패스키)으로 지키고 계정 보안 로그 확인 |
| 서명 비밀 키 | 아무 파일이나 서명 | 막지 못함. [서명 키 교체](#서명-키-교체) |

- **체크섬**은 파일과 같은 릴리스에서 오므로 내려받다 깨진 파일만 걸러 냄. 바꿔치기는 서명이 막음
- **예전 버전·다른 파일**: 서명 안의 설명(`usAgI <버전> <파일 이름>`)이 이 버전·이 파일이어야 해서 예전 서명 파일을 새 버전으로, Mac 파일을 Windows 파일로 내놓을 수 없음
- **설치 스크립트**(처음 설치): `minisign`으로 스크립트에 고정한 공개 키와 버전·파일 이름을 확인. `minisign`이 없거나 서명 검증에 실패하면 설치하지 않음 (`USAGI_REQUIRE_SIGNATURE=1`·`-RequireSignature`는 기존 호출과 호환). 스크립트 자체를 `main`에서 받으므로 `main`에 푸시할 수 있으면 스크립트와 고정 키도 바꿀 수 있음. 설치한 뒤에는 앱의 자동 업데이트를 권장
- **Homebrew**: brew는 탭 저장소(`<owner>/homebrew-usagi`)의 Cask에 적힌 SHA-256으로만 확인하고 minisign 서명은 보지 않음. 탭에 쓸 수 있는 사람(`HOMEBREW_TAP_TOKEN` 포함)은 brew 사용자에게 코드를 보낼 수 있음. brew로 설치한 앱은 스스로 업데이트하지 않으므로(`brew upgrade` 안내) 앱의 서명 확인도 적용되지 않음. 토큰을 등록한다면 탭 저장소 하나에만 쓰기 권한이 있는 fine-grained 토큰으로
- **공개 키 고정**: `scripts/check-update-key.sh`가 `packaging/usagi-update.pub`와 설치 스크립트의 키를 고정 값과 비교 (CI와 릴리스 준비 단계). 키를 바꾸려면 세 곳을 함께 고쳐야 해서 키가 슬쩍 바뀌는 일이 눈에 띔
- 가장 강한 방법은 비밀 키를 GitHub에 두지 않고 손으로 서명하는 것(`scripts\sign-release.ps1`). 대신 릴리스마다 서명할 PC가 필요해서 지금은 `main` 전용 환경에서 자동 서명

## 보안

- **로그인·토큰**: 공식 CLI가 관리. 직접 조회는 액세스 토큰을 메모리에서 읽어 해당 제공자의 고정 HTTPS 주소로 보냄. 토큰 파일 쓰기와 갱신은 CLI가 담당
- **프로필 폴더**: usAgI가 계정마다 만드는 폴더는 이 사용자만 접근 (Windows는 상속 권한 차단, macOS는 0700)
- **네트워크**: Claude·Codex 사용량 조회, GitHub 업데이트 확인·내려받기. Antigravity는 이 PC의 로컬 서버(localhost)에만 연결
- **프록시**: 모든 HTTPS 요청이 OS 설정을 따름 (`usagi-core`의 `net`). 환경 변수 `HTTPS_PROXY`·`ALL_PROXY`(`NO_PROXY` 포함)가 있으면 우선, 없으면 Windows 인터넷 옵션(수동 프록시·예외 목록·PAC 주소·자동 검색), macOS 네트워크 설정(수동 프록시·예외 목록·PAC). 루프백 주소는 늘 직접. 프록시 조회 결과는 주소마다 10분 기억
  - `http://` 프록시만 씀. `https://` 프록시는 목적지와의 TLS가 생략돼 토큰이 프록시에 평문으로 가므로 쓰지 않고, SOCKS도 지원하지 않음. 이런 설정만 있으면 직접 연결로 우회하지 않고 요청을 보내지 않음
  - PAC가 여러 경로를 주면 연결이 안 될 때 다음 경로로 (앞에서 최대 4개). PAC에는 `스킴://호스트/`만 넘김
  - PAC 파일 서버가 로그인을 요구해도 Windows 자격 증명으로 다시 시도하지 않음 (자동 검색으로 찾은 PAC는 같은 네트워크의 누구나 낼 수 있음)
  - Windows PAC 스크립트는 WinHTTP 서비스 안에서만 실행 (`WINHTTP_AUTOPROXY_RUN_OUTPROCESS_ONLY`). 서비스가 꺼져 있으면 토큰을 든 앱 프로세스 안에서 실행하지 않고 PAC 실패로 처리
  - 명시한 PAC 주소에 연결하지 못하고 쓸 수 있는 수동 프록시도 없으면 직접 연결하지 않음 (Windows)
- **업데이트 받기 시간**: 연결 15초, 요청 하나의 전체 시간은 릴리스·검증 정보 60초, 새 버전 파일 10분 (느린 연결에서도 끝까지 받도록 본문까지 포함한 전체 시간으로 잼). macOS는 무작위 이름의 이 사용자 전용 임시 폴더에 받고 풂
- **업데이트**: 이 저장소의 GitHub 릴리스 파일만 허용, 체크섬과 서명 필수
- **CLI 준비**: 유효한 파일이나 설치된 CLI를 사용. CLI가 필요한 경우 사용자 선택으로 공급자의 공식 설치 문서를 엶
- **설정 창**: 별도 Slint 실행 파일을 열고 JSON 파이프로 통신. 계정·설정·알림은 본체가 읽고 저장
- **계정 제거**: usAgI 계정·사용량·관련 설정을 제거하고 Claude 상태 표시줄 설정 복원. 프로필·기록 삭제는 usAgI 전용 폴더에 한정
- 프로필과 캐시 삭제는 계정 목록과 알림 설정을 저장한 후 시작. 저장 실패 시 등록과 프로필 유지
- **신규 로그인 취소**: 등록 전 프로필은 대체 프로필로 사용하지 않으며, 취소하면 해당 폴더 정리. 남은 미등록 폴더는 설정의 **일반 → 보관된 프로필**에서 정리 가능

### 실행 위치를 믿지 않음

Windows `usagi.exe`는 설치 없이 내려받기 폴더에서 바로 실행하기도 함. 그 폴더와 작업 폴더에는 다른 파일이 쉽게 생기므로, 실행 파일 옆이나 작업 폴더의 파일을 읽거나 실행하지 않음. exe는 자주 다시 실행되므로(작업 표시줄 좌표 확인, 상태 표시줄 갱신, 로그온 작업) 처음 실행한 뒤에 생긴 파일도 같은 규칙.

- **DLL 검색**: 두 Windows 실행 파일(`usagi.exe`, `usagi-settings.exe`)
  - C 런타임 정적 링크 (`.cargo/config.toml`의 `+crt-static`, MSVC 전체 빌드). `VCRUNTIME140.dll`·`api-ms-win-crt-*`를 찾지 않음
  - 링크할 때 `/DEPENDENTLOADFLAG:0x800` (각 `build.rs`): 가져다 쓰는 DLL(`dwmapi`·`winhttp`·`secur32`·`ncrypt`·`crypt32` 등)은 System32에서만
  - `main` 맨 처음 `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`: 실행 중에 읽는 DLL도 System32에서만
  - CI(`ci.yml` Windows, `release.yml` Windows 빌드)가 `scripts/check-windows-pe.ps1`로 `dumpbin /dependents /loadconfig` 결과를 출력하고, 플래그가 0x800이 아니거나 동적 C 런타임을 쓰면 실패
- **CLI 실행**: 공식 CLI는 모두 `login::quiet_command`로 실행
  - 작업 폴더는 설정 폴더(이 사용자 전용)로 고정. Claude Code의 프로젝트 설정·`CLAUDE.md`도 읽지 않음
  - Windows는 `NoDefaultCurrentDirectoryInExePath=1`: npm의 `codex.cmd`가 부르는 `node`를 cmd.exe가 작업 폴더에서 먼저 찾지 않게
  - PATH에서 찾을 때 빈 항목·`.`·상대 경로는 건너뛰고 항상 절대 경로로 실행 (이름만 주면 Windows는 exe 폴더를 먼저 찾음)
  - macOS는 로그인 셸에서 PATH를 받을 때 5초 제한, 표시 사이의 값만 읽고 상대 경로 항목은 뺌
- **포터블 data 폴더**: exe 옆 `data`(macOS는 앱 옆 `<앱 이름>.data`)는 `usagi.portable`·`config.toml`·`state.json` 중 하나가 있고 아래를 모두 만족할 때만 사용 (`state.json`이 상태 표시줄 명령과 실행할 CLI 위치를 정하므로)
  - 링크(심볼릭 링크·정션)가 아닌 실제 폴더, `config.toml`·`state.json`도 링크가 아닌 파일
  - 소유자가 지금 사용자 (Windows는 SYSTEM·관리자 그룹도 허용)
  - 다른 사용자에게 쓰기 권한이 없음 (Unix: 그룹·기타 쓰기 비트 없음, Windows: 다른 계정에 파일 만들기·삭제·권한 변경 허용 없음. 권한이 없는 FAT·exFAT 드라이브는 사용 안 함)
  - `usagi.portable`·`config.toml`·`state.json`에 인터넷에서 받은 표시가 없음 (Windows `Zone.Identifier` 영역 3·4 또는 영역 값 없음, macOS `com.apple.quarantine`). 진짜 `usagi.exe`와 심어 둔 `data`를 함께 묶은 압축 파일을 막기 위함
  - exe가 내려받기·임시 폴더에 있지 않음 (그곳의 `data`는 쓰지도 옮기지도 않고 알림만)
  - 쓰기로 하면 data 폴더 전체를 이 사용자 전용으로 바꿈 (이미 전용이면 그대로). 조건에 맞지 않으면 기본 설정 폴더를 쓰고 시작할 때 이유와 함께 알림
  - 포터블 모드에서는 data 안의 `runtimes`(예전 버전이 설치한 CLI)를 실행하지 않음
  - exe 옆의 예전 표시 파일 `usagi.portable`만으로는 포터블 모드가 되지 않음
- **설정 실행 파일**: 배포 빌드는 exe에 내장된 설정 창만 실행. exe 옆 `usagi-settings.exe`는 디버그·`mock` 빌드에서만 사용
- **등록**: 내려받기·임시 폴더(macOS App Translocation 포함)에서 실행 중이면 시작 시 실행, 시작 메뉴 바로 가기, Claude Code 상태 표시줄 명령을 등록하지 않음 (`usagi_core::location`)
  - 설정 → 일반에 이유를 표시. Windows 설치형은 **설치 위치로 옮기기**로 `%LOCALAPPDATA%\Programs\usAgI`(`scripts/install-windows.ps1`과 같은 위치)에 복사하고 그 사본으로 다시 시작
  - 이어받기 (`--installed <pid> <예전 exe>`): 설치 위치 사본이 예전 프로세스가 끝나길 기다린 뒤 예전 사본을 가리키는 로그온 작업·Run 값을 넘겨받음. 예전 exe가 내려받기 폴더의 usAgI(버전 정보의 ProductName)면 휴지통으로 옮기고(옆의 `.new`·`.old` 포함) 그 자리에 같은 이름의 바로 가기(`usagi.lnk` → 설치 위치 exe). 임시 폴더의 exe는 그대로
  - 넘기기: 설치 위치에 usAgI가 있는데 내려받기·임시 폴더 사본이 뜨면 이어받기로 설치 위치 사본을 띄우고 끝냄. 설치 위치 사본이 더 오래됐으면 먼저 덮어씀 (실행 중이라 못 바꾸면 넘기지 않음)
  - 시작할 때 설치 위치 사본은 내려받기·임시 폴더 사본을 가리키는 등록을 넘겨받고(대상 파일이 없어졌어도), 그다음 대상 exe가 없어진 로그온 작업·Run 값·시작 메뉴 바로 가기를 지움. Windows는 이 정리를 짧게 실행되는 도우미(`usagi.exe --refresh-registration`, `registration.rs`)에서 처리 (셸·작업 스케줄러 COM이 본체 메모리에 남지 않게). 상태 표시줄은 지금 위치로 다시 걸거나, 걸 수 없으면 원래 상태 표시줄로 되돌림
- **로그온 작업 XML**: `schtasks /XML`에 넘기는 파일은 임시 폴더에 임의 이름으로 새로 만들고(같은 이름의 파일·링크를 열지 않음) 등록 후 지움

## 리소스 측정

```powershell
python scripts\bench.py                  # 이 PC + MacBook(ssh)에 설치된 usAgI 측정 (약 6분)
python scripts\bench.py --only mac       # 한쪽만 (windows · mac)
python scripts\bench.py --app target\release\usagi.exe  # 로컬 빌드 측정 (기록하지 않음)
python scripts\bench.py --compare 0.6.8  # 예전에 측정한 버전과 나란히 비교 (기록하지 않음)
python scripts\bench.py --live           # 지금 쓰는 실제 usAgI의 메모리·CPU·시간당 전력량 (약 20초, 기록하지 않음)
python scripts\bench.py --schedule       # 자동 측정 켜기 (끄기: --unschedule)
```

- 조건: 가짜 계정 2개와 로그 3,001개를 넣은 포터블 사본, 30초 대기 뒤 130초씩 두 번. 메모리는 1초 간격 중앙값, CPU는 ms/분, 두 번의 평균
- 정기 사용량 조회(5분)는 측정 시간에 들어오지 않음. 시작 60초 뒤의 업데이트 확인 한 번은 들어감 (자동 설치는 끔)
- CPU 시간은 그때의 PC 사용에 따라 흔들리므로 버전 차이는 `--compare`로 같은 시간에 나란히 측정. 예전 버전은 업데이트 확인 뒤 "새 버전" 알림을 띄워 값이 커지므로 비교할 때는 양쪽 다 업데이트 확인을 끔
- Windows CPU는 프로세스 사이클(`QueryProcessCycleTime`)을 ms로 환산. `GetProcessTimes`는 15.6 ms 단위라 같은 빌드도 59~140 ms/분으로 흔들림 (사이클은 124~129)
- `--live`: 실행 중인 실제 앱을 읽기만 해서 메모리, CPU(코어 1개·CPU 전체 기준 %), 시간당 전력량의 절대값 표시. 실제 계정과 사용 그대로라 정기 조회·창 전환까지 들어가고, 절전 시간은 빼고 평균. 본체 프로세스만 세므로 작업 표시줄 도우미(위젯이 오른쪽일 때)와 CLI는 제외
  - CPU 정확도: 정답을 아는 부하(1초에 2·20 ms)와 비교해 Windows 1~3%, macOS 4~6% 오차
  - 전력량은 CPU 코어만. macOS는 시스템이 프로세스마다 기록한 에너지(`ri_energy_nj`)이고, 부하를 걸면 Mac 전체 전력은 이 값의 1.6~1.7배 증가 (메모리·전원 손실 등 포함). Windows는 추정값: 일하는 코어의 전력(약 15 W) × CPU 시간, 부하를 걸어 잰 실제 증가분은 코어당 10~18 W
  - 같은 기기에서 버전끼리 비교하는 용도. Windows와 macOS는 메모리 기준, 전력 출처, 계정·사용 상황이 달라 서로 비교하지 않음 (같은 조건은 옵션 없는 측정)
- 측정 파일은 설치된 앱의 사본. 앱이 업데이트 서명을 확인한 파일이라 릴리스 파일을 따로 받아 실행하지 않음
- 실제 앱과 함께 실행되며 실제 계정·설정·자동 실행 등록은 건드리지 않음. Windows 알림 아이콘 등록은 측정 뒤 되돌림
- 공식 수치는 배포 파일로 측정. 개발 빌드(`release`)는 최적화 설정이 달라 변경 전후 비교용
- 결과: `dist/bench/results.md`([사용 안내](GUIDE.md#리소스-사용량) 표 형식과 기록), `dist/bench/results.json`
- 자동 측정: 작업 스케줄러 `usAgI Bench`가 3시간마다 설치된 앱의 버전을 확인해 `x.y.z`의 `x`나 `y`가 마지막 측정보다 올랐을 때만 측정하고 Windows 알림으로 결과 표시. 화면 잠금·전체 화면 중이거나 MacBook에 연결되지 않으면 다음 확인 때 다시 시도. 같은 버전에서 세 번 실패하면 중단. 기록은 `dist/bench/auto.log`

## 릴리스 만들기

### 처음 한 번: 서명 키 만들기

```powershell
cargo run -p usagi-sign -- keygen
Get-Content "$env:USERPROFILE\.usagi\update-signing.key" -Raw | gh secret set UPDATE_SIGNING_KEY --env release-signing
```

- 비밀 키: `%USERPROFILE%\.usagi\update-signing.key` (저장소 밖). 안전한 곳에 백업
- 공개 키: `packaging/usagi-update.pub`에 기록. 이 파일을 커밋하면 다음 빌드부터 서명 없는 업데이트를 받지 않음. `scripts/check-update-key.sh`의 고정 값과 설치 스크립트의 키도 같은 값으로
- 비밀값 `UPDATE_SIGNING_KEY`: `release-signing` 환경에 등록 (저장소 수준 비밀값으로 두지 않음, [저장소 설정](#저장소-설정)). 키에 비밀번호를 걸었으면 `UPDATE_SIGNING_PASSWORD`도 같은 환경에
- 키를 바꾸면 예전 키가 들어 있는 설치본은 새 버전을 받지 못하므로 [서명 키 교체](#서명-키-교체) 절차를 따름

### 릴리스마다

1. `CHANGELOG.md` 맨 위에 `## [x.y.z] - 날짜` 섹션 작성
2. `scripts\release.ps1 -Version x.y.z -Commit` (버전 올리기 → 테스트·컴파일 확인 → 버전 파일 커밋, push는 하지 않음)
3. `git push origin main` (태그는 올리지 않음. 게시할 때 CI가 그 커밋에 `vx.y.z` 태그 생성)
4. GitHub Actions(`.github/workflows/release.yml`)가 자동 실행
   - **준비**: 아직 게시하지 않은 버전이고 `CHANGELOG.md`에 그 섹션이 있을 때만 진행. 같은 이름의 태그가 다른 커밋에 있으면 중단. 릴리스 노트 추출
   - **빌드**: Windows 본체·Windows 설정 창·Mac 본체(ARM·Intel)·Mac 설정 창(ARM·Intel)·공통 테스트(Windows)·서명 도구를 준비 단계를 기다리지 않고 각자 다른 러너에서 동시에. 묶기 단계에서 Windows는 본체에 설정 창을 합치고, Mac은 유니버설 ZIP 생성. macOS 테스트는 같은 커밋의 `ci.yml`이 실행 (무료 요금제의 macOS 동시 작업 5개 제한 때문에 릴리스 쪽에서는 빼서 Mac 빌드가 줄을 서지 않게)
   - **서명**: 빌드가 모두 끝나면 `release-signing` 환경(`main` 전용, 승인자 없음)에서 바로 시작. 이 작업만 비밀 키를 받아 파일마다 서명(`.minisig`)을 만듦. 공개 키가 비었거나 고정 값과 다르거나 비밀값이 없으면 실패
   - **게시**: 서명을 한 번 더 확인하고 릴리스 본문의 **파일 검증 정보** 접기 영역에 SHA-256과 서명을 넣음. 배포 파일을 올린 뒤 공개하고, `HOMEBREW_TAP_TOKEN` 비밀값이 있으면 Homebrew 탭 갱신. 이 작업은 서명 비밀값을 받지 않음

서명이나 게시가 실패하면 아무것도 게시되지 않음. 빌드 산출물은 실행 페이지에 7일간 남아 실패한 작업만 다시 실행 가능 (`gh run rerun <실행 id> --failed`). 환경 보호 규칙을 바꾸면 그때 승인을 기다리던 서명 작업은 거절로 끝나므로 같은 방법으로 다시 실행.
이미 게시된 릴리스에 서명을 다시 올릴 때는 `scripts\sign-release.ps1 -Version x.y.z`. 본문에 서명이 이미 있으면(이전 릴리스는 `.minisig` 첨부) 먼저 확인하고 맞지 않으면 서명하지 않음. 파일마다 SHA-256을 보여 주고 태그 이름을 직접 입력해야 서명. 본문의 체크섬(이전 릴리스는 `SHA256SUMS.txt`)은 같은 릴리스에서 온 값이라 증거가 아니므로, 보여 준 SHA-256을 직접 빌드한 파일이나 그 버전을 빌드한 Actions 실행의 산출물·서명 작업 로그와 비교. 검증 첨부가 있는 릴리스의 서명 첨부도 갱신(변경 불가 릴리스는 본문만). `-NoUpload`로 서명과 갱신할 본문을 로컬에서 확인 가능.

0.3.0은 기존 앱도 자동 업데이트할 수 있도록 `usagi.exe`와 `usAgI-mac.zip`의 `.sha256`·`.minisig`를 함께 첨부. 0.3.1부터 검증 정보는 본문에만 게시. 0.3.0을 지나친 0.2.1 이하 앱은 한 번 수동 업데이트 필요. 설치 스크립트는 릴리스 본문에서 SHA-256과 서명을 읽고, 이전 릴리스는 첨부를 사용.

| 릴리스 파일 | 쓰는 곳 |
|---|---|
| `usagi.exe` | Windows 다운로드·자동 업데이트 |
| `usAgI-mac.zip` | Mac 직접 다운로드·Homebrew·설치 스크립트·자동 업데이트 |

### CI와 캐시

- main 푸시와 PR: `ci.yml`이 세 OS에서 테스트와 컴파일 확인만 실행 (2~3분). 릴리스 빌드는 버전을 올린 커밋에서 한 번만 실행
- 캐시: 릴리스 빌드가 main에서 돌아 의존성 캐시를 main에 저장하고, 다음 릴리스가 그 캐시를 받아 씀 (태그에서 만든 캐시는 다른 태그가 못 읽어서 예전 구조는 매번 처음부터 빌드하기 쉬웠음). 캐시를 미리 데우는 수동 실행은 필요 없음
- 캐시 저장: `scripts/ci-deps-hash.sh`의 의존성 지문(외부 의존성·기능·프로필·Rust 버전, 우리 버전 번호 제외)이 지난번과 같으면 큰 캐시를 다시 올리지 않음. 버전만 올린 릴리스는 작업마다 업로드 시간을 아낌
- `release.yml`은 `Cargo.toml`·`Cargo.lock`이 바뀐 main 푸시에서만 실행. 의존성만 바뀐 푸시는 빌드만 해서 캐시를 미리 새로 만듦 (게시 안 함)
- 테스트·컴파일 확인은 디버그 정보 없이(`CARGO_PROFILE_DEV_DEBUG=0`) 빌드해서 빠르고 캐시가 작음
- `vendor/parley`는 경로 의존성이라 캐시를 받아도 다시 빌드될 수 있음. 다시 빌드되면 그 위의 Slint 크레이트도 함께 빌드돼 설정 창 빌드가 약 10초 늘어남 (Windows 로컬 측정: 183 → 193초)
- 수동 실행(Actions → Build & Release → **Run workflow**)은 빌드만 하고, 실행 페이지에서 산출물과 `timings-*` 컴파일 리포트를 7일간 확인 가능. main에서 **publish**를 켜면 아직 게시하지 않은 버전을 게시. **save_cache**를 켜면 main이 아닌 브랜치에도 의존성 캐시를 저장 (그 브랜치에서만 읽힘, 캐시 효과 확인용)

### 서명 키 교체

지금은 키가 하나(온라인 키 A, `release-signing` 환경)뿐이라 A를 잃거나 유출되면 설치본을 새 키로 옮길 방법이 없음 (모두 수동 재설치). 그래서 오프라인 예비 키를 미리 앱에 넣어 두는 계획:

1. **준비 (한 번)**: 인터넷에 연결하지 않은 PC에서 예비 키 B를 만들고(`usagi-sign keygen --key <USB 경로>`, 공개 키 파일은 따로 보관) 비밀 키는 GitHub에 올리지 않음. 두 곳 이상에 백업
2. **앱이 키 여러 개를 믿게**: `update.rs`·`usagi-sign`이 `packaging/usagi-update.pub`의 키 줄을 모두 읽고 그중 하나로 서명되면 통과하게 고친 뒤(현재는 한 줄만 읽음, 구현 필요) B의 공개 키를 추가. `scripts/check-update-key.sh`의 고정 값과 설치 스크립트도 두 키로. 이 버전을 A로 서명해 게시하면 그 뒤 설치본은 A와 B를 모두 믿음
3. **A를 잃거나 유출되면**: `release-signing`의 `UPDATE_SIGNING_KEY`를 바로 삭제 → A를 빼고 새 예비 키 C를 넣은 버전을 빌드 → 오프라인 PC에서 B로 서명해 게시(`sign-release.ps1`) → 새 온라인 키를 만들어 환경에 등록하는 다음 교체도 같은 방식. 2단계 이전 버전을 쓰는 설치본은 수동 재설치 안내
4. 유출된 키로 서명된 릴리스는 그 키를 믿는 설치본이 받으므로, 교체는 그 뒤의 피해를 막는 일. 평소에는 A가 `main`의 릴리스 실행에서만 쓰이게 하는 것이 먼저

### 저장소 설정

릴리스 서명을 `main` 전용 환경에 묶는 GitHub 설정. 워크플로(`release.yml`)는 이 설정이 없어도 동작하지만(환경은 처음 쓸 때 보호 규칙 없이 자동 생성) 그때는 모든 브랜치에서 서명 가능. 순서: 이 워크플로를 `main`에 합친 뒤 1 → 2 (2를 먼저 하면 이전 워크플로의 게시가 비밀값을 못 찾아 실패).

1. **`release-signing` 환경**: `main`에서만 사용, 승인자 없음 (2026-12-05부터 자동 게시. 그 전에는 저장소 관리자가 매번 승인). 웹 설정(Settings → Environments → release-signing)에서 **Allow administrators to bypass configured protection rules**는 끔
   ```bash
   gh api -X PUT repos/Ba-koD/usAgI/environments/release-signing --input - <<'JSON'
   {"wait_timer": 0, "prevent_self_review": false, "reviewers": [],
    "deployment_branch_policy": {"protected_branches": false, "custom_branch_policies": true}}
   JSON
   gh api -X POST repos/Ba-koD/usAgI/environments/release-signing/deployment-branch-policies -f name=main -f type=branch
   ```
   승인을 다시 켜려면 `reviewers`를 `[{"type": "User", "id": 69419835}]`로 (승인자 id: `gh api users/Ba-koD -q .id`). 승인자가 한 명뿐이라 `prevent_self_review`는 끔(켜면 아무도 승인 못 함)
2. **서명 비밀값을 환경으로 옮김**: GitHub 비밀값은 다시 읽을 수 없으므로 비밀 키 파일이 있는 PC에서. 파일이 없으면 저장소 수준 비밀값을 지우지 말고 [서명 키 교체](#서명-키-교체)부터
   ```powershell
   Get-Content "$env:USERPROFILE\.usagi\update-signing.key" -Raw | gh secret set UPDATE_SIGNING_KEY --env release-signing -R Ba-koD/usAgI
   gh secret list --env release-signing -R Ba-koD/usAgI
   gh secret delete UPDATE_SIGNING_KEY -R Ba-koD/usAgI
   ```
3. **`main` 규칙**: 삭제와 강제 푸시 금지 (평소처럼 `main`에 바로 푸시 가능). 커밋 서명 필수(`required_signatures`)나 PR 필수(`pull_request`)는 일하는 방식이 바뀌므로 따로 결정
   ```bash
   gh api -X POST repos/Ba-koD/usAgI/rulesets --input - <<'JSON'
   {"name": "main 보호", "target": "branch", "enforcement": "active",
    "conditions": {"ref_name": {"include": ["~DEFAULT_BRANCH"], "exclude": []}},
    "rules": [{"type": "deletion"}, {"type": "non_fast_forward"}], "bypass_actors": []}
   JSON
   ```
4. **`v*` 태그 규칙**: 릴리스 태그 삭제·이동 금지. 만들기는 막지 않음 (게시 작업이 태그를 만듦)
   ```bash
   gh api -X POST repos/Ba-koD/usAgI/rulesets --input - <<'JSON'
   {"name": "릴리스 태그 보호", "target": "tag", "enforcement": "active",
    "conditions": {"ref_name": {"include": ["refs/tags/v*"], "exclude": []}},
    "rules": [{"type": "deletion"}, {"type": "non_fast_forward"},
              {"type": "update", "parameters": {"update_allows_fetch_and_merge": false}}],
    "bypass_actors": []}
   JSON
   ```
5. **변경 불가 릴리스**: 게시한 릴리스의 파일과 태그를 바꿀 수 없음. 제목·본문은 고칠 수 있어 `sign-release.ps1`의 본문 갱신은 그대로 됨. 게시 작업은 초안에 파일을 모두 올린 뒤 공개하므로 영향 없음
   ```bash
   gh api -X PUT repos/Ba-koD/usAgI/immutable-releases
   gh api repos/Ba-koD/usAgI/immutable-releases
   ```

확인: `gh api repos/Ba-koD/usAgI/environments`, `gh api repos/Ba-koD/usAgI/rulesets`, `gh secret list -R Ba-koD/usAgI` (저장소 수준에 `UPDATE_SIGNING_KEY`가 없어야 함).

저장소를 다시 만들 때: 서명 키를 등록하기 전에 게시가 돌지 않도록 Actions를 끈 채 `main`과 태그를 올리면, Actions를 켠 뒤에도 워크플로가 등록되지 않아 수동 실행이 안 됨. 워크플로 파일이 바뀐 커밋을 `main`에 올려야 등록됨 (문서만 바뀐 커밋으로는 안 됨). 릴리스는 예전 제목·본문·파일 그대로 오래된 순서로 다시 만들고 마지막 버전만 최신으로 지정 (본문의 체크섬·서명이 그대로라 설치본의 업데이트 확인은 영향 없음)

## 기록의 여러 그래프 선택

기록 화면의 선택: 활성 계정에 대해 `prefs.historyMeters` 문자열 배열에 저장. `historyMeterToggle` 명령은 하나 이상 남기면서 그래프를 선택·해제하고 표시 순서로 정렬. 기존 `prefs.historyMeter`는 첫 선택을 가리킴. 이전 `historyMeter` 명령은 단일 선택으로 변경, 계정 변경 시 선택 초기화. 선택이 없으면(또는 그 계정에 없는 그래프면) 지금도 오는 그래프(계정의 마지막 값에서 1시간 안에 값이 있는 그래프, `CURRENT_METER_SECS`) 중 가장 짧은 창, 그런 그래프가 없으면 가장 짧은 창. 요금제가 바뀌어 더 오지 않는 그래프(예: Codex 5시간)는 목록에 남고 직접 고를 때만 표시.

기록 JSON: 기존 단일 그래프 필드와 `selectedMeters`·`series` 제공. `series`의 각 항목은 `key`, `label`, `colorIndex`, `samples`, `drops`, `hits`, `peakAt`, `peakVal` 포함. 모든 선택 그래프는 같은 `frameStart`·`frameEnd`와 샘플 칸을 공유. 이번 주기는 기준 그래프(`historyCycleMeter`, 고른 그래프가 아니면 첫 선택)의 창, 전체 기간은 선택 그래프 중 가장 오래된 기록 기준. `cycleMeter`는 실제 기준 그래프 키, `cycleLabel`은 여러 그래프일 때 기간 칸 글자(`5시간 주기`·`Weekly cycle`, 하나면 ""). 여러 그래프의 이번 주기 `span`은 `cycleLabel`로 시작. `historyCycleMeter` pref는 고른 그래프 키만 받고 기간을 `cycle`로 바꿈, 계정 변경·일반 초기화 때 삭제. 맨 위의 단일 그래프 필드는 첫 선택의 값으로 유지. 여러 그래프 선택 시 알림선·마일스톤·KPI·최근 주기를 합치고 `meter`·`colorIndex`로 출처 표시. 계정 단위 리필·쿠폰·크레딧 마일스톤은 한 번만 표시하고 리셋만 그래프별로 표시.

## 소프트웨어 렌더러 사본

`vendor/i-slint-renderer-software`: Slint 1.19.1의 소프트웨어 렌더러 사본. Windows `ReusedBuffer` 부분 다시 그리기에서 겹치는 더티 사각형에 반투명 Path를 두 번 합성하던 문제를 `path.rs`의 겹치지 않는 사각형 분해로 수정. 원본 체크섬, 수정 범위, Slint 업그레이드 절차는 `vendor/i-slint-renderer-software/USAGI.md` 참고. upstream의 warn 수준 `unexpected_cfgs` `check-cfg` 표 유지. 단위 테스트는 `cargo test --manifest-path vendor/i-slint-renderer-software/Cargo.toml --features path` 실행.

## 추가 공급자 사용량 원본

- Devin Desktop / Windsurf: 공급자 ID `windsurf` 유지. 실행 중인 Devin Desktop 또는 Windsurf `language_server`의 `GetUserStatus` 로컬 루프백 응답. 프로세스의 IDE 식별자와 CSRF 인자 확인 후 해당 서버에만 요청. 일간·주간 할당량과 기존 프롬프트·플로우 크레딧 해석. 브라우저 쿠키·저장 토큰 읽기 없음.
- JetBrains AI: 설치된 IDE의 `options/AIAssistantQuotaManager2.xml` 중 최근 유효 파일. 읽기 전용으로 `quotaInfo`와 `nextRefill` 값 해석. 네트워크 요청·토큰 읽기 없음.
- Kiro: 공식 `kiro-cli chat --no-interactive "/usage"` 출력. 명령 인자를 직접 전달하고 실행 시간과 출력 크기 제한. 브라우저 쿠키·토큰 파일 읽기 없음.
