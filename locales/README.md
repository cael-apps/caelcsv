# Built-In Locales & Translation Disclosure

This directory contains the offline-first built-in translation catalogs (`*.json`) compiled into CaelCSV. Build scripts, runtime loaders, and CI checks strictly filter to `*.json`, so this `README.md` is documentation only and is never bundled as a locale.

## Translation Provenance

- **`en-US` and English regional variants (`en-GB`, `en-CA`, `en-AU`)** are maintained directly.
- **All non-English built-in catalogs** were initially AI-translated and passed automated structural validation (placeholder parity, CLDR plural categories, RTL/BiDi safety, disallowed-HTML checks, and do-not-translate technical terminology).

Because automated checks cannot catch every idiom, tone nuance, or domain-specific convention, native-speaker corrections and refinements are warmly welcome.

## Contributing Fixes

- **App-specific strings (`caelcsv.*`):** Open a GitHub Issue or pull request editing `locales/<tag>.json` in this repository.
- **Shared UI strings (`common.*`):** Shared menus, Preferences, About dialog, Command Palette, and accessibility labels live in [`cael-apps/cael-kit`](https://github.com/cael-apps/cael-kit) under `crates/cael-core/locales/<tag>.json`.

## Immediate Local Override (No Rebuild Needed)

You can test or use your own corrections immediately:

1. Open **Preferences → Language → Export Current Locale…** (or **Export Translation Template…** for English).
2. Edit the exported `<tag>.json` file with your changes.
3. Save it into your user or publisher-wide shared drop-in folder:
   - **Windows (app-specific):** `%APPDATA%\Cael\CaelCSV\locales\<tag>.json`
   - **Windows (shared):** `%APPDATA%\Cael\locales\<tag>.json`
   - **Linux (app-specific):** `~/.config/cael/caelcsv/locales/<tag>.json`
   - **Linux (shared):** `~/.config/cael/locales/<tag>.json`
4. Click **Reload Locales** in **Preferences → Language**.

Drop-in files take precedence over built-in catalogs and are validated against the safety limits in the [CaelApps Localization Guideline](https://github.com/cael-apps/.github/blob/main/guidelines/localization.md).

## Contributor Checklist

Before submitting a catalog change:

- Keep all `{placeholder}` names intact (escape literal braces as `{{` and `}}`).
- Preserve the required CLDR plural category keys for the language (`zero`, `one`, `two`, `few`, `many`, `other`) and include `other`.
- Leave do-not-translate terms verbatim (product names, formats, encodings, tooling, theme proper names, and fonts listed in the [Localization Guideline](https://github.com/cael-apps/.github/blob/main/guidelines/localization.md#4-do-not-translate-technical-glossary)).
- Do not include HTML/XML tags or Unicode BiDi override/isolate controls (`U+202A`–`U+202E`, `U+2066`–`U+2069`).
- Save as UTF-8 without BOM and validate locally:

```bash
python3 -I scripts/ci/check_locales.py --strict locales/
```
