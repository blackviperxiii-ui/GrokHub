from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import updater  # noqa: E402


class UpdaterUrlCheckTest(unittest.TestCase):
    def test_is_github_repo_url_rejects_evil_host_and_allows_github(self) -> None:
        self.assertFalse(updater.is_github_repo_url("https://evil.com/github.com/x"))
        self.assertFalse(updater.is_github_repo_url("https://github.com.evil.com/o/r"))
        self.assertTrue(updater.is_github_repo_url("https://github.com/o/r"))


if __name__ == "__main__":
    unittest.main()
