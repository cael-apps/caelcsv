#!/usr/bin/env python3
"""Repository privacy scanner for Forgejo CI.

Checks:
  - Tracked file names
  - Tracked text file contents (including UTF-16 BOM files)
  - Embedded metadata in tracked image files (PNG, ICO, JPEG, GIF, WEBP, TIFF)
  - Added lines, commit messages, author, and committer of every commit on HEAD
  - Commit and annotated-tag email addresses (@users.noreply.github.com or noreply@github.com)
  - Annotated tag names, taggers, and messages

Reads private words from the PRIVACY_DENYLIST environment variable (one per line,
blank lines and # comments ignored) and fails closed if missing or empty.
Never prints secret words, matched text, offending lines, or offending email addresses.

Usage:
  python3 -I scripts/ci/privacy_check.py
  python3 -I scripts/ci/privacy_check.py --self-test
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path
from typing import Iterable

MAX_DECOMPRESSED_BYTES = 4 * 1024 * 1024
IMAGE_EXTENSIONS = (".png", ".jpg", ".jpeg", ".webp", ".gif", ".ico", ".tif", ".tiff")
PRINTABLE_RUN_RE = re.compile(rb"[\x20-\x7e]{4,}")
PNG_SIG = b"\x89PNG\r\n\x1a\n"
SHA_MARKER = "__CAEL_SHA__"


def load_denylist(env: dict[str, str] | None = None) -> list[str]:
    src = os.environ if env is None else env
    raw = src.get("PRIVACY_DENYLIST", "")
    terms: list[str] = []
    for line in raw.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        terms.append(stripped.lower())
    if not terms:
        raise ValueError("PRIVACY_DENYLIST secret is missing or empty.")
    return terms


def load_patterns(pattern_path: Path) -> list[re.Pattern[str]]:
    if not pattern_path.is_file():
        raise ValueError(f"Missing pattern file: {pattern_path}")
    patterns: list[re.Pattern[str]] = []
    for line in pattern_path.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        patterns.append(re.compile(stripped, re.IGNORECASE))
    if not patterns:
        raise ValueError(f"No patterns loaded from {pattern_path}")
    return patterns


def load_allowlist(allowlist_path: Path) -> list[dict[str, str]]:
    if not allowlist_path.is_file():
        return []
    data = json.loads(allowlist_path.read_text(encoding="utf-8"))
    if not isinstance(data, list):
        raise ValueError(f"Allowlist must be a JSON array: {allowlist_path}")
    return data


def is_allowed(
    allowlist: list[dict[str, str]],
    path: str,
    line: str,
    commit: str | None = None,
) -> bool:
    digest = hashlib.sha256(line.strip().encode("utf-8")).hexdigest()
    for entry in allowlist:
        if entry.get("path") != path or entry.get("line_sha256") != digest:
            continue
        entry_commit = entry.get("commit")
        if commit is None:
            if not entry_commit:
                return True
        else:
            if not entry_commit or commit.startswith(entry_commit):
                return True
    return False


def is_allowed_email(email: str) -> bool:
    norm = email.strip().strip("<>").strip().lower()
    return norm == "noreply@github.com" or norm.endswith("@users.noreply.github.com")


def safe_label(value: str, kind: str, denylist: list[str], patterns: list[re.Pattern[str]]) -> str:
    if matches_denylist(value, denylist) or matches_generic(value, patterns):
        digest = hashlib.sha256(value.encode("utf-8", errors="replace")).hexdigest()[:8]
        return f"<redacted-{kind}:{digest}>"
    return value


def matches_denylist(text: str, denylist: list[str]) -> bool:
    lowered = text.lower()
    return any(term in lowered for term in denylist)


def matches_generic(text: str, patterns: list[re.Pattern[str]]) -> bool:
    return any(pat.search(text) for pat in patterns)


def classify_text(
    text: str,
    denylist: list[str],
    patterns: list[re.Pattern[str]],
    allowlist: list[dict[str, str]] | None = None,
    path: str | None = None,
    commit: str | None = None,
) -> list[str]:
    reasons: list[str] = []
    if matches_denylist(text, denylist):
        reasons.append("denylist")
    if matches_generic(text, patterns):
        if allowlist is not None and path is not None and is_allowed(allowlist, path, text, commit):
            pass
        else:
            reasons.append("generic")
    return reasons


def bounded_decompress(data: bytes) -> bytes:
    decomp = zlib.decompressobj()
    out = decomp.decompress(data, MAX_DECOMPRESSED_BYTES)
    if len(out) >= MAX_DECOMPRESSED_BYTES:
        return out
    return out + decomp.flush(MAX_DECOMPRESSED_BYTES - len(out))


def extract_printable_texts(data: bytes) -> list[str]:
    texts: list[str] = []
    decoded = data.decode("utf-8", errors="ignore")
    if decoded:
        texts.append(decoded)
    for m in PRINTABLE_RUN_RE.finditer(data):
        texts.append(m.group(0).decode("ascii", errors="ignore"))
    return texts


def scan_png_bytes(data: bytes) -> Iterable[tuple[str, str]]:
    if not data.startswith(PNG_SIG):
        return
    pos = 8
    total = len(data)
    while pos + 8 <= total:
        length = struct.unpack(">I", data[pos : pos + 4])[0]
        ctype = data[pos + 4 : pos + 8].decode("latin-1", errors="replace")
        start = pos + 8
        end = start + length
        if end > total:
            break
        cdata = data[start:end]
        if ctype == "tEXt":
            yield (ctype, cdata.decode("latin-1", errors="replace"))
        elif ctype == "zTXt":
            nul = cdata.find(b"\x00")
            if nul != -1 and nul + 2 <= len(cdata):
                keyword = cdata[:nul].decode("latin-1", errors="replace")
                comp_data = cdata[nul + 2 :]
                try:
                    raw = bounded_decompress(comp_data)
                except zlib.error:
                    raw = b""
                yield (ctype, f"{keyword}\n{raw.decode('latin-1', errors='replace')}")
        elif ctype == "iTXt":
            parts = cdata.split(b"\x00", 2)
            if len(parts) == 3:
                keyword = parts[0].decode("latin-1", errors="replace")
                rest = parts[2]
                compressed = len(parts[1]) >= 2 and parts[1][0] == 1
                sub = rest.split(b"\x00", 2)
                payload = sub[2] if len(sub) == 3 else rest
                if compressed:
                    try:
                        payload = bounded_decompress(payload)
                    except zlib.error:
                        payload = b""
                yield (ctype, f"{keyword}\n{payload.decode('utf-8', errors='replace')}")
            else:
                for t in extract_printable_texts(cdata):
                    yield (ctype, t)
        elif ctype == "eXIf":
            for t in extract_printable_texts(cdata):
                yield (ctype, t)
        pos = end + 4


def scan_ico_bytes(data: bytes) -> Iterable[tuple[str, str]]:
    if len(data) < 6:
        return
    _reserved, _img_type, count = struct.unpack("<HHH", data[:6])
    for idx in range(count):
        entry_off = 6 + idx * 16
        if entry_off + 16 > len(data):
            break
        size, offset = struct.unpack("<II", data[entry_off + 8 : entry_off + 16])
        if offset + size <= len(data):
            blob = data[offset : offset + size]
            if blob.startswith(PNG_SIG):
                for kind, text in scan_png_bytes(blob):
                    yield (f"ICO-{kind}", text)


def scan_jpeg_bytes(data: bytes) -> Iterable[tuple[str, str]]:
    if len(data) < 4 or data[:2] != b"\xff\xd8":
        return
    pos = 2
    total = len(data)
    while pos + 1 < total:
        if data[pos] != 0xFF:
            pos += 1
            continue
        while pos < total and data[pos] == 0xFF:
            pos += 1
        if pos >= total:
            break
        marker = data[pos]
        pos += 1
        if marker == 0xDA or marker == 0xD9:
            break
        if marker == 0x01 or 0xD0 <= marker <= 0xD8:
            continue
        if pos + 2 > total:
            break
        seg_len = struct.unpack(">H", data[pos : pos + 2])[0]
        if seg_len < 2 or pos + seg_len > total:
            break
        seg_data = data[pos + 2 : pos + seg_len]
        if 0xE0 <= marker <= 0xEF or marker == 0xFE:
            label = "COM" if marker == 0xFE else f"APP{marker - 0xE0}"
            for t in extract_printable_texts(seg_data):
                yield (label, t)
        pos += seg_len


def scan_gif_bytes(data: bytes) -> Iterable[tuple[str, str]]:
    if len(data) < 13 or data[:6] not in (b"GIF87a", b"GIF89a"):
        return
    packed = data[10]
    pos = 13
    if packed & 0x80:
        gct_size = 3 * (1 << ((packed & 0x07) + 1))
        pos += gct_size
    total = len(data)
    while pos < total:
        intro = data[pos]
        pos += 1
        if intro == 0x3B:
            break
        if intro == 0x21:
            if pos >= total:
                break
            label = data[pos]
            pos += 1
            chunks = bytearray()
            while pos < total:
                block_len = data[pos]
                pos += 1
                if block_len == 0:
                    break
                if pos + block_len > total:
                    pos = total
                    break
                chunks.extend(data[pos : pos + block_len])
                pos += block_len
            if label in (0xFE, 0xFF) and chunks:
                name = "GIF-COM" if label == 0xFE else "GIF-APP"
                for t in extract_printable_texts(bytes(chunks)):
                    yield (name, t)
        elif intro == 0x2C:
            if pos + 9 > total:
                break
            lpacked = data[pos + 8]
            pos += 9
            if lpacked & 0x80:
                pos += 3 * (1 << ((lpacked & 0x07) + 1))
            if pos >= total:
                break
            pos += 1  # LZW min code size
            while pos < total:
                block_len = data[pos]
                pos += 1
                if block_len == 0:
                    break
                pos += block_len
        else:
            break


def scan_webp_bytes(data: bytes) -> Iterable[tuple[str, str]]:
    if len(data) < 12 or data[:4] != b"RIFF" or data[8:12] != b"WEBP":
        return
    pos = 12
    total = len(data)
    while pos + 8 <= total:
        ctype = data[pos : pos + 4].decode("latin-1", errors="replace")
        clen = struct.unpack("<I", data[pos + 4 : pos + 8])[0]
        start = pos + 8
        end = start + clen
        if end > total:
            break
        if ctype in ("EXIF", "XMP "):
            for t in extract_printable_texts(data[start:end]):
                yield (f"WEBP-{ctype.strip()}", t)
        pos = end + (clen & 1)


def scan_tiff_bytes(data: bytes) -> Iterable[tuple[str, str]]:
    for t in extract_printable_texts(data[:MAX_DECOMPRESSED_BYTES]):
        yield ("TIFF", t)


def extract_image_metadata(path: str, data: bytes) -> Iterable[tuple[str, str]]:
    low = path.lower()
    if low.endswith(".png"):
        yield from scan_png_bytes(data)
    elif low.endswith(".ico"):
        yield from scan_ico_bytes(data)
    elif low.endswith((".jpg", ".jpeg")):
        yield from scan_jpeg_bytes(data)
    elif low.endswith(".gif"):
        yield from scan_gif_bytes(data)
    elif low.endswith(".webp"):
        yield from scan_webp_bytes(data)
    elif low.endswith((".tif", ".tiff")):
        yield from scan_tiff_bytes(data)


def run_git(repo_root: Path, args: list[str]) -> bytes:
    proc = subprocess.run(
        ["git", "-c", "core.quotepath=false", "-C", str(repo_root), *args],
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    return proc.stdout


def scan_repository(
    repo_root: Path,
    denylist: list[str],
    patterns: list[re.Pattern[str]],
    allowlist: list[dict[str, str]],
) -> list[str]:
    findings: list[str] = []

    shallow = run_git(repo_root, ["rev-parse", "--is-shallow-repository"]).decode("utf-8", errors="replace").strip()
    if shallow == "true":
        raise ValueError("Shallow clone detected; full history is required (fetch-depth: 0).")

    raw_files = run_git(repo_root, ["ls-files", "-z"])
    tracked_files = [f.decode("utf-8", errors="replace") for f in raw_files.split(b"\x00") if f]

    # 1. Tracked file names, 2. Tracked text files, 3. Image metadata
    for rel_path in tracked_files:
        shown_path = safe_label(rel_path, "path", denylist, patterns)
        for kind in classify_text(rel_path, denylist, patterns):
            findings.append(f"filename: {shown_path} [{kind}]")

        abs_path = repo_root / rel_path
        if not abs_path.is_file():
            continue
        data = abs_path.read_bytes()

        if rel_path.lower().endswith(IMAGE_EXTENSIONS):
            seen_img: set[tuple[str, str]] = set()
            for chunk_kind, text in extract_image_metadata(rel_path, data):
                for kind in classify_text(text, denylist, patterns):
                    key = (chunk_kind, kind)
                    if key not in seen_img:
                        seen_img.add(key)
                        findings.append(f"image-metadata: {shown_path} ({chunk_kind}) [{kind}]")
            continue

        if data.startswith((b"\xff\xfe", b"\xfe\xff")):
            decoded = data.decode("utf-16", errors="replace")
        elif b"\x00" in data[:8192]:
            continue
        else:
            decoded = data.decode("utf-8", errors="replace")

        for line_no, line in enumerate(decoded.splitlines(), start=1):
            for kind in classify_text(line, denylist, patterns, allowlist=allowlist, path=rel_path, commit=None):
                findings.append(f"file: {shown_path}:{line_no} [{kind}]")

    # 4a. Commit metadata (author, committer, message, emails)
    raw_meta = run_git(
        repo_root,
        ["log", "HEAD", "--format=format:%H%x00%an%x00%ae%x00%cn%x00%ce%x00%B%x1e"],
    ).decode("utf-8", errors="replace")
    for record in raw_meta.split("\x1e"):
        record = record.lstrip("\r\n")
        if not record:
            continue
        parts = record.split("\x00", 5)
        if len(parts) != 6:
            continue
        sha, aname, aemail, cname, cemail, msg = parts
        short = sha[:12]
        if not is_allowed_email(aemail):
            findings.append(f"commit {short}: disallowed author email")
        if not is_allowed_email(cemail):
            findings.append(f"commit {short}: disallowed committer email")
        for field, value in (
            ("author_name", aname),
            ("author_email", aemail),
            ("committer_name", cname),
            ("committer_email", cemail),
        ):
            for kind in classify_text(value, denylist, patterns):
                findings.append(f"commit {short}: {field} [{kind}]")
        for line in msg.splitlines():
            for kind in classify_text(line, denylist, patterns):
                findings.append(f"commit {short}: message [{kind}]")

    # 4b. Commit added lines across full history on HEAD
    raw_diffs = run_git(
        repo_root,
        [
            "log",
            "HEAD",
            "--root",
            "-m",
            "--no-ext-diff",
            "--no-renames",
            "--unified=0",
            f"--format=format:{SHA_MARKER}%H",
            "-p",
        ],
    ).decode("utf-8", errors="replace")
    cur_sha = ""
    cur_file = ""
    in_hunk = False
    for raw_line in raw_diffs.splitlines():
        if raw_line.startswith(SHA_MARKER):
            cur_sha = raw_line[len(SHA_MARKER) :].strip()
            cur_file = ""
            in_hunk = False
        elif raw_line.startswith("diff --git "):
            cur_file = ""
            in_hunk = False
        elif raw_line.startswith("+++ "):
            target = raw_line[4:]
            if target == "/dev/null":
                cur_file = ""
            elif target.startswith("b/"):
                cur_file = target[2:]
            else:
                cur_file = target
            in_hunk = False
        elif raw_line.startswith("@@ "):
            in_hunk = True
        elif in_hunk and raw_line.startswith("+") and cur_file:
            content = raw_line[1:]
            shown_file = safe_label(cur_file, "path", denylist, patterns)
            for kind in classify_text(content, denylist, patterns, allowlist=allowlist, path=cur_file, commit=cur_sha):
                findings.append(f"commit {cur_sha[:12]} file {shown_file}: added line [{kind}]")

    # 5. Tags
    raw_tags = run_git(
        repo_root,
        ["for-each-ref", "refs/tags", "--format=%(refname:short)%00%(taggername)%00%(taggeremail)%00%(contents)%1e"],
    ).decode("utf-8", errors="replace")
    for record in raw_tags.split("\x1e"):
        record = record.lstrip("\r\n")
        if not record:
            continue
        parts = record.split("\x00", 3)
        if len(parts) != 4:
            continue
        tname, tagger_name, tagger_email, contents = parts
        shown_tag = safe_label(tname, "tag", denylist, patterns)
        if tagger_email.strip() and not is_allowed_email(tagger_email):
            findings.append(f"tag {shown_tag}: disallowed tagger email")
        for field, value in (
            ("name", tname),
            ("tagger_name", tagger_name),
            ("tagger_email", tagger_email),
            ("message", contents),
        ):
            for kind in classify_text(value, denylist, patterns):
                findings.append(f"tag {shown_tag}: {field} [{kind}]")

    return findings


def _make_png_with_chunk(ctype: bytes, payload: bytes) -> bytes:
    def chunk(tag: bytes, body: bytes) -> bytes:
        crc = zlib.crc32(tag + body) & 0xFFFFFFFF
        return struct.pack(">I", len(body)) + tag + body + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0)
    idat = zlib.compress(b"\x00\x00\x00\x00")
    return PNG_SIG + chunk(b"IHDR", ihdr) + chunk(ctype, payload) + chunk(b"IDAT", idat) + chunk(b"IEND", b"")


def _git_init_and_commit(repo: Path, msg: str, email: str = "1+tester@users.noreply.github.com") -> str:
    env = dict(os.environ)
    env["GIT_AUTHOR_NAME"] = "tester"
    env["GIT_AUTHOR_EMAIL"] = email
    env["GIT_COMMITTER_NAME"] = "tester"
    env["GIT_COMMITTER_EMAIL"] = email
    subprocess.run(["git", "-C", str(repo), "add", "-A"], check=True, env=env)
    subprocess.run(["git", "-C", str(repo), "commit", "-m", msg], check=True, stdout=subprocess.DEVNULL, env=env)
    return subprocess.check_output(["git", "-C", str(repo), "rev-parse", "HEAD"], text=True).strip()


def run_self_test(pattern_path: Path) -> None:
    patterns = load_patterns(pattern_path)
    canary_term = "zxqv" + "canary" + "marker"
    denylist = [canary_term]

    # 1. Missing/empty denylist fails closed
    for bad_env in ({}, {"PRIVACY_DENYLIST": ""}, {"PRIVACY_DENYLIST": "  # comment only\n\n"}):
        try:
            load_denylist(bad_env)
            raise AssertionError("Expected missing/empty PRIVACY_DENYLIST to fail")
        except ValueError:
            pass

    # 2. Generic patterns match expected cases and avoid false positives
    must_match = [
        "C:\\" + "Users" + "\\alice\\doc.txt",
        "C:/" + "Users" + "/alice/doc.txt",
        "/Us" + "ers/alice/doc.txt",
        "/ho" + "me/bob/doc.txt",
        "http://" + "10" + ".0.0.1/api",
        "http://" + "192" + ".168.1.5:8080",
        "http://" + "172" + ".16.0.1",
        "http://" + "172" + ".31.255.254",
        "https://box" + ".lan/repo",
        "http://host" + ".local:3000",
        "http://svc" + ".internal/",
    ]
    for sample in must_match:
        assert matches_generic(sample, patterns), f"Expected pattern match failed (index {must_match.index(sample)})"

    must_not_match = [
        "172" + ".32.0.1",
        "10" + ".0.19041.0",
        "foo" + ".lang",
        "example.com/status",
    ]
    for sample in must_not_match:
        assert not matches_generic(sample, patterns), f"Unexpected false positive (index {must_not_match.index(sample)})"

    # 3. Email allowlist checks
    assert is_allowed_email("3385399+tester@users.noreply.github.com")
    assert is_allowed_email("noreply@github.com")
    assert not is_allowed_email("alice@" + "example.org")

    # 4. End-to-end temp git repo checks
    with tempfile.TemporaryDirectory() as td:
        repo = Path(td)
        subprocess.run(["git", "init", "-b", "main", str(repo)], check=True, stdout=subprocess.DEVNULL)

        # Clean repo with multibyte UTF-8 filename and content
        utf8_file = repo / "caf\u00e9-notes.md"
        utf8_file.write_text("clean content \u65e5\u672c\u8a9e\n", encoding="utf-8")
        allowed_line = "prefix=" + "C:\\" + "Users" + "\\PLACEHOLDER"
        (repo / "example.cfg").write_text(allowed_line + "\n", encoding="utf-8")
        _git_init_and_commit(repo, "Initial clean commit")

        allowlist = [
            {
                "path": "example.cfg",
                "line_sha256": hashlib.sha256(allowed_line.strip().encode("utf-8")).hexdigest(),
                "reason": "self-test placeholder",
            }
        ]
        assert scan_repository(repo, denylist, patterns, allowlist) == []

        # Altered line on same path must NOT be allowed
        (repo / "example.cfg").write_text(allowed_line + "_extra\n", encoding="utf-8")
        _git_init_and_commit(repo, "Altered line commit")
        altered_findings = scan_repository(repo, denylist, patterns, allowlist)
        assert any("example.cfg" in f and "[generic]" in f for f in altered_findings), altered_findings

        # Allowlist must NEVER allow a PRIVACY_DENYLIST word
        canary_line = "val=" + canary_term
        (repo / "canary.txt").write_text(canary_line + "\n", encoding="utf-8")
        canary_allow = [
            {
                "path": "canary.txt",
                "line_sha256": hashlib.sha256(canary_line.strip().encode("utf-8")).hexdigest(),
                "reason": "should not bypass denylist",
            }
        ]
        _git_init_and_commit(repo, "Add canary file")
        canary_findings = scan_repository(repo, denylist, patterns, canary_allow)
        assert any("canary.txt" in f and "[denylist]" in f for f in canary_findings), canary_findings
        assert all(canary_term not in f.lower() for f in canary_findings)

        # Canary in filename
        bad_name = f"doc-{canary_term}.txt"
        (repo / bad_name).write_text("ok\n", encoding="utf-8")
        _git_init_and_commit(repo, "Add bad filename")

        # Canary in PNG tEXt and zTXt chunks
        (repo / "t.png").write_bytes(_make_png_with_chunk(b"tEXt", b"Comment\x00" + canary_term.encode("ascii")))
        zpayload = b"Comment\x00\x00" + zlib.compress(canary_term.encode("ascii"))
        (repo / "z.png").write_bytes(_make_png_with_chunk(b"zTXt", zpayload))
        _git_init_and_commit(repo, "Add images")

        # Canary in commit message and disallowed email
        disallowed_email = "alice@" + "example.org"
        (repo / "note.txt").write_text("hi\n", encoding="utf-8")
        _git_init_and_commit(repo, f"Leak {canary_term}", email=disallowed_email)

        # Canary in annotated tag message
        tag_env = dict(os.environ)
        tag_env["GIT_COMMITTER_NAME"] = "tester"
        tag_env["GIT_COMMITTER_EMAIL"] = "1+tester@users.noreply.github.com"
        subprocess.run(
            ["git", "-C", str(repo), "tag", "-a", "v0.0.1", "-m", f"Tag {canary_term}"],
            check=True,
            env=tag_env,
        )

        all_findings = scan_repository(repo, denylist, patterns, canary_allow)
        joined = "\n".join(all_findings)
        assert "image-metadata: t.png (tEXt) [denylist]" in joined, joined
        assert "image-metadata: z.png (zTXt) [denylist]" in joined, joined
        assert "message [denylist]" in joined, joined
        assert "disallowed author email" in joined, joined
        assert "tag v0.0.1: message [denylist]" in joined, joined
        assert canary_term not in joined.lower(), "Canary term leaked in findings output"
        assert disallowed_email not in joined.lower(), "Email leaked in findings output"

    # 5. Canary in root commit added line caught after deletion
    with tempfile.TemporaryDirectory() as td:
        repo = Path(td)
        subprocess.run(["git", "init", "-b", "main", str(repo)], check=True, stdout=subprocess.DEVNULL)
        (repo / "first.txt").write_text(canary_term + "\n", encoding="utf-8")
        _git_init_and_commit(repo, "Root commit")
        (repo / "first.txt").unlink()
        _git_init_and_commit(repo, "Remove canary")
        root_findings = scan_repository(repo, denylist, patterns, [])
        assert any("file first.txt: added line [denylist]" in f for f in root_findings), root_findings
        assert all(canary_term not in f.lower() for f in root_findings)

    print("privacy_check.py self-test: PASS")


def main(argv: list[str]) -> int:
    repo_root = Path(__file__).resolve().parent.parent.parent
    pattern_path = repo_root / "scripts" / "ci" / "privacy-patterns.txt"
    allowlist_path = repo_root / "scripts" / "ci" / "privacy-allowlist.json"

    if "--self-test" in argv:
        run_self_test(pattern_path)
        return 0

    try:
        denylist = load_denylist()
        patterns = load_patterns(pattern_path)
        allowlist = load_allowlist(allowlist_path)
        findings = scan_repository(repo_root, denylist, patterns, allowlist)
    except Exception as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1

    if findings:
        print(f"Privacy check FAILED with {len(findings)} finding(s):", file=sys.stderr)
        for item in findings:
            print(f"  - {item}", file=sys.stderr)
        return 1

    print("Privacy check PASSED.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
