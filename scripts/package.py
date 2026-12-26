"""Build the host packages from the locked Rust release binary, and the Claude Code marketplace
entries that point at their release copies. On Windows: memb.plugin and the AGY and Codex archives.
On Linux: the Claude Code plugin for Linux, also unpacked as a marketplace to install from here.

    python scripts/package.py                  # build dist/ (packages, SHA256SUMS.txt, RELEASE.md, marketplace.json)
    python scripts/package.py --tag v0.40.0    # the same for a release: also writes .claude-plugin/marketplace.json
                                               # and fails unless the tag, plugin.json and marketplace.json agree
    python scripts/package.py --linux-zip memb-0.40.0-linux-x64.zip   # with an entry for that package
    python scripts/package.py --check          # no build: the committed .claude-plugin/marketplace.json is sound

The version is typed once (Cargo.toml, set by scripts/bump-version.py into every manifest). The
marketplace entry takes its version from the plugin manifest that is inside memb.plugin, its URL from
that version and its sha256 from the zip that was just built, so none of them can be typed by hand.
"""
import argparse
import hashlib
import json
import re
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REPO = "japlie214-dot/memberBerries"
MARKETPLACE = "memberberries"
PLUGIN = "memb"
LINUX_PLUGIN = "memb-linux"
COWORK_MANIFEST = ROOT / "packages" / "cowork" / ".claude-plugin" / "plugin.json"
MARKETPLACE_FILE = ROOT / ".claude-plugin" / "marketplace.json"
SHA256 = re.compile(r"^[0-9a-f]{64}$")
SEMVER = re.compile(r"^(\d+)\.(\d+)\.(\d+)$")
LAYOUTS = {
    "memb.plugin": ("cowork", (".claude-plugin/plugin.json", ".mcp.json", "hooks/hooks.json", "hooks/memories.tsx", "hooks/attention.ts", "hooks/asked.ts", "hooks/shell.ts", "types/index.d.ts", "skills/curator-chain/SKILL.md", "skills/memb/SKILL.md", "skills/pockets/SKILL.md", "skills/remember/SKILL.md")),
    "memb-agy.zip": ("agy", ("plugin.json", "mcp_config.json", "hooks.json")),
    "memb-codex.zip": ("codex", (".codex-plugin/plugin.json", ".mcp.json", "hooks/hooks.json")),
}


def workspace_version():
    match = re.search(r'^version = "([^"]+)"', (ROOT / "Cargo.toml").read_text(encoding="utf-8"), re.M)
    return match.group(1)


def check_versions():
    """Every host manifest must carry the workspace version."""
    version = workspace_version()
    for host, manifest in (("cowork", ".claude-plugin/plugin.json"), ("agy", "plugin.json"), ("codex", ".codex-plugin/plugin.json"), ("desktop", "manifest.json")):
        found = json.loads((ROOT / "packages" / host / manifest).read_text(encoding="utf-8"))["version"]
        if found != version:
            raise ValueError(f"{host} manifest version {found} != workspace {version}")
    if f"## {version}" not in (ROOT / "CHANGELOG.md").read_text(encoding="utf-8"):
        raise ValueError(f"CHANGELOG.md has no '## {version}' entry: every iteration needs its own version")
    return version


def release_binary():
    return ROOT / "target/release" / ("memb.exe" if sys.platform == "win32" else "memb")


def check_binary(version, path=None):
    """The release program must report the workspace version, or a stale build gets packed."""
    path = path or release_binary()
    reported = subprocess.run([str(path), "--version"], capture_output=True, text=True, timeout=30).stdout.strip()
    if reported != f"memb {version}":
        raise ValueError(f"{path} reports '{reported}', expected 'memb {version}': rebuild with cargo build --release --locked")


def release_url(version):
    """Where the release workflow puts the marketplace copy of memb.plugin."""
    return f"https://github.com/{REPO}/releases/download/v{version}/memb-{version}.zip"


def linux_name(version):
    return f"memb-{version}-linux-x64.zip"


def linux_url(version):
    return f"https://github.com/{REPO}/releases/download/v{version}/{linux_name(version)}"


def linux_text(text):
    """A file of the Claude Code plugin as the Linux package has it: there the program is
    `server/memb`, and the host starts it through `server/memb.sh`."""
    return text.replace("server/memb.exe", "server/memb").replace(
        "Requires access to the Windows runtime.", "For Linux on x86-64.")


def linux_entries(exe):
    """The files of the Linux package: the Claude Code plugin with the Linux program."""
    host, paths = LAYOUTS["memb.plugin"]
    entries = {f: linux_text((ROOT / "packages" / host / f).read_text(encoding="utf-8")) for f in paths}

    def through_sh(node):
        """`<program> args` becomes `sh <program>.sh args`, wherever a command is declared."""
        for child in node.values() if isinstance(node, dict) else node if isinstance(node, list) else ():
            through_sh(child)
        if isinstance(node, dict) and str(node.get("command", "")).endswith("/server/memb"):
            node["args"] = [node["command"] + ".sh", *node.get("args", [])]
            node["command"] = "sh"

    for name in (".mcp.json", "hooks/hooks.json"):
        data = json.loads(entries[name])
        through_sh(data)
        entries[name] = json.dumps(data, indent=2) + "\n"
    left = [name for name, text in entries.items() if "memb.exe" in text]
    if left:
        raise ValueError(f"these files still name the Windows program: {left}")
    files = {name: text.encode("utf-8") for name, text in entries.items()}
    files["server/memb.sh"] = (ROOT / "packages/linux/memb.sh").read_bytes()
    files["server/memb"] = exe
    files["THIRD-PARTY.md"] = (ROOT / "THIRD-PARTY.md").read_bytes()
    return files


def build_linux():
    version = check_versions()
    check_binary(version)
    exe = release_binary().read_bytes()
    if not exe.startswith(b"\x7fELF"):
        raise ValueError("expected a Linux executable")
    entries = linux_entries(exe)
    out = ROOT / "dist"
    out.mkdir(exist_ok=True)
    package = out / linux_name(version)
    with zipfile.ZipFile(package, "w") as archive:
        for name, data in sorted(entries.items()):
            info = zipfile.ZipInfo(name)
            info.create_system = 3  # Unix, so the mode below counts
            info.external_attr = (0o100755 if name.startswith("server/") else 0o100644) << 16
            archive.writestr(info, data, compress_type=zipfile.ZIP_DEFLATED)
    sha = hashlib.sha256(package.read_bytes()).hexdigest()
    (out / "SHA256SUMS.txt").write_text(f"{sha}  {package.name}\n", encoding="ascii")
    print(package.name)
    # The same files as a marketplace on this machine, for a build that is not released.
    local = out / "linux-marketplace"
    shutil.rmtree(local, ignore_errors=True)
    for name, data in entries.items():
        path = local / PLUGIN / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        if name.startswith("server/"):
            path.chmod(0o755)
    entry = linux_entry(version, sha)
    entry["source"] = f"./{PLUGIN}"
    doc = {"name": f"{MARKETPLACE}-local", "description": "memb as built on this machine.",
           "owner": {"name": REPO.split("/")[0]}, "plugins": [entry]}
    (local / ".claude-plugin").mkdir()
    (local / ".claude-plugin/marketplace.json").write_text(json.dumps(doc, indent=2) + "\n", encoding="utf-8")
    print(f"{local.relative_to(ROOT)}/")


def linux_entry(version, sha256):
    manifest = json.loads(linux_text(COWORK_MANIFEST.read_text(encoding="utf-8")))
    return {
        "name": LINUX_PLUGIN,
        "description": manifest["description"],
        "version": version,
        "source": {"source": "archive", "url": linux_url(version), "sha256": sha256},
    }


def marketplace_doc(version, sha256, linux_sha256=None):
    manifest = json.loads(COWORK_MANIFEST.read_text(encoding="utf-8"))
    linux = [linux_entry(version, linux_sha256)] if linux_sha256 else []
    return {
        "name": MARKETPLACE,
        "description": "memberBerries: a local memory graph shared across assistants.",
        "owner": {"name": REPO.split("/")[0]},
        "plugins": [
            {
                "name": manifest["name"],
                "description": manifest["description"],
                "version": version,
                "source": {"source": "archive", "url": release_url(version), "sha256": sha256},
            },
            *linux,
        ],
    }


def verify_marketplace(doc, version, tag=None, sha256=None, linux_sha256=None):
    """The marketplace file, the plugin manifest and the release tag must all say the same version."""
    manifest = json.loads(COWORK_MANIFEST.read_text(encoding="utf-8"))
    if tag is not None and tag != f"v{version}":
        raise ValueError(f"release tag {tag} != v{version} (the version in plugin.json and Cargo.toml)")
    if doc.get("name") != MARKETPLACE:
        raise ValueError(f"marketplace name {doc.get('name')!r} != {MARKETPLACE!r}")
    if not isinstance(doc.get("owner"), dict) or not doc["owner"].get("name"):
        raise ValueError("marketplace has no owner name")
    plugins = doc.get("plugins")
    if manifest["name"] != PLUGIN:
        raise ValueError(f"plugin.json name {manifest['name']!r} must be {PLUGIN!r}")
    names = [p.get("name") for p in plugins] if isinstance(plugins, list) else None
    if names not in ([PLUGIN], [PLUGIN, LINUX_PLUGIN]):
        raise ValueError(f"entry names must be {PLUGIN!r} and at most {LINUX_PLUGIN!r} after it, not {names}")
    verify_entry(plugins[0], version, release_url(version), sha256)
    if linux_sha256 is not None and len(plugins) == 1:
        raise ValueError(f"marketplace has no {LINUX_PLUGIN!r} entry")
    if len(plugins) == 2:
        verify_entry(plugins[1], version, linux_url(version), linux_sha256)


def verify_entry(entry, version, url, sha256):
    if entry.get("version") != version:
        raise ValueError(f"marketplace entry version {entry.get('version')!r} != plugin.json version {version}")
    source = entry.get("source")
    if not isinstance(source, dict) or source.get("source") != "archive":
        raise ValueError("marketplace entry source must be an archive source")
    if source.get("url") != url:
        raise ValueError(f"marketplace entry url {source.get('url')!r} != {url!r}")
    sha = source.get("sha256", "")
    if not SHA256.match(str(sha)):
        raise ValueError("marketplace entry sha256 must be 64 lowercase hex characters")
    if sha256 is not None and sha != sha256:
        raise ValueError("marketplace entry sha256 does not match the zip that was built")


def check_committed():
    """No build: the committed marketplace file is well formed and not ahead of the plugin version.
    It trails the plugin until the release workflow rewrites it for a new tag."""
    doc = json.loads(MARKETPLACE_FILE.read_text(encoding="utf-8"))
    entry_version = doc["plugins"][0]["version"]
    found = SEMVER.match(entry_version)
    current = SEMVER.match(workspace_version())
    if not found or not current:
        raise ValueError("marketplace and workspace versions must be MAJOR.MINOR.PATCH")
    if tuple(map(int, found.groups())) > tuple(map(int, current.groups())):
        raise ValueError(f"marketplace.json is ahead of the workspace: {entry_version} > {workspace_version()}")
    verify_marketplace(doc, entry_version)
    return entry_version


def changelog_section(version):
    """The text of this version's CHANGELOG entry, for the release page."""
    text = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8").replace("\r\n", "\n")
    match = re.search(rf"^## {re.escape(version)}\b.*?\n(.*?)(?=^## |\Z)", text, re.M | re.S)
    if not match:
        raise ValueError(f"CHANGELOG.md has no '## {version}' entry")
    return match.group(1).strip() + "\n"


def linux_package_sha(version, package):
    """The checksum of the Linux package another job built, after a look inside."""
    package = Path(package)
    if package.name != linux_name(version):
        raise ValueError(f"the Linux package is {package.name}, expected {linux_name(version)}")
    with zipfile.ZipFile(package) as archive:
        inner = json.loads(archive.read(".claude-plugin/plugin.json"))["version"]
        if inner != version or archive.read("server/memb")[:4] != b"\x7fELF":
            raise ValueError(f"{package.name} does not hold the Linux memb {version}")
    return hashlib.sha256(package.read_bytes()).hexdigest()


def build(tag=None, linux_zip=None):
    version = check_versions()
    check_binary(version)
    exe = (ROOT / "target/release/memb.exe").read_bytes()
    if not exe.startswith(b"MZ"):
        raise ValueError("expected a Windows executable")
    out = ROOT / "dist"
    out.mkdir(exist_ok=True)
    checksums = []
    for filename, (host, paths) in LAYOUTS.items():
        entries = {f: (ROOT / "packages" / host / f).read_bytes() for f in paths}
        entries["server/memb.exe"] = exe
        entries["THIRD-PARTY.md"] = (ROOT / "THIRD-PARTY.md").read_bytes()
        for name, data in entries.items():
            if name.endswith(".json"):
                json.loads(data)
        package = out / filename
        with zipfile.ZipFile(package, "w") as archive:
            for name, data in sorted(entries.items()):
                archive.writestr(zipfile.ZipInfo(name), data, compress_type=zipfile.ZIP_DEFLATED)
        with zipfile.ZipFile(package) as archive:
            assert set(archive.namelist()) == set(entries) and archive.testzip() is None
        checksums.append(f"{hashlib.sha256(package.read_bytes()).hexdigest()}  {filename}")
        print(package.name)
    # The marketplace artifact is memb.plugin byte for byte under a .zip name: Claude Code reads an
    # archive source as a zip, and Claude Desktop keeps the .plugin name.
    artifact = out / f"memb-{version}.zip"
    shutil.copyfile(out / "memb.plugin", artifact)
    sha = hashlib.sha256(artifact.read_bytes()).hexdigest()
    with zipfile.ZipFile(artifact) as archive:
        inner = json.loads(archive.read(".claude-plugin/plugin.json"))["version"]
    if inner != version:
        raise ValueError(f"plugin.json inside {artifact.name} says {inner}, expected {version}")
    checksums.append(f"{sha}  {artifact.name}")
    print(artifact.name)
    linux_sha = linux_package_sha(version, linux_zip) if linux_zip else None
    if linux_sha:
        checksums.append(f"{linux_sha}  {linux_name(version)}")
        if Path(linux_zip).resolve() != (out / linux_name(version)).resolve():
            shutil.copyfile(linux_zip, out / linux_name(version))
    doc = marketplace_doc(version, sha, linux_sha)
    verify_marketplace(doc, version, tag, sha, linux_sha)
    text = json.dumps(doc, indent=2) + "\n"
    (out / "marketplace.json").write_text(text, encoding="utf-8", newline="\n")
    if tag is not None:
        MARKETPLACE_FILE.parent.mkdir(exist_ok=True)
        MARKETPLACE_FILE.write_text(text, encoding="utf-8", newline="\n")
        print(f"wrote {MARKETPLACE_FILE.relative_to(ROOT)} for {tag}")
    (out / "RELEASE.md").write_text(changelog_section(version), encoding="utf-8", newline="\n")
    (out / "SHA256SUMS.txt").write_text("\n".join(checksums) + "\n", encoding="ascii", newline="\n")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--tag", help="the release tag (vMAJOR.MINOR.PATCH); also writes .claude-plugin/marketplace.json")
    parser.add_argument("--check", action="store_true", help="check the committed marketplace file without building")
    parser.add_argument("--linux-zip", help="the Linux package of this version, to add its marketplace entry (Windows)")
    args = parser.parse_args(argv)
    if args.check:
        print(f"marketplace.json ok (entry {check_committed()}, workspace {workspace_version()})")
        return
    if sys.platform != "win32":
        if args.tag or args.linux_zip:
            raise ValueError("a release is put together on Windows; on Linux this only builds the Linux package")
        build_linux()
        return
    build(args.tag, args.linux_zip)


if __name__ == "__main__":
    try:
        main()
    except ValueError as error:
        sys.exit(f"package: {error}")
