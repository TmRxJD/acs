"""Real Hermes imports and native sidecar I/O, confined to temporary profiles."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextvars import copy_context
from functools import partial
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from agent.runtime_cwd import set_session_cwd
from hermes_constants import set_hermes_home_override, reset_hermes_home_override

spec = importlib.util.spec_from_file_location("acs_connection_plugin", Path(__file__).parent / "acs" / "__init__.py")
plugin = importlib.util.module_from_spec(spec)
spec.loader.exec_module(plugin)


class ConnectionTests(unittest.TestCase):
    sidecar: Path

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="acs-hermes-connection-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.workspace = self.root / "workspace"
        self.workspace.mkdir()
        cwd_token = set_session_cwd(str(self.workspace))
        self.addCleanup(cwd_token.var.reset, cwd_token)
        self.homes = [self.root / "profile-a", self.root / "profile-b"]
        for home in self.homes:
            home.mkdir()
        self.config(self.homes[0])

    def config(self, home):
        (home / "acs-memory.json").write_text(json.dumps({
            "sidecar_exe": str(self.sidecar), "workspace": str(self.workspace),
            "prefetch_bytes": 2048, "recall_bytes": 8192, "timeout_seconds": 5,
        }), encoding="utf-8")

    def provider(self, home, session):
        provider = plugin.ACSMemoryProvider()
        provider.initialize(session, hermes_home=str(home), agent_context="primary", cwd=str(self.workspace))
        self.addCleanup(provider.shutdown)
        return provider

    def test_context_scoped_availability_without_environment_override(self):
        provider = plugin.ACSMemoryProvider()
        with patch.dict(os.environ):
            os.environ.pop("HERMES_HOME", None)
            for home, expected in [(self.homes[0], True), (self.homes[1], False), (self.homes[0], True)]:
                token = set_hermes_home_override(home)
                try:
                    self.assertEqual(provider.is_available(), expected)
                finally:
                    reset_hermes_home_override(token)

    def test_profile_override_wins_over_environment_home(self):
        with patch.dict(os.environ, {"HERMES_HOME": str(self.homes[0])}):
            token = set_hermes_home_override(self.homes[1])
            try:
                self.assertFalse(plugin.ACSMemoryProvider().is_available())
                self.config(self.homes[1])
                self.assertTrue(plugin.ACSMemoryProvider().is_available())
            finally:
                reset_hermes_home_override(token)

    def test_real_roundtrip_preserves_profile_and_session_boundaries(self):
        self.config(self.homes[1])
        # Invoke through independent Hermes contexts, as the manager does for workers.
        import contextvars
        def run(home, session, note, foreign):
            set_session_cwd(str(self.workspace))
            token = set_hermes_home_override(home)
            try:
                provider = self.provider(home, session)
                before = provider.system_prompt_block()
                saved = json.loads(provider.handle_tool_call("acs_remember", {"note": note}, session_id=session))
                self.assertNotIn("error", saved)
                recalled = provider.prefetch("connection", session_id=session)
                self.assertIn(note, recalled)
                self.assertNotIn(foreign, recalled)
                self.assertEqual(provider.system_prompt_block(), before)
                mismatch = json.loads(provider.handle_tool_call("acs_recall", {"query": "connection"}, session_id="wrong-session"))
                self.assertIn("error", mismatch)
                provider.on_session_switch(session + "-resumed")
                self.assertIn(note, provider.prefetch("connection", session_id=session + "-resumed"))
            finally:
                reset_hermes_home_override(token)
        for home, session, note, foreign in [
            (self.homes[0], "agent-a", "connection fixture alpha", "connection fixture beta"),
            (self.homes[1], "agent-b", "connection fixture beta", "connection fixture alpha"),
            (self.homes[0], "agent-a", "connection fixture alpha", "connection fixture beta"),
        ]:
            contextvars.copy_context().run(run, home, session, note, foreign)

    def test_two_primary_agents_share_workspace_without_losing_notes(self):
        first = self.provider(self.homes[0], "agent-first")
        second = self.provider(self.homes[0], "agent-second")
        with ThreadPoolExecutor(max_workers=2) as executor:
            futures = [executor.submit(copy_context().run, partial(provider.handle_tool_call, "acs_remember", {"note": note}))
                       for provider, note in [(first, "connection concurrent one"), (second, "connection concurrent two")]]
            for future in futures:
                self.assertNotIn("error", json.loads(future.result()))
        recalled = json.loads(first.handle_tool_call("acs_recall", {"query": "connection", "budget_bytes": 8192}))
        self.assertNotIn("error", recalled)
        rendered = json.dumps(recalled)
        self.assertIn("connection concurrent one", rendered)
        self.assertIn("connection concurrent two", rendered)

    def test_nonprimary_write_guard_is_preserved(self):
        for context in ("subagent", "cron", "flush"):
            provider = plugin.ACSMemoryProvider()
            with self.assertRaises(ValueError):
                provider.initialize("guard-test", hermes_home=str(self.homes[0]), agent_context=context, cwd=str(self.workspace))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--sidecar", required=True, type=Path)
    args = parser.parse_args()
    ConnectionTests.sidecar = args.sidecar.resolve(strict=True)
    unittest.main(argv=[__file__], verbosity=2)
