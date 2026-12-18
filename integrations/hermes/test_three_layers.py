"""Real provider migration and layer transitions; synthetic temporary notes only."""
import argparse
import json
from pathlib import Path
import subprocess
import unittest

from test_connection import ConnectionTests


class ThreeLayerTests(ConnectionTests):
    legacy_sidecar: Path

    def test_kritic_reflections_share_the_provider_scope_without_raw_output(self):
        provider = self.provider(self.homes[0], "reflection-primary")
        operation = {"kind": "import_kritic", "provenance": {
            "origin": {"Repo": {"repository": "kritic", "revision": "review-1"}},
            "sequence": 1, "parents": [],
        }, "report": {
            "tool": "artifact_validate", "files": [], "commands": [{
                "command": "cargo test", "status": "fail", "exit_code": 1,
                "duration_ms": 10, "output_tail": "RAW_PRIVATE_COMPILER_OUTPUT",
            }], "missing_files": [], "deterministic_ok": False,
            "approval": False, "reasons": ["test failed"],
        }}
        imported = provider._call(operation)
        self.assertEqual(imported["result"]["kind"], "kritic_imported")
        self.assertEqual(provider._call(operation), imported)
        recalled = provider.prefetch("Kritic")
        self.assertIn("Imported Kritic", recalled)
        self.assertNotIn("RAW_PRIVATE_COMPILER_OUTPUT", recalled)
        self.config(self.homes[1])
        other = self.provider(self.homes[1], "reflection-other")
        self.assertNotIn("Imported Kritic", other.prefetch("Kritic"))

    def legacy_call(self, operation, session="legacy-session"):
        request = {"abi_version": 1, "host": {
            "profile_root": str(self.homes[0]), "workspace": str(self.workspace),
            "session_id": session, "agent_context": "primary",
        }, "operation": operation}
        result = subprocess.run([str(self.legacy_sidecar)], input=json.dumps(request).encode(),
                                capture_output=True, timeout=6, check=True)
        return json.loads(result.stdout)

    def test_real_legacy_migration_and_three_layer_provider_cycle(self):
        self.legacy_call({"kind": "remember", "note": "connection migrated alpha"})
        self.legacy_call({"kind": "remember", "note": "connection migrated beta"}, "legacy-two")
        sources = list((self.homes[0] / "acs-memory").rglob("memory.json"))
        self.assertEqual(len(sources), 1)
        source = sources[0]
        before_source = source.read_bytes()
        provider = self.provider(self.homes[0], "new-primary")
        imported = provider._call({"kind": "import_legacy", "source": str(source)})
        self.assertEqual(imported["result"]["imported"], 2)
        self.assertEqual(provider._call({"kind": "import_legacy", "source": str(source)}), imported)
        selected = provider._call({"kind": "select", "query": "connection", "budget_bytes": 8192})
        entries = selected["result"]["selection"]["bundle"]["retrieved"]
        self.assertEqual({entry["summary"] for entry in entries},
                         {"connection migrated alpha", "connection migrated beta"})
        node = next(entry["id"] for entry in entries if entry["summary"].endswith("alpha"))
        provider._call({"kind": "activate", "node": node, "relevance": 100})
        active = json.loads(provider.prefetch("connection"))["active"]
        self.assertIn(node, [entry["id"] for entry in active])
        cold = provider._call({"kind": "cool", "node": node})["result"]["archive"]
        recall = provider.handle_tool_call("acs_recall", {"query": "connection"})
        self.assertNotIn("connection migrated alpha", recall)
        self.assertIn("connection migrated beta", recall)
        provider._call({"kind": "reactivate", "archive": cold, "access": "Milestone", "relevance": 100})
        self.assertIn("connection migrated alpha", provider.prefetch("connection"))
        self.assertEqual(source.read_bytes(), before_source)
        legacy_selection = self.legacy_call({"kind": "select", "query": "connection", "budget_bytes": 8192})
        self.assertEqual(len(legacy_selection["result"]["selection"]["bundle"]["retrieved"]), 2)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--sidecar", required=True, type=Path)
    parser.add_argument("--legacy-sidecar", required=True, type=Path)
    args = parser.parse_args()
    ThreeLayerTests.sidecar = args.sidecar.resolve(strict=True)
    ThreeLayerTests.legacy_sidecar = args.legacy_sidecar.resolve(strict=True)
    # Run inherited connection checks against the new executable as well.
    unittest.main(argv=[__file__], defaultTest="ThreeLayerTests", verbosity=2)
