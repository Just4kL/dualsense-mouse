"""Builds the reusable fast-boot Windows base image for app VM QA.

One-time cost: fresh Windows 11 install with `base_prepare.ps1` (autologon +
Test-ISO logon hook). The resulting `work/appbase.qcow2` is never booted
directly afterwards: `run_app_vm.py` creates a tiny qcow2 overlay backed by it
for every run, so subsequent QA starts in under a minute instead of
reinstalling Windows (~10-15 min each time).

Usage:
    python tests/vm/build_app_base.py [--force]

Requires the same local VM assets as run_app_vm.py (Win11 ISO, QEMU, pycdlib).
The base image is stored outside the repository in %LOCALAPPDATA%/Temp/opencode/vm/work.
"""
import os
import shutil
import socket
import subprocess
import sys
import threading
import time

APP = os.path.dirname(os.path.abspath(__file__))
LOCAL = os.environ.get("LOCALAPPDATA") or os.environ.get("TEMP") or "."
VM = os.environ.get("DSM_VM_DIR") or os.path.join(LOCAL, "Temp", "opencode", "vm")
for cand in (os.environ.get("DSM_PYLIBS"), os.path.join(VM, "pylibs")):
    if cand and os.path.isdir(cand) and cand not in sys.path:
        sys.path.insert(0, cand)
import pycdlib

QDIR = os.path.join(VM, "qemu", "files")
QEMU = os.path.join(QDIR, "qemu-system-x86_64.exe")
QIMG = os.path.join(QDIR, "qemu-img.exe")
ISO = os.path.join(VM, "iso", "Win11_24H2_EnterpriseEval.iso")
AUTO_ISO = os.path.join(VM, "iso", "apptest-auto.iso")
BASE_ISO = os.path.join(VM, "iso", "appbase-prep.iso")
WORK = os.path.join(VM, "work")
BUILD_DISK = os.path.join(WORK, "appbase_build.qcow2")
BASE_DISK = os.path.join(WORK, "appbase.qcow2")
MON_PORT = int(os.environ.get("VM_BASE_MON_PORT", "4464"))
SER_PORT = int(os.environ.get("VM_BASE_SER_PORT", "4474"))
TIMEOUT = int(os.environ.get("VM_BASE_TIMEOUT", "1500"))


def make_iso():
    iso = pycdlib.PyCdlib()
    iso.new(interchange_level=3, joliet=3, vol_ident="DSMBASE")
    iso.add_directory("/TEST", joliet_path="/Test")
    iso.add_file(
        os.path.join(APP, "base_prepare.ps1"),
        iso_path="/TEST/STAGE1_PS1;1",
        joliet_path="/Test/stage1.ps1",
    )
    if os.path.exists(BASE_ISO):
        os.remove(BASE_ISO)
    iso.write(BASE_ISO)
    iso.close()


def main():
    force = "--force" in sys.argv
    if os.path.isfile(BASE_DISK) and not force:
        print("base image already exists:", BASE_DISK, "(%d bytes)" % os.path.getsize(BASE_DISK))
        print("use --force to rebuild; run_app_vm.py will use it automatically.")
        return 0
    for path in (ISO, AUTO_ISO, QEMU, QIMG):
        if not os.path.exists(path):
            print("missing required file:", path)
            return 1
    os.makedirs(WORK, exist_ok=True)
    make_iso()
    for f in (BUILD_DISK,):
        try:
            os.remove(f)
        except FileNotFoundError:
            pass
    r = subprocess.run([QIMG, "create", "-f", "qcow2", BUILD_DISK, "64G"], capture_output=True, text=True)
    print(r.stdout.strip(), r.stderr.strip(), flush=True)
    args = [
        QEMU, "-accel", "whpx", "-machine", "pc", "-cpu", "max",
        "-smp", "4,sockets=1,cores=4,threads=1", "-m", "6144",
        "-drive", "file=%s,id=disk0,format=qcow2,if=none" % BUILD_DISK,
        "-device", "ide-hd,drive=disk0,bus=ide.0,unit=0,bootindex=2",
        "-drive", "file=%s,id=cdwin,media=cdrom,if=none,readonly=on" % ISO,
        "-device", "ide-cd,drive=cdwin,bus=ide.1,unit=0,bootindex=1",
        "-drive", "file=%s,id=cdauto,media=cdrom,if=none,readonly=on" % AUTO_ISO,
        "-device", "ide-cd,drive=cdauto,bus=ide.1,unit=1",
        "-drive", "file=%s,id=cdprep,media=cdrom,if=none,readonly=on" % BASE_ISO,
        "-device", "ide-cd,drive=cdprep,bus=ide.0,unit=1",
        "-nic", "none", "-display", "none", "-rtc", "base=localtime",
        "-monitor", "tcp:127.0.0.1:%d,server,nowait" % MON_PORT,
        "-serial", "tcp:127.0.0.1:%d,server,nowait" % SER_PORT,
        "-name", "DsmBaseBuildVM",
    ]
    qout = os.path.join(WORK, "appbase_qemu.out")
    qerr = os.path.join(WORK, "appbase_qemu.err")
    outf = open(qout, "w")
    errf = open(qerr, "w")
    p = subprocess.Popen(args, stdout=outf, stderr=errf)
    t0 = time.time()
    print("building app base image... qemu pid=%d" % p.pid, flush=True)
    serial = []
    lock = threading.Lock()
    stop = threading.Event()

    def reader():
        deadline = time.time() + 30
        s = None
        while time.time() < deadline and not stop.is_set():
            try:
                s = socket.create_connection(("127.0.0.1", SER_PORT), timeout=2)
                break
            except OSError:
                time.sleep(0.5)
        if not s:
            return
        s.settimeout(1.0)
        buf = b""
        while not stop.is_set():
            try:
                chunk = s.recv(4096)
                if not chunk:
                    break
            except socket.timeout:
                continue
            except OSError:
                break
            buf += chunk
            while b"\n" in buf:
                line, buf = buf.split(b"\n", 1)
                txt = line.rstrip(b"\r").decode("ascii", "replace").strip()
                if txt:
                    with lock:
                        serial.append(txt)
                    print("[base] " + txt, flush=True)
        try:
            s.close()
        except Exception:
            pass

    th = threading.Thread(target=reader, daemon=True)
    th.start()
    ready = False
    last = 0
    while True:
        time.sleep(2)
        now = time.time()
        with lock:
            text = "\n".join(serial)
        if now - last >= 30:
            last = now
            print("[host] t=%.0fs base_lines=%d" % (now - t0, len(serial)), flush=True)
        if "BASE PREPARE READY" in text:
            ready = True
        if ready and p.poll() is not None:
            print("[host] base VM powered off at t=%.0fs" % (now - t0), flush=True)
            break
        if p.poll() is not None and not ready:
            print("[host] qemu exited before BASE PREPARE READY rc=%s" % p.returncode, flush=True)
            break
        if now - t0 > TIMEOUT:
            print("[host] TIMEOUT after %ds" % TIMEOUT, flush=True)
            break
    stop.set()
    if p.poll() is None:
        try:
            s = socket.create_connection(("127.0.0.1", MON_PORT), timeout=3)
            s.settimeout(0.3)
            time.sleep(0.2)
            s.sendall(b"system_powerdown\n")
            s.close()
        except Exception:
            pass
        time.sleep(5)
        if p.poll() is None:
            p.terminate()
    outf.close()
    errf.close()
    if not ready:
        print("BASE BUILD FAILED; serial tail:")
        with lock:
            for l in serial[-30:]:
                print("  " + l)
        return 2
    tmp = BASE_DISK + ".new"
    if os.path.exists(tmp):
        os.remove(tmp)
    shutil.move(BUILD_DISK, tmp)
    if os.path.exists(BASE_DISK):
        os.remove(BASE_DISK)
    shutil.move(tmp, BASE_DISK)
    print("base image ready:", BASE_DISK, "(%d bytes, %.0fs)" % (os.path.getsize(BASE_DISK), time.time() - t0), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
