#!/usr/bin/env python3
"""Tier 2 Playwright UI conformance harness for CaelCSV."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts" / "ci"))

import cael_ui_conformance as conf  # noqa: E402


def emit_shell(out_dir: Path) -> None:
    env = dict(os.environ)
    empty_cfg = out_dir.parent / f"{out_dir.name}-cfg"
    empty_cfg.mkdir(parents=True, exist_ok=True)
    env["APPDATA"] = str(empty_cfg)
    env["XDG_CONFIG_HOME"] = str(empty_cfg)
    subprocess.run(
        ["cargo", "run", "--quiet", "--example", "emit_ui_shell", "--", str(out_dir)],
        cwd=str(ROOT),
        env=env,
        check=True,
    )


def run_suite(shell_dir: Path) -> int:
    all_locales = json.loads((shell_dir / "all_locales.json").read_text(encoding="utf-8"))
    themes = json.loads((shell_dir / "themes.json").read_text(encoding="utf-8"))
    fixtures = json.loads((shell_dir / "fixtures.json").read_text(encoding="utf-8"))
    mock_js = (ROOT / "ui-test" / "mock.js").read_text(encoding="utf-8")

    init_data = (
        "window.__MOCK_LOCALES = " + json.dumps(all_locales, ensure_ascii=False) + ";\n"
        + "window.__MOCK_THEMES = " + json.dumps(themes, ensure_ascii=False) + ";\n"
        + "window.__MOCK_FIXTURE = " + json.dumps(fixtures, ensure_ascii=False) + ";\n"
    )

    with conf.LocalAssetServer(shell_dir) as srv:
        with conf.UiConformanceSession(
            "caelcsv",
            srv.base_url,
            viewport=(1280, 800),
            init_scripts=[init_data, mock_js],
        ) as sess:
            page = sess.page
            page.goto(f"{srv.base_url}/")
            sess.wait_js(page, "() => Boolean(window.CaelUI && window.CaelI18n && window.__MOCK)")

            sess.step("boot empty state, ready handshake, strict CSP, Atkinson fonts")
            sess.wait_js(page, "() => window.__MOCK.calls.some(c => c.action === 'ready')")
            assert page.locator("#empty-state").is_visible()
            assert page.locator("#table-shell").evaluate("el => el.classList.contains('hidden')")
            conf.assert_atkinson_fonts_loaded(page, ui_selector="#toolbar", expect_mono=False)
            conf.assert_standard_toolbar(
                page,
                expect_standard_actions=True,
                expect_zoom=True,
                expect_save_absent=True,
            )
            conf.assert_no_raw_i18n_leaks(page, extra_prefixes=("caelcsv",))

            sess.step("load CSV document into LTR virtualized grid and sync cell inspector")
            page.evaluate("() => window.__MOCK.loadDocument()")
            sess.wait_js(page, "() => !document.getElementById('table-shell').classList.contains('hidden')")
            sess.wait_js(page, "() => document.querySelectorAll('#table-body tr.csv-row').length === 5")
            assert page.locator("#cell-0-0").evaluate("el => el.classList.contains('cell-selected')")
            conf.assert_atkinson_fonts_loaded(page, ui_selector="#toolbar", mono_selector="#inspector-value", expect_mono=True)

            sess.step("formula-neutralization warning UI and Safe vs Raw copy IPC")
            page.click("#cell-0-2")  # =CMD|' /C calc'!A0
            sess.wait_js(page, "() => !document.getElementById('inspector-formula-badge').classList.contains('hidden')")
            page.click("#cell-1-2")  # leading whitespace +1+1 bypass
            assert not page.locator("#inspector-formula-badge").evaluate("el => el.classList.contains('hidden')")
            page.click("#cell-2-2")  # normal benign cell
            assert page.locator("#inspector-formula-badge").evaluate("el => el.classList.contains('hidden')")
            page.click("#cell-0-2")
            page.click("#btn-copy-cell-safe")
            sess.wait_js(page, "() => window.__MOCK.calls.some(c => c.action === 'copy_cell' && c.safe === true)")
            page.click("#btn-copy-cell-raw")
            sess.wait_js(page, "() => window.__MOCK.calls.some(c => c.action === 'copy_cell' && c.safe === false)")

            sess.step("column sort cycle (aria-sort) and filter bar debounce/clear")
            page.click("#col-hdr-1")
            sess.wait_js(page, "() => document.getElementById('col-hdr-1').closest('th').getAttribute('aria-sort') === 'ascending'")
            page.click("#col-hdr-1")
            sess.wait_js(page, "() => document.getElementById('col-hdr-1').closest('th').getAttribute('aria-sort') === 'descending'")
            page.click("#col-hdr-1")
            sess.wait_js(page, "() => !document.getElementById('col-hdr-1').closest('th').getAttribute('aria-sort')")
            page.keyboard.press("Control+f")
            sess.wait_js(page, "() => !document.getElementById('find-bar').classList.contains('hidden')")
            page.select_option("#filter-col", "0")
            page.fill("#find-input", "Alice")
            sess.wait_js(page, "() => (document.getElementById('find-count').textContent || '').includes('1 / 5')")
            page.click("#btn-filter-clear")
            sess.wait_js(page, "() => document.querySelectorAll('#table-body tr.csv-row').length === 5")

            sess.step("column profiler panel and Intl.NumberFormat stats")
            page.click("#btn-profile-toggle")
            sess.wait_js(page, "() => !document.getElementById('profile-panel').classList.contains('hidden')")
            sess.wait_js(page, "() => document.querySelectorAll('#profile-body .profile-col-card').length === 3")
            prof_en = page.locator("#profile-body").inner_text()
            assert "12,345" in prof_en or "98,765" in prof_en, prof_en

            sess.step("Preferences: alphabetical sort, globe icon, 66 locales, RTL/LTR grid isolation, plurals, themes, fonts")
            page.keyboard.press("Control+,")
            sess.wait_js(page, "() => !document.getElementById('prefs-modal').classList.contains('hidden')")
            conf.assert_prefs_categories_sorted(page)
            page.click('[data-prefs-tab="language"]')
            sess.wait_js(page, "() => Boolean(document.getElementById('pref-language-select'))")
            conf.assert_66_locale_selector(page)
            page.locator("#pref-language-select").focus()
            page.select_option("#pref-language-select", "ar")
            sess.wait_js(page, "() => document.documentElement.lang === 'ar' && document.documentElement.dir === 'rtl'")
            assert page.evaluate("() => document.activeElement && document.activeElement.id === 'pref-language-select'")
            conf.assert_prefs_categories_sorted(page)
            conf.assert_66_locale_selector(page)
            conf.assert_rtl_chrome_and_ltr_isolates(
                page,
                ltr_selectors=["#table-region", "#data-table", "#inspector-value"],
                expected_lang="ar",
            )
            page.select_option("#pref-language-select", "fa")
            sess.wait_js(page, "() => document.documentElement.lang === 'fa' && document.documentElement.dir === 'rtl'")
            conf.assert_prefs_categories_sorted(page)
            conf.assert_66_locale_selector(page)
            conf.assert_rtl_chrome_and_ltr_isolates(
                page,
                ltr_selectors=["#table-region", "#data-table", "#inspector-value"],
                expected_lang="fa",
            )
            page.select_option("#pref-language-select", "ur")
            sess.wait_js(page, "() => document.documentElement.lang === 'ur' && document.documentElement.dir === 'rtl'")
            conf.assert_prefs_categories_sorted(page)
            conf.assert_66_locale_selector(page)
            conf.assert_rtl_chrome_and_ltr_isolates(
                page,
                ltr_selectors=["#table-region", "#data-table", "#inspector-value"],
                expected_lang="ur",
            )

            def switch_locale(code: str) -> None:
                page.select_option("#pref-language-select", code)
                sess.wait_js(page, "(c) => document.documentElement.lang === c", arg=code)

            conf.assert_cldr_plurals(page, "caelcsv.count.rows", switch_locale)
            switch_locale("de-CH")
            conf.assert_prefs_categories_sorted(page)
            conf.assert_66_locale_selector(page)
            conf.assert_de_ch_zero_eszett(page, all_locales["de-CH"]["strings"])
            switch_locale("en-GB")
            assert page.evaluate("() => window.CaelI18n.t('caelcsv.prefs.color_theme')") == "Colour Theme"
            page.select_option("#pref-language-select", "system")
            sess.wait_js(page, "() => document.documentElement.lang === 'en-US' && document.documentElement.dir === 'ltr'")
            page.click('[data-prefs-tab="appearance"]')
            conf.assert_12_themes_and_localized_names(page, "#pref-color-theme", expect_localized_default_diff=False)
            page.evaluate("""() => {
                window.__MOCK.themeWarnings = [{ file: 'shared/bad\\u202E.css', message: 'Skipped.' }];
            }""")
            page.click("#btn-themes-reload")
            sess.wait_js(page, "() => document.getElementById('pref-themes-warnings').innerText.includes('shared/bad.css')")
            conf.assert_no_bidi_override_leaks(page)
            sess.wait_js(page, "() => Array.from(document.querySelectorAll('#pref-ui-font option')).some(o => o.value === 'Arial')")
            page.select_option("#pref-ui-font", "Arial")
            sess.wait_js(page, "() => document.documentElement.style.getPropertyValue('--ui-font').includes('Arial')")
            page.select_option("#pref-ui-font", "default")
            sess.wait_js(page, "() => document.documentElement.style.getPropertyValue('--ui-font') === ''")
            conf.assert_forced_colors_and_reduced_motion(page)
            page.keyboard.press("Escape")
            sess.wait_js(page, "() => document.getElementById('prefs-modal').classList.contains('hidden')")

            sess.step("About modal (v0.6.0) and Command Palette focus trap")
            page.click("#btn-menu-about")
            sess.wait_js(page, "() => !document.getElementById('about-modal').classList.contains('hidden')")
            assert "0.6.0" in page.locator("#about-modal").inner_text()
            page.keyboard.press("Escape")
            sess.wait_js(page, "() => document.getElementById('about-modal').classList.contains('hidden')")

            page.locator("#btn-menu-commands").focus()
            page.keyboard.press("Control+k")
            sess.wait_js(page, "() => !document.getElementById('palette-modal').classList.contains('hidden')")
            page.fill("#palette-input", "@tokyo")
            assert "Tokyo Night" in page.locator(".palette-item").first.inner_text()
            conf.assert_modal_a11y_and_focus_trap(
                page,
                "#palette-modal",
                "#workspace",
                trigger_selector="#btn-menu-commands",
                expected_role="dialog",
                press_escape_to_close=True,
            )

            conf.assert_no_raw_i18n_leaks(page, extra_prefixes=("caelcsv",))
            conf.assert_no_bidi_override_leaks(page)
            conf.assert_zero_errors(sess, page)

    print("CAELCSV TIER 2 UI CHECKS PASSED", flush=True)
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--shell-dir", type=Path, default=None)
    args = ap.parse_args()
    if args.shell_dir is not None:
        return run_suite(args.shell_dir)
    with tempfile.TemporaryDirectory(prefix="caelcsv-ui-shell-") as td:
        out = Path(td)
        emit_shell(out)
        return run_suite(out)


if __name__ == "__main__":
    sys.exit(main())
