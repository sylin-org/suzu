"""Upgrade managed Suzu installations from a verified public release.

Inventory, elevation adapters and transaction journals belong outside the checkout.
Only --apply changes installations. See docs/building.md for the inventory format.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import platform
import re
import shlex
import shutil
import subprocess
import time
import urllib.request
import uuid
from pathlib import Path

if __package__:
    from . import release_assets as assets, release_gate as gate
else:
    import release_assets as assets, release_gate as gate

require = assets.require
quote = shlex.quote
API = "http://127.0.0.1:7899/api/v1/"
GET = """get() {
  url="http://127.0.0.1:7899/$1"
  if command -v curl >/dev/null; then curl -fsS --max-time 8 "$url"
  elif command -v wget >/dev/null; then wget -qO- "$url"
  else fetch -qo - "$url"; fi
}
"""


def run(args, timeout=90):
    p = subprocess.run(args, capture_output=True, encoding="utf-8", errors="replace", timeout=timeout)
    require(p.returncode == 0, f"{Path(args[0]).name} exited {p.returncode}: {p.stderr[-500:]} {p.stdout[-220:]}")
    return p.stdout.strip()


def pinned(host):
    require(re.fullmatch(r"[a-zA-Z0-9][\w.-]*", host), "Invalid SSH alias")
    lines = run(["ssh", "-G", host]).splitlines()
    require("stricthostkeychecking true" in lines and f"hostkeyalias {host}" in lines
            and any(s.startswith("identityfile ") for s in lines)
            and any(s.startswith("userknownhostsfile ") and s.split()[-1].lower() not in
                    ("none", "/dev/null", "nul") for s in lines), f"Unpinned SSH alias {host}")
    return next(s.split()[1] for s in lines if s.startswith("user "))


def version(value):
    require(re.fullmatch(r"\d+\.\d+\.\d+", value), f"Invalid version {value}")
    return tuple(map(int, value.split(".")))


def busy(inv):
    return any(p["status"] == "updating" for p in inv["ports"])


def devices(inv):
    rows = [d for d in inv["devices"] if d["kind"] == "serial"]
    result = {d["id"]: [d["board"], d["fw_version"]] for d in rows}
    require(len(result) == len(rows), "Duplicate display ID")
    return result


def settled(before, info, inv, boards):
    if busy(inv):
        return False
    current = devices(inv)
    for update in inv["updates"]:
        require(update["state"] in ("confirmed", "transferred"), f"Firmware {update['state']}")
        if update["state"] == "transferred":
            return False
        identity = update.get("chip")
        pair = [update["board"], update["version"]]
        require(identity in before and before[identity][0] == pair[0]
                and boards[pair[0]]["firmware_version"] == pair[1], "Unexpected firmware update")
        if current.get(identity) != pair:
            return False
    if current.keys() != before.keys():
        return False
    for identity, (board, old) in before.items():
        pack = boards.get(board)
        expected = old
        if info["auto_update"] and pack and pack["flash_method"] == "esp-slip":
            target = pack["firmware_version"]
            if version(old) < version(target):
                expected = target
        if current[identity] != [board, expected]:
            return False
    return True


def inspect_state(info, inv):
    require(not busy(inv), "Firmware update in progress")
    require(not info["serial_error"] and info["last_sample_age_ms"] is not None
            and info["last_sample_age_ms"] < 5000, "Stale or unhealthy service")
    if info["serial_enabled"]:
        require(info["last_serial_scan_age_ms"] is not None and info["last_serial_scan_age_ms"] < 10000,
                "Stale serial scan")
    version(info["version"])


def transaction(path, release, host):
    def record(stage):
        state["stage"] = stage
        gate.write_file(path, json.dumps(state, indent=2).encode())
        print(host.name, stage, flush=True)

    if path.exists():
        state = json.loads(path.read_text())
        require(state["release"] == release and state["host"] == host.name,
                "Different release or host. Use a fresh journal directory.")
    else:
        state = dict(host=host.name, release=release, before=host.baseline())
        record("planned")
    if state["stage"] == "verified":
        return host.verify(state)
    if state["stage"] == "rolled-back":
        state = dict(host=host.name, release=release, before=host.baseline())
        record("planned")
    if state["stage"] == "planned":
        state["backup"] = host.prepare(state)
        record("ready")
    if state["stage"] == "rolling-back":
        host.rollback(state)
        record("rolled-back")
        raise RuntimeError("Recovered previous installation. Rerun to retry.")
    try:
        if state["stage"] == "ready":
            host.unchanged(state)
            record("activating")
            host.activate(state)
            record("checking")
        # After a crash, observe before attempting any second installation.
        require(state["stage"] in ("activating", "checking"), "Unknown transaction state")
        result = host.verify(state)
        state["result"] = result
        record("verified")
        return result
    except Exception:
        if state["stage"] in ("activating", "checking"):
            record("rolling-back")
            host.rollback(state)
            record("rolled-back")
        raise


class Host:
    def __init__(self, name, directory, binary, release):
        self.name = name
        self.directory = directory
        self.exe = directory / binary
        self.digest = assets.sha256_file(self.exe)
        self.release = release
        self.binary = binary

    def baseline(self):
        for attempt in range(3):
            info, inv = self.probe()
            if busy(inv) or (info["last_sample_age_ms"] is not None and info["last_sample_age_ms"] < 5000):
                break
            if attempt < 2:
                time.sleep(2)
        inspect_state(info, inv)
        require(version(info["version"]) <= version(self.release), "Refusing a downgrade")
        return dict(version=info["version"], start=info["started_at_unix_ms"],
                    config=info["config_path"], exists=info["config_exists"], auto=info["auto_update"],
                    serial=info["serial_enabled"], devices=devices(inv), digest=self.installed())

    def unchanged(self, state):
        require(self.baseline() == state["before"], "Installation changed since staging")
        self.check_config(state)

    def release_boards(self):
        doc = json.loads(self.cli("boards", "--json"))
        return {p["id"]: p for p in doc["boards"] if p["source"] == "embedded"}

    def wait(self, state, rollback):
        b = state["before"]
        require(self.installed() == (b["digest"] if rollback else self.digest), "Wrong CLI after activation")
        packs = self.release_boards()
        deadline = time.monotonic() + 330
        while time.monotonic() < deadline:
            try:
                info, inv = self.probe()
            except (OSError, RuntimeError, ValueError):
                if time.monotonic() > deadline - 290:
                    raise
                time.sleep(2)
                continue
            if not rollback:
                require(info["started_at_unix_ms"] > b["start"], "Service did not restart")
            expected = b["version"] if rollback else self.release
            require(info["version"] == expected, "Wrong running version")
            require((info["auto_update"], info["serial_enabled"], info["config_path"], info["config_exists"])
                    == (b["auto"], b["serial"], b["config"], b["exists"]), "Service preferences changed")
            boards = {p["id"]: p for p in info["boards"]}
            for name, pack in packs.items():
                require(name in boards, f"Missing board {name}")
                if boards[name]["source"] == "embedded":
                    require(all(boards[name][k] == pack[k] for k in ("firmware_version", "flash_method")),
                            f"Wrong embedded firmware for {name}")
            if not busy(inv) and info["last_sample_age_ms"] is not None and (
                    not b["serial"] or info["last_serial_scan_age_ms"] is not None):
                inspect_state(info, inv)
                if rollback:
                    # Firmware is never downgraded by a host rollback.
                    if {k: v[0] for k, v in devices(inv).items()} == {k: v[0] for k, v in b["devices"].items()}:
                        return info, inv
                elif settled(b["devices"], info, inv, boards):
                    return info, inv
            time.sleep(2)
        raise RuntimeError("Timed out waiting for service, displays or firmware confirmation")

    def verify(self, state, rollback=False):
        info, inv = self.wait(state, rollback)
        self.check_config(state)
        digest = self.installed()
        require(digest == (state["before"]["digest"] if rollback else self.digest), "Installed hash mismatch")
        health = json.loads(self.cli("health", "--json"))
        require(health["healthy"] and health["version_match"]
                and health["client_version"] == health["service_version"] == info["version"], "Health failed")
        doctor = self.cli("doctor").splitlines()[-1]
        require("0 warn, 0 fail" in doctor, doctor)
        self.check_manager(digest)
        key = "review." + uuid.uuid4().hex[:12]
        self.cli("set", key, "live")
        try:
            require(self.metric(key) == "live", "Metric missing")
        finally:
            self.cli("del", key)
        require(self.metric(key) is None, "Metric deletion failed")
        return dict(version=info["version"], digest=digest, doctor=doctor, devices=devices(inv),
                    start=info["started_at_unix_ms"], auto=info["auto_update"], serial=info["serial_enabled"],
                    updates=len(inv["updates"]), sample_ms=info["last_sample_age_ms"],
                    scan_ms=info["last_serial_scan_age_ms"])

    def rollback(self, state):
        try:
            _, inv = self.probe()
        except (OSError, ValueError, RuntimeError):
            inv = None
        if inv is not None:
            require(not busy(inv), "Writer still active. Resume after completion.")
        self.activate(state, rollback=True)
        self.verify(state, rollback=True)


class Remote(Host):
    def __init__(self, name, directory, release, options, adapter):
        self.name, self.options, self.adapter = name, options, adapter
        self.user = pinned(name)
        require(re.fullmatch(r"[\w.-]+", self.user), "Invalid service account")
        osname, arch, manager = self.ssh("""set -e
uname -s; uname -m
if [ -f /etc/nixos/suzu.nix ]; then echo nix
elif [ -f /etc/suzu/suzu.scm ]; then echo guix
elif [ -f /usr/local/etc/rc.d/suzu ]; then echo freebsd
elif [ -f /etc/init.d/suzu ]; then echo openrc
elif [ -d /var/service/suzu ]; then echo runit
else echo systemd; fi""").splitlines()
        self.manager = manager
        target = {("FreeBSD", "amd64"): "freebsd-x86_64", ("Linux", "x86_64"): "linux-x86_64",
                  ("Linux", "aarch64"): "linux-aarch64", ("Linux", "i686"): "linux-i686"}[osname, arch]
        self.sha = "sha256 -q" if osname == "FreeBSD" else "sha256sum"
        super().__init__(name, directory, "suzu-" + target, release)

    def ssh(self, command, timeout=90):
        return run(["ssh", "-oBatchMode=yes", "-oConnectTimeout=10", self.name,
                    "sh -c " + quote(command)], timeout)

    def admin(self, command):
        task = "sh -ec " + quote(command)
        elevation = self.options.get("elevation", "sudo")
        if elevation == "external":
            require(self.adapter, "Inventory needs an external elevation command")
            return run([*self.adapter, self.name, task], 900)
        require(elevation in ("doas", "sudo"), "Unknown elevation method")
        return self.ssh(f"{elevation} -n {task}", 900)

    def cli(self, *args):
        return self.ssh("suzu " + shlex.join(args))

    def metric(self, key):
        return json.loads(self.ssh(GET + "get api/v1/state"))["metrics"].get(key)

    def probe(self):
        info, inv = self.ssh(GET + "set -e; get api/v1/info; echo; get api/v1/devices").splitlines()
        return json.loads(info), json.loads(inv)

    def installed(self):
        return self.ssh(self.sha + ' "$(command -v suzu)"').split()[0]

    def check_manager(self, digest):
        m = self.manager
        if m == "freebsd":
            check = 'test "$(sysrc -n suzu_enable)" = YES; service suzu onestatus'
        elif m == "guix":
            check = "herd status suzu | grep -i running; test -x /run/current-system/profile/bin/suzu"
        elif m == "runit":
            check = "test -L /var/service/suzu; sv status suzu | grep '^run:'"
        elif m == "openrc":
            check = "test -e /etc/runlevels/default/suzu; rc-service suzu status"
        else:
            unit = "suzu" if m == "nix" else "suzu@" + self.user
            check = (f"systemctl is-enabled {unit}; systemctl is-active {unit}; "
                     f'test "$(systemctl show -p TimeoutStopUSec --value {unit})" = infinity')
        if m != "freebsd":
            check += f'\nset -- $(pidof suzu); test "$#" = 1; test "$(sha256sum /proc/$1/exe | cut -d " " -f1)" = {digest}'
        self.admin(check)
        self.ssh(GET + "get app/ | grep -i '<html' >/dev/null")

    def source(self, ver):
        version(ver)
        if self.manager == "nix":
            return f"/etc/nixos/suzu-{ver}"
        return "/etc/suzu/suzu" if self.manager == "guix" else "/usr/local/bin/suzu"

    def prepare(self, state):
        b = state["before"]
        self.check_manager(b["digest"])
        tmp = self.ssh('umask 077; mktemp -d "$HOME/.suzu-stage.XXXXXXXX"')
        require(re.fullmatch(r"/[\w./-]+/\.suzu-stage\.\w+", tmp), "Invalid temporary directory")
        files = [self.exe]
        if self.manager == "guix":
            files.extend(self.directory.parent / self.binary / leaf for leaf in ("60-suzu.rules", "suzu.scm"))
        try:
            run(["scp", "-q", "-oBatchMode=yes", *map(str, files), self.name + ":" + tmp + "/"])
            code = f"""umask 077
d=$(mktemp -d /var/tmp/suzu-save.XXXXXXXX)
cp -p {self.source(b['version'])} "$d/suzu"
test "$({self.sha} "$d/suzu" | cut -d ' ' -f1)" = {b['digest']}
"""
            for f in files:
                dst = "incoming" if f == self.exe else f.name
                code += f"""test -f {tmp}/{f.name}; test ! -L {tmp}/{f.name}
install -m {755 if f == self.exe else 644} {tmp}/{f.name} "$d/{dst}"
test "$({self.sha} "$d/{dst}" | cut -d ' ' -f1)" = {assets.sha256_file(f)}
"""
            if b["exists"]:
                code += f'cp -p {quote(b["config"])} "$d/config"\n'
            if self.manager == "nix":
                code += 'cp -p /etc/nixos/suzu.nix "$d/suzu.nix"\n'
                if b["version"] != self.release:
                    code += f"test ! -e {self.source(self.release)}\n"
            if self.manager == "guix":
                code += 'cp -p /etc/config.scm "$d/config.scm"; cp -p /etc/suzu/suzu.scm "$d/old.scm"; cp -p /etc/suzu/60-suzu.rules "$d/old.rules"\n'
            require(self.ssh(f"chmod 755 {tmp}/{self.binary} && {self.sha} {tmp}/{self.binary}").split()[0]
                    == self.digest, "Transfer checksum mismatch")
            require(self.ssh(f"{tmp}/{self.binary} --version") == "suzu " + self.release, "Wrong version")
            result = self.admin(code + 'echo "$d"')
            require(re.fullmatch(r"/var/tmp/suzu-save\.\w+", result), "Invalid backup path")
            return result
        finally:
            self.ssh("rm -f " + " ".join(tmp + "/" + f.name for f in files) + "; rmdir " + tmp)

    def backup(self, state):
        d = state["backup"]
        require(re.fullmatch(r"/var/tmp/suzu-save\.\w+", d), "Invalid journal path")
        return d

    def check_config(self, state):
        b = state["before"]
        if b["exists"]:
            self.admin(f'cmp -s {self.backup(state)}/config {quote(b["config"])}')

    def activate(self, state, rollback=False):
        b, d = state["before"], self.backup(state)
        old = b["version"]
        version(old)
        exe = d + ("/suzu" if rollback else "/incoming")
        digest = b["digest"] if rollback else self.digest
        require(re.fullmatch("[0-9a-f]{64}", digest), "Invalid recorded digest")
        cmd = f'test "$({self.sha} {exe} | cut -d " " -f1)" = {digest}\n'
        if self.manager == "nix":
            target = self.source(old if rollback else self.release)
            cmd += "cd /etc/nixos\n"
            if rollback:
                cmd += f"cp -p {d}/suzu.nix suzu.nix\n"
            else:
                cmd += f"""cmp {d}/suzu.nix suzu.nix
test "$(grep -Fo suzu-{old} suzu.nix | wc -l)" -eq 2
sed 's/suzu-{old.replace('.', '[.]')}/suzu-{self.release}/g' {d}/suzu.nix > suzu.nix
"""
            cmd += f"""install -m755 {exe} {target}
pid=$(systemctl show -p MainPID --value suzu)
nixos-rebuild switch --offline
if test "$pid" = "$(systemctl show -p MainPID --value suzu)"; then systemctl restart suzu; fi
systemctl is-active suzu"""
            if rollback and old != self.release:
                extra = self.source(self.release)
                cmd += f'\nif cmp -s {extra} {d}/incoming; then rm -f {extra}; fi'
        elif self.manager == "guix":
            tool = quote(self.options.get("guix", "guix"))
            recipe, rules = ("old.scm", "old.rules") if rollback else ("suzu.scm", "60-suzu.rules")
            cmd += f"""export PATH=/run/current-system/profile/bin:/run/current-system/profile/sbin:$PATH
rev=$({tool} --version | head -1 | awk '{{print $NF}}')
test -n "$rev"; grep -F "$rev" /run/current-system/channels.scm >/dev/null
cd /etc/suzu
cmp /etc/config.scm {d}/config.scm
install -m755 {exe} suzu
install -m644 {d}/{recipe} suzu.scm
install -m644 {d}/{rules} 60-suzu.rules
{tool} system reconfigure --no-substitutes --no-bootloader /etc/config.scm
herd restart suzu"""
        else:
            cmd += f"{exe} install --yes --user {quote(self.user)}"
            if not b["exists"] and self.manager != "freebsd":
                cmd += " --use-default-config"
        self.admin(cmd)
        if self.manager == "guix":
            self.ssh("cd /etc/suzu && guix package --no-substitutes -f suzu.scm", 600)


class Windows(Host):
    def __init__(self, directory, release):
        require(os.name == "nt" and platform.machine().lower() in ("amd64", "x86_64"), "Expected Windows x64")
        super().__init__("windows", directory, "suzu-windows-x86_64.exe", release)
        self.path = Path(os.environ["ProgramFiles"]) / "Suzu" / "suzu.exe"

    def cli(self, *args):
        return run([str(self.path), *args])

    def probe(self):
        with urllib.request.urlopen(API + "info", timeout=5) as r:
            info = json.load(r)
        with urllib.request.urlopen(API + "devices", timeout=5) as r:
            return info, json.load(r)

    def metric(self, key):
        with urllib.request.urlopen(API + "state", timeout=5) as r:
            return json.load(r)["metrics"].get(key)

    def installed(self):
        return assets.sha256_file(self.path)

    def check_manager(self, digest):
        svc = json.loads(run(["powershell.exe", "-NoProfile", "-Command",
                            """Get-CimInstance Win32_Service -Filter "Name='Suzu'" |
                            Select-Object State,StartMode,PathName | ConvertTo-Json"""]))
        config = Path(os.environ["ProgramData"]) / "Suzu" / "suzu.toml"
        require(svc["State"] == "Running" and svc["StartMode"] == "Auto"
                and svc["PathName"] == f'"{self.path}" serve --service --config "{config}"',
                "Expected standard managed Windows service arguments")
        require(Path(shutil.which("suzu") or "") == self.path and self.installed() == digest,
                "Windows PATH or installed executable mismatch")
        with urllib.request.urlopen("http://127.0.0.1:7899/app/", timeout=5) as r:
            require(b"<html" in r.read().lower(), "Dashboard failed")

    def prepare(self, state):
        b = state["before"]
        self.check_manager(b["digest"])
        old = self.directory.parent / ("previous-" + b["digest"] + ".exe")
        shutil.copyfile(self.path, old)
        require(assets.sha256_file(old) == b["digest"], "Windows backup failed")
        return dict(exe=str(old), config=assets.sha256_file(Path(b["config"])) if b["exists"] else None)

    def check_config(self, state):
        b = state["before"]
        if b["exists"]:
            require(assets.sha256_file(Path(b["config"])) == state["backup"]["config"],
                    "Windows settings changed")

    def activate(self, state, rollback=False):
        exe = Path(state["backup"]["exe"]) if rollback else self.exe
        require(assets.sha256_file(exe) == (state["before"]["digest"] if rollback else self.digest),
                "Windows installer changed")
        run(["powershell.exe", "-NoProfile", "-Command",
             "$ErrorActionPreference='Stop'; $p=Start-Process -Verb RunAs -Wait -PassThru "
             "-WindowStyle Hidden -FilePath '" + str(exe).replace("'", "''")
             + "' -ArgumentList 'install --service --yes'; exit $p.ExitCode"], 750)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--inventory", required=True, type=Path)
    parser.add_argument("--state", required=True, type=Path)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--host", action="append")
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args()
    inventory = json.loads(args.inventory.read_text(encoding="utf-8-sig"))
    hosts = list(inventory["hosts"])
    if inventory.get("windows"):
        require("windows" not in hosts, "Reserved local host name")
        hosts.append("windows")
    selected = args.host or hosts
    require(selected and len(set(selected)) == len(selected) and set(selected) <= set(hosts), "Invalid selection")
    directory = args.state.resolve() / "assets"
    release = gate.version_tag(args.tag)
    sha, pins = gate.public("sylin-org/suzu", args.tag, destination=directory)
    identity = dict(tag=args.tag, sha=sha, pins=pins)
    # Ancillary Guix files are specific to the architecture.
    for name in assets.RAW_BINARIES:
        if name.startswith("suzu-linux-"):
            files = assets.archive_files(directory / assets.archive_name(name), name, release)
            for leaf in ("60-suzu.rules", "suzu.scm"):
                folder = directory.parent / name
                folder.mkdir(exist_ok=True)
                gate.write_file(folder / leaf, files[leaf])

    def deploy(name):
        host = Windows(directory, release) if name == "windows" else Remote(
            name, directory, release, inventory["hosts"][name], inventory.get("admin"))
        if args.apply:
            return transaction(directory.parent / (name + ".json"), identity, host)
        return host.baseline()

    failures = []
    with concurrent.futures.ThreadPoolExecutor(5) as pool:
        jobs = {pool.submit(deploy, h): h for h in selected}
        for job in concurrent.futures.as_completed(jobs):
            try:
                result = job.result()
                print(jobs[job], result["version"], len(result["devices"]), result.get("doctor", "planned"), flush=True)
            except Exception as exc:
                failures.append(jobs[job])
                print(jobs[job], str(exc)[:750], flush=True)
    require(not failures, f"Failed hosts {failures}")


if __name__ == "__main__":
    main()
