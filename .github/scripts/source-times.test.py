#!/usr/bin/env python3
"""Tests for source-times.py in a throwaway git repository. No network. Run by `cargo xtask ci` (see
xtask/src/validate_task.rs); run by hand: python3 .github/scripts/source-times.test.py
"""

import os
import subprocess
import sys
import tempfile
import unittest

SCRIPT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "source-times.py")
# Each run's checkout time, in ns; the odd tail shows that sub-second times survive.
RUN_1, RUN_2, RUN_3 = (1_700_000_000_123_456_789 + day * 86_400 * 10**9 for day in range(3))


class SourceTimes(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = os.path.join(temp.name, "repo")
        self.manifest = os.path.join(temp.name, "cache", "source-times.json")
        os.mkdir(self.root)
        self.git("init", "--quiet")
        self.write("a.rs", "a")
        self.write("migrations/0001.sql", "one")
        self.write("migrations/0002.sql", "two")
        self.write("other/b c.rs", "b")
        os.symlink("a.rs", os.path.join(self.root, "link"))

    def git(self, *args):
        # A hook's GIT_DIR would point these at the real repository.
        env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
        subprocess.run(["git", *args], cwd=self.root, env=env, check=True)

    def path(self, name):
        return os.path.join(self.root, name)

    def write(self, name, text):
        os.makedirs(os.path.dirname(self.path(name)), exist_ok=True)
        with open(self.path(name), "w", encoding="utf-8") as out:
            out.write(text)

    def run_script(self, command):
        env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
        return subprocess.run(
            [sys.executable, SCRIPT, command, self.manifest],
            cwd=self.root,
            env=env,
            check=True,
            stdout=subprocess.PIPE,
            text=True,
        ).stdout

    def checkout(self, time):
        """What a runner starts from: everything tracked and stamped with the checkout's time."""
        self.git("add", "--all")
        for folder, _, files in os.walk(self.root, topdown=False):
            if ".git" in folder.split(os.sep):
                continue
            for path in [os.path.join(folder, name) for name in files] + [folder]:
                os.utime(path, ns=(time, time), follow_symlinks=False)

    def release(self, time):
        """One run: checkout, restore, (build), save."""
        self.checkout(time)
        out = self.run_script("restore")
        self.run_script("save")
        return out

    def time(self, name):
        return os.lstat(self.path(name)).st_mtime_ns

    def assert_times(self, expected):
        self.assertEqual({name: self.time(name) for name in expected}, expected)

    def test_unchanged_files_keep_their_recorded_time(self):
        self.release(RUN_1)
        self.release(RUN_2)
        self.release(RUN_3)
        names = ["a.rs", "link", "migrations", "migrations/0001.sql", "other/b c.rs", "."]
        self.assert_times(dict.fromkeys(names, RUN_1))

    def test_changed_and_new_files_keep_the_checkout_time(self):
        self.release(RUN_1)
        self.write("a.rs", "changed")
        self.write("new.rs", "new")
        out = self.release(RUN_2)
        self.assert_times({"a.rs": RUN_2, "new.rs": RUN_2, "other/b c.rs": RUN_1})
        self.assertIn("  a.rs\n", out)
        # Two days on, the change is still dated to the run that first saw it.
        self.release(RUN_3)
        self.assert_times({"a.rs": RUN_2, "new.rs": RUN_2, "other/b c.rs": RUN_1})

    def test_content_changed_back_gets_a_new_time(self):
        self.release(RUN_1)
        self.write("a.rs", "changed")
        self.release(RUN_2)
        self.write("a.rs", "a")
        self.release(RUN_3)
        self.assert_times({"a.rs": RUN_3})

    def test_a_directory_is_newer_when_a_file_is_added_or_deleted(self):
        self.release(RUN_1)
        self.write("migrations/0003.sql", "three")
        self.release(RUN_2)
        self.assert_times({"migrations": RUN_2, "migrations/0001.sql": RUN_1, "other": RUN_1})
        os.remove(self.path("migrations/0001.sql"))
        self.release(RUN_3)
        self.assert_times({"migrations": RUN_3, "migrations/0002.sql": RUN_1, "other": RUN_1})

    def test_an_edit_leaves_the_directory_alone(self):
        self.release(RUN_1)
        self.write("migrations/0001.sql", "edited")
        self.release(RUN_2)
        self.assert_times({"migrations": RUN_1, "migrations/0001.sql": RUN_2})

    def test_a_retargeted_symlink_is_changed(self):
        self.release(RUN_1)
        os.remove(self.path("link"))
        os.symlink("other/b c.rs", self.path("link"))
        self.release(RUN_2)
        self.assert_times({"link": RUN_2, "a.rs": RUN_1})

    def test_a_missing_manifest_is_not_an_error(self):
        self.checkout(RUN_2)
        self.assertIn("no manifest", self.run_script("restore"))
        self.assert_times({"a.rs": RUN_2, "migrations": RUN_2})

    def test_an_unreadable_manifest_is_not_an_error(self):
        self.release(RUN_1)
        for text in ["", "{", "[]", "null", '{"version": 9, "entries": {}}',
                     '{"version": 1, "entries": {"a.rs": ["x"]}}',
                     '{"version": 1, "entries": {"a.rs": ["x", "y"]}}']:
            with self.subTest(text=text):
                with open(self.manifest, "w", encoding="utf-8") as out:
                    out.write(text)
                self.checkout(RUN_2)
                self.assertIn("cannot read", self.run_script("restore"))
                self.assert_times({"a.rs": RUN_2, "migrations": RUN_2})

    def test_a_tracked_file_missing_from_the_checkout_is_skipped(self):
        self.checkout(RUN_1)
        os.remove(self.path("a.rs"))
        self.run_script("save")
        self.run_script("restore")


if __name__ == "__main__":
    unittest.main()
