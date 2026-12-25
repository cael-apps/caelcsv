# Security Policy

## Supported Versions

| Version | Supported |
| --- | --- |
| Unreleased (Wave 0 / 0.1.x) | Yes |

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately through GitHub Security Advisories:
https://github.com/cael-apps/caelcsv/security/advisories/new

Include a clear description of the issue, reproduction steps (or a sample CSV/TSV file), and the affected version.

## Security Architecture Summary

CaelCsv treats opened CSV and TSV files as untrusted input:
- Cell values and headers are strictly escaped against HTML/script breakout (`</script><script>`) and Unicode BiDi spoofing controls (`U+202E`, `U+2066`–`U+2069`).
- Formula-injection prefixes (`=`, `+`, `-`, `@`, `\t=`, `\r=`) are displayed literally and neutralized on export/copy.
- Every WebView render uses a strict per-render nonce Content Security Policy (`default-src 'none'; script-src 'nonce-...'; connect-src 'none'; frame-src 'none'; object-src 'none'`).
- UNC network shares, NTFS alternate data streams, symlink escapes, and raw device paths (`\\server\share\...`, `\\?\GLOBALROOT\...`, `\\.\...`) are blocked before filesystem canonicalization.
- Malformed CSV structures (unclosed quotes, ragged rows, invalid UTF-8 bytes) are handled with bounded reads and fail-safe parsing.
- Single-instance IPC restricts connections locally: Windows named pipes use `PIPE_REJECT_REMOTE_CLIENTS` and the current user's SID, while Linux Unix domain sockets are placed under `$XDG_RUNTIME_DIR` with `0600` permissions.
