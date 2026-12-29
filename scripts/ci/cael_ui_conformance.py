#!/usr/bin/env python3
"""Shared Playwright UI standards conformance module for CaelApps.

Provides:
  - Canonical 66-locale, 12-theme, RTL, and sparse-delta constants
  - Locale loading and BCP 47 fallback-chain merging (matching cael-i18n)
  - Raw translation key leak and BiDi override/isolate detectors
  - Hardened loopback static asset server (LocalAssetServer)
  - Playwright Chromium session manager with CSP/console/network leak guards
  - Reusable standards assertions shared across Tier 1 (cael-kit) and Tier 2 apps

``playwright.sync_api`` is imported lazily inside browser helpers so ``--self-test``
runs cleanly under plain ``python3 -I`` without Playwright installed.

Usage:
  python3 -I scripts/ci/cael_ui_conformance.py --self-test
"""

from __future__ import annotations

import functools
import http.server
import json
import os
import re
import socket
import sys
import tempfile
import threading
import time
import unittest
import urllib.parse
import urllib.request
from contextlib import contextmanager
from pathlib import Path
from typing import Any, Callable, Iterable, Iterator

CANONICAL_66_LOCALES: tuple[str, ...] = (
    "en-US",
    "en-GB",
    "en-CA",
    "en-AU",
    "es-ES",
    "es-419",
    "fr-FR",
    "fr-CA",
    "de-DE",
    "de-CH",
    "pt-BR",
    "pt-PT",
    "ht",
    "nl",
    "it",
    "fi",
    "sv",
    "nb",
    "da",
    "ca",
    "uk",
    "pl",
    "cs",
    "sk",
    "hr",
    "sr",
    "sl",
    "ro",
    "lt",
    "lv",
    "hu",
    "tr",
    "el",
    "bg",
    "et",
    "sq",
    "is",
    "eu",
    "gl",
    "ka",
    "az",
    "kk",
    "ar",
    "fa",
    "ur",
    "sw",
    "af",
    "am",
    "ha",
    "yo",
    "ja",
    "ko",
    "zh-CN",
    "zh-TW",
    "hi",
    "bn",
    "ta",
    "te",
    "mr",
    "gu",
    "pa",
    "id",
    "ms",
    "fil",
    "vi",
    "th",
)
CANONICAL_LOCALES: tuple[str, ...] = CANONICAL_66_LOCALES

SPARSE_DELTA_LOCALES: frozenset[str] = frozenset(
    {"en-GB", "en-CA", "en-AU", "es-419", "fr-CA", "de-CH", "pt-PT"}
)

RTL_LOCALES: frozenset[str] = frozenset({"ar", "fa", "ur"})

EXCLUDED_LOCALES: frozenset[str] = frozenset({"ru", "he"})

BUILTIN_12_THEMES: tuple[str, ...] = (
    "default",
    "catppuccin",
    "dracula",
    "github",
    "gruvbox",
    "high-contrast",
    "nord",
    "one-dark",
    "paper",
    "sepia",
    "solarized",
    "tokyo-night",
)

MAX_FALLBACK_HOPS = 8

MIME_TYPES: dict[str, str] = {
    ".html": "text/html; charset=utf-8",
    ".css": "text/css; charset=utf-8",
    ".js": "application/javascript; charset=utf-8",
    ".mjs": "application/javascript; charset=utf-8",
    ".json": "application/json; charset=utf-8",
    ".woff2": "font/woff2",
    ".ttf": "font/ttf",
    ".otf": "font/otf",
    ".png": "image/png",
    ".jpg": "image/jpeg",
    ".jpeg": "image/jpeg",
    ".webp": "image/webp",
    ".svg": "image/svg+xml",
    ".ico": "image/x-icon",
    ".txt": "text/plain; charset=utf-8",
}

URL_STRIP_RE = re.compile(r"https?://\S+|mailto:\S+")
FILE_EXT_IGNORE_RE = re.compile(r"\.(?:json|css|js|html|txt|png|woff2|ttf|otf|md|csv|jsonl|toml)$", re.IGNORECASE)


def has_forbidden_bidi(text: str) -> bool:
    """Return True if text contains BiDi override/isolate controls (U+202A..=202E, U+2066..=2069)."""
    for ch in text:
        code = ord(ch)
        if 0x202A <= code <= 0x202E or 0x2066 <= code <= 0x2069:
            return True
    return False


def build_raw_key_leak_regex(prefixes: Iterable[str] = ("common",)) -> re.Pattern[str]:
    clean = [re.escape(p.strip().rstrip(".")) for p in prefixes if p and p.strip()]
    if not clean:
        clean = ["common"]
    joined = "|".join(dict.fromkeys(clean))
    return re.compile(rf"(?<![A-Za-z0-9_./:-])(?:{joined})\.[a-z][a-z0-9_]*\.[a-z][a-z0-9_.-]*\b")


def find_raw_i18n_leaks(texts: Iterable[str], prefixes: Iterable[str] = ("common",)) -> list[str]:
    """Detect raw untranslated ``common.*`` / ``<app>.*`` keys while ignoring URLs and filenames."""
    pat = build_raw_key_leak_regex(prefixes)
    leaks: list[str] = []
    seen: set[str] = set()
    for raw in texts:
        if not raw or "." not in raw:
            continue
        cleaned = URL_STRIP_RE.sub(" ", raw)
        for match in pat.finditer(cleaned):
            token = match.group(0)
            if FILE_EXT_IGNORE_RE.search(token):
                continue
            if token not in seen:
                seen.add(token)
                leaks.append(token)
    return leaks


def load_locales_from_dir(locales_dir: Path) -> tuple[list[dict[str, Any]], dict[str, dict[str, Any]]]:
    """Parse all ``*.json`` catalogs in ``locales_dir`` (``en-US`` first).

    Returns ``(meta_list, raw_strings_by_code)``.
    """
    files = sorted(
        (p for p in locales_dir.iterdir() if p.is_file() and p.suffix.lower() == ".json"),
        key=lambda p: p.name,
    )
    en_us_path = next((p for p in files if p.stem == "en-US"), None)
    if en_us_path is not None:
        files.remove(en_us_path)
        files.insert(0, en_us_path)

    meta_list: list[dict[str, Any]] = []
    raw_strings: dict[str, dict[str, Any]] = {}
    for path in files:
        data = json.loads(path.read_text(encoding="utf-8"))
        meta = data.get("_meta", {})
        code = str(meta.get("code") or path.stem)
        raw_strings[code] = dict(data.get("strings", {}))
        meta_list.append(
            {
                "code": code,
                "name": str(meta.get("name", code)),
                "native_name": str(meta.get("nativeName", meta.get("name", code))),
                "dir": "rtl" if str(meta.get("dir", "ltr")).lower() == "rtl" else "ltr",
                "fallback": meta.get("fallback"),
                "source": "builtin",
            }
        )
    return meta_list, raw_strings


def merge_locale_chain(
    meta_list: list[dict[str, Any]],
    raw_strings_by_code: dict[str, dict[str, Any]],
    code: str,
) -> dict[str, Any]:
    """Resolve ``_meta.fallback`` chain (<= 8 hops, cycle-guarded) terminating at ``en-US``."""
    by_code = {m["code"]: m for m in meta_list}
    chain: list[str] = []
    seen: set[str] = set()
    cur: str | None = code
    while cur and cur not in seen and len(chain) < MAX_FALLBACK_HOPS:
        seen.add(cur)
        chain.append(cur)
        entry = by_code.get(cur)
        fb = entry.get("fallback") if entry else None
        cur = str(fb) if isinstance(fb, str) and fb else None
    if "en-US" not in seen and "en-US" in raw_strings_by_code:
        chain.append("en-US")

    merged: dict[str, Any] = {}
    for item_code in reversed(chain):
        part = raw_strings_by_code.get(item_code)
        if isinstance(part, dict):
            merged.update(part)
    return merged


def _safe_resolve_under_root(root_resolved: Path, rel_path: str) -> Path | None:
    if "\x00" in rel_path or "\\" in rel_path:
        return None
    parts = [p for p in rel_path.split("/") if p]
    if any(p in (".", "..") for p in parts):
        return None
    candidate = root_resolved.joinpath(*parts)
    try:
        resolved = candidate.resolve(strict=True)
        resolved.relative_to(root_resolved)
    except (OSError, ValueError):
        return None
    if not resolved.is_file():
        return None
    return resolved


class LocalAssetServer:
    """Hardened loopback HTTP server for headless Playwright UI conformance tests."""

    def __init__(
        self,
        root: Path | str,
        html_csp: str | None = None,
        extra_routes: dict[str, Callable[[http.server.BaseHTTPRequestHandler, urllib.parse.SplitResult], bool]] | None = None,
    ) -> None:
        self.root = Path(root).resolve()
        self.html_csp = html_csp
        self.extra_routes = dict(extra_routes or {})
        self._httpd: http.server.ThreadingHTTPServer | None = None
        self._thread: threading.Thread | None = None
        self.port: int = 0
        self.base_url: str = ""

    def _make_handler(self):
        root_resolved = self.root
        html_csp = self.html_csp
        extra_routes = self.extra_routes

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
                return

            def _send_bytes(
                self,
                status: int,
                body: bytes,
                content_type: str,
                csp: str | None = None,
            ) -> None:
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.send_header("X-Content-Type-Options", "nosniff")
                if csp:
                    self.send_header("Content-Security-Policy", csp)
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:  # noqa: N802
                parsed = urllib.parse.urlsplit(self.path)
                raw_path = urllib.parse.unquote(parsed.path)
                if "\x00" in raw_path or ".." in raw_path.split("/"):
                    self._send_bytes(404, b"Not Found", "text/plain; charset=utf-8")
                    return

                route_fn = extra_routes.get(raw_path)
                if route_fn is None:
                    for prefix, fn in extra_routes.items():
                        if prefix.endswith("/") and raw_path.startswith(prefix):
                            route_fn = fn
                            break
                if route_fn is not None:
                    if route_fn(self, parsed):
                        return

                rel = "index.html" if raw_path in ("", "/") else raw_path.lstrip("/")
                target = _safe_resolve_under_root(root_resolved, rel)
                if target is None:
                    self._send_bytes(404, b"Not Found", "text/plain; charset=utf-8")
                    return
                mime = MIME_TYPES.get(target.suffix.lower(), "application/octet-stream")
                body = target.read_bytes()
                csp = html_csp if target.suffix.lower() == ".html" and html_csp else None
                self._send_bytes(200, body, mime, csp=csp)

        return Handler

    def __enter__(self) -> "LocalAssetServer":
        self._httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), self._make_handler())
        self.port = int(self._httpd.server_address[1])
        self.base_url = f"http://127.0.0.1:{self.port}"
        self._thread = threading.Thread(target=self._httpd.serve_forever, daemon=True)
        self._thread.start()
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if self._httpd is not None:
            self._httpd.shutdown()
            self._httpd.server_close()
            self._httpd = None
        if self._thread is not None:
            self._thread.join(timeout=5.0)
            self._thread = None


def default_shots_dir(app_slug: str) -> Path:
    base = Path(tempfile.gettempdir()) if os.name == "nt" else Path("/tmp")
    shots = base / f"{app_slug}-ui-shots"
    shots.mkdir(parents=True, exist_ok=True)
    return shots


class UiConformanceSession:
    """Manages Playwright Chromium lifecycle, error/CSP/network tracking, and helpers."""

    def __init__(
        self,
        app_slug: str,
        base_url: str,
        viewport: tuple[int, int] = (1280, 800),
        init_scripts: Iterable[str | Path] = (),
        ignore_favicon_404: bool = True,
    ) -> None:
        self.app_slug = app_slug
        self.base_url = base_url.rstrip("/")
        self.viewport = {"width": viewport[0], "height": viewport[1]}
        self.init_scripts = list(init_scripts)
        self.ignore_favicon_404 = ignore_favicon_404
        self.shots_dir = default_shots_dir(app_slug)
        self.step_no = 0
        self.console_errors: list[str] = []
        self.page_errors: list[str] = []
        self.http_errors: list[str] = []
        self.external_requests: list[str] = []
        self._allowed_error_prefixes: list[str] = []
        self._allowed_console_404_count = 0
        self._pw_cm: Any = None
        self._pw: Any = None
        self.browser: Any = None
        self.context: Any = None
        self.page: Any = None

    def __enter__(self) -> "UiConformanceSession":
        from playwright.sync_api import sync_playwright

        self._pw_cm = sync_playwright()
        self._pw = self._pw_cm.__enter__()
        chrome = os.environ.get("CAEL_CHROME") or os.environ.get("CAELBIT_CHROME")
        if not chrome and os.name != "nt" and os.path.exists("/usr/bin/google-chrome"):
            chrome = "/usr/bin/google-chrome"
        launch_args = ["--no-sandbox"] if os.name != "nt" else []
        self.browser = self._pw.chromium.launch(executable_path=chrome, args=launch_args)
        self.context = self.browser.new_context(
            viewport=self.viewport,
            permissions=["clipboard-read", "clipboard-write"],
        )

        # Keep Windows host clipboard untouched during tests.
        if os.name == "nt":
            self.context.add_init_script(
                "(() => { let kept = ''; Object.defineProperty(navigator, 'clipboard', {"
                " configurable: true, value: { writeText: async (t) => { kept = String(t); },"
                " readText: async () => kept } }); })();"
            )

        # Capture CSP violations directly.
        self.context.add_init_script(
            "(() => { window.__CAEL_CSP_VIOLATIONS = [];"
            " document.addEventListener('securitypolicyviolation', (e) => {"
            " window.__CAEL_CSP_VIOLATIONS.push({ directive: e.violatedDirective,"
            " blocked: e.blockedURI, policy: e.originalPolicy }); }); })();"
        )

        for script in self.init_scripts:
            if isinstance(script, Path):
                self.context.add_init_script(path=str(script))
            else:
                self.context.add_init_script(script)

        self.page = self.context.new_page()
        self.page.on("console", self._on_console)
        self.page.on("pageerror", self._on_page_error)
        self.page.on("response", self._on_response)
        self.page.on("request", self._on_request)
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if exc_type is not None and self.page is not None:
            try:
                self.save_failure_screenshot(self.page, "failure")
            except Exception:
                pass
        if self.browser is not None:
            try:
                self.browser.close()
            except Exception:
                pass
            self.browser = None
        if self._pw_cm is not None:
            try:
                self._pw_cm.__exit__(exc_type, exc, tb)
            except Exception:
                pass
            self._pw_cm = None

    def _is_allowed_error_url(self, url: str) -> bool:
        parsed = urllib.parse.urlsplit(url)
        if self.ignore_favicon_404 and parsed.path == "/favicon.ico":
            return True
        return any(parsed.path.startswith(prefix) for prefix in self._allowed_error_prefixes)

    def _on_console(self, msg: Any) -> None:
        if msg.type == "error":
            text = msg.text
            if "favicon.ico" in text and self.ignore_favicon_404:
                return
            if any(prefix in text for prefix in self._allowed_error_prefixes):
                return
            if (
                "status of 404 (Not Found)" in text
                and self._allowed_console_404_count > 0
            ):
                self._allowed_console_404_count -= 1
                return
            self.console_errors.append(f"console.error: {text}")

    def _on_page_error(self, err: Any) -> None:
        self.page_errors.append(f"pageerror: {err}")

    def _on_response(self, resp: Any) -> None:
        if resp.status >= 400:
            if self._is_allowed_error_url(resp.url):
                if resp.status == 404:
                    self._allowed_console_404_count += 1
                return
            self.http_errors.append(f"HTTP {resp.status} {resp.url}")

    def _on_request(self, req: Any) -> None:
        url = req.url
        if url.startswith(self.base_url) or url.startswith("data:") or url.startswith("blob:"):
            return
        self.external_requests.append(url)

    @contextmanager
    def allow_error_path(self, path_prefix: str) -> Iterator[None]:
        self._allowed_error_prefixes.append(path_prefix)
        try:
            yield
        finally:
            self._allowed_error_prefixes.remove(path_prefix)

    def step(self, name: str) -> None:
        self.step_no += 1
        print(f"[{self.step_no:02d}] {name}", flush=True)

    def wait_js(self, page: Any, fn_expr: str, arg: Any = None, timeout: float = 5.0) -> Any:
        """Poll a JS arrow function via ``page.evaluate`` (CSP-safe; never uses eval)."""
        end = time.monotonic() + timeout
        last = None
        while time.monotonic() < end:
            last = page.evaluate(fn_expr) if arg is None else page.evaluate(fn_expr, arg)
            if last:
                return last
            time.sleep(0.05)
        raise AssertionError(f"timed out waiting for JS condition: {fn_expr} (last={last!r})")

    def save_failure_screenshot(self, page: Any, label: str) -> Path:
        safe = re.sub(r"[^a-zA-Z0-9_-]+", "_", label).strip("_") or "shot"
        out = self.shots_dir / f"{self.step_no:02d}_{safe}.png"
        page.screenshot(path=str(out))
        return out


# ---------------------------------------------------------------------------
# Reusable Standards Assertions
# ---------------------------------------------------------------------------


def assert_zero_errors(session: UiConformanceSession, page: Any) -> None:
    violations = page.evaluate("() => window.__CAEL_CSP_VIOLATIONS || []")
    problems: list[str] = []
    problems.extend(session.console_errors)
    problems.extend(session.page_errors)
    problems.extend(session.http_errors)
    for url in session.external_requests:
        problems.append(f"external request blocked/attempted: {url}")
    for v in violations:
        problems.append(f"CSP violation: {v}")
    if problems:
        raise AssertionError("UI errors detected:\n  " + "\n  ".join(problems))


def assert_no_raw_i18n_leaks(page: Any, extra_prefixes: Iterable[str] = ()) -> None:
    prefixes = ("common", *tuple(extra_prefixes))
    texts = page.evaluate(
        """() => {
            const skip = new Set(['SCRIPT', 'STYLE', 'CODE', 'PRE', 'TEXTAREA']);
            const out = [];
            const walk = (node) => {
                if (!node) return;
                if (node.nodeType === Node.ELEMENT_NODE) {
                    if (skip.has(node.tagName)) return;
                    if (node.hasAttribute('data-allow-raw-key')) return;
                    const st = getComputedStyle(node);
                    if (st.display === 'none' || st.visibility === 'hidden') return;
                    for (const attr of ['aria-label', 'title', 'placeholder']) {
                        const val = node.getAttribute(attr);
                        if (val) out.push(val);
                    }
                    for (const child of node.childNodes) walk(child);
                } else if (node.nodeType === Node.TEXT_NODE) {
                    const t = node.textContent && node.textContent.trim();
                    if (t) out.push(t);
                }
            };
            walk(document.body);
            return out;
        }"""
    )
    leaks = find_raw_i18n_leaks(texts, prefixes=prefixes)
    if leaks:
        raise AssertionError(f"raw untranslated i18n key leak(s): {leaks}")


def assert_no_bidi_override_leaks(page: Any) -> None:
    texts = page.evaluate(
        """() => {
            const out = [];
            const walk = (node) => {
                if (!node) return;
                if (node.nodeType === Node.ELEMENT_NODE) {
                    if (node.tagName === 'SCRIPT' || node.tagName === 'STYLE') return;
                    for (const attr of ['aria-label', 'title', 'placeholder']) {
                        const val = node.getAttribute(attr);
                        if (val) out.push(val);
                    }
                    for (const child of node.childNodes) walk(child);
                } else if (node.nodeType === Node.TEXT_NODE) {
                    if (node.textContent) out.push(node.textContent);
                }
            };
            walk(document.body);
            return out;
        }"""
    )
    bad = [t for t in texts if has_forbidden_bidi(t)]
    if bad:
        raise AssertionError(f"forbidden BiDi override/isolate control leaked into DOM: {bad[:5]!r}")


def assert_66_locale_selector(
    page: Any,
    select_selector: str = "#pref-language-select",
    lang_tab_selector: str = '[data-prefs-tab="language"]',
) -> None:
    globe_count = page.locator(f"{lang_tab_selector} svg").count()
    assert globe_count == 1, f"expected globe SVG icon on Language tab ({lang_tab_selector}), got {globe_count}"

    result = page.evaluate(
        """(sel) => {
            const locale = document.documentElement.lang || 'en-US';
            const opts = [...document.querySelectorAll(sel + ' option')];
            const values = opts.map(e => e.value);
            const labels = opts.slice(1).map(e => (e.textContent || '').trim());
            const collator = new Intl.Collator(locale, { sensitivity: 'base', numeric: true });
            const sorted = labels.slice().sort((a, b) => collator.compare(a, b));
            return { locale, values, labels, sorted };
        }""",
        select_selector,
    )
    values = result["values"]
    assert values[0] == "system", f"first option must be 'system', got {values[:3]}"
    locale_vals = values[1:]
    assert len(locale_vals) == len(CANONICAL_66_LOCALES), (
        f"expected {len(CANONICAL_66_LOCALES)} locales after 'system', got {len(locale_vals)}: {locale_vals}"
    )
    for excluded in EXCLUDED_LOCALES:
        assert excluded not in locale_vals, f"excluded locale {excluded!r} found in selector"
    missing = set(CANONICAL_66_LOCALES) - set(locale_vals)
    extra = set(locale_vals) - set(CANONICAL_66_LOCALES)
    assert not missing and not extra, f"locale roster mismatch: missing={sorted(missing)}, extra={sorted(extra)}"
    assert result["labels"] == result["sorted"], (
        f"Language selector options not sorted for {result['locale']}: "
        f"got={result['labels'][:10]}, expected={result['sorted'][:10]}"
    )


assert_canonical_locale_selector = assert_66_locale_selector


def assert_prefs_categories_sorted(
    page: Any,
    tab_selector: str = ".prefs-nav-btn",
) -> None:
    result = page.evaluate(
        """(sel) => {
            const locale = document.documentElement.lang || 'en-US';
            const labels = [...document.querySelectorAll(sel)].map(el => (el.textContent || '').trim());
            const collator = new Intl.Collator(locale, { sensitivity: 'base', numeric: true });
            const sorted = labels.slice().sort((a, b) => collator.compare(a, b));
            return { locale, labels, sorted };
        }""",
        tab_selector,
    )
    assert result["labels"] == result["sorted"], (
        f"Preferences categories not sorted for {result['locale']}: "
        f"got={result['labels']}, expected={result['sorted']}"
    )


def assert_rtl_chrome_and_ltr_isolates(
    page: Any,
    ltr_selectors: Iterable[str] = (),
    expected_lang: str = "ar",
) -> None:
    root = page.evaluate("() => ({ lang: document.documentElement.lang, dir: document.documentElement.dir })")
    assert root["lang"] == expected_lang, f"expected lang={expected_lang}, got {root}"
    assert root["dir"] == "rtl", f"expected dir='rtl' for {expected_lang}, got {root}"

    iso_bad = page.evaluate(
        """() => [...document.querySelectorAll('.cael-ltr-isolate')]
            .filter(el => el.getClientRects().length > 0 && getComputedStyle(el).direction !== 'ltr')
            .map(el => el.outerHTML.slice(0, 120))"""
    )
    assert not iso_bad, f".cael-ltr-isolate elements not direction:ltr: {iso_bad}"

    for sel in ltr_selectors:
        loc = page.locator(sel)
        if loc.count() == 0:
            raise AssertionError(f"expected LTR selector missing: {sel}")
        direction = page.evaluate(
            "(s) => { const el = document.querySelector(s); return el ? { attr: el.getAttribute('dir'), css: getComputedStyle(el).direction } : null; }",
            sel,
        )
        assert direction and direction["css"] == "ltr", f"{sel} must compute direction:ltr in RTL mode, got {direction}"


def assert_cldr_plurals(
    page: Any,
    plural_key: str,
    switch_locale_fn: Callable[[str], None],
) -> None:
    cases: list[tuple[str, list[int | float], int]] = [
        ("ar", [0, 1, 2, 3, 11, 100], 6),
        ("uk", [1, 2, 5, 1.5], 4),
        ("pl", [1, 2, 5, 1.5], 4),
        ("cs", [1, 2, 5, 1.5], 4),
        ("sk", [1, 2, 5, 1.5], 4),
        ("lt", [1, 2, 5, 1.5], 4),
        ("sl", [1, 2, 3, 5], 4),
        ("hr", [1, 2, 5], 3),
        ("sr", [1, 2, 5], 3),
        ("ro", [1, 2, 20], 3),
        ("lv", [0, 1, 2], 3),
        ("ja", [3], 1),
        ("ms", [3], 1),
    ]
    for code, counts, expected_distinct in cases:
        switch_locale_fn(code)
        res = page.evaluate(
            """([key, counts]) => {
                const pr = new Intl.PluralRules(window.CaelI18n.getLocale());
                return counts.map(n => ({
                    n,
                    cat: pr.select(n),
                    text: window.CaelI18n.t(key, { count: n }),
                }));
            }""",
            [plural_key, counts],
        )
        texts = [item["text"] for item in res]
        assert all(t and t != plural_key for t in texts), f"{code} plural key {plural_key} missing/raw: {res}"
        assert len(set(texts)) == expected_distinct, (
            f"{code} expected {expected_distinct} distinct plural outputs for {plural_key}, got {res}"
        )


def assert_de_ch_zero_eszett(page: Any, locale_strings: dict[str, Any] | None = None) -> None:
    if locale_strings is not None:
        offenders: list[str] = []
        for k, v in locale_strings.items():
            if isinstance(v, str):
                if "\u00df" in v:
                    offenders.append(f"{k}={v!r}")
            elif isinstance(v, dict):
                for cat, branch in v.items():
                    if isinstance(branch, str) and "\u00df" in branch:
                        offenders.append(f"{k}.{cat}={branch!r}")
        assert not offenders, f"de-CH strings contain Eszett (ß): {offenders[:10]}"

    body_text = page.evaluate("() => document.body.innerText")
    assert "\u00df" not in body_text, "de-CH rendered UI contains Eszett (ß)"


def assert_12_themes_and_localized_names(
    page: Any,
    select_selector: str = "#pref-color-theme",
    expect_localized_default_diff: bool = False,
) -> None:
    opts = page.evaluate(
        """(sel) => {
            const locale = document.documentElement.lang || 'en-US';
            const els = [...document.querySelectorAll(sel + ' option')];
            const items = els.map(e => ({ value: e.value, label: (e.textContent || '').trim() }));
            const collator = new Intl.Collator(locale, { sensitivity: 'base', numeric: true });
            return { locale, items, collator_ok: typeof collator.compare === 'function' };
        }""",
        select_selector,
    )
    items = opts["items"]
    ids = [i["value"] for i in items]
    by_id = {i["value"]: i["label"] for i in items}
    missing = [tid for tid in BUILTIN_12_THEMES if tid not in ids]
    assert not missing, f"missing built-in themes in {select_selector}: {missing} (got {ids})"
    assert ids[0] == "default", f"theme 'default' must be pinned first, got {ids[:3]}"

    # Proper theme names stay verbatim across locales (per localization.md §4).
    for tid, proper in (
        ("catppuccin", "Catppuccin"),
        ("dracula", "Dracula"),
        ("nord", "Nord"),
        ("tokyo-night", "Tokyo Night"),
    ):
        assert by_id[tid] == proper, f"proper theme name {tid} mutated to {by_id[tid]!r}"

    if expect_localized_default_diff:
        assert by_id["default"] != "Default", f"expected localized Default name for {opts['locale']}"
        assert by_id["high-contrast"] != "High Contrast", (
            f"expected localized High Contrast name for {opts['locale']}"
        )

    # Check non-user built-in items after 'default' are sorted via Intl.Collator.
    builtin_rest = [i["label"] for i in items[1:] if i["value"] in BUILTIN_12_THEMES]
    check_sorted = page.evaluate(
        """([labels, locale]) => {
            const c = new Intl.Collator(locale, { sensitivity: 'base', numeric: true });
            return labels.slice().sort((a, b) => c.compare(a, b));
        }""",
        [builtin_rest, opts["locale"]],
    )
    assert builtin_rest == check_sorted, (
        f"built-in themes not sorted for {opts['locale']}: got={builtin_rest}, expected={check_sorted}"
    )


def assert_atkinson_fonts_loaded(
    page: Any,
    ui_selector: str = "body",
    mono_selector: str | None = None,
    expect_mono: bool = True,
) -> None:
    loaded = page.evaluate(
        """async () => {
            await document.fonts.ready;
            return [...new Set(
                [...document.fonts]
                    .filter(f => f.status === 'loaded')
                    .map(f => f.family.replace(/['"]/g, ''))
            )];
        }"""
    )
    assert "Atkinson Hyperlegible Next" in loaded, f"Atkinson Hyperlegible Next not loaded: {loaded}"
    ui_font = page.evaluate("(s) => getComputedStyle(document.querySelector(s)).fontFamily", ui_selector)
    assert "Atkinson Hyperlegible Next" in ui_font, f"UI selector {ui_selector} fontFamily={ui_font!r}"
    if expect_mono:
        assert "Atkinson Hyperlegible Mono" in loaded, f"Atkinson Hyperlegible Mono not loaded: {loaded}"
    if mono_selector:
        mono_font = page.evaluate("(s) => getComputedStyle(document.querySelector(s)).fontFamily", mono_selector)
        assert "Atkinson Hyperlegible Mono" in mono_font, (
            f"mono selector {mono_selector} fontFamily={mono_font!r}"
        )


def assert_modal_a11y_and_focus_trap(
    page: Any,
    modal_selector: str,
    background_selector: str,
    trigger_selector: str | None = None,
    expected_role: str = "dialog",
    press_escape_to_close: bool = True,
) -> None:
    modal = page.locator(modal_selector)
    assert modal.is_visible(), f"modal {modal_selector} is not visible"
    role = modal.get_attribute("role")
    assert role == expected_role, f"expected role={expected_role!r} on {modal_selector}, got {role!r}"
    assert modal.get_attribute("aria-modal") == "true", f"{modal_selector} missing aria-modal='true'"

    bg_inert = page.evaluate("(s) => { const el = document.querySelector(s); return el ? Boolean(el.inert) : null; }", background_selector)
    assert bg_inert is True, f"background {background_selector} must be inert while {modal_selector} is open (got {bg_inert!r})"

    # Ensure Tab and Shift+Tab never leave the modal.
    for _ in range(12):
        page.keyboard.press("Tab")
        inside = page.evaluate(
            "(s) => { const m = document.querySelector(s); return Boolean(m && m.contains(document.activeElement)); }",
            modal_selector,
        )
        assert inside, f"Tab escaped modal {modal_selector}"
    for _ in range(12):
        page.keyboard.press("Shift+Tab")
        inside = page.evaluate(
            "(s) => { const m = document.querySelector(s); return Boolean(m && m.contains(document.activeElement)); }",
            modal_selector,
        )
        assert inside, f"Shift+Tab escaped modal {modal_selector}"

    if press_escape_to_close:
        page.keyboard.press("Escape")
        page.wait_for_timeout(80)
        assert not modal.is_visible(), f"Escape did not close {modal_selector}"
        bg_after = page.evaluate("(s) => { const el = document.querySelector(s); return el ? Boolean(el.inert) : null; }", background_selector)
        assert bg_after is False, f"background {background_selector} still inert after closing {modal_selector}"
        if trigger_selector:
            focused = page.evaluate(
                "(s) => { const el = document.querySelector(s); return Boolean(el && document.activeElement === el); }",
                trigger_selector,
            )
            assert focused, f"focus was not restored to {trigger_selector} after closing {modal_selector}"


def assert_forced_colors_and_reduced_motion(page: Any) -> None:
    page.emulate_media(forced_colors="active", reduced_motion="reduce")
    try:
        res = page.evaluate(
            """() => ({
                forced: window.matchMedia('(forced-colors: active)').matches,
                reduced: window.matchMedia('(prefers-reduced-motion: reduce)').matches,
                ui_reduced: window.CaelUI && typeof window.CaelUI.prefersReducedMotion === 'function'
                    ? window.CaelUI.prefersReducedMotion()
                    : null,
                transition: parseFloat(getComputedStyle(document.body).transitionDuration) || 0,
            })"""
        )
        assert res["forced"] is True, f"forced-colors media query did not activate: {res}"
        assert res["reduced"] is True, f"prefers-reduced-motion did not activate: {res}"
        if res["ui_reduced"] is not None:
            assert res["ui_reduced"] is True, f"CaelUI.prefersReducedMotion() returned False: {res}"
        assert res["transition"] <= 0.001, f"expected <= 1ms transition under reduced motion, got {res}"
    finally:
        page.emulate_media(forced_colors="none", reduced_motion="no-preference")


def assert_standard_toolbar(
    page: Any,
    *,
    expect_standard_actions: bool = True,
    expect_secondary_ids: list[str] | tuple[str, ...] | None = None,
    expect_zoom: bool = True,
    expect_save_absent: bool = True,
) -> None:
    """Assert canonical CaelApps toolbar structure, icon-only standard actions, and stable theme button."""
    info = page.evaluate(
        """() => {
            const tb = document.querySelector('#toolbar[role="toolbar"]');
            if (!tb) return { ok: false, reason: 'missing #toolbar[role="toolbar"]' };
            const groups = Array.from(tb.children).filter((el) => el.classList.contains('tb-group'));
            if (groups.length !== 2) {
                return { ok: false, reason: `expected 2 .tb-group children, got ${groups.length}` };
            }
            const [left, right] = groups;
            const leftChildren = Array.from(left.children).map((el) => ({
                id: el.id || '',
                tag: el.tagName,
                slot: el.dataset ? (el.dataset.caelSlot || '') : '',
                isSep: el.classList.contains('tb-sep'),
                hasSvg: Boolean(el.querySelector('svg')),
                hasSpan: Boolean(el.querySelector('span')),
                text: (el.innerText || '').trim(),
                ariaLabel: (el.getAttribute('aria-label') || '').trim(),
                title: (el.getAttribute('title') || '').trim(),
            }));
            const rightChildren = Array.from(right.children).map((el) => ({
                id: el.id || '',
                isZoom: el.classList.contains('zoom-group'),
            }));
            const themeBtn = document.getElementById('btn-theme');
            const themeStyle = themeBtn ? getComputedStyle(themeBtn) : null;
            const themeRect = themeBtn ? themeBtn.getBoundingClientRect() : null;
            const zoomEl = right.querySelector('.zoom-group');
            const zoomRight = zoomEl ? zoomEl.getBoundingClientRect().right : null;
            return {
                ok: true,
                hasSave: Boolean(tb.querySelector('#btn-save')),
                leftChildren,
                rightChildren,
                hasCommands: Boolean(left.querySelector('#btn-menu-commands')),
                hasAbout: Boolean(left.querySelector('#btn-menu-about')),
                hasTheme: Boolean(themeBtn),
                themeJustify: themeStyle ? themeStyle.justifyContent : '',
                themeWidth: themeRect ? themeRect.width : 0,
                zoomRight,
            };
        }"""
    )
    assert info["ok"], info.get("reason", "toolbar check failed")
    assert info["hasCommands"], "missing #btn-menu-commands in left toolbar group"
    assert info["hasAbout"], "missing #btn-menu-about in left toolbar group"
    if expect_save_absent:
        assert not info["hasSave"], "unexpected #btn-save inside #toolbar"

    left = info["leftChildren"]
    if expect_standard_actions:
        std_indices = []
        for slot in ("reload", "sidebar", "find"):
            matches = [idx for idx, ch in enumerate(left) if ch["slot"] == slot]
            assert len(matches) == 1, f"expected exactly 1 standard slot {slot!r}, got {matches}"
            idx = matches[0]
            ch = left[idx]
            assert ch["hasSvg"], f"standard slot {slot!r} missing SVG icon"
            assert not ch["hasSpan"] and ch["text"] == "", f"standard slot {slot!r} must be icon-only, got {ch!r}"
            assert ch["ariaLabel"] and ch["title"], f"standard slot {slot!r} missing aria-label or title: {ch!r}"
            std_indices.append(idx)
        assert std_indices == sorted(std_indices), f"standard slots out of order: {std_indices}"
        assert std_indices[0] > 0 and left[std_indices[0] - 1]["isSep"], (
            f"expected .tb-sep immediately before reload slot, got {left[:std_indices[0] + 1]}"
        )
        last_std_idx = std_indices[-1]
    else:
        last_std_idx = -1

    if expect_secondary_ids:
        sec_indices = []
        for sid in expect_secondary_ids:
            matches = [idx for idx, ch in enumerate(left) if ch["id"] == sid]
            assert len(matches) == 1, f"expected secondary action #{sid} in left toolbar group, got {matches}"
            sec_indices.append(matches[0])
        assert sec_indices == sorted(sec_indices), f"secondary actions out of order: {sec_indices}"
        if expect_standard_actions:
            assert sec_indices[0] > last_std_idx, (
                f"secondary actions must appear after standard slots: {sec_indices} vs {last_std_idx}"
            )
            assert left[sec_indices[0] - 1]["isSep"], (
                f"expected .tb-sep immediately before secondary actions, got {left[last_std_idx:sec_indices[0] + 1]}"
            )

    right = info["rightChildren"]
    theme_idx = next((idx for idx, ch in enumerate(right) if ch["id"] == "btn-theme"), -1)
    pin_idx = next((idx for idx, ch in enumerate(right) if ch["id"] == "btn-pin"), -1)
    assert theme_idx >= 0, "missing #btn-theme in right toolbar group"
    assert pin_idx > theme_idx, "expected #btn-pin after #btn-theme in right toolbar group"
    if expect_zoom:
        zoom_idx = next((idx for idx, ch in enumerate(right) if ch["isZoom"]), -1)
        assert zoom_idx >= 0, "missing .zoom-group in right toolbar group"
        assert zoom_idx < theme_idx, "expected .zoom-group before #btn-theme in right toolbar group"

    assert info["themeJustify"] == "center", f"expected #btn-theme justify-content: center, got {info['themeJustify']!r}"
    assert info["themeWidth"] >= 83.5, f"expected #btn-theme width >= 83.5px, got {info['themeWidth']}"

    if expect_zoom and info["zoomRight"] is not None:
        baseline_right = float(info["zoomRight"])
        for step in range(3):
            page.click("#btn-theme")
            page.wait_for_timeout(30)
            cur_right = page.evaluate(
                "() => { const z = document.querySelector('#toolbar .zoom-group'); return z ? z.getBoundingClientRect().right : null; }"
            )
            assert cur_right is not None, ".zoom-group disappeared after theme cycle"
            drift = abs(float(cur_right) - baseline_right)
            assert drift <= 1.0, f".zoom-group shifted by {drift:.2f}px on theme cycle step {step + 1}"


# ---------------------------------------------------------------------------
# Self-Test (stdlib only; runs in plain python3 -I)
# ---------------------------------------------------------------------------


def run_self_test() -> None:
    class SelfTests(unittest.TestCase):
        def test_standard_toolbar_assertion_exported(self) -> None:
            self.assertTrue(callable(assert_standard_toolbar))

        def test_canonical_constants(self) -> None:
            self.assertEqual(len(CANONICAL_66_LOCALES), 66)
            self.assertEqual(CANONICAL_66_LOCALES[0], "en-US")
            self.assertEqual(len(set(CANONICAL_66_LOCALES)), 66)
            self.assertIn("ur", RTL_LOCALES)
            self.assertNotIn("ru", CANONICAL_66_LOCALES)
            self.assertNotIn("he", CANONICAL_66_LOCALES)
            self.assertEqual(len(SPARSE_DELTA_LOCALES), 7)
            self.assertEqual(len(BUILTIN_12_THEMES), 12)
            self.assertEqual(BUILTIN_12_THEMES[0], "default")

        def test_raw_key_leak_detector(self) -> None:
            leaks = find_raw_i18n_leaks(
                [
                    "Hello world",
                    "Missing common.prefs.title here",
                    "Bad caelmark.alert.note label",
                    "Visit https://example.com/common.foo.bar",
                    "Open common.config.json",
                ],
                prefixes=("common", "caelmark"),
            )
            self.assertEqual(leaks, ["common.prefs.title", "caelmark.alert.note"])

        def test_bidi_detector(self) -> None:
            self.assertFalse(has_forbidden_bidi("مرحبا بالعالم"))
            self.assertFalse(has_forbidden_bidi("abc\u200fdef"))
            self.assertTrue(has_forbidden_bidi("bad\u202efile.txt"))
            self.assertTrue(has_forbidden_bidi("bad\u2066name"))

        def test_locale_loading_and_fallback_chain_with_cycle_guard(self) -> None:
            with tempfile.TemporaryDirectory() as td:
                d = Path(td)
                (d / "en-US.json").write_text(
                    json.dumps(
                        {
                            "_meta": {"code": "en-US", "name": "English (US)", "nativeName": "English (US)", "dir": "ltr", "fallback": None},
                            "strings": {"a.b": "base", "c.d": "base-cd"},
                        }
                    ),
                    encoding="utf-8",
                )
                (d / "en-GB.json").write_text(
                    json.dumps(
                        {
                            "_meta": {"code": "en-GB", "name": "English (UK)", "nativeName": "English (UK)", "dir": "ltr", "fallback": "en-US"},
                            "strings": {"a.b": "uk-colour"},
                        }
                    ),
                    encoding="utf-8",
                )
                (d / "en-AU.json").write_text(
                    json.dumps(
                        {
                            "_meta": {"code": "en-AU", "name": "English (AU)", "nativeName": "English (AU)", "dir": "ltr", "fallback": "en-GB"},
                            "strings": {},
                        }
                    ),
                    encoding="utf-8",
                )
                (d / "cyc-A.json").write_text(
                    json.dumps(
                        {
                            "_meta": {"code": "cyc-A", "name": "A", "nativeName": "A", "dir": "ltr", "fallback": "cyc-B"},
                            "strings": {"a.b": "from-a"},
                        }
                    ),
                    encoding="utf-8",
                )
                (d / "cyc-B.json").write_text(
                    json.dumps(
                        {
                            "_meta": {"code": "cyc-B", "name": "B", "nativeName": "B", "dir": "ltr", "fallback": "cyc-A"},
                            "strings": {"c.d": "from-b"},
                        }
                    ),
                    encoding="utf-8",
                )
                meta, raw = load_locales_from_dir(d)
                self.assertEqual(meta[0]["code"], "en-US")
                merged_au = merge_locale_chain(meta, raw, "en-AU")
                self.assertEqual(merged_au, {"a.b": "uk-colour", "c.d": "base-cd"})
                merged_cyc = merge_locale_chain(meta, raw, "cyc-A")
                self.assertEqual(merged_cyc, {"a.b": "from-a", "c.d": "from-b"})

        def test_local_asset_server_headers_and_traversal_blocking(self) -> None:
            with tempfile.TemporaryDirectory() as outer_td:
                outer = Path(outer_td)
                secret = outer / "secret.txt"
                secret.write_text("top-secret", encoding="utf-8")
                root = outer / "site"
                root.mkdir()
                (root / "index.html").write_text("<!doctype html><p>ok</p>", encoding="utf-8")
                (root / "font.woff2").write_bytes(b"wOF2test")

                # Symlink escape check when OS permits symlink creation.
                link_created = False
                link_path = root / "escape.txt"
                try:
                    link_path.symlink_to(secret)
                    link_created = True
                except OSError:
                    pass

                csp = "default-src 'none'; script-src 'nonce-abc'"
                with LocalAssetServer(root, html_csp=csp) as srv:
                    with urllib.request.urlopen(f"{srv.base_url}/") as resp:
                        self.assertEqual(resp.status, 200)
                        self.assertEqual(resp.headers.get("Content-Security-Policy"), csp)
                        self.assertEqual(resp.headers.get("X-Content-Type-Options"), "nosniff")
                        self.assertEqual(resp.headers.get("Cache-Control"), "no-store")
                    with urllib.request.urlopen(f"{srv.base_url}/font.woff2") as resp:
                        self.assertEqual(resp.headers.get("Content-Type"), "font/woff2")

                    # Raw path traversal via socket (urllib normalizes ..).
                    with socket.create_connection(("127.0.0.1", srv.port), timeout=5) as sock:
                        sock.sendall(b"GET /../secret.txt HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                        raw_resp = sock.recv(4096)
                    self.assertIn(b"404", raw_resp.splitlines()[0])

                    if link_created:
                        try:
                            urllib.request.urlopen(f"{srv.base_url}/escape.txt")
                            self.fail("symlink escape should return 404")
                        except urllib.error.HTTPError as exc:
                            self.assertEqual(exc.code, 404)

    suite = unittest.defaultTestLoader.loadTestsFromTestCase(SelfTests)
    res = unittest.TextTestRunner(verbosity=0).run(suite)
    if not res.wasSuccessful():
        raise SystemExit(1)
    print("cael_ui_conformance.py self-test: PASS")


def main(argv: list[str]) -> int:
    if "--self-test" in argv:
        run_self_test()
        return 0
    print(__doc__ or "")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
