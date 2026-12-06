"""대기 상태 리소스 측정 (docs/GUIDE.md "리소스 사용량"의 수치).

  python scripts/bench.py                   이 PC + MacBook(ssh)에 설치된 usAgI 측정 (약 6분)
  python scripts/bench.py --only windows    한쪽만 (windows · mac)
  python scripts/bench.py --app <경로>      이 기기에서 로컬 빌드 측정 (usagi.exe · usAgI.app, 기록하지 않음)
  python scripts/bench.py --compare 0.6.8   예전에 측정한 버전과 같은 시간에 나란히 비교 (기록하지 않음)
  python scripts/bench.py --live            지금 쓰는 실제 usAgI의 메모리·CPU·전력량 (약 20초, 앱은 읽기만, 기록하지 않음)
  python scripts/bench.py --schedule        x.y.z의 x·y가 오르면 자동 측정 (작업 스케줄러 "usAgI Bench", 3시간마다 확인)
  python scripts/bench.py --unschedule      자동 측정 끄기

조건: 가짜 계정 2개와 로그 3,001개를 넣은 포터블 사본을 띄우고 30초 뒤부터 130초씩 두 번. 메모리는 1초 간격 샘플의
중앙값, CPU는 ms/분, 두 번의 평균. 정기 사용량 조회(5분)는 측정 시간에 들어오지 않고, 시작 60초 뒤의 업데이트 확인
한 번은 들어감 (자동 설치는 끔). CPU는 그때의 PC 사용에 따라 흔들리므로 버전 차이는 --compare로 확인: 예전 버전은
업데이트 확인 뒤 "새 버전" 알림을 띄워 값이 커지므로 비교할 때는 양쪽 다 업데이트 확인을 끔.

--live는 실제 계정·설정·사용 그대로라 정기 조회와 창 전환까지 들어간 값. CPU는 켠 뒤 전체의 평균 (절전 시간 제외).
전력량은 usAgI가 한 시간 동안 CPU 코어로 쓰는 mWh: macOS는 시스템이 프로세스마다 기록한 에너지, Windows는 추정값
(코어 하나를 잠깐 100%로 돌려 전력계로 잰 W × usAgI의 CPU 시간). 화면·GPU 등은 들어가지 않음.
CPU·전력량은 본체 프로세스만: Windows에서 위젯이 오른쪽일 때 도는 작업 표시줄 도우미와 CLI는 들어가지 않음.

측정 파일은 설치된 앱(앱이 업데이트 서명을 확인한 파일)의 사본. 내려받은 파일을 서명 확인 없이 실행하지 않음.
실제 앱·계정·자동 실행 등록은 그대로. 결과: dist/bench/results.md, results.json
"""
import argparse
import ctypes
import json
import os
import platform
import plistlib
import re
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import urllib.request
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from pathlib import Path
from xml.sax.saxutils import escape

WINDOWS = os.name == "nt"
HERE = "windows" if WINDOWS else "mac"
APP_NAME = "usagi.exe" if WINDOWS else "usAgI.app"
MAC_HOST = "MacBook"
REPO = "Ba-koD/usAgI"
TASK = "usAgI Bench"
MAX_FAILURES = 3
MB = 1024 * 1024
NO_WINDOW = {"creationflags": 0x08000000} if WINDOWS else {}


class Unreachable(Exception):
    """MacBook 꺼짐·잠자기 (자동 측정은 실패로 세지 않고 다음에 다시)"""


def run(*args, **kwargs):
    return subprocess.run(args, capture_output=True, text=True, encoding="utf-8", errors="replace", **NO_WINDOW, **kwargs)


def minor(version):
    """0.6.8 → (0, 6)"""
    return tuple(int(n) for n in version.split(".")[:2])


def order(version):
    return tuple(int(n) for n in re.findall(r"\d+", version))


# ------------------------------------------------------------------ 측정 사본 준비


def installed_app():
    if WINDOWS:
        return Path(os.environ["LOCALAPPDATA"], "Programs", "usAgI", APP_NAME)
    return Path("/Applications", APP_NAME)


def app_version(app):
    if WINDOWS:
        path = str(app).replace("'", "''")
        return run("powershell", "-NoProfile", "-Command", f"(Get-Item -LiteralPath '{path}').VersionInfo.FileVersion").stdout.strip()
    with open(app / "Contents/Info.plist", "rb") as f:
        return plistlib.load(f)["CFBundleShortVersionString"]


def copy_app(source, folder):
    folder.mkdir(parents=True, exist_ok=True)
    target = folder / APP_NAME
    if WINDOWS:
        shutil.copyfile(source, target)
    else:
        subprocess.run(["ditto", str(source), str(target)], check=True)
        # 격리 표시가 남으면 임시 위치에서 실행돼 옆의 data 폴더를 못 찾고 실제 데이터 폴더를 씀
        subprocess.run(["xattr", "-dr", "com.apple.quarantine", str(target)], check=True)
    return target


def seed(folder, source, update_check):
    """포터블 사본: 앱 + 가짜 계정 2개(Claude 로그 3,000개, Codex 로그 1개)"""
    copy_app(source, folder)
    data = folder / ("data" if WINDOWS else "usAgI.data")
    now = datetime.now(timezone.utc)
    stamp = lambda t: t.isoformat().replace("+00:00", "Z")
    claude, codex = data / "fake/claude", data / "fake/codex"
    sessions = codex / "sessions" / now.strftime("%Y/%m/%d")
    sessions.mkdir(parents=True)
    for i in range(3000):
        project = claude / "projects" / f"bench-{i // 100:02d}"
        project.mkdir(parents=True, exist_ok=True)
        line = {
            "type": "assistant", "timestamp": stamp(now - timedelta(minutes=5 * (3000 - i))), "requestId": f"r-{i}",
            "message": {"id": f"m-{i}", "model": "claude-opus-5-5", "content": [{"type": "text", "text": "hi"}],
                        "usage": {"input_tokens": 10, "output_tokens": 20}},
        }
        (project / f"session-{i:04d}.jsonl").write_text(json.dumps(line) + "\n", encoding="utf-8")
    reset = int(time.time()) + 3 * 3600
    limits = {"primary": {"used_percent": 44.0, "window_minutes": 300, "resets_at": reset},
              "secondary": {"used_percent": 21.0, "window_minutes": 10080, "resets_at": reset + 4 * 86400}}
    (sessions / "rollout-bench.jsonl").write_text(json.dumps({"timestamp": stamp(now), "payload": {"rate_limits": limits}}) + "\n", encoding="utf-8")
    state = {
        "accounts": [
            {"id": "claude-1", "provider": "claude", "dir": str(claude), "label": "테스트", "show": True},
            {"id": "codex-1", "provider": "codex", "dir": str(codex), "label": "테스트", "show": True},
        ],
        "prefs": {"side": "right", "notify": False, "autoUpdate": False, "updateCheck": update_check, "widget": True},
    }
    (data / "state.json").write_text(json.dumps(state, ensure_ascii=False), encoding="utf-8")
    (data / "usagi.portable").write_text("usAgI bench data folder", encoding="ascii")
    return data


# ------------------------------------------------------------------ 프로세스 (Windows: 전용·전체 작업 집합, macOS: Physical Footprint·RSS)

if WINDOWS:
    import winreg
    from ctypes import wintypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    ENUM_PROC = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    kernel32.K32GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD]
    kernel32.GetProcessTimes.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(ctypes.c_uint64)] * 4
    kernel32.QueryProcessCycleTime.argtypes = [wintypes.HANDLE, ctypes.POINTER(ctypes.c_uint64)]
    kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel32.QueryFullProcessImageNameW.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD)]
    kernel32.GetCurrentThread.restype = wintypes.HANDLE
    kernel32.SetThreadAffinityMask.argtypes = [wintypes.HANDLE, ctypes.c_size_t]
    user32.FindWindowW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
    user32.FindWindowW.restype = wintypes.HWND
    user32.EnumWindows.argtypes = [ENUM_PROC, wintypes.LPARAM]
    user32.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
    user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]

    class MemoryCounters(ctypes.Structure):
        """PROCESS_MEMORY_COUNTERS_EX2"""
        _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD), ("peak", ctypes.c_size_t), ("resident", ctypes.c_size_t),
                    ("other", ctypes.c_size_t * 7), ("private", ctypes.c_size_t), ("shared_commit", ctypes.c_uint64)]

    # 프로세스 사이클은 고정 기본 클럭으로 셈 → ms로 환산. GetProcessTimes는 15.6ms 단위라 대기 중인 앱에는 너무 거침
    # (거의 같은 빌드를 네 번 측정: CPU 시간 59~140ms/분, 사이클 124~129ms/분)
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as key:
        CYCLES_PER_MS = winreg.QueryValueEx(key, "~MHz")[0] * 1000

    def usage(handle):
        """(앱 메모리, 전체 상주, 누적 CPU ms)"""
        memory, cycles = MemoryCounters(cb=ctypes.sizeof(MemoryCounters)), ctypes.c_uint64()
        if not kernel32.K32GetProcessMemoryInfo(handle, ctypes.byref(memory), memory.cb) or not kernel32.QueryProcessCycleTime(handle, ctypes.byref(cycles)):
            raise ctypes.WinError(ctypes.get_last_error())
        return memory.private / MB, memory.resident / MB, cycles.value / CYCLES_PER_MS

    def core_watts():
        """코어 하나가 일할 때의 전력(W): 코어 세 개를 차례로 100%로 돌려 CPU 전력계(RAPL)로 잰 중앙값. 코어별 전력계가 없으면 None"""
        script = r"(Get-Counter '\Energy Meter(*)\Power' -SampleInterval 2).CounterSamples | ForEach-Object { '{0} {1:0}' -f $_.InstanceName, $_.CookedValue }"
        watts = []
        for quarter in (1, 2, 3):
            kernel32.SetThreadAffinityMask(kernel32.GetCurrentThread(), 1 << os.cpu_count() * quarter // 4)
            meter = subprocess.Popen(["powershell", "-NoProfile", "-Command", script], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, **NO_WINDOW)
            while meter.poll() is None:
                for _ in range(1_000_000):
                    pass
            cores = re.findall(r"_core\d+_core (\d+)", meter.communicate()[0].lower())
            if not cores:
                return None
            # 돌린 코어가 가장 높음 (mW)
            watts.append(max(map(int, cores)) / 1000)
        return statistics.median(watts)

    def slept(since):
        """그 시각(유닉스 초) 뒤의 절전 시간(초). Windows가 깨어날 때마다 남기는 기록 사용"""
        script = ("$ErrorActionPreference='Stop'; try { Get-WinEvent -FilterHashtable @{LogName='System';"
                  "ProviderName='Microsoft-Windows-Power-Troubleshooter';Id=1;StartTime=[DateTimeOffset]::FromUnixTimeSeconds(%d).LocalDateTime}"
                  " | ForEach-Object { '{0} {1}' -f ([DateTimeOffset]$_.Properties[0].Value).ToUnixTimeSeconds(), ([DateTimeOffset]$_.Properties[1].Value).ToUnixTimeSeconds() } }"
                  " catch { if ($_.FullyQualifiedErrorId -notlike 'NoMatchingEventsFound*') { throw } }; exit 0") % since
        done = run("powershell", "-NoProfile", "-Command", script)
        if done.returncode:
            raise RuntimeError(f"절전 기록을 읽지 못함: {done.stderr.strip()}")
        spans = [tuple(map(int, line.split())) for line in done.stdout.split("\n") if line.strip()]
        return sum(max(0, wake - max(sleep, since)) for sleep, wake in spans)

    @contextmanager
    def real_app():
        """지금 쓰는 실제 usAgI. 반환: 앱 경로, 켜져 있던 분(절전 제외), 측정 함수, 전력 함수(분당 CPU ms → 평균 W, 모르면 None)"""
        # 포터블·측정 사본과 개발 빌드는 창 제목 뒤에 표시가 붙음
        window = user32.FindWindowW("usAgIHost", "usAgI")
        owner = wintypes.DWORD()
        if not window or not user32.GetWindowThreadProcessId(window, ctypes.byref(owner)):
            raise RuntimeError("실행 중인 usAgI 없음")
        handle = kernel32.OpenProcess(0x1000, False, owner.value)  # PROCESS_QUERY_LIMITED_INFORMATION
        if not handle:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            path, size = ctypes.create_unicode_buffer(32768), wintypes.DWORD(32768)
            created, *others = (ctypes.c_uint64() for _ in range(4))
            if not kernel32.QueryFullProcessImageNameW(handle, 0, path, ctypes.byref(size)) or not kernel32.GetProcessTimes(
                handle, ctypes.byref(created), *map(ctypes.byref, others)
            ):
                raise ctypes.WinError(ctypes.get_last_error())
            started = created.value / 1e7 - 11644473600
            minutes = (time.time() - started - slept(started)) / 60
            yield Path(path.value), minutes, lambda: usage(handle), lambda cpu: (core_watts() or 0) * cpu / 60000 or None
        finally:
            kernel32.CloseHandle(handle)

    class App:
        def __init__(self, folder):
            self.process = subprocess.Popen([str(folder / APP_NAME)], cwd=folder)
            self.handle = int(self.process._handle)

        def sample(self):
            """(앱 메모리, 전체 상주, 누적 CPU ms)"""
            if self.process.poll() is not None:
                raise RuntimeError(f"측정 중 앱 종료 (코드 {self.process.returncode})")
            return usage(self.handle)

        def close(self):
            # 강제 종료하면 알림 영역에 아이콘이 남으므로 창을 닫아 끝냄
            def visit(window, _):
                owner, name = wintypes.DWORD(), ctypes.create_unicode_buffer(64)
                user32.GetWindowThreadProcessId(window, ctypes.byref(owner))
                user32.GetClassNameW(window, name, 64)
                if owner.value == self.process.pid and name.value == "usAgIHost":
                    user32.PostMessageW(window, 0x0010, 0, 0)  # WM_CLOSE
                return True

            user32.EnumWindows(ENUM_PROC(visit), 0)
            try:
                self.process.wait(10)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(10)

    @contextmanager
    def keep_environment():
        """측정하는 동안 잠자기 방지. 포터블 사본이 바꾸는 알림 아이콘 등록은 끝나고 되돌림"""
        path = r"Software\Classes\AppUserModelId\usAgI.UsageRabbit"
        saved = []
        try:
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, path) as key:
                saved = [winreg.EnumValue(key, i) for i in range(winreg.QueryInfoKey(key)[1])]
        except FileNotFoundError:
            pass
        kernel32.SetThreadExecutionState(0x80000001)  # ES_CONTINUOUS | ES_SYSTEM_REQUIRED
        try:
            yield
        finally:
            kernel32.SetThreadExecutionState(0x80000000)
            if saved:
                with winreg.CreateKey(winreg.HKEY_CURRENT_USER, path) as key:
                    for name, value, kind in saved:
                        winreg.SetValueEx(key, name, 0, kind, value)

else:
    libc = ctypes.CDLL("/usr/lib/libSystem.B.dylib")

    class Usage(ctypes.Structure):
        """rusage_info_v0"""
        _fields_ = [("uuid", ctypes.c_uint8 * 16), ("user", ctypes.c_uint64), ("system", ctypes.c_uint64), ("wakeups", ctypes.c_uint64 * 2),
                    ("pageins", ctypes.c_uint64), ("wired", ctypes.c_uint64), ("resident", ctypes.c_uint64), ("footprint", ctypes.c_uint64),
                    ("started", ctypes.c_uint64), ("exited", ctypes.c_uint64)]

    class EnergyUsage(ctypes.Structure):
        """rusage_info_v6에서 ri_energy_nj만"""
        _fields_ = [("before", ctypes.c_uint8 * 336), ("energy", ctypes.c_uint64), ("after", ctypes.c_uint64 * 15)]

    class Timebase(ctypes.Structure):
        _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]

    timebase = Timebase()
    libc.mach_timebase_info(ctypes.byref(timebase))
    # CPU 시간은 mach 틱 단위 (Apple Silicon 125/3 ns, Intel 1 ns)
    TICK_MS = timebase.numer / timebase.denom / 1e6
    libc.mach_absolute_time.restype = ctypes.c_uint64

    def rusage(pid):
        usage = Usage()
        if libc.proc_pid_rusage(pid, 0, ctypes.byref(usage)) != 0:
            raise RuntimeError("측정 중 앱 종료")
        return usage

    def usage(pid):
        """(앱 메모리, 전체 상주, 누적 CPU ms)"""
        now = rusage(pid)
        return now.footprint / MB, now.resident / MB, (now.user + now.system) * TICK_MS

    @contextmanager
    def real_app():
        """지금 쓰는 실제 usAgI. 반환: 앱 경로, 켜져 있던 분(절전 제외), 측정 함수, 전력 함수(분당 CPU ms → 평균 W, 모르면 None)"""
        app = installed_app()
        # 인자가 붙은 상태 표시줄 명령은 제외
        found = run("pgrep", "-f", f"^{re.escape(str(app))}/Contents/MacOS/usAgI$").stdout.split()
        if not found:
            raise RuntimeError("실행 중인 usAgI 없음")
        pid = int(found[0])
        # mach 시각은 잠자는 동안 멈춤
        minutes = (libc.mach_absolute_time() - rusage(pid).started) * TICK_MS / 60000

        def watts(cpu):
            # 예전 macOS(v6 없음)와 Intel Mac(0)은 모름
            usage = EnergyUsage()
            libc.proc_pid_rusage(pid, 6, ctypes.byref(usage))
            return usage.energy / 1e9 / (minutes * 60) or None

        yield app, minutes, lambda: usage(pid), watts

    def battery_wh():
        """지금 배터리를 가득 채웠을 때의 Wh (mAh × mV). 배터리가 없으면 None"""
        found = subprocess.run(["ioreg", "-arn", "AppleSmartBattery"], capture_output=True).stdout
        battery = plistlib.loads(found)[0] if found.strip() else {}
        # 용량은 macOS 버전에 따라 BatteryData 안에 있음
        capacity = battery.get("AppleRawMaxCapacity") or battery.get("BatteryData", {}).get("AppleRawMaxCapacity", 0)
        return capacity * battery.get("Voltage", 0) / 1e6 or None

    class App:
        def __init__(self, folder):
            app = folder / APP_NAME
            subprocess.run(["open", "-n", str(app)], check=True)
            pattern = re.escape(f"{folder.parent.name}/{folder.name}/{APP_NAME}/Contents/MacOS/usAgI")
            for _ in range(50):
                found = run("pgrep", "-f", pattern).stdout.split()
                if found:
                    self.pid = int(found[0])
                    return
                time.sleep(0.2)
            raise RuntimeError(f"앱이 뜨지 않음: {app}")

        def sample(self):
            """(앱 메모리, 전체 상주, 누적 CPU ms)"""
            return usage(self.pid)

        def close(self):
            try:
                os.kill(self.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass

    @contextmanager
    def keep_environment():
        awake = subprocess.Popen(["caffeinate", "-i"])
        try:
            yield
        finally:
            awake.terminate()


# ------------------------------------------------------------------ 한 기기에서 측정


def measure(apps, rounds, seconds, warmup):
    """앱들을 같은 시간에 나란히 띄워 측정. apps: {버전: 앱 경로}. 반환: {버전: 평균}"""
    # 실행 위치는 늘 같은 곳: Windows는 알림 영역 아이콘을 exe 경로마다 기억함. macOS는 임시 폴더라 로그인 시 실행을 넘겨받지 않음
    base = Path(tempfile.gettempdir()).resolve() / "usagi-bench" if not WINDOWS else Path(__file__).resolve().parent.parent / "dist/bench/run"
    results = {version: [] for version in apps}
    update_check = len(apps) == 1
    with keep_environment():
        for number in range(1, rounds + 1):
            shutil.rmtree(base, ignore_errors=True)
            data = [seed(base / f"app{i}", app, update_check) for i, app in enumerate(apps.values())]
            running = []
            try:
                for i in range(len(apps)):
                    running.append(App(base / f"app{i}"))
                time.sleep(warmup)
                for folder in data:
                    # 포터블 data 폴더로 떴는지: 시작할 때 state.json에 버전을 적음
                    if "last_version" not in (folder / "state.json").read_text(encoding="utf-8"):
                        raise RuntimeError("측정 사본이 포터블 data 폴더를 쓰지 않음")
                started = time.monotonic()
                samples = [[app.sample()] for app in running]
                for tick in range(1, seconds + 1):
                    time.sleep(max(0.0, started + tick - time.monotonic()))
                    for app, rows in zip(running, samples):
                        rows.append(app.sample())
                minutes = (time.monotonic() - started) / 60
            finally:
                for app in running:
                    app.close()
                time.sleep(3)
            for version, rows in zip(apps, samples):
                memory, resident, cpu = zip(*rows)
                row = {"memory": statistics.median(memory), "resident": statistics.median(resident), "cpu": (cpu[-1] - cpu[0]) / minutes}
                results[version].append(row)
                print(f"{HERE} {number}/{rounds} {version}: 메모리 {row['memory']:.2f} MB · 전체 {row['resident']:.2f} MB · CPU {row['cpu']:.1f} ms/분",
                      file=sys.stderr, flush=True)
    shutil.rmtree(base, ignore_errors=True)
    return {version: {key: round(statistics.mean(row[key] for row in rows), 2) for key in rows[0]} for version, rows in results.items()}


def measure_here(options):
    """이 기기 측정 (Mac은 ssh로 이 파일을 보내 실행). 반환: 버전별 결과, 새 x·y 버전이 아니면 빈 목록"""
    source = Path(options.app).resolve() if options.app else installed_app()
    if not source.exists():
        raise RuntimeError(f"앱 없음: {source}")
    cache = Path(__file__).resolve().parent.parent / "dist/bench/apps" if WINDOWS else Path.home() / "Library/Caches/usagi-bench"
    version = app_version(source)
    if options.newer_than and minor(version) <= minor(options.newer_than):
        return []
    if options.app:
        apps = {f"{version} (로컬)": source}
    else:
        # 다음 버전과 비교할 사본 보관
        apps = {version: copy_app(source, cache / version)}
    if options.compare:
        older = cache / options.compare / APP_NAME
        if not older.exists() or options.compare in apps:
            kept = sorted((folder.name for folder in cache.glob("*.*.*") if folder.name not in apps), key=order)
            raise RuntimeError(f"비교할 {options.compare} 사본 없음 (있는 버전: {', '.join(kept) or '없음'})")
        apps[options.compare] = older
    averages = measure(apps, options.rounds, options.seconds, options.warmup)
    today = {"date": datetime.now().strftime("%Y-%m-%d"), "os": platform.platform()}
    return [{"version": version, **today, **average} for version, average in averages.items()]


def live_here(options):
    """실제 usAgI: 메모리는 10초 동안의 중앙값, CPU·전력은 켠 뒤 전체의 평균"""
    with real_app() as (app, minutes, sample, watts):
        cpu = sample()[2] / minutes
        memory, resident, _ = zip(*(time.sleep(1) or sample() for _ in range(10)))
        return [{"version": app_version(app), "minutes": minutes, "cores": os.cpu_count(), "cpu": cpu, "watts": watts(cpu),
                 "battery": None if WINDOWS else battery_wh(),
                 "memory": statistics.median(memory), "resident": statistics.median(resident)}]


def measure_mac(options):
    remote = ["/usr/bin/python3", "-", "--host", f"--rounds={options.rounds}", f"--seconds={options.seconds}", f"--warmup={options.warmup}"]
    if options.newer_than:
        remote.append(f"--newer-than={options.newer_than}")
    if options.compare:
        remote.append(f"--compare={options.compare}")
    if options.live:
        remote.append("--live")
    ssh = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", MAC_HOST, " ".join(remote)]
    done = subprocess.run(ssh, input=Path(__file__).read_bytes(), stdout=subprocess.PIPE, stderr=subprocess.PIPE, **NO_WINDOW)
    log = done.stderr.decode("utf-8", "replace").strip()
    if log:
        print(log, file=sys.stderr, flush=True)
    if done.returncode == 255:
        raise Unreachable(f"{MAC_HOST} 연결 안 됨")
    if done.returncode:
        raise RuntimeError(log.splitlines()[-1] if log else f"Mac 측정 실패 (코드 {done.returncode})")
    return json.loads(done.stdout)


# ------------------------------------------------------------------ 기록


def download_sizes(version):
    """릴리스 첨부 파일 크기 (MB, 10^6바이트). 확인하지 못하면 빈 값"""
    try:
        with urllib.request.urlopen(f"https://api.github.com/repos/{REPO}/releases/tags/v{version}", timeout=15) as response:
            assets = {asset["name"]: asset["size"] / 1e6 for asset in json.load(response)["assets"]}
        return {"windows": assets.get("usagi.exe"), "mac": assets.get("usAgI-mac.zip")}
    except (OSError, ValueError, KeyError):
        return {}


def load_results(folder):
    try:
        return json.loads((folder / "results.json").read_text(encoding="utf-8"))
    except FileNotFoundError:
        return {"windows": [], "mac": [], "failures": {}}


def save_results(folder, results):
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "results.json").write_text(json.dumps(results, ensure_ascii=False, indent=2), encoding="utf-8")
    (folder / "results.md").write_text(report(results), encoding="utf-8")


def core_share(cpu):
    """분당 CPU ms → 코어 하나의 %"""
    return cpu / 60000 * 100


def table(rows):
    return ["| 날짜 | 기기 | 버전 | 앱 메모리 | 전체 상주 | CPU | 코어 1개 기준 |", "| --- | --- | --- | ---: | ---: | ---: | ---: |"] + [
        f"| {row['date']} | {key} | {row['version']} | {row['memory']:.2f} MB | {row['resident']:.2f} MB | {row['cpu']:.2f} ms/분 | {core_share(row['cpu']):.2f}% |"
        for key, row in rows
    ]


def live_table(rows):
    notes = []
    lines = ["| 기기 | 버전 | 앱 메모리 | 전체 상주 | CPU | 코어 1개 기준 | CPU 전체 기준 | 시간당 전력량 |", "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |"]
    for key, row in rows:
        share = core_share(row["cpu"])
        power = f"{row['watts'] * 1000:.2g} mWh" if row["watts"] else "–"
        if row["watts"] and row["battery"]:
            power += f" (배터리의 {row['watts'] / row['battery'] * 100:.1g}%)"
        lines.append(f"| {key} | {row['version']} | {row['memory']:.2f} MB | {row['resident']:.2f} MB"
                     f" | {row['cpu']:.0f} ms/분 | {share:.2f}% | {share / row['cores']:.3f}% | {power} |")
        if row["minutes"] < 60:
            notes.append(f"{key}: 켠 지 {row['minutes']:.0f}분이라 시작할 때 쓴 CPU 비중이 커서 실제보다 높음 (1시간 뒤부터 정확)")
    if notes:
        lines += ["", *notes]
    return lines


def report(results):
    names = {"windows": "Windows 11 · 작업 표시줄 위젯", "mac": "macOS · 메뉴 막대"}
    lines = ["# 대기 리소스 측정", "", "사용 안내(docs/GUIDE.md) 표 형식 (마지막 측정)", "",
             "| 측정 환경 | 다운로드 크기¹ | 앱 메모리 부담² | 전체 상주 메모리³ | 대기 CPU 시간⁴ |", "| --- | ---: | ---: | ---: | ---: |"]
    for key, name in names.items():
        if results[key]:
            last = results[key][-1]
            size = f"약 {last['download']:.1f} MB" if last.get("download") else "–"
            lines.append(f"| {name} | **{size}** | **{last['memory']:.2f} MB** | {last['resident']:.2f} MB | {last['cpu']:.2f} ms/분 |")
    lines += ["", "기록", ""] + table([(key, row) for key in names for row in results[key]])
    return "\n".join(lines) + "\n"


# ------------------------------------------------------------------ 자동 측정 (Windows 작업 스케줄러)


def can_measure_now():
    """잠금·화면 보호기·전체 화면 앱·발표 모드가 아닐 때 (SHQueryUserNotificationState)"""
    state = ctypes.c_int()
    ctypes.windll.shell32.SHQueryUserNotificationState(ctypes.byref(state))
    return state.value in (5, 6, 7)


def toast(title, body):
    script = """
$null = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
$null = [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom, ContentType = WindowsRuntime]
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$xml.LoadXml($env:USAGI_BENCH_TOAST)
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('usAgI.UsageRabbit').Show([Windows.UI.Notifications.ToastNotification]::new($xml))
"""
    xml = f'<toast><visual><binding template="ToastGeneric"><text>{escape(title)}</text><text>{escape(body)}</text></binding></visual></toast>'
    run("powershell", "-NoProfile", "-Command", script, env={**os.environ, "USAGI_BENCH_TOAST": xml})


def schedule():
    # 우선순위 4(보통): 기본값 7은 측정하는 앱까지 낮은 우선순위로 띄워 조건이 달라짐
    user = escape(f"{os.environ['USERDOMAIN']}\\{os.environ['USERNAME']}")
    python = escape(str(Path(sys.executable).with_name("pythonw.exe")))
    xml = f"""<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>usAgI 버전의 x·y가 오르면 대기 리소스 측정 (scripts/bench.py)</Description></RegistrationInfo>
  <Triggers><TimeTrigger><Repetition><Interval>PT3H</Interval></Repetition><StartBoundary>2026-01-01T00:30:00</StartBoundary></TimeTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <ExecutionTimeLimit>PT30M</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{python}</Command><Arguments>"{escape(str(Path(__file__).resolve()))}" --auto</Arguments></Exec></Actions>
</Task>
"""
    with tempfile.TemporaryDirectory() as folder:
        file = Path(folder, "task.xml")
        file.write_text(xml, encoding="utf-16")
        done = run("schtasks", "/Create", "/TN", TASK, "/XML", str(file), "/F")
    if done.returncode:
        sys.exit(f"자동 측정 등록 실패: {done.stderr.strip()}")
    print(f'자동 측정 등록: 작업 스케줄러 "{TASK}"')


# ------------------------------------------------------------------ 시작


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--only", choices=["windows", "mac"])
    parser.add_argument("--app")
    parser.add_argument("--compare", type=lambda text: text if re.fullmatch(r"\d+\.\d+\.\d+", text) else parser.error("--compare x.y.z"))
    parser.add_argument("--live", action="store_true")
    parser.add_argument("--schedule", action="store_true")
    parser.add_argument("--unschedule", action="store_true")
    parser.add_argument("--rounds", type=int, default=2)
    parser.add_argument("--seconds", type=int, default=130)
    parser.add_argument("--warmup", type=int, default=30)
    parser.add_argument("--auto", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--host", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--newer-than", help=argparse.SUPPRESS)
    options = parser.parse_args()
    if options.live and (options.app or options.compare or options.auto):
        parser.error("--live는 --only와만 같이 사용")
    here = live_here if options.live else measure_here

    if options.host:
        # ssh가 끊겨도 측정 앱을 남기지 않음
        for number in (signal.SIGTERM, signal.SIGHUP, signal.SIGALRM):
            signal.signal(number, lambda *_: sys.exit("측정 중단"))
        signal.alarm(options.rounds * (options.warmup + options.seconds + 60))
        print(json.dumps(here(options)))
        return
    if options.schedule:
        return schedule()
    if options.unschedule:
        return print(run("schtasks", "/Delete", "/TN", TASK, "/F").stdout.strip())
    if options.app:
        return print("\n".join(table([(HERE, row) for row in measure_here(options)])))

    folder = Path(__file__).resolve().parent.parent / "dist/bench"
    results = load_results(folder)
    targets = [options.only] if options.only else ["windows", "mac"] if WINDOWS else ["mac"]
    last = {key: results[key][-1]["version"] if results[key] else "0.0.0" for key in targets}
    if options.auto:
        # 설치된 앱의 x·y가 마지막 측정보다 올랐을 때만. Mac도 같은 릴리스를 받으므로 그때만 연결
        current = app_version(installed_app())
        failures = results["failures"].get(current, {})
        targets = [key for key in targets if minor(current) > minor(last[key]) and failures.get(key, 0) < MAX_FAILURES]
        if not targets or not can_measure_now():
            return
        folder.mkdir(parents=True, exist_ok=True)
        sys.stdout = sys.stderr = open(folder / "auto.log", "a", encoding="utf-8", buffering=1)
        print(f"== {datetime.now():%Y-%m-%d %H:%M} {current} {' '.join(targets)}")

    outcome = {}

    def work(key):
        mine = argparse.Namespace(**{**vars(options), "newer_than": last[key] if options.auto else None})
        try:
            outcome[key] = (here if key == HERE else measure_mac)(mine)
        except Exception as error:
            traceback.print_exc()
            outcome[key] = error

    threads = [threading.Thread(target=work, args=(key,)) for key in targets]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()

    if options.compare or options.live:
        show = live_table if options.live else table
        print("\n".join(show([(key, row) for key in targets if not isinstance(outcome[key], Exception) for row in outcome[key]])))
        sys.exit(any(isinstance(rows, Exception) for rows in outcome.values()))
    summary = []
    for key, result in outcome.items():
        if isinstance(result, Exception):
            print(f"{key}: {result}")
            if options.auto and not isinstance(result, Unreachable):
                failures[key] = failures.get(key, 0) + 1
                results["failures"] = {current: failures}
                summary.append(f"{key} 측정 실패")
        elif result:
            result = result[0]
            result["download"] = download_sizes(result["version"]).get(key)
            results[key] = [row for row in results[key] if row["version"] != result["version"]] + [result]
            summary.append(f"{key} {result['version']}: {result['memory']:.2f} MB · {result['cpu']:.0f} ms/분")
    save_results(folder, results)
    if options.auto:
        if summary:
            toast("usAgI 리소스 측정", "\n".join(summary))
    else:
        print(report(results))
        if any(isinstance(result, Exception) for result in outcome.values()):
            sys.exit(1)


if __name__ == "__main__":
    if sys.stdout:
        sys.stdout.reconfigure(encoding="utf-8")
        sys.stderr.reconfigure(encoding="utf-8")
    main()
