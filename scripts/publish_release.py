#!/usr/bin/env python3
"""
Desktop Assistant automated release publisher.
Reads secrets ONLY from OS environment / HKCU\\Environment (never stored in repo):
  - VT_API_KEY   : VirusTotal v3 API key (for uploading DesktopAssistant.exe)
  - DA_CF_TOKEN  : Cloudflare API Token with R2 Edit + Pages Edit permissions
"""

import argparse
import hashlib
import io
import json
import mimetypes
import os
import re
import shutil
import subprocess
import sys
import tarfile
import urllib.error
import urllib.request
import uuid
from pathlib import Path

ROOT = Path(r"F:\deskhelprust")
EXE_PATH = ROOT / "target" / "release" / "DesktopAssistant.exe"
WEBSITE_DIR = ROOT / "website"
LOCAL_DEPLOY_DIR = Path(r"E:\tools\DesktopOrganizer")

CF_ACCOUNT_ID = "9856f0e4a632d06ef1b8e01958396c37"
CF_R2_BUCKET = "desktopassistant"
CF_R2_KEY = "DesktopAssistant.exe"
CF_R2_MAX_EXE_COUNT = 20
CF_PAGES_PROJECT = "desktopassistant"

VPS_SSH_ALIAS = "vultr-la"
VPS_SITE_DIR = "/var/www/desktopassistant/site"
VPS_DL_DIR = "/var/www/desktopassistant/dl"
VPS_MAX_EXE_COUNT = 30


def read_workspace_version() -> str:
    cargo_toml = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    m = re.search(r'^version\s*=\s*"([^"]+)"', cargo_toml, flags=re.MULTILINE)
    return m.group(1).strip() if m else ""


def parse_version_tuple(ver: str) -> tuple[int, ...]:
    nums = [int(x) for x in re.findall(r"\d+", ver)]
    return tuple(nums) if nums else (0,)


def get_secret(name: str) -> str:
    val = os.environ.get(name, "").strip()
    if val:
        return val
    if sys.platform == "win32":
        try:
            import winreg
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Environment") as key:
                v, _ = winreg.QueryValueEx(key, name)
                if isinstance(v, str) and v.strip():
                    return v.strip()
        except OSError:
            pass
    return ""


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def upload_virustotal_file(target_path: Path) -> bool:
    api_key = get_secret("VT_API_KEY")
    if not api_key:
        print("[VT] ERROR: VT_API_KEY not found in environment or HKCU\\Environment.")
        return False
    if not target_path.exists():
        print(f"[VT] ERROR: {target_path} not found.")
        return False

    digest = sha256_file(target_path)
    size_mb = target_path.stat().st_size / (1024 * 1024)
    print(f"[VT] File: {target_path.name} ({size_mb:.2f} MB), SHA256={digest.upper()}")

    boundary = f"----DABoundary{uuid.uuid4().hex}"
    data = target_path.read_bytes()
    body = (
        f"--{boundary}\r\n"
        f'Content-Disposition: form-data; name="file"; filename="{target_path.name}"\r\n'
        f"Content-Type: application/octet-stream\r\n\r\n"
    ).encode("utf-8") + data + f"\r\n--{boundary}--\r\n".encode("utf-8")

    req = urllib.request.Request(
        "https://www.virustotal.com/api/v3/files",
        data=body,
        method="POST",
        headers={
            "x-apikey": api_key,
            "Content-Type": f"multipart/form-data; boundary={boundary}",
            "Accept": "application/json",
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=180) as resp:
            payload = json.loads(resp.read().decode("utf-8", errors="replace"))
            analysis_id = payload.get("data", {}).get("id", "")
            print(f"[VT] Uploaded OK ({target_path.name})! analysis_id={analysis_id}")
            print(f"[VT] Report URL: https://www.virustotal.com/gui/file/{digest}")
            return True
    except urllib.error.HTTPError as e:
        err_body = e.read().decode("utf-8", errors="replace")[:300]
        print(f"[VT] HTTP {e.code} ({target_path.name}): {err_body}")
        return False
    except Exception as e:
        print(f"[VT] Failed ({target_path.name}): {e}")
        return False


def upload_virustotal() -> bool:
    return upload_virustotal_file(EXE_PATH)


def r2_put_object(
    token: str,
    key: str,
    data: bytes,
    cache_control: str = "public, max-age=3600",
) -> bool:
    url = (
        f"https://api.cloudflare.com/client/v4/accounts/{CF_ACCOUNT_ID}"
        f"/r2/buckets/{CF_R2_BUCKET}/objects/{key}"
    )
    print(f"[R2] Uploading {len(data):,} bytes -> r2://{CF_R2_BUCKET}/{key} (Cache-Control: {cache_control}) ...")
    req = urllib.request.Request(
        url,
        data=data,
        method="PUT",
        headers={
            "Authorization": f"Bearer {token}",
            "Content-Type": "application/vnd.microsoft.portable-executable",
            "Cache-Control": cache_control,
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=300) as resp:
            text = resp.read().decode("utf-8", errors="replace")
            print(f"[R2] HTTP {resp.status} OK ({key}): {text[:200]}")
            return True
    except urllib.error.HTTPError as e:
        err_body = e.read().decode("utf-8", errors="replace")[:300]
        print(f"[R2] HTTP {e.code} ({key}): {err_body}")
        return False
    except Exception as e:
        print(f"[R2] Failed ({key}): {e}")
        return False


def r2_prune_old_exes(token: str, max_exe_count: int = CF_R2_MAX_EXE_COUNT) -> None:
    list_url = (
        f"https://api.cloudflare.com/client/v4/accounts/{CF_ACCOUNT_ID}"
        f"/r2/buckets/{CF_R2_BUCKET}/objects"
    )
    req = urllib.request.Request(list_url, headers={"Authorization": f"Bearer {token}"})
    try:
        with urllib.request.urlopen(req, timeout=60) as resp:
            payload = json.loads(resp.read().decode("utf-8", errors="replace"))
    except Exception as e:
        print(f"[R2] Prune list warning: {e}")
        return

    objs = payload.get("result") or []
    # Only count & prune DesktopAssistant*.exe; never prune auxiliary module CleanerMaster.exe
    exe_keys = [
        o.get("key", "")
        for o in objs
        if o.get("key", "").lower().startswith("desktopassistant")
        and o.get("key", "").lower().endswith(".exe")
    ]
    if len(exe_keys) <= max_exe_count:
        print(f"[R2] Total .exe count={len(exe_keys)} (limit {max_exe_count}), no prune needed.")
        return

    versioned = []
    for k in exe_keys:
        m = re.match(r"^DesktopAssistant(.+)\.exe$", k, flags=re.IGNORECASE)
        if m and k.lower() != "desktopassistant.exe":
            versioned.append((parse_version_tuple(m.group(1)), k))

    # Keep DesktopAssistant.exe + newest (max_exe_count - 1) versioned exes
    keep_versioned = max(0, max_exe_count - (1 if "DesktopAssistant.exe" in exe_keys else 0))
    versioned.sort(key=lambda x: x[0], reverse=True)
    to_delete = [k for _, k in versioned[keep_versioned:]]
    for k in to_delete:
        del_url = (
            f"https://api.cloudflare.com/client/v4/accounts/{CF_ACCOUNT_ID}"
            f"/r2/buckets/{CF_R2_BUCKET}/objects/{k}"
        )
        dreq = urllib.request.Request(
            del_url, method="DELETE", headers={"Authorization": f"Bearer {token}"}
        )
        try:
            with urllib.request.urlopen(dreq, timeout=60) as resp:
                print(f"[R2] Pruned old exe {k} -> HTTP {resp.status}")
        except Exception as e:
            print(f"[R2] Failed to prune {k}: {e}")


def upload_r2() -> bool:
    token = get_secret("DA_CF_TOKEN")
    if not token:
        print("[R2] ERROR: DA_CF_TOKEN not found in environment or HKCU\\Environment.")
        return False
    if not EXE_PATH.exists():
        print(f"[R2] ERROR: {EXE_PATH} not found.")
        return False

    data = EXE_PATH.read_bytes()
    ok = r2_put_object(token, CF_R2_KEY, data, cache_control="public, max-age=3600")
    ver = read_workspace_version()
    if ver:
        ver_key = f"DesktopAssistant{ver}.exe"
        ok = (
            r2_put_object(
                token,
                ver_key,
                data,
                cache_control="public, max-age=31536000, immutable",
            )
            and ok
        )
    r2_prune_old_exes(token, CF_R2_MAX_EXE_COUNT)
    return ok


def deploy_pages() -> bool:
    token = get_secret("DA_CF_TOKEN")
    if not token:
        print("[Pages] ERROR: DA_CF_TOKEN not found in environment or HKCU\\Environment.")
        return False
    if not WEBSITE_DIR.exists():
        print(f"[Pages] ERROR: {WEBSITE_DIR} not found.")
        return False

    env = os.environ.copy()
    env["CLOUDFLARE_API_TOKEN"] = token
    env["CLOUDFLARE_ACCOUNT_ID"] = CF_ACCOUNT_ID
    env["WRANGLER_HIDE_BANNER"] = "true"
    cmd = [
        "npx.cmd" if sys.platform == "win32" else "npx",
        "wrangler",
        "pages",
        "deploy",
        str(WEBSITE_DIR),
        "--project-name",
        CF_PAGES_PROJECT,
        "--branch",
        "main",
    ]
    print(f"[Pages] Deploying {WEBSITE_DIR} -> project '{CF_PAGES_PROJECT}' ...")
    proc = subprocess.run(cmd, env=env, capture_output=True, text=True)
    if proc.stdout:
        print(proc.stdout.strip())
    if proc.stderr:
        print(proc.stderr.strip())
    if proc.returncode != 0:
        print(f"[Pages] Failed with exit code {proc.returncode}")
        return False
    print("[Pages] Deployed OK!")
    return True


def read_exe_version(path: Path) -> str:
    """Reads ProductVersion / FileVersion string from a Windows PE executable."""
    if sys.platform != "win32" or not path.exists():
        return ""
    try:
        ps_cmd = (
            f'$v=(Get-Item "{path}").VersionInfo;'
            'if ($v.ProductVersion) { $v.ProductVersion.Trim() } '
            'elseif ($v.FileVersion) { $v.FileVersion.Trim() }'
        )
        proc = subprocess.run(
            ["powershell", "-NoProfile", "-Command", ps_cmd],
            capture_output=True,
            text=True,
            timeout=15,
        )
        ver = (proc.stdout or "").strip()
        return re.sub(r"[^0-9A-Za-z._-]", "", ver).lstrip("vV")
    except Exception:
        return ""


def sync_local_deploy() -> bool:
    """Copies target/release/DesktopAssistant.exe to E:\\tools\\DesktopOrganizer\\,
    preserving any existing executable there with its version suffix first."""
    if not EXE_PATH.exists():
        print(f"[Local] ERROR: {EXE_PATH} not found.")
        return False

    LOCAL_DEPLOY_DIR.mkdir(parents=True, exist_ok=True)
    dest = LOCAL_DEPLOY_DIR / EXE_PATH.name
    new_hash = sha256_file(EXE_PATH)

    if dest.exists():
        old_hash = sha256_file(dest)
        if old_hash == new_hash:
            print(f"[Local] {dest} is already up to date (SHA256={new_hash[:12]}).")
            return True

        old_ver = read_exe_version(dest)
        if not old_ver:
            mtime = int(dest.stat().st_mtime)
            old_ver = f"backup_{mtime}"
        backup_path = LOCAL_DEPLOY_DIR / f"DesktopAssistant_v{old_ver}.exe"
        if backup_path.exists() and sha256_file(backup_path) != old_hash:
            idx = 2
            while True:
                cand = LOCAL_DEPLOY_DIR / f"DesktopAssistant_v{old_ver}_{idx}.exe"
                if not cand.exists() or sha256_file(cand) == old_hash:
                    backup_path = cand
                    break
                idx += 1

        import shutil
        if backup_path.exists():
            dest.unlink()
        else:
            dest.replace(backup_path)
            print(f"[Local] Preserved previous binary -> {backup_path.name}")

    import shutil
    shutil.copy2(EXE_PATH, dest)
    print(f"[Local] Copied {EXE_PATH.name} ({EXE_PATH.stat().st_size:,} bytes) -> {dest}")
    return True


def find_ssh_bin(name: str) -> str:
    git_bin = Path(r"C:\PROGRA~1\Git\usr\bin") / f"{name}.exe"
    if git_bin.exists():
        return str(git_bin)
    found = shutil.which(name)
    return found or name


def deploy_vps_site() -> bool:
    if not WEBSITE_DIR.exists():
        print(f"[VPS-Site] ERROR: {WEBSITE_DIR} not found.")
        return False

    ssh_bin = find_ssh_bin("ssh")
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tf:
        for p in sorted(WEBSITE_DIR.rglob("*")):
            if p.is_file():
                tf.add(p, arcname=p.relative_to(WEBSITE_DIR).as_posix())
    payload = buf.getvalue()

    remote_cmd = (
        f"set -euo pipefail; "
        f"rm -rf {VPS_SITE_DIR}.new; "
        f"mkdir -p {VPS_SITE_DIR}.new; "
        f"tar -C {VPS_SITE_DIR}.new -xzf -; "
        f"chmod -R a+rX {VPS_SITE_DIR}.new; "
        f"rm -rf {VPS_SITE_DIR}.old; "
        f"if [ -d {VPS_SITE_DIR} ]; then mv {VPS_SITE_DIR} {VPS_SITE_DIR}.old; fi; "
        f"mv {VPS_SITE_DIR}.new {VPS_SITE_DIR}; "
        f"rm -rf {VPS_SITE_DIR}.old"
    )
    print(f"[VPS-Site] Syncing {len(payload):,} bytes (tar.gz) -> {VPS_SSH_ALIAS}:{VPS_SITE_DIR} ...")
    proc = subprocess.run(
        [ssh_bin, "-o", "BatchMode=yes", VPS_SSH_ALIAS, remote_cmd],
        input=payload,
        capture_output=True,
        timeout=120,
    )
    if proc.returncode != 0:
        err = proc.stderr.decode("utf-8", errors="replace").strip()
        print(f"[VPS-Site] Failed (exit {proc.returncode}): {err}")
        return False
    print("[VPS-Site] Deployed OK!")
    return True


def deploy_vps_dl() -> bool:
    if not EXE_PATH.exists():
        print(f"[VPS-DL] ERROR: {EXE_PATH} not found.")
        return False

    ssh_bin = find_ssh_bin("ssh")
    scp_bin = find_ssh_bin("scp")
    ver = read_workspace_version()
    local_hash = sha256_file(EXE_PATH)
    tmp_remote = f"{VPS_DL_DIR}/DesktopAssistant.exe.tmp"

    print(
        f"[VPS-DL] Uploading {EXE_PATH.name} ({EXE_PATH.stat().st_size:,} bytes) "
        f"-> {VPS_SSH_ALIAS}:{VPS_DL_DIR} ..."
    )
    scp_proc = subprocess.run(
        [scp_bin, "-o", "BatchMode=yes", str(EXE_PATH), f"{VPS_SSH_ALIAS}:{tmp_remote}"],
        capture_output=True,
        text=True,
        timeout=300,
    )
    if scp_proc.returncode != 0:
        print(f"[VPS-DL] SCP failed (exit {scp_proc.returncode}): {scp_proc.stderr.strip()}")
        return False

    ver_cmd = ""
    if ver:
        ver_cmd = (
            f"cp -f {VPS_DL_DIR}/DesktopAssistant.exe {VPS_DL_DIR}/DesktopAssistant{ver}.exe; "
            f"chmod 644 {VPS_DL_DIR}/DesktopAssistant{ver}.exe; "
        )

    remote_cmd = (
        f"set -euo pipefail; "
        f"mv -f {tmp_remote} {VPS_DL_DIR}/DesktopAssistant.exe; "
        f"chmod 644 {VPS_DL_DIR}/DesktopAssistant.exe; "
        f"{ver_cmd}"
        f"sha256sum {VPS_DL_DIR}/DesktopAssistant.exe"
    )
    ssh_proc = subprocess.run(
        [ssh_bin, "-o", "BatchMode=yes", VPS_SSH_ALIAS, remote_cmd],
        capture_output=True,
        text=True,
        timeout=60,
    )
    if ssh_proc.returncode != 0:
        print(f"[VPS-DL] Remote finalize failed: {ssh_proc.stderr.strip()}")
        return False

    remote_hash = (ssh_proc.stdout.strip().split() or [""])[0].lower()
    if remote_hash != local_hash.lower():
        print(f"[VPS-DL] ERROR: SHA-256 mismatch! local={local_hash} remote={remote_hash}")
        return False
    print(f"[VPS-DL] Verified OK (SHA256={remote_hash.upper()})")

    # Prune old versioned DesktopAssistant*.exe beyond VPS_MAX_EXE_COUNT
    prune_py = (
        f"import os, re\n"
        f"d = {VPS_DL_DIR!r}\n"
        f"max_n = {VPS_MAX_EXE_COUNT}\n"
        "files = [f for f in os.listdir(d) if f.lower().startswith('desktopassistant') and f.lower().endswith('.exe')]\n"
        "ver = [f for f in files if f.lower() != 'desktopassistant.exe']\n"
        "ver.sort(key=lambda s: tuple(int(x) for x in re.findall(r'\\d+', s)), reverse=True)\n"
        "keep = max(0, max_n - (1 if 'DesktopAssistant.exe' in files else 0))\n"
        "drop = ver[keep:]\n"
        "for f in drop:\n"
        "    os.remove(os.path.join(d, f))\n"
        "print('PRUNED', len(drop), 'TOTAL', len(files) - len(drop))\n"
    )
    p_proc = subprocess.run(
        [ssh_bin, "-o", "BatchMode=yes", VPS_SSH_ALIAS, "python3 -"],
        input=prune_py,
        capture_output=True,
        text=True,
        timeout=30,
    )
    if p_proc.returncode == 0 and p_proc.stdout.strip():
        print(f"[VPS-DL] Prune check: {p_proc.stdout.strip()}")
    return True


def deploy_vps() -> bool:
    ok_site = deploy_vps_site()
    ok_dl = deploy_vps_dl()
    return ok_site and ok_dl


def main() -> int:
    parser = argparse.ArgumentParser(description="Publish Desktop Assistant release")
    parser.add_argument("--vt", action="store_true", help="Upload DesktopAssistant.exe to VirusTotal")
    parser.add_argument("--vps", action="store_true", help="Deploy website/ and exe to Vultr VPS (vultr-la)")
    parser.add_argument("--r2", action="store_true", help="Upload exes to Cloudflare R2")
    parser.add_argument("--pages", action="store_true", help="Deploy website/ to Cloudflare Pages")
    parser.add_argument("--local", action="store_true", help="Copy exe to E:\\tools\\DesktopOrganizer with versioned backup")
    parser.add_argument("--all", action="store_true", help="Run Local + VPS + R2 + Pages (without VirusTotal)")
    args = parser.parse_args()

    do_local = args.all or args.local
    do_vps = args.all or args.vps
    do_r2 = args.all or args.r2
    do_vt = args.vt
    do_pages = args.all or args.pages
    if not (do_local or do_vps or do_r2 or do_vt or do_pages):
        do_local = do_vps = do_r2 = do_pages = True

    ok = True
    if do_local:
        ok = sync_local_deploy() and ok
    if do_vps:
        ok = deploy_vps() and ok
    if do_r2:
        ok = upload_r2() and ok
    if do_vt:
        ok = upload_virustotal() and ok
    if do_pages:
        ok = deploy_pages() and ok
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
