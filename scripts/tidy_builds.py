"""Clear old builds out of the build folder, `target`.

    python scripts/tidy_builds.py            clears old dev/release builds
    python scripts/tidy_builds.py --release  also clears release intermediates
    python scripts/tidy_builds.py --look     only says what it would clear
    python scripts/tidy_builds.py --test     runs the built-in self-tests

Cargo makes a new folder for a program or a library whenever what it is made from
has changed, and never removes the old one. After a day of work that is tens of
gigabytes. This keeps the newest two of each dev artifact and incremental cache,
and the newest one of each release artifact (`--release` clears all release
intermediates under `build`/`incremental` while keeping top-level release
binaries intact, and keeps only the newest one dev artifact per package).

What it clears, Cargo makes again if it is ever needed. It goes only into the
folders `build` and `incremental` that Cargo fills, including named targets such
as `target/<triple>/<profile>`. Whatever else is in `target` stays, such as
`target/try-*` trial folders and `target/tmp`. `cargo clean` would take those too.

Do not run this while a build is active on Linux, because Linux allows renaming a
folder that still has open files. On Windows, renaming an in-use folder fails, so
an active build is left whole.
"""

import os
import re
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

KEEP = 2
KEEP_RELEASE = 1
KEEP_POST_RELEASE = 1
TARGET = Path(__file__).resolve().parent.parent / "target"


def size_and_time(folder):
    """How many bytes a folder holds, and when something in it was last written."""
    try:
        newest = folder.stat(follow_symlinks=False).st_mtime
    except OSError:
        return 0, 0
    if folder.is_symlink():
        return 0, newest
    size = 0
    for file in folder.rglob("*"):
        if file.is_symlink():
            continue
        try:
            facts = file.stat(follow_symlinks=False)
        except OSError:
            continue
        if file.is_file():
            size += facts.st_size
        newest = max(newest, facts.st_mtime)
    return size, newest


def builds(profile):
    """Each folder Cargo made for this profile, with the name of what it is for."""
    # build/<package>/<hash>/out/<name>-<hash>.exe, and the like. Two folders are
    # for the same thing if they differ in nothing but the hash.
    for folder in profile.glob("build/*/*"):
        if (
            not folder.is_dir()
            or folder.is_symlink()
            or folder.parent.is_symlink()
            or folder.name == "out"
            or folder.name.endswith(".old")
        ):
            continue
        made = {
            re.sub(rf"-?{re.escape(folder.name)}", "", one.name)
            for one in folder.glob("out/*")
        }
        made = sorted(name for name in made if not name.endswith(".o"))
        yield (folder.parent.name, *made), folder
    # incremental/<name>-<hash>
    for folder in profile.glob("incremental/*"):
        if (
            not folder.is_dir()
            or folder.is_symlink()
            or folder.name.endswith(".old")
        ):
            continue
        base = folder.name.rpartition("-")[0] or folder.name
        yield ("incremental", base), folder


def profile_dirs(target):
    """Profile directories under `target` containing Cargo `build` or `incremental` folders."""
    profiles = set()
    for name in ("build", "incremental"):
        for pattern in (f"*/{name}", f"*/*/{name}"):
            for found in target.glob(pattern):
                if not found.is_dir() or found.is_symlink():
                    continue
                rel = found.relative_to(target)
                if not rel.parts:
                    continue
                first = rel.parts[0]
                if first.startswith("try") or first == "tmp":
                    continue
                if any(
                    target.joinpath(*rel.parts[:i]).is_symlink()
                    for i in range(1, len(rel.parts) + 1)
                ):
                    continue
                profiles.add(found.parent)
    return sorted(profiles)


def remove(folder):
    """Take a folder away whole, or leave it whole if a program is using it."""
    aside = folder.with_name(folder.name + ".old")
    try:
        # Windows does not rename a folder that has an open file in it.
        folder.rename(aside)
    except OSError:
        return False
    shutil.rmtree(aside, ignore_errors=True)
    return True


def tidy(target, only_look=False, release_cleanup=False):
    """Clear old build and incremental folders under `target`, returning counts and sizes."""
    if not (target / "CACHEDIR.TAG").is_file():
        sys.exit(f"{target} is not a build folder of Cargo's.")
    kept = cleared = 0
    kept_size = cleared_size = 0
    for profile in profile_dirs(target):
        if release_cleanup:
            keep = 0 if profile.name == "release" else KEEP_POST_RELEASE
        else:
            keep = KEEP_RELEASE if profile.name == "release" else KEEP
        same = {}
        for what, folder in builds(profile):
            size, newest = size_and_time(folder)
            same.setdefault(what, []).append((newest, size, folder))
        for copies in same.values():
            copies.sort(key=lambda copy: copy[0], reverse=True)
            for place, (_, size, folder) in enumerate(copies):
                if place >= keep and (only_look or remove(folder)):
                    cleared, cleared_size = cleared + 1, cleared_size + size
                else:
                    kept, kept_size = kept + 1, kept_size + size
    return cleared, cleared_size, kept, kept_size


def main(only_look, release_cleanup=False, target=TARGET):
    cleared, cleared_size, kept, kept_size = tidy(
        target, only_look=only_look, release_cleanup=release_cleanup
    )
    said = "Would clear" if only_look else "Cleared"
    print(
        f"{said} {cleared} old folders, {cleared_size / 1e9:.1f} GB. "
        f"Kept {kept}, {kept_size / 1e9:.1f} GB."
    )


def _make_artifact(path, content, mtime):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content)
    os.utime(path, (mtime, mtime))
    os.utime(path.parent, (mtime, mtime))


class _TidyBuildsTests(unittest.TestCase):
    def _new_target(self, tmp):
        target = Path(tmp) / "target"
        target.mkdir()
        (target / "CACHEDIR.TAG").write_text("Signature: 8a477f597d28d172789f06886806bc55\n")
        return target

    def test_keeps_newest_two_per_artifact_and_incremental(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = self._new_target(tmp)
            profile = target / "debug"
            for i in range(5):
                h = f"hash{i:02d}"
                mtime = 1000 + i * 10
                _make_artifact(profile / "build" / "demo" / h / "out" / f"demo-{h}.exe", b"x" * 10, mtime)
                _make_artifact(profile / "build" / "demo" / h / "out" / f"demo-{h}.o", b"o", mtime)
                inc = profile / "incremental" / f"demo-{h}"
                _make_artifact(inc / "stamp", b"y" * 5, mtime)
            cleared, cleared_size, kept, kept_size = tidy(target, only_look=False)
            self.assertEqual(cleared, 6)
            self.assertEqual(cleared_size, 3 * 11 + 3 * 5)
            self.assertEqual(kept, 4)
            self.assertEqual(kept_size, 2 * 11 + 2 * 5)
            self.assertEqual(sorted(p.name for p in (profile / "build" / "demo").iterdir()),
                             ["hash03", "hash04"])
            self.assertEqual(sorted(p.name for p in (profile / "incremental").iterdir()),
                             ["demo-hash03", "demo-hash04"])

    def test_handles_named_target_profiles(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = self._new_target(tmp)
            for profile in (target / "debug", target / "x86_64-pc-windows-gnu" / "debug"):
                for i in range(4):
                    h = f"h{i}"
                    mtime = 2000 + i * 10
                    _make_artifact(profile / "build" / "app" / h / "out" / f"app-{h}.exe", b"a" * 8, mtime)
                    _make_artifact(profile / "incremental" / f"app-{h}" / "s", b"b" * 4, mtime)
            cleared, _, kept, _ = tidy(target, only_look=False)
            self.assertEqual(cleared, 8)
            self.assertEqual(kept, 8)
            for profile in (target / "debug", target / "x86_64-pc-windows-gnu" / "debug"):
                self.assertFalse((profile / "build" / "app" / "h1").exists())
                self.assertFalse((profile / "incremental" / "app-h1").exists())
                self.assertTrue((profile / "build" / "app" / "h3").exists())

    def test_look_only_reports_without_deleting(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = self._new_target(tmp)
            profile = target / "debug"
            for i in range(4):
                h = f"k{i}"
                _make_artifact(profile / "build" / "pkg" / h / "out" / f"pkg-{h}.exe", b"z" * 12, 3000 + i)
            cleared, cleared_size, kept, kept_size = tidy(target, only_look=True)
            self.assertEqual((cleared, cleared_size, kept, kept_size), (2, 24, 2, 24))
            self.assertEqual(len(list((profile / "build" / "pkg").iterdir())), 4)

    def test_leaves_try_tmp_and_other_folders_untouched(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = self._new_target(tmp)
            for i in range(6):
                h = f"t{i}"
                mtime = 4000 + i
                _make_artifact(target / "try-0.15.0" / "debug" / "build" / "pkg" / h / "out" / f"pkg-{h}.exe", b"x", mtime)
                _make_artifact(target / "tmp" / "build" / "pkg" / h / "out" / f"pkg-{h}.exe", b"x", mtime)
                _make_artifact(target / "pictures" / "build" / "pkg" / h / "out" / f"pkg-{h}.exe", b"x", mtime)
            # Only non-try/non-tmp top-level dirs matching */build are visited.
            self.assertEqual(profile_dirs(target), [target / "pictures"])
            self.assertEqual(len(list((target / "try-0.15.0" / "debug" / "build" / "pkg").iterdir())), 6)
            self.assertEqual(len(list((target / "tmp" / "build" / "pkg").iterdir())), 6)

    def test_refuses_without_cachedir_tag(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "target"
            target.mkdir()
            with self.assertRaises(SystemExit):
                tidy(target)

    def test_skips_pre_1_100_out_and_old_folders(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = self._new_target(tmp)
            profile = target / "debug"
            for i in range(5):
                _make_artifact(profile / "build" / f"legacy-{i}" / "out" / "gen.rs", b"r", 5000 + i)
                _make_artifact(profile / "build" / "pkg" / f"stale{i}.old" / "f", b"s", 5000 + i)
                _make_artifact(profile / "incremental" / f"inc{i}.old" / "f", b"s", 5000 + i)
            cleared, _, kept, _ = tidy(target, only_look=False)
            self.assertEqual((cleared, kept), (0, 0))
            self.assertEqual(len(list((profile / "build").glob("legacy-*/out"))), 5)
            self.assertEqual(len(list((profile / "build" / "pkg").glob("*.old"))), 5)
            self.assertEqual(len(list((profile / "incremental").glob("*.old"))), 5)

    def test_locked_folder_is_kept_and_counted_as_kept(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = self._new_target(tmp)
            profile = target / "debug"
            for i in range(5):
                h = f"l{i}"
                _make_artifact(profile / "build" / "pkg" / h / "out" / f"pkg-{h}.exe", b"q" * 7, 6000 + i)
            original_remove = globals()["remove"]
            globals()["remove"] = lambda folder: False
            try:
                cleared, cleared_size, kept, kept_size = tidy(target, only_look=False)
            finally:
                globals()["remove"] = original_remove
            self.assertEqual((cleared, cleared_size, kept, kept_size), (0, 0, 5, 35))
            self.assertTrue((profile / "build" / "pkg" / "l0").exists())

    def test_release_keeps_only_one_while_debug_keeps_two(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = self._new_target(tmp)
            for profile in (target / "release", target / "x86_64-pc-windows-gnu" / "release"):
                for i in range(3):
                    h = f"r{i}"
                    _make_artifact(profile / "build" / "app" / h / "out" / f"app-{h}.exe", b"r" * 10, 7000 + i)
            dbg = target / "debug"
            for i in range(5):
                h = f"d{i}"
                _make_artifact(dbg / "build" / "app" / h / "out" / f"app-{h}.exe", b"d" * 10, 8000 + i)
            cleared, cleared_size, kept, kept_size = tidy(target, only_look=False)
            self.assertEqual((cleared, cleared_size, kept, kept_size), (7, 70, 4, 40))
            for profile in (target / "release", target / "x86_64-pc-windows-gnu" / "release"):
                self.assertEqual(sorted(p.name for p in (profile / "build" / "app").iterdir()), ["r2"])
            self.assertEqual(sorted(p.name for p in (dbg / "build" / "app").iterdir()), ["d3", "d4"])

    def test_release_cleanup_prunes_release_intermediates_and_keeps_one_dev(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = self._new_target(tmp)
            rel = target / "release"
            _make_artifact(rel / "app.exe", b"final-bin", 9000)
            for i in range(2):
                h = f"r{i}"
                _make_artifact(rel / "build" / "app" / h / "out" / f"app-{h}.exe", b"r" * 10, 7000 + i)
            dbg = target / "debug"
            for i in range(3):
                h = f"d{i}"
                _make_artifact(dbg / "build" / "app" / h / "out" / f"app-{h}.exe", b"d" * 10, 8000 + i)
            cleared, cleared_size, kept, kept_size = tidy(target, only_look=False, release_cleanup=True)
            self.assertEqual((cleared, cleared_size, kept, kept_size), (4, 40, 1, 10))
            self.assertTrue((rel / "app.exe").is_file())
            self.assertEqual(list((rel / "build" / "app").iterdir()), [])
            self.assertEqual(sorted(p.name for p in (dbg / "build" / "app").iterdir()), ["d2"])


def run_self_tests():
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(_TidyBuildsTests)
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    sys.exit(0 if result.wasSuccessful() else 1)


if __name__ == "__main__":
    args = sys.argv[1:]
    if args == ["--test"]:
        run_self_tests()
    elif args not in ([], ["--look"], ["--release"], ["--release", "--look"], ["--look", "--release"]):
        sys.exit(__doc__)
    else:
        main(only_look="--look" in args, release_cleanup="--release" in args)
