#!/usr/bin/env python3
"""Check whether this exact commit already has a green Forgejo CI run.

Usage:
  python3 -I scripts/ci/already_passed.py <job> >> "$GITHUB_ENV"
  python3 -I scripts/ci/already_passed.py --self-test

Prints ALREADY_PASSED=1 or ALREADY_PASSED=0 to stdout and the reason to stderr.
Always exits 0 so any uncertainty, network error, or auth issue safely runs the job.
Never prints the Forgejo token.
"""

from __future__ import annotations

import http.client
import http.server
import json
import os
import re
import sys
import threading
import unittest
import urllib.error
import urllib.request

HASH_RE = re.compile(r"^[0-9a-f]{40}(?:[0-9a-f]{24})?$")
RUN_INDEX_RE = re.compile(r"/actions/runs/(\d+)")


def connect(env: dict[str, str]):
    repo = (env.get("GITHUB_REPOSITORY") or "").strip()
    server = (env.get("GITHUB_SERVER_URL") or "").rstrip("/")
    api = (env.get("GITHUB_API_URL") or (f"{server}/api/v1" if server else "")).rstrip("/")
    token = (env.get("FORGEJO_TOKEN") or env.get("GITHUB_TOKEN") or "").strip()
    if not repo or not api.startswith("http"):
        return None, "GITHUB_REPOSITORY and GITHUB_API_URL (or GITHUB_SERVER_URL) are not set"
    if not token:
        return None, "no pipeline token in FORGEJO_TOKEN or GITHUB_TOKEN"

    def call(method: str, path: str):
        req = urllib.request.Request(f"{api}/repos/{repo}{path}", method=method)
        req.add_header("Authorization", f"token {token}")
        req.add_header("Accept", "application/json")
        try:
            with urllib.request.urlopen(req, timeout=30) as resp:
                data = resp.read()
                return resp.status, (json.loads(data) if data else None)
        except urllib.error.HTTPError as exc:
            return exc.code, exc.read().decode("utf-8", "replace")[:300]
        except urllib.error.URLError as exc:
            return 0, f"could not reach Forgejo: {exc.reason}"
        except (OSError, http.client.HTTPException) as exc:
            return 0, f"connection error: {exc}"

    return call, None


def green_run(call, sha: str):
    """Return (run_index_or_None, error_message_or_None)."""
    status, out = call("GET", f"/actions/runs?head_sha={sha}&limit=50")
    if status == 200:
        runs = [r for r in (out or {}).get("workflow_runs") or [] if r.get("commit_sha", sha) == sha]
        green = sorted(r.get("index_in_repo") or 0 for r in runs if r.get("status") == "success")
        return (green[0] if green else None), None
    if status == 0:
        return None, f"Forgejo did not answer ({out})"

    # Fallback when the job token cannot list /actions/runs: inspect commit status rows.
    rows = []
    for page in range(1, 11):
        again, out = call("GET", f"/commits/{sha}/statuses?limit=50&page={page}")
        if again != 200:
            return None, f"Forgejo refused /actions/runs (HTTP {status}) and /commits/statuses (HTTP {again})"
        batch = out or []
        rows.extend(batch)
        if len(batch) < 50:
            break
    rows.sort(key=lambda r: r.get("id") or 0)
    latest: dict[int, dict[str, str]] = {}
    for row in rows:
        match = RUN_INDEX_RE.search(row.get("target_url") or "")
        if match:
            latest.setdefault(int(match.group(1)), {})[row.get("context") or "?"] = row.get("status") or ""
    green = sorted(n for n, jobs in latest.items() if jobs and all(state == "success" for state in jobs.values()))
    return (green[0] if green else None), None


def answer(env: dict[str, str], job: str) -> tuple[int, str]:
    event_name = (env.get("GITHUB_EVENT_NAME") or "").strip()
    if event_name == "workflow_dispatch":
        return 0, "Manual workflow_dispatch run requested; running full job."
    sha = (env.get("GITHUB_SHA") or "").strip()
    if not HASH_RE.fullmatch(sha):
        return 0, "GITHUB_SHA does not name a commit; running full job."
    call, problem = connect(env)
    if problem:
        return 0, f"Cannot query Forgejo ({problem}); running full job."
    number, problem = green_run(call, sha)
    if problem:
        return 0, f"{problem}; running full job."
    if number is None:
        return 0, f"No prior green run found for {sha[:7]}; running full job."
    return 1, f"Run {number} already passed for commit {sha[:7]}; skipping job '{job}'."


def run_self_test() -> None:
    test_sha = "a" * 40
    test_token = "fake-token-9f2c-do-not-print"

    class FakeHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format, *args):  # noqa: A002
            return

        def do_GET(self):
            state = self.server.state
            auth = self.headers.get("Authorization")
            if auth != f"token {test_token}":
                self.send_response(401)
                self.end_headers()
                self.wfile.write(b"unauthorized")
                return
            if self.path.startswith("/api/v1/repos/o/r/actions/runs"):
                if state.get("runs_status", 200) != 200:
                    self.send_response(state["runs_status"])
                    self.end_headers()
                    self.wfile.write(b"forbidden")
                    return
                body = json.dumps({"workflow_runs": state["runs"]}).encode("utf-8")
            elif self.path.startswith("/api/v1/repos/o/r/commits/"):
                body = json.dumps(state["statuses"]).encode("utf-8")
            else:
                self.send_response(404)
                self.end_headers()
                return
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(body)

    class SelfTests(unittest.TestCase):
        def setUp(self):
            self.srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FakeHandler)
            self.srv.state = {"runs": [], "statuses": [], "runs_status": 200}
            threading.Thread(target=self.srv.serve_forever, daemon=True).start()
            self.api = f"http://127.0.0.1:{self.srv.server_address[1]}/api/v1"

        def tearDown(self):
            self.srv.shutdown()
            self.srv.server_close()

        def env(self, **overrides):
            base = {
                "GITHUB_API_URL": self.api,
                "GITHUB_REPOSITORY": "o/r",
                "GITHUB_SHA": test_sha,
                "GITHUB_EVENT_NAME": "push",
                "FORGEJO_TOKEN": test_token,
            }
            base.update(overrides)
            return {k: v for k, v in base.items() if v is not None}

        def test_green_run_skips(self):
            self.srv.state["runs"] = [
                {"index_in_repo": 12, "commit_sha": test_sha, "status": "success"},
                {"index_in_repo": 13, "commit_sha": test_sha, "status": "running"},
            ]
            passed, why = answer(self.env(), "linux")
            self.assertEqual(passed, 1)
            self.assertIn("Run 12", why)
            self.assertNotIn(test_token, why)

        def test_non_green_runs_do_not_skip(self):
            self.srv.state["runs"] = [
                {"index_in_repo": 1, "commit_sha": test_sha, "status": "running"},
                {"index_in_repo": 2, "commit_sha": test_sha, "status": "failure"},
                {"index_in_repo": 3, "commit_sha": test_sha, "status": "cancelled"},
            ]
            passed, _ = answer(self.env(), "linux")
            self.assertEqual(passed, 0)

        def test_workflow_dispatch_always_runs(self):
            self.srv.state["runs"] = [{"index_in_repo": 1, "commit_sha": test_sha, "status": "success"}]
            passed, why = answer(self.env(GITHUB_EVENT_NAME="workflow_dispatch"), "linux")
            self.assertEqual(passed, 0)
            self.assertIn("workflow_dispatch", why)

        def test_fallback_to_commit_statuses_on_403(self):
            self.srv.state["runs_status"] = 403
            self.srv.state["statuses"] = [
                {"id": 1, "context": "linux", "status": "pending", "target_url": "/o/r/actions/runs/5/jobs/0"},
                {"id": 2, "context": "linux", "status": "success", "target_url": "/o/r/actions/runs/5/jobs/0"},
                {"id": 3, "context": "audit", "status": "success", "target_url": "/o/r/actions/runs/5/jobs/1"},
            ]
            passed, why = answer(self.env(), "windows-wine")
            self.assertEqual(passed, 1)
            self.assertIn("Run 5", why)

        def test_auth_failure_runs_full_job_without_token_leak(self):
            passed, why = answer(self.env(FORGEJO_TOKEN="wrong-token"), "linux")
            self.assertEqual(passed, 0)
            self.assertNotIn("wrong-token", why)

        def test_missing_env_runs_full_job(self):
            passed, _ = answer(self.env(FORGEJO_TOKEN=None), "linux")
            self.assertEqual(passed, 0)
            passed, _ = answer(self.env(GITHUB_SHA=None), "linux")
            self.assertEqual(passed, 0)

    suite = unittest.defaultTestLoader.loadTestsFromTestCase(SelfTests)
    result = unittest.TextTestRunner(verbosity=0).run(suite)
    if not result.wasSuccessful():
        raise SystemExit(1)
    print("already_passed.py self-test: PASS")


def main(argv: list[str]) -> int:
    if "--self-test" in argv:
        run_self_test()
        return 0
    job = argv[0] if argv else ""
    try:
        passed, why = answer(dict(os.environ), job)
    except Exception as exc:
        passed, why = 0, f"Error checking prior runs ({type(exc).__name__}); running full job."
    token = (os.environ.get("FORGEJO_TOKEN") or os.environ.get("GITHUB_TOKEN") or "").strip()
    if token:
        why = why.replace(token, "***")
    print(why, file=sys.stderr)
    print(f"ALREADY_PASSED={passed}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
