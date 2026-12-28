#!/usr/bin/env python3
"""Validate CaelApps localization JSON catalogs.

Checks every ``*.json`` catalog in each supplied directory against the
canonical CaelApps localization contract (``guidelines/localization.md``):

  - File size <= 512 KiB and directory count <= 128 ``*.json`` files
  - Valid UTF-8 (no BOM), valid JSON, no duplicate keys, no symlinks
  - Canonical schema: only top-level ``_meta`` and ``strings`` objects
  - ``_meta`` fields (``code``, ``name``, ``nativeName``, ``dir``, ``fallback``)
    including canonical BCP 47 tag matching the filename stem and acyclic
    fallback chains (<= 8 hops)
  - Caps: <= 5,000 keys, key <= 128 chars, value <= 4,096 chars
  - Forbidden BiDi override/isolate controls (``U+202A..=U+202E``,
    ``U+2066..=U+2069``) in raw text and decoded strings (preserving natural
    RTL text and ``U+200E`` / ``U+200F`` / ``U+061C`` marks)
  - Disallowed HTML tags (e.g. ``<script>``, ``<img>``, ``<b>``, ``<!--``)
  - CLDR cardinal plural categories required for pluralized keys
  - Placeholder parity against ``en-US`` using single-pass ``{name}`` scanning
    (``{{`` / ``}}`` escaped literals; non-``other`` plural branches must be a
    subset of ``en-US``'s ``other`` placeholders)
  - Orphan keys not present in ``en-US`` (hard fail)
  - Type mismatches between plain strings and plural objects (hard fail)
  - Missing keys in non-``en-US``, non-delta base locales: warning in default
    PR mode, hard fail in ``--strict`` mode. Sparse regional deltas
    (``en-GB``, ``en-CA``, ``en-AU``, ``es-419``, ``fr-CA``, ``de-CH``,
    ``pt-PT``) are allowed to omit keys in both modes.

Usage:
  python3 -I scripts/ci/check_locales.py [--strict] <locales_dir> [...]
  python3 -I scripts/ci/check_locales.py --self-test
"""

from __future__ import annotations

import json
import os
import re
import stat
import sys
import tempfile
from collections.abc import Iterable
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

DEFAULT_LOCALE = "en-US"
MAX_DROPIN_BYTES = 512 * 1024
MAX_DIR_FILES = 128
MAX_CATALOG_KEYS = 5_000
MAX_KEY_LEN = 128
MAX_VALUE_LEN = 4_096
MAX_LOCALE_TAG_LEN = 35
MAX_FALLBACK_HOPS = 8
MAX_DIAG_LABEL_LEN = 128
MAX_DIAG_PLACEHOLDERS = 8

SPARSE_DELTA_LOCALES: frozenset[str] = frozenset(
    {"en-GB", "en-CA", "en-AU", "es-419", "fr-CA", "de-CH", "pt-PT"}
)
ALLOWED_META_KEYS: frozenset[str] = frozenset(
    {"code", "name", "nativeName", "dir", "fallback"}
)
ALLOWED_PLURAL_CATEGORIES: frozenset[str] = frozenset(
    {"zero", "one", "two", "few", "many", "other"}
)
ALLOWED_DIRS: frozenset[str] = frozenset({"ltr", "rtl"})

# CLDR cardinal plural categories required per base language subtag, matching
# cael-i18n/src/plural.rs. Languages not listed default to {"one", "other"}.
CLDR_REQUIRED_PLURALS: dict[str, frozenset[str]] = {
    # 1-form ("other" only)
    **{
        lang: frozenset({"other"})
        for lang in (
            "ja", "ko", "zh", "vi", "th", "id", "ms", "my", "km", "lo",
            "uz", "ky", "yo", "ig", "su", "jv", "dz", "bo",
        )
    },
    # 6-form
    "ar": frozenset({"zero", "one", "two", "few", "many", "other"}),
    "cy": frozenset({"zero", "one", "two", "few", "many", "other"}),
    # 5-form
    "ga": frozenset({"one", "two", "few", "many", "other"}),
    # 4-form (East Slavic, Polish, Czech, Slovak, Slovenian, Lithuanian)
    "uk": frozenset({"one", "few", "many", "other"}),
    "ru": frozenset({"one", "few", "many", "other"}),
    "be": frozenset({"one", "few", "many", "other"}),
    "pl": frozenset({"one", "few", "many", "other"}),
    "cs": frozenset({"one", "few", "many", "other"}),
    "sk": frozenset({"one", "few", "many", "other"}),
    "sl": frozenset({"one", "two", "few", "other"}),
    "lt": frozenset({"one", "few", "many", "other"}),
    "he": frozenset({"one", "two", "many", "other"}),
    "iw": frozenset({"one", "two", "many", "other"}),
    # 3-form (South Slavic, Romanian, Latvian)
    "hr": frozenset({"one", "few", "other"}),
    "sr": frozenset({"one", "few", "other"}),
    "bs": frozenset({"one", "few", "other"}),
    "ro": frozenset({"one", "few", "other"}),
    "mo": frozenset({"one", "few", "other"}),
    "lv": frozenset({"zero", "one", "other"}),
}

# Catches HTML/XML tags, closing tags, comments, doctypes, and PIs in O(N)
# without false-positiving on plain comparisons like "< 10 ms" or "a -> b".
HTML_TAG_RE = re.compile(r"<[A-Za-z/!?]")


@dataclass
class CheckResult:
    errors: list[str] = field(default_factory=list)
    warnings: list[str] = field(default_factory=list)


@dataclass
class ParsedCatalog:
    path: Path
    code: str
    fallback: str | None
    strings: dict[str, str | dict[str, str]]


def is_unsafe_bidi_control(ch: str) -> bool:
    code = ord(ch)
    return 0x202A <= code <= 0x202E or 0x2066 <= code <= 0x2069


def has_unsafe_bidi(text: str) -> bool:
    return any(is_unsafe_bidi_control(ch) for ch in text)


def has_ascii_control(text: str, allow_newlines: bool = False) -> bool:
    for ch in text:
        code = ord(ch)
        if allow_newlines and ch in ("\n", "\r", "\t"):
            continue
        if code < 0x20 or code == 0x7F:
            return True
    return False


def sanitize_diag(value: str, limit: int = MAX_DIAG_LABEL_LEN) -> str:
    """Escape control and BiDi characters and bound length for safe output."""
    out: list[str] = []
    truncated = False
    for ch in value:
        code = ord(ch)
        if is_unsafe_bidi_control(ch) or code < 0x20 or code == 0x7F or (0x80 <= code <= 0x9F):
            out.append(f"\\u{code:04x}")
        else:
            out.append(ch)
        if len(out) >= limit:
            truncated = True
            break
    rendered = "".join(out)
    return f"{rendered}..." if truncated else rendered


def format_placeholders(names: Iterable[str]) -> str:
    """Format placeholder names safely and bounded for diagnostics."""
    ordered = sorted(names)
    shown = [repr(sanitize_diag(name)) for name in ordered[:MAX_DIAG_PLACEHOLDERS]]
    extra = len(ordered) - len(shown)
    if extra > 0:
        shown.append(f"... (+{extra} more)")
    return "[" + ", ".join(shown) + "]"


def canonicalize_locale_tag(raw: str) -> str | None:
    """Validate and canonicalize a BCP 47 tag matching cael-i18n/src/tag.rs."""
    trimmed = raw.strip()
    if not trimmed or len(trimmed) > MAX_LOCALE_TAG_LEN or raw != trimmed:
        return None
    if "_" in trimmed:
        return None

    parts = trimmed.split("-")
    out: list[str] = []
    in_extension = False

    for idx, part in enumerate(parts):
        if not part or len(part) > 8:
            return None
        if not part.isascii():
            return None
        if idx == 0:
            if not (2 <= len(part) <= 3) or not part.isalpha():
                return None
            out.append(part.lower())
            continue
        if not part.isalnum():
            return None
        if len(part) == 1:
            in_extension = True
            out.append(part.lower())
        elif not in_extension and len(part) == 4 and part.isalpha():
            out.append(part[0].upper() + part[1:].lower())
        elif not in_extension and (
            (len(part) == 2 and part.isalpha()) or (len(part) == 3 and part.isdigit())
        ):
            out.append(part.upper())
        else:
            out.append(part.lower())
    return "-".join(out)


def is_canonical_locale_tag(raw: str) -> bool:
    if not isinstance(raw, str):
        return False
    return canonicalize_locale_tag(raw) == raw


def cldr_required_plurals(locale_code: str) -> frozenset[str]:
    base = locale_code.split("-", 1)[0].lower()
    return CLDR_REQUIRED_PLURALS.get(base, frozenset({"one", "other"}))


def extract_placeholders(template: str) -> frozenset[str]:
    """Single-pass {name} extractor matching cael-i18n/src/format.rs."""
    if "{" not in template and "}" not in template:
        return frozenset()
    found: set[str] = set()
    n = len(template)
    i = 0
    while i < n:
        ch = template[i]
        if ch == "{":
            if i + 1 < n and template[i + 1] == "{":
                i += 2
                continue
            j = i + 1
            closed: int | None = None
            nested = False
            while j < n:
                if template[j] == "}":
                    closed = j
                    break
                if template[j] == "{":
                    nested = True
                    break
                j += 1
            if closed is not None:
                name = template[i + 1 : closed]
                if name:
                    found.add(name)
                i = closed + 1
            elif nested:
                i = j
            else:
                break
        elif ch == "}":
            if i + 1 < n and template[i + 1] == "}":
                i += 2
            else:
                i += 1
        else:
            i += 1
    return frozenset(found)


def _no_duplicate_keys(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    obj: dict[str, Any] = {}
    for key, val in pairs:
        if key in obj:
            raise ValueError(f"duplicate JSON key '{sanitize_diag(key)}'")
        obj[key] = val
    return obj


def _validate_text_value(
    value: str, label: str, result: CheckResult, *, allow_newlines: bool = True
) -> None:
    if len(value) > MAX_VALUE_LEN:
        result.errors.append(
            f"{label}: value exceeds {MAX_VALUE_LEN} characters ({len(value)})"
        )
    if has_unsafe_bidi(value):
        result.errors.append(
            f"{label}: contains forbidden BiDi override/isolate control character"
        )
    if has_ascii_control(value, allow_newlines=allow_newlines):
        result.errors.append(f"{label}: contains disallowed control character")
    if HTML_TAG_RE.search(value):
        result.errors.append(f"{label}: contains disallowed HTML-like tag markup")


def parse_and_validate_file(path: Path, result: CheckResult) -> ParsedCatalog | None:
    fname = sanitize_diag(path.name)
    stem = path.stem
    safe_stem = sanitize_diag(stem)

    try:
        lst = path.lstat()
    except OSError as exc:
        result.errors.append(f"{fname}: could not stat file ({sanitize_diag(str(exc))})")
        return None

    if stat.S_ISLNK(lst.st_mode):
        result.errors.append(f"{fname}: symlinks are not allowed in locales directory")
        return None
    if not stat.S_ISREG(lst.st_mode):
        result.errors.append(f"{fname}: non-regular file entries are not allowed in locales directory")
        return None
    if lst.st_size > MAX_DROPIN_BYTES:
        result.errors.append(
            f"{fname}: file exceeds {MAX_DROPIN_BYTES} bytes limit ({lst.st_size} bytes)"
        )
        return None

    open_flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_BINARY", 0)
    try:
        fd = os.open(path, open_flags)
    except OSError as exc:
        result.errors.append(f"{fname}: could not open file ({sanitize_diag(str(exc))})")
        return None

    try:
        fst = os.fstat(fd)
        if not stat.S_ISREG(fst.st_mode):
            os.close(fd)
            result.errors.append(
                f"{fname}: non-regular file entries are not allowed in locales directory"
            )
            return None
        if fst.st_size > MAX_DROPIN_BYTES:
            os.close(fd)
            result.errors.append(
                f"{fname}: file exceeds {MAX_DROPIN_BYTES} bytes limit ({fst.st_size} bytes)"
            )
            return None
        with os.fdopen(fd, "rb") as fh:
            fd = -1
            raw = fh.read(MAX_DROPIN_BYTES + 1)
    except OSError as exc:
        if fd >= 0:
            os.close(fd)
        result.errors.append(f"{fname}: could not read file ({sanitize_diag(str(exc))})")
        return None

    if len(raw) > MAX_DROPIN_BYTES:
        result.errors.append(f"{fname}: file exceeds {MAX_DROPIN_BYTES} bytes limit")
        return None

    if raw.startswith(b"\xef\xbb\xbf"):
        result.errors.append(f"{fname}: UTF-8 BOM is not allowed in locale catalogs")
        return None

    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as exc:
        result.errors.append(
            f"{fname}: invalid UTF-8 at byte {exc.start}"
        )
        return None

    if has_unsafe_bidi(text):
        result.errors.append(
            f"{fname}: raw JSON contains forbidden BiDi override/isolate control character"
        )

    try:
        root = json.loads(text, object_pairs_hook=_no_duplicate_keys)
    except (ValueError, RecursionError) as exc:
        result.errors.append(f"{fname}: invalid JSON ({sanitize_diag(str(exc))})")
        return None

    if not isinstance(root, dict):
        result.errors.append(f"{fname}: catalog root must be a JSON object")
        return None

    unexpected_top = sorted(k for k in root if k not in ("_meta", "strings"))
    if unexpected_top:
        joined = ", ".join(sanitize_diag(k) for k in unexpected_top)
        result.errors.append(f"{fname}: unexpected top-level key(s): {joined}")

    meta = root.get("_meta")
    if not isinstance(meta, dict):
        result.errors.append(f"{fname}: missing or non-object '_meta'")
        return None

    strings = root.get("strings")
    if not isinstance(strings, dict):
        result.errors.append(f"{fname}: missing or non-object 'strings'")
        return None

    # Validate _meta
    for mk in sorted(meta):
        if mk not in ALLOWED_META_KEYS:
            if mk == "native_name":
                result.errors.append(
                    f"{fname}: '_meta' uses 'native_name'; use camelCase 'nativeName'"
                )
            else:
                result.errors.append(
                    f"{fname}: unexpected '_meta' key '{sanitize_diag(mk)}'"
                )

    code = meta.get("code")
    if not isinstance(code, str) or not code:
        result.errors.append(f"{fname}: '_meta.code' must be a non-empty string")
        return None
    if not is_canonical_locale_tag(code):
        result.errors.append(
            f"{fname}: '_meta.code' ({sanitize_diag(code)}) is not a canonical BCP 47 tag"
        )
        return None
    if code != stem:
        result.errors.append(
            f"{fname}: '_meta.code' ({sanitize_diag(code)}) does not match filename stem ({safe_stem})"
        )
        return None

    for field_name in ("name", "nativeName"):
        val = meta.get(field_name)
        if not isinstance(val, str) or not val.strip():
            result.errors.append(
                f"{fname}: '_meta.{field_name}' must be a non-empty string"
            )
        else:
            _validate_text_value(val, f"{fname}: _meta.{field_name}", result, allow_newlines=False)

    direction = meta.get("dir")
    if not isinstance(direction, str) or direction not in ALLOWED_DIRS:
        result.errors.append(f"{fname}: '_meta.dir' must be 'ltr' or 'rtl'")

    fallback_raw = meta.get("fallback")
    fallback: str | None = None
    if fallback_raw is None:
        fallback = None
    elif isinstance(fallback_raw, str):
        if not is_canonical_locale_tag(fallback_raw):
            result.errors.append(
                f"{fname}: '_meta.fallback' ({sanitize_diag(fallback_raw)}) is not a canonical BCP 47 tag"
            )
        elif fallback_raw == code:
            result.errors.append(
                f"{fname}: '_meta.fallback' must not reference itself ({sanitize_diag(code)})"
            )
        else:
            fallback = fallback_raw
    else:
        result.errors.append(f"{fname}: '_meta.fallback' must be a BCP 47 string or null")

    # Validate strings
    if len(strings) > MAX_CATALOG_KEYS:
        result.errors.append(
            f"{fname}: catalog exceeds {MAX_CATALOG_KEYS} keys limit ({len(strings)})"
        )

    required_plurals = cldr_required_plurals(code)
    parsed_strings: dict[str, str | dict[str, str]] = {}

    for key, val in strings.items():
        safe_key = sanitize_diag(key)
        if not key:
            result.errors.append(f"{fname}: empty catalog key is not allowed")
            continue
        if len(key) > MAX_KEY_LEN:
            result.errors.append(
                f"{fname}: key '{safe_key}' exceeds {MAX_KEY_LEN} characters"
            )
        if has_ascii_control(key, allow_newlines=False) or has_unsafe_bidi(key):
            result.errors.append(
                f"{fname}: key '{safe_key}' contains disallowed control/BiDi characters"
            )
            continue

        if isinstance(val, str):
            _validate_text_value(val, f"{fname}: {safe_key}", result)
            parsed_strings[key] = val
        elif isinstance(val, dict):
            if not val:
                result.errors.append(
                    f"{fname}: {safe_key}: plural object must not be empty"
                )
                continue
            bad_cats = sorted(c for c in val if c not in ALLOWED_PLURAL_CATEGORIES)
            if bad_cats:
                result.errors.append(
                    f"{fname}: {safe_key}: invalid plural category key(s): "
                    + ", ".join(sanitize_diag(c) for c in bad_cats)
                )
            if "other" not in val:
                result.errors.append(
                    f"{fname}: {safe_key}: plural object must contain 'other'"
                )
            missing_cats = sorted(required_plurals - set(val.keys()))
            if missing_cats:
                result.errors.append(
                    f"{fname}: {safe_key}: missing required CLDR plural form(s) for "
                    f"{sanitize_diag(code)}: {', '.join(missing_cats)}"
                )
            branch_map: dict[str, str] = {}
            for cat, branch_val in val.items():
                if not isinstance(branch_val, str):
                    result.errors.append(
                        f"{fname}: {safe_key}.{sanitize_diag(cat)}: plural value must be a string"
                    )
                    continue
                _validate_text_value(
                    branch_val, f"{fname}: {safe_key}.{sanitize_diag(cat)}", result
                )
                branch_map[cat] = branch_val
            parsed_strings[key] = branch_map
        else:
            result.errors.append(
                f"{fname}: {safe_key}: value must be a string or plural object"
            )

    return ParsedCatalog(path=path, code=code, fallback=fallback, strings=parsed_strings)


def _check_fallback_cycles(
    catalogs: dict[str, ParsedCatalog], result: CheckResult
) -> None:
    for code, cat in sorted(catalogs.items()):
        seen = {code}
        cur = cat.fallback
        hops = 0
        while cur is not None:
            hops += 1
            if cur in seen:
                result.errors.append(
                    f"{sanitize_diag(cat.path.name)}: cyclic '_meta.fallback' chain involving "
                    f"{sanitize_diag(cur)}"
                )
                break
            if hops > MAX_FALLBACK_HOPS:
                result.errors.append(
                    f"{sanitize_diag(cat.path.name)}: '_meta.fallback' chain exceeds "
                    f"{MAX_FALLBACK_HOPS} hops"
                )
                break
            seen.add(cur)
            nxt = catalogs.get(cur)
            cur = nxt.fallback if nxt is not None else None


def check_locales_dir(locales_dir: Path, strict: bool = False) -> CheckResult:
    result = CheckResult()
    dir_label = sanitize_diag(str(locales_dir))

    if not locales_dir.is_dir():
        result.errors.append(f"{dir_label}: locales directory does not exist")
        return result

    json_files = sorted(
        (p for p in locales_dir.iterdir() if p.suffix.lower() == ".json"),
        key=lambda p: p.name,
    )
    if not json_files:
        result.errors.append(f"{dir_label}: no .json locale catalogs found")
        return result

    if len(json_files) > MAX_DIR_FILES:
        result.errors.append(
            f"{dir_label}: directory contains {len(json_files)} .json files (limit {MAX_DIR_FILES})"
        )

    catalogs: dict[str, ParsedCatalog] = {}
    for path in json_files:
        parsed = parse_and_validate_file(path, result)
        if parsed is not None:
            if parsed.code in catalogs:
                existing = sanitize_diag(catalogs[parsed.code].path.name)
                result.errors.append(
                    f"{sanitize_diag(path.name)}: duplicate locale code "
                    f"'{sanitize_diag(parsed.code)}' already defined by {existing}"
                )
            else:
                catalogs[parsed.code] = parsed

    _check_fallback_cycles(catalogs, result)

    base = catalogs.get(DEFAULT_LOCALE)
    if base is None:
        result.errors.append(
            f"{dir_label}: required base catalog '{DEFAULT_LOCALE}.json' is missing or invalid"
        )
        return result

    base_keys = set(base.strings.keys())

    for code, cat in sorted(catalogs.items()):
        if code == DEFAULT_LOCALE:
            continue
        fname = sanitize_diag(cat.path.name)
        is_delta = code in SPARSE_DELTA_LOCALES

        # Orphan keys
        orphans = sorted(set(cat.strings.keys()) - base_keys)
        for key in orphans:
            result.errors.append(
                f"{fname}: orphan key '{sanitize_diag(key)}' not present in {DEFAULT_LOCALE}"
            )

        # Missing keys
        missing = sorted(base_keys - set(cat.strings.keys()))
        if missing and not is_delta:
            preview = ", ".join(sanitize_diag(k) for k in missing[:5])
            suffix = f" (+{len(missing) - 5} more)" if len(missing) > 5 else ""
            msg = f"{fname}: missing {len(missing)} key(s) from {DEFAULT_LOCALE}: {preview}{suffix}"
            if strict:
                result.errors.append(msg)
            else:
                result.warnings.append(msg)

        # Type and placeholder parity
        for key, val in sorted(cat.strings.items()):
            if key not in base.strings:
                continue
            ref = base.strings[key]
            safe_key = sanitize_diag(key)

            if isinstance(ref, str) and isinstance(val, str):
                ref_vars = extract_placeholders(ref)
                got_vars = extract_placeholders(val)
                if got_vars != ref_vars:
                    result.errors.append(
                        f"{fname}: {safe_key}: placeholder mismatch "
                        f"(expected {format_placeholders(ref_vars)}, got {format_placeholders(got_vars)})"
                    )
            elif isinstance(ref, dict) and isinstance(val, dict):
                ref_other = ref.get("other")
                if not isinstance(ref_other, str):
                    continue
                ref_vars = extract_placeholders(ref_other)
                if "other" in val:
                    got_other = extract_placeholders(val["other"])
                    if got_other != ref_vars:
                        result.errors.append(
                            f"{fname}: {safe_key}.other: placeholder mismatch "
                            f"(expected {format_placeholders(ref_vars)}, got {format_placeholders(got_other)})"
                        )
                for branch, branch_val in sorted(val.items()):
                    if branch == "other":
                        continue
                    branch_vars = extract_placeholders(branch_val)
                    extra = branch_vars - ref_vars
                    if extra:
                        result.errors.append(
                            f"{fname}: {safe_key}.{sanitize_diag(branch)}: unexpected placeholder(s) "
                            f"{format_placeholders(extra)} (allowed subset of {format_placeholders(ref_vars)})"
                        )
            else:
                ref_kind = "plural object" if isinstance(ref, dict) else "string"
                got_kind = "plural object" if isinstance(val, dict) else "string"
                result.errors.append(
                    f"{fname}: {safe_key}: type mismatch (expected {ref_kind}, got {got_kind})"
                )

    return result


def _write_json(path: Path, data: Any) -> None:
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def _make_en_us() -> dict[str, Any]:
    return {
        "_meta": {
            "code": "en-US",
            "name": "English (US)",
            "nativeName": "English (US)",
            "dir": "ltr",
            "fallback": None,
        },
        "strings": {
            "common.greeting": "Hello, {name}! {{literal}}",
            "common.limit": "Must be < 10 ms",
            "common.items": {
                "one": "{count} item",
                "other": "{count} items",
            },
        },
    }


def _make_en_gb(strings: dict[str, Any] | None = None) -> dict[str, Any]:
    return {
        "_meta": {
            "code": "en-GB",
            "name": "English (UK)",
            "nativeName": "English (UK)",
            "dir": "ltr",
            "fallback": "en-US",
        },
        "strings": {"common.greeting": "Hulloa, {name}! {{literal}}"} if strings is None else strings,
    }


def _make_ar(strings: dict[str, Any] | None = None) -> dict[str, Any]:
    default_strings = {
        "common.greeting": "\u200fمرحبا، {name}! {{literal}}",
        "common.limit": "يجب أن يكون < 10 مللي ثانية",
        "common.items": {
            "zero": "لا توجد عناصر",
            "one": "عنصر واحد",
            "two": "عنصران",
            "few": "{count} عناصر",
            "many": "{count} عنصرًا",
            "other": "{count} عنصر",
        },
    }
    return {
        "_meta": {
            "code": "ar",
            "name": "Arabic",
            "nativeName": "العربية",
            "dir": "rtl",
            "fallback": "en-US",
        },
        "strings": default_strings if strings is None else strings,
    }


def run_self_test() -> None:
    # 1. Valid set (base + sparse delta + RTL 6-form plural + escaped braces + LRM/RLM + "< 10 ms")
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        _write_json(d / "en-US.json", _make_en_us())
        _write_json(d / "en-GB.json", _make_en_gb())
        _write_json(d / "ar.json", _make_ar())
        _write_json(
            d / "ja.json",
            {
                "_meta": {
                    "code": "ja",
                    "name": "Japanese",
                    "nativeName": "日本語",
                    "dir": "ltr",
                    "fallback": "en-US",
                },
                "strings": {
                    "common.greeting": "こんにちは、{name}! {{literal}}",
                    "common.limit": "10 ミリ秒未満",
                    "common.items": {"other": "{count} 件"},
                },
            },
        )
        res = check_locales_dir(d, strict=True)
        assert not res.errors, f"expected clean strict pass, got errors: {res.errors}"
        assert not res.warnings, f"expected no warnings, got: {res.warnings}"

    # 2. Missing key: warn in default mode, fail in --strict mode
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        _write_json(d / "en-US.json", _make_en_us())
        _write_json(d / "en-GB.json", _make_en_gb({}))  # sparse delta allowed even in --strict
        _write_json(
            d / "ja.json",
            {
                "_meta": {
                    "code": "ja",
                    "name": "Japanese",
                    "nativeName": "日本語",
                    "dir": "ltr",
                    "fallback": "en-US",
                },
                "strings": {"common.greeting": "こんにちは、{name}! {{literal}}"},
            },
        )
        res_warn = check_locales_dir(d, strict=False)
        assert not res_warn.errors, res_warn.errors
        assert any("ja.json" in w and "missing 2 key(s)" in w for w in res_warn.warnings), res_warn.warnings
        res_strict = check_locales_dir(d, strict=True)
        assert any("ja.json" in e and "missing 2 key(s)" in e for e in res_strict.errors), res_strict.errors
        assert not any("en-GB.json" in e for e in res_strict.errors), res_strict.errors

    # 3. Placeholder mismatch (plain, plural other, extra in non-other branch)
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        _write_json(d / "en-US.json", _make_en_us())
        bad_ar = _make_ar()
        bad_ar["strings"]["common.greeting"] = "مرحبا {wrong}"
        bad_ar["strings"]["common.items"]["one"] = "{extra} عنصر"
        bad_ar["strings"]["common.items"]["other"] = "عنصر بلا عداد"
        _write_json(d / "ar.json", bad_ar)
        res = check_locales_dir(d)
        joined = "\n".join(res.errors)
        assert "common.greeting: placeholder mismatch" in joined, joined
        assert "common.items.one: unexpected placeholder(s)" in joined, joined
        assert "common.items.other: placeholder mismatch" in joined, joined

    # 4. Missing Arabic plural branch
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        _write_json(d / "en-US.json", _make_en_us())
        ar = _make_ar()
        del ar["strings"]["common.items"]["two"]
        del ar["strings"]["common.items"]["many"]
        _write_json(d / "ar.json", ar)
        res = check_locales_dir(d)
        assert any(
            "missing required CLDR plural form(s) for ar: many, two" in e for e in res.errors
        ), res.errors

    # 5. Orphan key
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        _write_json(d / "en-US.json", _make_en_us())
        gb = _make_en_gb()
        gb["strings"]["common.extra_orphan"] = "Oops"
        _write_json(d / "en-GB.json", gb)
        res = check_locales_dir(d)
        assert any("orphan key 'common.extra_orphan'" in e for e in res.errors), res.errors

    # 6. Forbidden BiDi RLO (raw UTF-8 and JSON \u202e escape) + sanitized diagnostics
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        _write_json(d / "en-US.json", _make_en_us())
        gb = _make_en_gb({"common.greeting": "Hi {name} \u202eSPOOF"})
        (d / "en-GB.json").write_text(
            json.dumps(gb, ensure_ascii=False), encoding="utf-8"
        )
        res = check_locales_dir(d)
        assert any("forbidden BiDi" in e for e in res.errors), res.errors
        assert all("\u202e" not in e for e in res.errors), "raw RLO leaked into diagnostics"

        (d / "en-GB.json").write_text(
            json.dumps(gb, ensure_ascii=True), encoding="utf-8"
        )
        res_esc = check_locales_dir(d)
        assert any("forbidden BiDi" in e for e in res_esc.errors), res_esc.errors

    # 7. Disallowed HTML tags
    for payload in ("<script>alert(1)</script> {name}", "<img src=x> {name}", "<b>{name}</b>", "<!-- x --> {name}"):
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            _write_json(d / "en-US.json", _make_en_us())
            _write_json(d / "en-GB.json", _make_en_gb({"common.greeting": payload}))
            res = check_locales_dir(d)
            assert any("disallowed HTML-like tag" in e for e in res.errors), (payload, res.errors)
            assert all("<script>" not in e and "<img" not in e for e in res.errors)

    # 8. Oversize file (> 512 KiB)
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        _write_json(d / "en-US.json", _make_en_us())
        (d / "en-GB.json").write_bytes(b" " * (MAX_DROPIN_BYTES + 1))
        res = check_locales_dir(d)
        assert any(f"exceeds {MAX_DROPIN_BYTES} bytes" in e for e in res.errors), res.errors

    # 9. Schema checks: native_name, code != stem, unexpected top-level, duplicate keys, BOM, invalid UTF-8
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        _write_json(d / "en-US.json", _make_en_us())
        bad_meta = _make_en_gb()
        bad_meta["_meta"]["native_name"] = bad_meta["_meta"].pop("nativeName")
        bad_meta["_meta"]["code"] = "en-AU"
        bad_meta["extra"] = {}
        _write_json(d / "en-GB.json", bad_meta)
        res = check_locales_dir(d)
        joined = "\n".join(res.errors)
        assert "unexpected top-level key(s): extra" in joined, joined
        assert "native_name" in joined, joined
        assert "does not match filename stem" in joined, joined

        (d / "en-GB.json").write_bytes(b"\xef\xbb\xbf" + json.dumps(_make_en_gb()).encode("utf-8"))
        assert any("BOM" in e for e in check_locales_dir(d).errors)

        (d / "en-GB.json").write_bytes(b'{"_meta": {}, "strings": {"a": "1", "a": "2"}}')
        assert any("duplicate JSON key" in e for e in check_locales_dir(d).errors)

        (d / "en-GB.json").write_bytes(b"\xff\xfe\x00")
        assert any("invalid UTF-8" in e for e in check_locales_dir(d).errors)

    # 10. Cyclic fallback chain & type mismatch
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        _write_json(d / "en-US.json", _make_en_us())
        gb = _make_en_gb()
        gb["_meta"]["fallback"] = "en-AU"
        au = {
            "_meta": {
                "code": "en-AU",
                "name": "English (AU)",
                "nativeName": "English (AU)",
                "dir": "ltr",
                "fallback": "en-GB",
            },
            "strings": {"common.items": "flat string instead of plural"},
        }
        _write_json(d / "en-GB.json", gb)
        _write_json(d / "en-AU.json", au)
        res = check_locales_dir(d)
        joined = "\n".join(res.errors)
        assert "cyclic '_meta.fallback'" in joined, joined
        assert "type mismatch" in joined, joined

    # 11. Deeply nested JSON does not raise RecursionError
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        _write_json(d / "en-US.json", _make_en_us())
        (d / "en-GB.json").write_bytes(b"[" * 2000)
        res = check_locales_dir(d)
        assert any("en-GB.json: invalid JSON" in e for e in res.errors), res.errors

    # 12. Misnamed alias.json declaring code "en-US" must NOT clobber real en-US.json
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        _write_json(d / "en-US.json", _make_en_us())
        fake_en = _make_en_us()
        fake_en["strings"] = {"common.only_fake": "Hijacked"}
        _write_json(d / "alias.json", fake_en)
        _write_json(d / "en-GB.json", _make_en_gb())
        res = check_locales_dir(d)
        joined = "\n".join(res.errors)
        assert "alias.json: '_meta.code' (en-US) does not match filename stem (alias)" in joined, joined
        assert "orphan key 'common.greeting'" not in joined, joined

    # 13. Hostile placeholder names (RLO, ANSI escape, long name) are sanitized & bounded
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        _write_json(d / "en-US.json", _make_en_us())
        hostile_ph = "\u202eSPOOF_\x1b[31mBAD_" + ("x" * 300)
        gb = _make_en_gb({"common.greeting": "Hi {" + hostile_ph + "}"})
        (d / "en-GB.json").write_text(json.dumps(gb, ensure_ascii=True), encoding="utf-8")
        res = check_locales_dir(d)
        joined = "\n".join(res.errors)
        assert "placeholder mismatch" in joined, joined
        assert "\u202e" not in joined, "raw RLO leaked into placeholder diagnostics"
        assert "\x1b" not in joined, "raw ANSI escape leaked into placeholder diagnostics"
        assert "x" * 200 not in joined, "unbounded placeholder name leaked into diagnostics"
        assert "\\u202e" in joined and "\\u001b" in joined, joined

    # 14. Directory named en-GB.json is rejected cleanly by S_ISREG
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        _write_json(d / "en-US.json", _make_en_us())
        (d / "en-GB.json").mkdir()
        res = check_locales_dir(d)
        assert any("non-regular file entries are not allowed" in e for e in res.errors), res.errors

    # 15. 66-locale baseline plural rules (ur RTL, sl 4-form, lv 3-form, sr 3-form, ka/az/kk 2-form)
    assert cldr_required_plurals("sl") == frozenset({"one", "two", "few", "other"})
    assert cldr_required_plurals("lv") == frozenset({"zero", "one", "other"})
    assert cldr_required_plurals("sr") == frozenset({"one", "few", "other"})
    assert cldr_required_plurals("ms") == frozenset({"other"})
    for lang in ("bn", "ur", "fil", "ta", "te", "mr", "gu", "pa", "sq", "ka", "az", "kk", "is", "eu", "gl"):
        assert cldr_required_plurals(lang) == frozenset({"one", "other"}), lang
    with tempfile.TemporaryDirectory() as td:
        d = Path(td)
        _write_json(d / "en-US.json", _make_en_us())
        _write_json(
            d / "sl.json",
            {
                "_meta": {"code": "sl", "name": "Slovenian", "nativeName": "Slovenščina", "dir": "ltr", "fallback": "en-US"},
                "strings": {
                    "common.greeting": "Pozdravljen, {name}! {{literal}}",
                    "common.limit": "Mora biti < 10 ms",
                    "common.items": {"one": "{count} element", "other": "{count} elementov"},
                },
            },
        )
        _write_json(
            d / "ka.json",
            {
                "_meta": {"code": "ka", "name": "Georgian", "nativeName": "ქართული", "dir": "ltr", "fallback": "en-US"},
                "strings": {
                    "common.greeting": "გამარჯობა, {name}! {{literal}}",
                    "common.limit": "< 10 მწმ",
                    "common.items": {"other": "{count} ელემენტი"},
                },
            },
        )
        res = check_locales_dir(d)
        joined = "\n".join(res.errors)
        assert "missing required CLDR plural form(s) for sl: few, two" in joined, joined
        assert "missing required CLDR plural form(s) for ka: one" in joined, joined

    print("check_locales.py self-test: PASS")


def main(argv: list[str]) -> int:
    if "--self-test" in argv:
        run_self_test()
        return 0

    strict = False
    dirs: list[Path] = []
    for arg in argv:
        if arg == "--strict":
            strict = True
        elif arg in ("-h", "--help"):
            print(
                "Usage: check_locales.py [--strict] <locales_dir> [...]\n"
                "       check_locales.py --self-test"
            )
            return 0
        elif arg.startswith("-"):
            print(f"error: unknown option '{sanitize_diag(arg)}'", file=sys.stderr)
            return 2
        else:
            dirs.append(Path(arg))

    if not dirs:
        print(
            "error: expected at least one <locales_dir> or --self-test",
            file=sys.stderr,
        )
        return 2

    total_errors = 0
    total_warnings = 0
    for d in dirs:
        res = check_locales_dir(d, strict=strict)
        for warning in res.warnings:
            print(f"warning: {warning}", file=sys.stderr)
        for error in res.errors:
            print(f"error: {error}", file=sys.stderr)
        total_warnings += len(res.warnings)
        total_errors += len(res.errors)

    mode = "strict" if strict else "default"
    if total_errors:
        print(
            f"Locale check ({mode}) FAILED: {total_errors} error(s), {total_warnings} warning(s).",
            file=sys.stderr,
        )
        return 1

    print(f"Locale check ({mode}) PASSED ({total_warnings} warning(s)).")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
