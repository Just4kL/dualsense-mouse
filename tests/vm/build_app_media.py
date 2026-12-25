import base64
import os
import re
import shutil
import sys

APP = os.path.dirname(os.path.abspath(__file__))
REPO = os.environ.get("DSM_REPO_ROOT") or os.path.dirname(os.path.dirname(APP))
LOCAL = os.environ.get("LOCALAPPDATA") or os.environ.get("TEMP") or "."
VM = os.environ.get("DSM_VM_DIR") or os.path.join(LOCAL, "Temp", "opencode", "vm")
for cand in (os.environ.get("DSM_PYLIBS"), os.path.join(VM, "pylibs")):
    if cand and os.path.isdir(cand) and cand not in sys.path:
        sys.path.insert(0, cand)
import pycdlib

ISO_DIR = os.path.join(VM, "iso")
DIST = os.path.join(REPO, "dist")
with open(os.path.join(REPO, "Cargo.toml"), encoding="utf-8") as _f:
    _m = re.search(r'(?m)^\s*version\s*=\s*"([^"]+)"', _f.read())
VERSION = os.environ.get("DSM_VERSION") or (_m.group(1) if _m else "")
if not VERSION:
    raise SystemExit("cannot determine app version from Cargo.toml or DSM_VERSION")
LICENSE_KEY = os.environ.get("DSM_LICENSE_KEY") or os.path.join(
    LOCAL, "DualSenseMouse", "release-signing", "license-signing-key.xml"
)

# 1) autounattend.xml (fresh Windows 11 install, auto-logon as Test, first logon runs stage1.ps1)
first_logon_ps = r"""
$d = @('D','E','F','G','H','I') | Where-Object { Test-Path ($_ + ':\Test\stage1.ps1') } | Select-Object -First 1
if ($d) { & powershell.exe -NoProfile -ExecutionPolicy Bypass -File ($d + ':\Test\stage1.ps1') }
"""
first_logon_b64 = base64.b64encode(first_logon_ps.encode("utf-16-le")).decode("ascii")

labconfig_cmds = [
    r'reg add HKLM\SYSTEM\Setup\LabConfig /v BypassTPMCheck /t REG_DWORD /d 1 /f',
    r'reg add HKLM\SYSTEM\Setup\LabConfig /v BypassSecureBootCheck /t REG_DWORD /d 1 /f',
    r'reg add HKLM\SYSTEM\Setup\LabConfig /v BypassRAMCheck /t REG_DWORD /d 1 /f',
    r'reg add HKLM\SYSTEM\Setup\LabConfig /v BypassCPUCheck /t REG_DWORD /d 1 /f',
    r'reg add HKLM\SYSTEM\Setup\LabConfig /v BypassStorageCheck /t REG_DWORD /d 1 /f',
]
run_sync = "\n".join(
    '        <RunSynchronousCommand wcm:action="add"><Order>%d</Order><Path>%s</Path></RunSynchronousCommand>'
    % (i + 1, c) for i, c in enumerate(labconfig_cmds)
)
autounattend = f"""<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend">
  <settings pass="windowsPE">
    <component name="Microsoft-Windows-International-Core-WinPE" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
      <SetupUILanguage><UILanguage>en-US</UILanguage></SetupUILanguage>
      <InputLocale>en-US</InputLocale>
      <SystemLocale>en-US</SystemLocale>
      <UILanguage>en-US</UILanguage>
      <UserLocale>en-US</UserLocale>
    </component>
    <component name="Microsoft-Windows-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
      <RunSynchronous>
{run_sync}
      </RunSynchronous>
      <DiskConfiguration>
        <Disk wcm:action="add">
          <DiskID>0</DiskID>
          <WillWipeDisk>true</WillWipeDisk>
          <CreatePartitions>
            <CreatePartition wcm:action="add">
              <Order>1</Order><Type>Primary</Type><Extend>true</Extend>
            </CreatePartition>
          </CreatePartitions>
          <ModifyPartitions>
            <ModifyPartition wcm:action="add">
              <Active>true</Active><Format>NTFS</Format><Label>Windows</Label><Letter>C</Letter><Order>1</Order><PartitionID>1</PartitionID>
            </ModifyPartition>
          </ModifyPartitions>
        </Disk>
        <WillShowUI>OnError</WillShowUI>
      </DiskConfiguration>
      <ImageInstall>
        <OSImage>
          <InstallFrom><MetaData wcm:action="add"><Key>/IMAGE/INDEX</Key><Value>1</Value></MetaData></InstallFrom>
          <InstallTo><DiskID>0</DiskID><PartitionID>1</PartitionID></InstallTo>
          <WillShowUI>OnError</WillShowUI>
        </OSImage>
      </ImageInstall>
      <UserData><AcceptEula>true</AcceptEula><FullName>Test</FullName><Organization>Test</Organization></UserData>
    </component>
  </settings>
  <settings pass="specialize">
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
      <ComputerName>DsmAppVM</ComputerName><TimeZone>UTC</TimeZone><RegisteredOwner>Test</RegisteredOwner><RegisteredOrganization>Test</RegisteredOrganization>
    </component>
    <component name="Microsoft-Windows-Deployment" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
      <RunSynchronous>
        <RunSynchronousCommand wcm:action="add"><Order>1</Order><Path>reg add "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System" /v EnableLUA /t REG_DWORD /d 0 /f</Path></RunSynchronousCommand>
        <RunSynchronousCommand wcm:action="add"><Order>2</Order><Path>reg add "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\OOBE" /v BypassNRO /t REG_DWORD /d 1 /f</Path></RunSynchronousCommand>
      </RunSynchronous>
    </component>
  </settings>
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-International-Core" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
      <InputLocale>en-US</InputLocale><SystemLocale>en-US</SystemLocale><UILanguage>en-US</UILanguage><UserLocale>en-US</UserLocale>
    </component>
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
      <OOBE><HideEULAPage>true</HideEULAPage><HideOEMRegistrationScreen>true</HideOEMRegistrationScreen><HideOnlineAccountScreens>true</HideOnlineAccountScreens><HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE><ProtectYourPC>3</ProtectYourPC><NetworkLocation>Work</NetworkLocation></OOBE>
      <UserAccounts><LocalAccounts><LocalAccount wcm:action="add">
        <Password><Value>TestPass123!</Value><PlainText>true</PlainText></Password><Description>Test user</Description><DisplayName>Test</DisplayName><Group>Administrators</Group><Name>Test</Name>
      </LocalAccount></LocalAccounts></UserAccounts>
      <AutoLogon><Password><Value>TestPass123!</Value><PlainText>true</PlainText></Password><Enabled>true</Enabled><LogonCount>5</LogonCount><Username>Test</Username></AutoLogon>
      <FirstLogonCommands><SynchronousCommand wcm:action="add"><Order>1</Order><Description>Run DSM app test stage1</Description><CommandLine>powershell.exe -NoProfile -ExecutionPolicy Bypass -EncodedCommand {first_logon_b64}</CommandLine><RequiresUserInput>false</RequiresUserInput></SynchronousCommand></FirstLogonCommands>
    </component>
  </settings>
</unattend>
"""
xml_path = os.path.join(APP, "autounattend.xml")
with open(xml_path, "w", encoding="utf-8", newline="\r\n") as f:
    f.write(autounattend)
import xml.etree.ElementTree as ET
ET.parse(xml_path)

auto_iso = os.path.join(ISO_DIR, "apptest-auto.iso")
iso = pycdlib.PyCdlib()
iso.new(interchange_level=3, joliet=3, vol_ident="APPAAUTO")
iso.add_file(xml_path, iso_path="/AUTOUNATTEND.XML;1", joliet_path="/Autounattend.xml")
if os.path.exists(auto_iso):
    os.remove(auto_iso)
iso.write(auto_iso)
iso.close()
print("wrote", auto_iso)

# 2) Test bundle
bundle = os.path.join(VM, "apptest-bundle")
if os.path.isdir(bundle):
    shutil.rmtree(bundle)
for rel in ("extensions/swipe-keypad", "extensions/stt"):
    os.makedirs(os.path.join(bundle, "Test", rel), exist_ok=True)

def copy(src, rel):
    dst = os.path.join(bundle, "Test", rel)
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    shutil.copy2(src, dst)
    return os.path.join("Test", rel).replace("\\", "/")

files = []
files.append(copy(os.path.join(APP, "stage1.ps1"), "stage1.ps1"))
files.append(copy(os.path.join(APP, "stage2.ps1"), "stage2.ps1"))
# Version is derived from Cargo.toml by the caller and handed to the guest so
# stage scripts never hardcode an RC suffix.
version_file = os.path.join(bundle, "Test", "version.txt")
with open(version_file, "w", encoding="utf-8", newline="\n") as vf:
    vf.write(VERSION + "\n")
files.append("Test/version.txt")
stages_dir = os.path.join(APP, "stages")
if os.path.isdir(stages_dir):
    for name in sorted(os.listdir(stages_dir)):
        if name.lower().endswith(".ps1"):
            files.append(copy(os.path.join(stages_dir, name), "stages/" + name))
files.append(copy(os.path.join(DIST, f"DualSenseMouse-{VERSION}-x64.msi"), f"DualSenseMouse-{VERSION}-x64.msi"))
# RC9.2 upgrade test: optional older MSI (e.g. RC9.1) + expected payload hashes.
old_msi = os.environ.get("DSM_OLD_MSI") or ""
if old_msi:
    if not os.path.isfile(old_msi):
        raise SystemExit("DSM_OLD_MSI not found: " + old_msi)
    files.append(copy(old_msi, "old.msi"))
payload_files = ["DualSenseMouse.exe", "DualSenseMouse.exe.sig", "dsm-security.exe", "dsm-security.sig", "doom.exe", "doom1.wad"]
import hashlib, json
payload_hashes = {}
for name in payload_files:
    src = os.path.join(DIST, name)
    if not os.path.isfile(src):
        raise SystemExit("missing payload file: " + src)
    h = hashlib.sha256()
    with open(src, "rb") as pf:
        for chunk in iter(lambda: pf.read(1024 * 1024), b""):
            h.update(chunk)
    payload_hashes[name] = h.hexdigest()
hashes_file = os.path.join(bundle, "Test", "payload-sha256.json")
with open(hashes_file, "w", encoding="utf-8", newline="\n") as hf:
    json.dump({"version": VERSION, "files": payload_hashes}, hf, indent=2)
files.append("Test/payload-sha256.json")
files.append(copy(os.path.join(REPO, "scripts", "signing-common.ps1"), "signing-common.ps1"))
if not os.path.isfile(LICENSE_KEY):
    raise SystemExit("missing test license signing key: " + LICENSE_KEY)
files.append(copy(LICENSE_KEY, "license-signing-key.xml"))
ext_dir = os.path.join(DIST, "extensions", "swipe-keypad")
for name in ("swipe-keypad.exe", "extension.json", "model.json", "lexicon.bin", "SOURCES.md", "THIRD_PARTY_NOTICES.md"):
    files.append(copy(os.path.join(ext_dir, name), os.path.join("extensions", "swipe-keypad", name)))
stt_dir = os.path.join(DIST, "extensions", "stt")
for name in ("stt.exe", "extension.json", "stt.tzf", "silero_vad.onnx", "tinypar.tpar", "LICENSE", "THIRD_PARTY_NOTICES.txt", "README.md"):
    src = os.path.join(stt_dir, name)
    if not os.path.isfile(src):
        raise SystemExit("missing STT extension file: " + src)
    files.append(copy(src, os.path.join("extensions", "stt", name)))
# Optional Smooth shell (https://github.com/fursonek/smooth) for the offline
# shell-interop test (stages/25-smooth-shell.ps1). The third-party binary is
# never committed: place smooth.exe in <VM>/tools/ or pass DSM_SMOOTH_EXE.
smooth_exe = os.environ.get("DSM_SMOOTH_EXE") or os.path.join(VM, "tools", "smooth.exe")
if os.path.isfile(smooth_exe):
    files.append(copy(smooth_exe, "smooth.exe"))
    print("bundled Smooth shell:", smooth_exe, os.path.getsize(smooth_exe))
    # Smooth imports VCRUNTIME140.dll (MSVC runtime); a fresh offline Windows
    # image has only the UCRT inbox. Bundle the runtime DLL next to smooth.exe
    # when present in the tools folder so the VM test does not need vc_redist.
    vcr = os.environ.get("DSM_SMOOTH_VCRUNTIME") or os.path.join(os.path.dirname(smooth_exe), "vcruntime140.dll")
    if os.path.isfile(vcr):
        files.append(copy(vcr, "vcruntime140.dll"))
        print("bundled Smooth runtime:", vcr, os.path.getsize(vcr))

test_iso = os.path.join(ISO_DIR, "apptest.iso")
if os.path.exists(test_iso):
    os.remove(test_iso)
iso = pycdlib.PyCdlib()
iso.new(interchange_level=3, joliet=3, vol_ident="DSMAPPTEST")
iso.add_directory("/TEST", joliet_path="/Test")
iso.add_directory("/TEST/EXTENSIONS", joliet_path="/Test/extensions")
iso.add_directory("/TEST/EXTENSIONS/SWIPE_KEYPAD", joliet_path="/Test/extensions/swipe-keypad")
iso.add_directory("/TEST/EXTENSIONS/STT", joliet_path="/Test/extensions/stt")

def iso_name(rel):
    return rel.upper().replace("-", "_").replace(".", "_").replace(" ", "_")

added_dirs = {"/TEST", "/TEST/EXTENSIONS", "/TEST/EXTENSIONS/SWIPE_KEYPAD", "/TEST/EXTENSIONS/STT"}
for rel in files:
    parts = rel.split("/")
    if parts[0] == "Test":
        parts = parts[1:]
    iso_dir = "/TEST"
    joliet_dir = "/Test"
    for comp in parts[:-1]:
        iso_dir += "/" + comp.upper().replace("-", "_")
        joliet_dir += "/" + comp
        if iso_dir not in added_dirs:
            iso.add_directory(iso_dir, joliet_path=joliet_dir)
            added_dirs.add(iso_dir)
    fname = parts[-1]
    full_iso = iso_dir + "/" + iso_name(fname) + ";1"
    print("adding", rel, "->", full_iso, "joliet", joliet_dir + "/" + fname, flush=True)
    iso.add_file(os.path.join(bundle, rel), iso_path=full_iso, joliet_path=joliet_dir + "/" + fname)
iso.write(test_iso)
iso.close()
print("wrote", test_iso, "size", os.path.getsize(test_iso))

