#!/usr/bin/env python3
"""Prepare independent MAHI Desktop releases from one verified Actions build."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

EDITIONS = ("live", "installer")
LIMIT = 2 * 1024**3
PART_SIZE = 1900 * 1024**2


def require(ok, message):
    if not ok:
        raise ValueError(message)


def output(key, value):
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as stream:
        print(f"{key}={value}", file=stream)


def gh(*args):
    return subprocess.check_output(["gh", *args], text=True).strip()


def api(path, *args):
    repo = os.environ["GITHUB_REPOSITORY"]
    return json.loads(gh("api", f"repos/{repo}/{path}", *args))


def validate(request):
    require(re.fullmatch(r"[1-9][0-9]{0,19}", str(request["run_id"])), "Invalid run ID")
    require(re.fullmatch(r"[0-9a-f]{40}", request["commit"]), "Expected a full build SHA")
    require(re.fullmatch(r"[0-9]{4}\.[0-9]{2}\.[0-9]{2}(?:-[0-9]+)?", request["version"]), "Invalid version")
    require(type(request["publish_public"]) is bool, "Expected a boolean visibility choice")
    return {key: request[key] for key in ("run_id", "commit", "version", "publish_public")}


def read_request():
    if os.environ["GITHUB_EVENT_NAME"] == "workflow_dispatch":
        request = validate(json.loads(os.environ["MANUAL_REQUEST"]))
    else:
        request = validate(json.loads(Path(".github/desktop-release.json").read_text()))
        require(os.environ["GITHUB_REF_NAME"] == "release/mahi-desktop-" + request["version"],
                "Release branch and version must match")
    run = api(f"actions/runs/{request['run_id']}")
    require(run["head_repository"]["full_name"] == os.environ["GITHUB_REPOSITORY"], "Unexpected source repository")
    require(run["path"] == ".github/workflows/iso.yml" and run["head_branch"].startswith("build/mahi-desktop-"),
            "Select a MAHI Desktop ISO workflow run")
    require(run["head_sha"] == request["commit"], "Wrong source revision")
    require(run["conclusion"] == "success", "Both build jobs must succeed first")
    output("request", json.dumps(request, separators=(",", ":")))
    print(f"Confirmed {run['html_url']} at {run['head_sha']}")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def download(request, edition, directory):
    run = str(request["run_id"])
    directory.mkdir()
    gh("run", "download", run, "--repo", os.environ["GITHUB_REPOSITORY"],
       "--name", f"mahi-{edition}-iso-{run}", "--dir", str(directory))
    image = directory / f"mahi-{edition}.iso"
    checksum = image.with_suffix(".iso.sha256")
    for file in (image, checksum):
        require(file.is_file() and not file.is_symlink() and file.stat().st_size, f"Missing {file.name}")
    actual = digest(image)
    require(checksum.read_text().strip() == f"{actual}  {image.name}", f"Bad checksum for {image.name}")
    print(f"Verified {image.name} ({image.stat().st_size:,} bytes) SHA256 {actual}", flush=True)
    return image, actual


def prepare(image, sha, folder, edition):
    """Leave a whole image whenever it fits. Recheck split images in order."""
    folder.mkdir()
    name = f"MAHI-{edition.title()}.iso"
    (folder / (name + ".sha256")).write_text(f"{sha}  {name}\n")
    if image.stat().st_size < LIMIT:
        image.rename(folder / name)
        return name, False
    rebuilt = hashlib.sha256()
    with image.open("rb") as source, (folder / (name + ".parts.sha256")).open("w") as manifest:
        count = 0
        while source.tell() < image.stat().st_size:
            part = folder / f"{name}.part.{count:02d}"
            with part.open("wb") as stream:
                left = PART_SIZE
                while left and (data := source.read(min(left, 4 * 1024**2))):
                    stream.write(data)
                    left -= len(data)
            with part.open("rb") as stream:
                while data := stream.read(4 * 1024**2):
                    rebuilt.update(data)
            print(f"{digest(part)}  {part.name}", file=manifest)
            count += 1
    require(rebuilt.hexdigest() == sha, "Reassembled image failed verification")
    return name, True


def notes(request, edition, name, split, checksum):
    purpose = ("Boot the XFCE desktop or command line without installing. The disk installer is excluded."
               if edition == "live" else
               "Boot into the Calamares installation wizard. Review the destination disk before confirming installation.")
    download_text = (f"Download every numbered part and both checksum files for this edition. "
                     f"Join the numbered parts in order to make one {name} file."
                     if split else f"Download **{name}** and its SHA256 checksum below.")
    commands = []
    if split:
        commands += [f"sha256sum -c {name}.parts.sha256", f"cat {name}.part.* > {name}"]
    commands.append(f"sha256sum -c {name}.sha256")
    repo = os.environ["GITHUB_REPOSITORY"]
    return "\n".join([
        f"**MAHI Desktop {edition.title()}** for 64-bit Intel and AMD computers (Debian 12).",
        "", purpose, "",
        "This desktop edition includes the MAHI boot animation, XFCE, QTerminal and English/Urdu input. "
        "It excludes the security testing suite.",
        "", download_text, "", f"SHA256  \u0060{checksum}\u0060", "", "~~~bash", *commands, "~~~", "",
        f"[Build {request['run_id']}](https://github.com/{repo}/actions/runs/{request['run_id']}) · "
        f"[Source revision](https://github.com/{repo}/commit/{request['commit']})", ""
    ])


def release_list():
    releases = {}
    page = 1
    while True:
        items = api(f"releases?per_page=100&page={page}")
        releases.update((item["tag_name"], item) for item in items)
        if len(items) < 100:
            return releases
        page += 1


def check_uploads(release, expected):
    files = {a["name"]: a for a in release["assets"]}
    require(files.keys() == expected.keys(), "Unexpected or incomplete release assets")
    for name, (size, sha) in expected.items():
        asset = files[name]
        require(asset["state"] == "uploaded" and asset["size"] == size and 0 < size < LIMIT,
                f"Upload incomplete for {name}")
        if asset.get("digest"):
            require(asset["digest"] == "sha256:" + sha, f"GitHub checksum mismatch for {name}")
        else:
            # Older GitHub API responses may omit digest. Verify the stored bytes.
            with tempfile.TemporaryDirectory() as work:
                gh("release", "download", release["tag_name"], "--repo", os.environ["GITHUB_REPOSITORY"],
                   "--pattern", name, "--dir", work)
                require(digest(Path(work) / name) == sha, f"Upload checksum mismatch for {name}")
        print(f"Verified GitHub upload {name} ({size:,} bytes)")


def publish(req, work):
    repo = os.environ["GITHUB_REPOSITORY"]
    prepared = {}
    existing = release_list()
    refs = api("git/matching-refs/tags")
    for edition in EDITIONS:
        tag = f"desktop-{edition}-{req['version']}"
        if tag not in existing:
            require(not any(r["ref"] == "refs/tags/" + tag for r in refs),
                    f"Existing tag {tag}. Choose a new version.")
        image, checksum = download(req, edition, work / edition)
        require(checksum == os.environ[edition.upper() + "_SHA256"], "Artifact changed after verification")
        folder = work / tag
        name, split = prepare(image, checksum, folder, edition)
        files = sorted(folder.iterdir())
        metadata = {f.name: (f.stat().st_size, digest(f)) for f in files}
        require(all(0 < size < LIMIT for size, _ in metadata.values()), "Invalid asset size")
        text = work / (tag + ".md")
        text.write_text(notes(req, edition, name, split, checksum), encoding="utf-8")
        title = f"MAHI Desktop {edition.title()} {req['version']}"
        if tag in existing:
            # A rerun may resume an intact draft or a partially published pair.
            # Never replace an upload, change visibility of another build or reuse a moved tag.
            item = existing[tag]
            require(item["name"] == title and item["target_commitish"] == req["commit"]
                    and item["body"].splitlines() == text.read_text().splitlines()
                    and (item["draft"] or req["publish_public"]), f"Conflicting release {tag}")
            for ref in refs:
                if ref["ref"] == "refs/tags/" + tag:
                    require(ref["object"]["sha"] == req["commit"], f"Conflicting tag {tag}")
            check_uploads(item, metadata)
        prepared[tag] = (title, files, metadata, text)

    # Stage both independently. Neither becomes public until every upload verifies.
    for tag, (title, files, _, text) in prepared.items():
        if tag in existing:
            continue
        print(gh("release", "create", tag, "--draft", "--repo", repo, "--target", req["commit"],
                 "--title", title, "--notes-file", str(text), *map(str, files)))
    releases = release_list()
    for tag, (title, _, assets, text) in prepared.items():
        release = releases[tag]
        require(release["target_commitish"] == req["commit"] and release["name"] == title
                and release["body"].splitlines() == text.read_text().splitlines()
                and (release["draft"] or tag in existing), "Unexpected release metadata")
        check_uploads(release, assets)
    for tag in prepared:
        release = releases[tag]
        if req["publish_public"] and release["draft"]:
            release = api("releases/" + str(release["id"]), "--method", "PATCH", "-F", "draft=false")
            require(not release["draft"] and release["tag_name"] == tag, "Release did not publish")
            check_uploads(release, prepared[tag][2])
        url = release["html_url"]
        print(url)
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
            print(f"- [{release['name']}]({url})", file=summary)


def main():
    action = sys.argv[1]
    if action == "request":
        read_request()
        return
    req = validate(json.loads(os.environ["RELEASE_REQUEST"]))
    with tempfile.TemporaryDirectory() as tmp:
        if action == "verify":
            seen = set()
            for edition in EDITIONS:
                image, checksum = download(req, edition, Path(tmp) / edition)
                require(checksum not in seen, "Live and Installer images must differ")
                seen.add(checksum)
                subprocess.run(["bash", "scripts/inspect-desktop-iso.sh", str(image), edition], check=True)
                subprocess.run([sys.executable, ".github/check-desktop-boot.py", str(image), edition],
                               check=True, timeout=360)
                output(edition, checksum)
        elif action == "publish":
            publish(req, Path(tmp))
        else:
            raise SystemExit("Use request, verify or publish")


if __name__ == "__main__":
    main()
