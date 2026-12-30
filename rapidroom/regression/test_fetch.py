"""The corpus download: our copy first, the source second, the pinned hash always."""
import hashlib
from pathlib import Path
import tempfile
import unittest
from unittest import mock

import baseline

GOOD = b"raw"
ENTRY = {"file": "a.ARW", "url": "https://source.example/a", "sha256": hashlib.sha256(GOOD).hexdigest()}


class DownloadTests(unittest.TestCase):
    def fetch(self, answers):
        """answers: what each address sends in turn (None = curl fails)."""
        asked = []

        def curl(cmd):
            asked.append(cmd[-1])
            body = answers[len(asked) - 1]
            if body is not None:
                Path(cmd[cmd.index("-o") + 1]).write_bytes(body)
            return mock.Mock(returncode=0 if body is not None else 28)

        with tempfile.TemporaryDirectory() as d, mock.patch.object(baseline.subprocess, "run", curl):
            dest = Path(d) / "a.ARW"
            ok = baseline.download(ENTRY, str(dest))
            left = {p.name: p.read_bytes() for p in Path(d).iterdir()}
        return ok, asked, left

    def test_our_copy_is_enough(self):
        self.assertEqual(self.fetch([GOOD]), (True, [baseline.MIRROR + "a.ARW"], {"a.ARW": GOOD}))

    def test_source_is_asked_when_our_copy_fails_or_is_wrong(self):
        for first in (None, b"other"):
            with self.subTest(first=first):
                ok, asked, left = self.fetch([first, GOOD])
                self.assertEqual((ok, asked[1], left), (True, ENTRY["url"], {"a.ARW": GOOD}))

    def test_nothing_is_left_when_no_address_delivers(self):
        ok, asked, left = self.fetch([None, b"other"])
        self.assertEqual((ok, len(asked), left), (False, 2, {}))


if __name__ == "__main__":
    unittest.main()
