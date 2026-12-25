"""Runs the app/security/QA suite in an offline Windows 11 VM.

Default (fast) mode uses the reusable `work/appbase.qcow2` Windows image built
once by `build_app_base.py`: each run creates a small qcow2 overlay backed by
the base (the base itself is never modified), attaches the freshly built Test
ISO and boots straight into Windows (autologon + logon hook copies C:\\Test and
runs stage2). No Windows installation happens per run; typically ~2-4 minutes
instead of 12-15. The overlay is deleted after the run unless --keep-disk.

`--full` is the legacy slow path (fresh unattended Windows install from the
Win11 ISO) and is only needed to rebuild the base or debug first-logon issues.
"""
import os
import socket
import subprocess
import sys
import threading
import time

LOCAL = os.environ.get("LOCALAPPDATA") or os.environ.get("TEMP") or "."
VM = os.environ.get("DSM_VM_DIR") or os.path.join(LOCAL, "Temp", "opencode", "vm")
QDIR = os.path.join(VM, "qemu", "files")
QEMU = os.path.join(QDIR, "qemu-system-x86_64.exe")
QIMG = os.path.join(QDIR, "qemu-img.exe")
ISO = os.path.join(VM, "iso", "Win11_24H2_EnterpriseEval.iso")
AUTO_ISO = os.path.join(VM, "iso", "apptest-auto.iso")
TEST_ISO = os.path.join(VM, "iso", "apptest.iso")
WORK = os.path.join(VM, "work")
BASE_DISK = os.path.join(WORK, "appbase.qcow2")
DISK = os.path.join(WORK, "apptest.qcow2")
SERIAL_LOG = os.path.join(WORK, "apptest_serial.log")
SERIAL_FINAL = os.path.join(WORK, "apptest_serial_final.txt")
MON_PORT = int(os.environ.get("VM_MON_PORT", "4461"))
SER_PORT = int(os.environ.get("VM_SER_PORT", "4471"))
FULL = "--full" in sys.argv
KEEP_DISK = "--keep-disk" in sys.argv
FAST = not FULL
TIMEOUT = int(os.environ.get("VM_TIMEOUT", "900" if FAST else "1800"))
BASE_BOOT_TIMEOUT = int(os.environ.get("VM_BASE_TIMEOUT", "1500"))

if not os.path.exists(TEST_ISO) or not os.path.exists(QEMU) or not os.path.exists(QIMG):
    print("missing required file (run tests/vm/build_app_media.py first)", flush=True)
    sys.exit(1)
if FAST:
    if not os.path.exists(BASE_DISK):
        print("fast base image missing:", BASE_DISK, flush=True)
        print("build it once with: python tests/vm/build_app_base.py", flush=True)
        print("(or pass --full for the legacy fresh-install path)", flush=True)
        sys.exit(1)
else:
    for path in (ISO, AUTO_ISO):
        if not os.path.exists(path):
            print("missing required file:", path, flush=True)
            sys.exit(1)

os.makedirs(WORK, exist_ok=True)
for f in (SERIAL_LOG, DISK, SERIAL_FINAL):
    try:
        os.remove(f)
    except FileNotFoundError:
        pass
if FAST:
    r = subprocess.run(
        [QIMG, "create", "-f", "qcow2", "-b", BASE_DISK.replace("\\", "/"), "-F", "qcow2", DISK],
        capture_output=True,
        text=True,
    )
    print("fast overlay:", r.stdout.strip(), r.stderr.strip(), flush=True)
else:
    r = subprocess.run([QIMG, "create", "-f", "qcow2", DISK, "64G"], capture_output=True, text=True)
    print(r.stdout.strip(), r.stderr.strip(), flush=True)

if FAST:
    args = [
        QEMU,
        "-accel", "whpx",
        "-machine", "pc",
        "-cpu", "max",
        "-smp", "4,sockets=1,cores=4,threads=1",
        "-m", "4096",
        "-drive", "file=%s,id=disk0,format=qcow2,if=none" % DISK,
        "-device", "ide-hd,drive=disk0,bus=ide.0,unit=0,bootindex=1",
        "-drive", "file=%s,id=cdtest,media=cdrom,if=none,readonly=on" % TEST_ISO,
        "-device", "ide-cd,drive=cdtest,bus=ide.1,unit=0",
        "-nic", "none",
        "-display", "none",
        "-rtc", "base=localtime",
        "-monitor", "tcp:127.0.0.1:%d,server,nowait" % MON_PORT,
        "-serial", "tcp:127.0.0.1:%d,server,nowait" % SER_PORT,
        "-name", "DsmAppTestVM",
    ]
else:
    args = [
        QEMU,
        "-accel", "whpx",
        "-machine", "pc",
        "-cpu", "max",
        "-smp", "4,sockets=1,cores=4,threads=1",
        "-m", "6144",
        "-drive", "file=%s,id=disk0,format=qcow2,if=none" % DISK,
        "-device", "ide-hd,drive=disk0,bus=ide.0,unit=0,bootindex=2",
        "-drive", "file=%s,id=cdwin,media=cdrom,if=none,readonly=on" % ISO,
        "-device", "ide-cd,drive=cdwin,bus=ide.1,unit=0,bootindex=1",
        "-drive", "file=%s,id=cdauto,media=cdrom,if=none,readonly=on" % AUTO_ISO,
        "-device", "ide-cd,drive=cdauto,bus=ide.1,unit=1",
        "-drive", "file=%s,id=cdtest,media=cdrom,if=none,readonly=on" % TEST_ISO,
        "-device", "ide-cd,drive=cdtest,bus=ide.0,unit=1",
        "-nic", "none",
        "-display", "none",
        "-rtc", "base=localtime",
        "-monitor", "tcp:127.0.0.1:%d,server,nowait" % MON_PORT,
        "-serial", "tcp:127.0.0.1:%d,server,nowait" % SER_PORT,
        "-name", "DsmAppTestVM",
    ]

qout = os.path.join(WORK, "apptest_qemu.out")
qerr = os.path.join(WORK, "apptest_qemu.err")
outf = open(qout, "w")
errf = open(qerr, "w")
print("starting qemu... mode=%s timeout=%ds" % ("fast-overlay" if FAST else "full-install", TIMEOUT), flush=True)
p = subprocess.Popen(args, stdout=outf, stderr=errf)
t0 = time.time()
print("qemu pid=%d" % p.pid, flush=True)

serial_all = []
serial_lock = threading.Lock()
stop_flag = threading.Event()


def serial_reader():
    deadline = time.time() + 30
    s = None
    while time.time() < deadline and not stop_flag.is_set():
        try:
            s = socket.create_connection(("127.0.0.1", SER_PORT), timeout=2)
            break
        except OSError:
            time.sleep(0.5)
    if s is None:
        return
    s.settimeout(1.0)
    buf = b""
    with open(SERIAL_LOG, "wb") as lf:
        while not stop_flag.is_set():
            try:
                chunk = s.recv(4096)
                if not chunk:
                    break
            except socket.timeout:
                continue
            except OSError:
                break
            lf.write(chunk)
            lf.flush()
            buf += chunk
            while b"\n" in buf:
                line, buf = buf.split(b"\n", 1)
                text = line.rstrip(b"\r").decode("ascii", "replace").strip()
                if text:
                    with serial_lock:
                        serial_all.append(text)
                    print("[guest] " + text, flush=True)
    try:
        s.close()
    except Exception:
        pass


ser_thread = threading.Thread(target=serial_reader, daemon=True)
ser_thread.start()


def monitor_cmd(sock, cmd):
    sock.sendall((cmd + "\n").encode("ascii"))
    time.sleep(0.15)


def monitor_thread():
    # Only the legacy full-install path needs "Press any key to boot from CD".
    # Fast overlay boots straight from disk; never send synthetic keys there
    # (they could dismiss test dialogs / open Smooth panels).
    if FAST:
        return
    time.sleep(1.5)
    s = None
    while time.time() - t0 < 20:
        try:
            s = socket.create_connection(("127.0.0.1", MON_PORT), timeout=2)
            break
        except OSError:
            time.sleep(0.5)
    if s is None:
        print("monitor connect failed", flush=True)
        return
    s.settimeout(0.3)
    try:
        s.recv(4096)
    except Exception:
        pass
    while time.time() - t0 < 12.0:
        try:
            monitor_cmd(s, "sendkey spc")
        except Exception as e:
            print("monitor sendkey err:", e, flush=True)
            break
        time.sleep(0.8)
    try:
        s.close()
    except Exception:
        pass


mon_thread = threading.Thread(target=monitor_thread, daemon=True)
mon_thread.start()

finished = False
last_report = 0
while True:
    time.sleep(2)
    now = time.time()
    rc = p.poll()
    with serial_lock:
        text = "\n".join(serial_all)
    if now - last_report >= 30:
        last_report = now
        print("[host] t=%.0fs serial_lines=%d" % (now - t0, len(serial_all)), flush=True)
    if "FINAL RESULT:" in text or "DSM_APPTEST_END" in text:
        finished = True
        print("[host] final marker seen at t=%.0fs" % (now - t0), flush=True)
        break
    if rc is not None:
        print("[host] qemu exited rc=%s at t=%.0fs" % (rc, now - t0), flush=True)
        break
    if now - t0 > TIMEOUT:
        print("[host] TIMEOUT after %ds" % TIMEOUT, flush=True)
        break

if finished:
    deadline = time.time() + 90
    while time.time() < deadline and p.poll() is None:
        time.sleep(2)
    if p.poll() is None:
        print("[host] qemu did not exit after stage2; terminating", flush=True)
        p.terminate()
        try:
            p.wait(10)
        except Exception:
            p.kill()

if p.poll() is None:
    print("[host] terminating qemu", flush=True)
    p.terminate()
    try:
        p.wait(10)
    except Exception:
        p.kill()

stop_flag.set()
time.sleep(1)
outf.close()
errf.close()

with serial_lock:
    with open(SERIAL_FINAL, "w", encoding="utf-8") as f:
        f.write("\n".join(serial_all) + "\n")
    result = [l for l in serial_all if l.startswith("FINAL RESULT:")]
    print("=== RESULT LINES ===", flush=True)
    for l in result:
        print(l, flush=True)
    print("=== FAIL LINES ===", flush=True)
    for l in serial_all:
        if l.startswith("FAIL "):
            print(l, flush=True)
    print("=== LAST SERIAL LINES ===", flush=True)
    for l in serial_all[-20:]:
        print(l, flush=True)

# Fast runs use a disposable overlay: drop it so old test runs do not
# accumulate gigabytes on disk (keep only serial text). The base is untouched.
disk_dropped = False
if FAST and not KEEP_DISK:
    try:
        os.remove(DISK)
        disk_dropped = True
    except OSError as e:
        print("could not remove overlay:", e, flush=True)

print("=== qemu stderr ===", flush=True)
try:
    with open(qerr, "r", encoding="utf-8", errors="replace") as f:
        for line in f:
            if "Failed to set register" in line or "Ignoring request for interrupt" in line:
                continue
            print(line.rstrip(), flush=True)
except Exception:
    pass
print("elapsed=%.0fs mode=%s overlay_removed=%s" % (time.time() - t0, "fast" if FAST else "full", disk_dropped), flush=True)

sys.exit(0 if (finished and any("FINAL RESULT: PASS" in l for l in serial_all)) else 2)
