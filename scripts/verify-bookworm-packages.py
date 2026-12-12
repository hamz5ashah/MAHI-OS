#!/usr/bin/env python3
"""
Verify every package in config/package-lists/mahi.list.chroot against the
official Debian 12 (bookworm) amd64 package indexes (main, contrib, non-free,
non-free-firmware).

Usage:
  python3 scripts/verify-bookworm-packages.py
  python3 scripts/verify-bookworm-packages.py --dist bookworm --arch amd64
"""
from __future__ import annotations

import argparse
import gzip
import sys
import urllib.request
from pathlib import Path

AREAS = ("main", "contrib", "non-free", "non-free-firmware")


def load_manifest(path: Path) -> list[str]:
    pkgs: list[str] = []
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        pkgs.append(line)
    return pkgs


def fetch_index(mirror: str, dist: str, arch: str) -> tuple[dict[str, str], dict[str, list[str]]]:
    packages: dict[str, str] = {}
    provides: dict[str, list[str]] = {}
    for area in AREAS:
        url = f"{mirror.rstrip('/')}/dists/{dist}/{area}/binary-{arch}/Packages.gz"
        req = urllib.request.Request(url, headers={"User-Agent": "mahi-pkg-verify/1.0"})
        with urllib.request.urlopen(req, timeout=30) as resp:
            text = gzip.decompress(resp.read()).decode("utf-8", errors="replace")
        current_pkg: str | None = None
        for line in text.splitlines():
            if line.startswith("Package: "):
                current_pkg = line[9:].strip()
                packages[current_pkg] = area
            elif line.startswith("Provides: ") and current_pkg:
                for entry in line[10:].split(","):
                    vname = entry.strip().split()[0]
                    provides.setdefault(vname, []).append(f"{current_pkg} ({area})")
    return packages, provides


def main() -> int:
    config = Path(__file__).resolve().parents[1] / "config"
    parser = argparse.ArgumentParser(description="Verify both editions against the Debian bookworm index.")
    parser.add_argument(
        "--manifest",
        type=Path,
        default=None,
        help="Check only this package list",
    )
    parser.add_argument("--mirror", default="https://deb.debian.org/debian", help="Debian mirror URL")
    parser.add_argument("--dist", default="bookworm", help="Debian suite/codename")
    parser.add_argument("--arch", default="amd64", help="Debian architecture")
    args = parser.parse_args()

    manifests = [args.manifest] if args.manifest else [
        config / "package-lists/mahi.list.chroot",
        config / "editions/installer.list.chroot",
    ]
    pkgs = [pkg for path in manifests for pkg in load_manifest(path)]
    duplicates = sorted({p for p in pkgs if pkgs.count(p) > 1})
    packages, provides = fetch_index(args.mirror, args.dist, args.arch)

    found = 0
    virtual: list[tuple[str, list[str]]] = []
    missing: list[str] = []
    area_counts: dict[str, int] = {a: 0 for a in AREAS}

    for pkg in pkgs:
        if pkg in packages:
            found += 1
            area_counts[packages[pkg]] += 1
        elif pkg in provides:
            virtual.append((pkg, provides[pkg]))
        else:
            missing.append(pkg)

    print("Manifests:", *manifests)
    print(f"Suite    : Debian {args.dist} ({args.arch}) via {args.mirror}")
    print(f"Checked  : {len(pkgs)} entries ({found} direct matches, {len(virtual)} virtual, {len(missing)} missing)")
    print("Areas    :", ", ".join(f"{a}={c}" for a, c in area_counts.items()))

    if duplicates:
        print(f"WARN     : Duplicate entries: {', '.join(duplicates)}")
    if virtual:
        for vpkg, providers in virtual:
            print(f"VIRTUAL  : {vpkg} <- {', '.join(providers[:3])}")
    if missing:
        print(f"ERROR    : Missing packages in {args.dist}: {', '.join(missing)}", file=sys.stderr)
        return 1

    print("OK       : All manifest packages resolve in Debian bookworm.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
