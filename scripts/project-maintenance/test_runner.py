import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import repair
import runner


class MaintenanceTest(unittest.TestCase):
    @patch("runner.time.time", return_value=1000)
    @patch("runner.subprocess.run")
    def test_forgejo_credential_requires_exact_repository_and_short_expiry(self, fill, _now):
        url = "https://forge.example/example/synthetic"
        fields = dict(protocol="https", host="forge.example", path="example/synthetic",
                      password="sample", password_expiry_utc="1600")
        for change in ({}, {"host": "other.example"}, {"path": "example/other"},
                       {"protocol": "http"}, {"password_expiry_utc": "1000"},
                       {"password_expiry_utc": "1601"}, {"password_expiry_utc": ""}):
            output = "\n".join(f"{k}={v}" for k, v in {**fields, **change}.items())
            fill.return_value = subprocess.CompletedProcess([], 0, output)
            if change:
                with self.subTest(change=change), self.assertRaises(runner.Blocked):
                    runner.forgejo_credential(url)
            else:
                self.assertEqual(runner.forgejo_credential(url), "sample")
        self.assertIn("path=example/synthetic\n", fill.call_args.kwargs["input"])

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.repo = Path(self.tmp.name) / "repo"
        self.repo.mkdir()
        subprocess.run(["git", "init", "-q", str(self.repo)], check=True)
        runner.run(
            ["git", "remote", "add", "origin", "https://github.com/example/synthetic"],
            self.repo,
        )

    def test_cli_updates_the_pin_and_preserves_project_fields(self):
        manifest = self.repo / "navigator.yaml"
        manifest.write_text("version: '26.1.8' # pinned\nproject:\n  name: synthetic\n")
        workflow = self.repo / ".github/workflows/ci.yml"
        workflow.parent.mkdir(parents=True)
        workflow.write_text(
            "uses: neon-law/navigator/.github/workflows/project-gate.yml@26.1.8\n"
        )
        runner.update_pins(self.repo, "26.1.8", "26.1.9")
        self.assertEqual(
            manifest.read_text(),
            "version: '26.1.9' # pinned\nproject:\n  name: synthetic\n",
        )
        self.assertTrue(workflow.read_text().endswith("@26.1.9\n"))

    def test_debug_queue_can_apply_agent_authored_code_only_within_policy(self):
        code = self.repo / "src/example.ts"
        code.parent.mkdir()
        code.write_text("export const option = 'legacy';\n")
        runner.run(["git", "add", "src/example.ts"], self.repo)
        policy = Path(self.tmp.name) / "policy.json"
        policy.write_text(
            json.dumps({"https://github.com/example/synthetic": ["src/example.ts"]})
        )
        work = Path(self.tmp.name)
        (work / "release-notes").write_text("Use the current option in examples.")
        with patch.dict(
            os.environ, {"NAVIGATOR_MAINTENANCE_REPAIR_SOURCES": str(policy)}
        ):
            with patch.object(
                repair,
                "vertex_request",
                return_value={
                    "edits": [
                        {
                            "file": "src/example.ts",
                            "before": "'legacy'",
                            "after": "'current'",
                        }
                    ]
                },
            ):
                repair.repair_sources(self.repo, work, "26.1.9", ["Y001"])
            self.assertIn("'current'", code.read_text())
            with (
                patch.object(
                    repair,
                    "vertex_request",
                    return_value={
                        "edits": [{"file": "../outside", "before": "x", "after": "y"}]
                    },
                ),
                self.assertRaises(runner.Blocked),
            ):
                repair.repair_sources(self.repo, work, "26.1.9", [])
        self.assertFalse((work / "outside").exists())

    def test_external_symlink_cannot_enter_maintenance(self):
        (self.repo / "navigator.yaml").symlink_to(Path(self.tmp.name) / "outside")
        runner.run(["git", "add", "navigator.yaml"], self.repo)
        with self.assertRaises(runner.Blocked):
            runner.safe_tree(self.repo)

    def test_unpublished_or_candidate_tag_is_refused(self):
        for tag in ("latest", "26.1.9-rc.1", "26.1.9/other"):
            with self.assertRaises(runner.Blocked):
                runner.release_date(tag)

    def test_only_deployment_for_the_reviewed_merge_can_complete_delivery(self):
        head = "a" * 40
        report = {
            "merge_commit": head,
            "deployment": {"commit": head, "conclusion": "success"},
        }
        self.assertEqual(
            runner.delivery_commit("progress\n" + json.dumps(report)), head
        )
        for deployment in [
            None,
            {"commit": "b" * 40, "conclusion": "success"},
            {"commit": head, "conclusion": "failure"},
        ]:
            with self.assertRaises(runner.Blocked):
                runner.delivery_commit(json.dumps({**report, "deployment": deployment}))

    def test_delivery_reconciles_a_verified_lagging_mirror_and_replays_cleanly(self):
        for setting, value in [
            ("user.name", "Fixture"),
            ("user.email", "fixture@example.invalid"),
            ("commit.gpgsign", "false"),
        ]:
            runner.run(["git", "config", setting, value], self.repo)
        runner.run(["git", "switch", "-c", "fixture-main"], self.repo)
        manifest = self.repo / "navigator.yaml"
        manifest.write_text("version: 26.1.8\n")
        runner.run(["git", "add", "navigator.yaml"], self.repo)
        runner.run(["git", "commit", "-qm", "fixture base"], self.repo)
        base = runner.run(["git", "rev-parse", "HEAD"], self.repo)
        primary, mirror = [
            str(Path(self.tmp.name) / name) for name in ("primary.git", "mirror.git")
        ]
        for remote in (primary, mirror):
            runner.run(["git", "init", "--bare", remote])
            runner.run(["git", "push", remote, "HEAD:refs/heads/main"], self.repo)
        manifest.write_text("version: 26.1.9\n")
        runner.run(["git", "commit", "-qam", "fixture update"], self.repo)
        head = runner.run(["git", "rev-parse", "HEAD"], self.repo)
        runner.run(["git", "push", primary, "HEAD:refs/heads/main"], self.repo)
        with patch.object(runner, "verify_private_pair"):
            for _attempt in range(2):
                runner.finish_mirror(
                    {"base": base, "release": "26.1.9"},
                    self.repo,
                    primary,
                    mirror,
                    head,
                )
                self.assertEqual(runner.main_ref(mirror), head)
