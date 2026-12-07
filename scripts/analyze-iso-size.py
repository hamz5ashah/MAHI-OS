#!/usr/bin/env python3
"""
Audit ISO package size budget for config/package-lists/mahi.list.chroot against
the official Debian 12 (bookworm) amd64 Packages.gz indexes.

Computes exact Size (.deb) and Installed-Size (unpacked KiB) from Debian's
metadata across both Depends-only and Depends+Recommends dependency closures,
and ranks the largest individual packages and largest unique removal savings.

Usage:
  python3 scripts/analyze-iso-size.py
  python3 scripts/analyze-iso-size.py --top 15
"""
from __future__ import annotations

import argparse
import gzip
import urllib.request
from collections import deque
from pathlib import Path

AREAS = ("main", "contrib", "non-free", "non-free-firmware")


def parse_dep_list(field: str) -> list[list[str]]:
    groups: list[list[str]] = []
    for part in field.split(","):
        part = part.strip()
        if not part:
            continue
        alts: list[str] = []
        for alt in part.split("|"):
            toks = alt.strip().split()
            if toks:
                alts.append(toks[0].split(":")[0])
        if alts:
            groups.append(alts)
    return groups


def load_manifest(path: Path) -> list[str]:
    return [
        raw.strip()
        for raw in path.read_text(encoding="utf-8").splitlines()
        if raw.strip() and not raw.strip().startswith("#")
    ]


def fetch_packages(mirror: str, dist: str, arch: str) -> tuple[dict[str, dict], dict[str, list[str]]]:
    pkgs: dict[str, dict] = {}
    provides: dict[str, list[str]] = {}
    for area in AREAS:
        url = f"{mirror.rstrip('/')}/dists/{dist}/{area}/binary-{arch}/Packages.gz"
        req = urllib.request.Request(url, headers={"User-Agent": "mahi-size-audit/1.0"})
        with urllib.request.urlopen(req, timeout=45) as resp:
            raw = gzip.decompress(resp.read()).decode("utf-8", errors="replace")
        for stanza in raw.split("\n\n"):
            if not stanza.strip():
                continue
            rec: dict[str, str] = {}
            for line in stanza.splitlines():
                if line.startswith((" ", "\t")):
                    continue
                if ": " in line:
                    k, v = line.split(": ", 1)
                    rec[k] = v.strip()
            name = rec.get("Package")
            if not name:
                continue
            pkgs[name] = {
                "area": area,
                "size": int(rec.get("Size", "0")),
                "installed_kb": int(rec.get("Installed-Size", "0")),
                "depends": parse_dep_list(rec.get("Pre-Depends", "") + "," + rec.get("Depends", "")),
                "recommends": parse_dep_list(rec.get("Recommends", "")),
                "priority": rec.get("Priority", ""),
            }
            for item in rec.get("Provides", "").split(","):
                toks = item.strip().split()
                if toks:
                    provides.setdefault(toks[0].split(":")[0], []).append(name)
    return pkgs, provides


def resolve_alt(alts: list[str], seen: set[str], pkgs: dict[str, dict], provides: dict[str, list[str]]) -> str | None:
    for a in alts:
        if a in seen:
            return a
    for a in alts:
        if a in pkgs:
            return a
    for a in alts:
        if a in provides:
            for prov in provides[a]:
                if prov in seen:
                    return prov
            return provides[a][0]
    return None


def compute_closure(
    seeds: list[str],
    pkgs: dict[str, dict],
    provides: dict[str, list[str]],
    include_recommends: bool = False,
) -> set[str]:
    seen: set[str] = set()
    q: deque[str] = deque()
    for s in seeds:
        if s in pkgs and s not in seen:
            seen.add(s)
            q.append(s)
    while q:
        cur = q.popleft()
        info = pkgs[cur]
        groups = list(info["depends"])
        if include_recommends:
            groups.extend(info["recommends"])
        for alts in groups:
            pick = resolve_alt(alts, seen, pkgs, provides)
            if pick and pick in pkgs and pick not in seen:
                seen.add(pick)
                q.append(pick)
    return seen


def main() -> int:
    parser = argparse.ArgumentParser(description="Analyze Debian bookworm package sizes for mahi.list.chroot.")
    parser.add_argument(
        "--manifest",
        type=Path,
        default=Path(__file__).resolve().parents[1] / "config" / "package-lists" / "mahi.list.chroot",
    )
    parser.add_argument("--mirror", default="http://deb.debian.org/debian")
    parser.add_argument("--dist", default="bookworm")
    parser.add_argument("--arch", default="amd64")
    parser.add_argument("--top", type=int, default=15)
    args = parser.parse_args()

    manifest = load_manifest(args.manifest)
    pkgs, provides = fetch_packages(args.mirror, args.dist, args.arch)
    base_default = [n for n, d in pkgs.items() if d["priority"] in ("required", "important")]

    cl_deps = compute_closure(base_default + manifest, pkgs, provides, include_recommends=False)
    cl_recs = compute_closure(base_default + manifest, pkgs, provides, include_recommends=True)

    def summarize(pset: set[str]) -> tuple[int, float, float]:
        return (
            len(pset),
            sum(pkgs[p]["size"] for p in pset) / (1024 * 1024),
            sum(pkgs[p]["installed_kb"] for p in pset) / 1024.0,
        )

    c_d, deb_d, inst_d = summarize(cl_deps)
    c_r, deb_r, inst_r = summarize(cl_recs)

    print(f"Manifest : {args.manifest} ({len(manifest)} entries)")
    print(f"Suite    : Debian {args.dist} ({args.arch}) via {args.mirror}")
    print(f"Depends-only closure  : {c_d:4d} pkgs | {deb_d:7.1f} MiB .deb | {inst_d:7.1f} MiB Installed-Size")
    print(f"Depends+Recommends    : {c_r:4d} pkgs | {deb_r:7.1f} MiB .deb | {inst_r:7.1f} MiB Installed-Size")
    print(f"Recommends delta      : +{c_r - c_d:3d} pkgs | +{deb_r - deb_d:6.1f} MiB .deb | +{inst_r - inst_d:6.1f} MiB Installed-Size")

    print(f"\nTop {args.top} largest individual packages (+Recommends closure):")
    for p in sorted(cl_recs, key=lambda x: pkgs[x]["installed_kb"], reverse=True)[: args.top]:
        mark = "*" if p in manifest else " "
        print(
            f"  {mark} {p:36s} inst={pkgs[p]['installed_kb']/1024:6.1f} MiB  "
            f"deb={pkgs[p]['size']/(1024*1024):5.1f} MiB  [{pkgs[p]['area']}]"
        )

    full_inst = sum(pkgs[p]["installed_kb"] for p in cl_recs)
    full_deb = sum(pkgs[p]["size"] for p in cl_recs)
    rows = []
    for m in manifest:
        without = compute_closure(
            base_default + [x for x in manifest if x != m], pkgs, provides, include_recommends=True
        )
        uniq_inst = (full_inst - sum(pkgs[p]["installed_kb"] for p in without)) / 1024.0
        uniq_deb = (full_deb - sum(pkgs[p]["size"] for p in without)) / (1024 * 1024)
        rows.append((uniq_inst, uniq_deb, len(cl_recs) - len(without), m))

    print(f"\nTop {args.top} manifest entries by unique removal savings (+Recommends):")
    for uniq_inst, uniq_deb, uniq_cnt, m in sorted(rows, reverse=True)[: args.top]:
        print(f"  {m:30s} -{uniq_inst:6.1f} MiB inst | -{uniq_deb:5.1f} MiB .deb | -{uniq_cnt:3d} pkgs")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
