# Changelog

All notable changes to CaelCsv will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Initial Wave 0 repository baseline (`README.md`, `LICENSE`, `SECURITY.md`, `.gitignore`, `.editorconfig`, `.gitattributes`, `.cargo/config.toml.example`, `scripts/setup-local.ps1`, `.githooks/*`, `.github/dependabot.yml`, and `.github/workflows/ci.yml`).
- Rounded-squircle violet data-grid icon generator (`scripts/build-icon-source.ps1`, `scripts/generate-icon.ps1`) and generated icon assets (`assets/icon-source.png`, `assets/icon.ico`, `assets/icon_64.rgba`, `assets/icon-512.png`, `assets/icon-256.png`, `assets/icon-128.png`).
- Deterministic synthetic and hostile CSV fixture generator (`scripts/generate-fixtures.ps1`) producing a 500,000-row table and hostile CRLF/BOM/quoting, formula-injection, BiDi/XSS, and malformed/invalid-UTF-8 fixtures into gitignored `fixtures/generated/`.
