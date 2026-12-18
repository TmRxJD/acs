"""Boundary tests only: no frameworks, GPU allocation, downloads, or training."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile
import types
import unittest
from unittest.mock import Mock, patch

import training


def make_export(directory):
    manifest = {"schema_version": 1, "dataset_sha256": "a" * 64, "partitions": {},
                "questions_sha256": {}, "family_splits": {}}
    for split in training.PARTITIONS:
        rows = []
        for spec, (qid, context, content) in training.SPECS.items():
            q = {"instructions": f"Is {spec} positive?", "yes": "Positive case.", "no": "Negative case."}
            qhash = training.digest(json.dumps(q, separators=(",", ":")).encode())
            manifest["questions_sha256"][spec] = qhash
            family = f"{split}-{spec}"
            manifest["family_splits"][family] = split
            for label in (False, True):
                identity = f"{family}-{label}"
                text = f"fn {identity.replace('-', '_')}() {{}}"
                rows.append({"state": {context: "example.rs", content: text},
                             "questions": {qid: {"type": "noul", "instructions": q["instructions"],
                                                 "criteria": {"true": q["yes"], "false": q["no"]}, "label": label}},
                             "_meta": {"id": identity, "spec": spec, "split": split, "group_id": family,
                                       "source": f"repo-{split}", "source_path": f"{spec}.rs",
                                       "source_content_sha256": training.digest(text.encode()),
                                       "question_sha256": qhash, "evidence_sha256": "b" * 64, "record_sha256": "c" * 64}})
        blob = ("\n".join(json.dumps(r) for r in rows) + "\n").encode()
        (directory / f"{split}.jsonl").write_bytes(blob)
        manifest["partitions"][split] = {"records": 6, "positive": 3, "negative": 3,
                                        "sha256": training.digest(blob),
                                        "by_spec": {spec: {"positive": 1, "negative": 1} for spec in training.SPECS}}
    training.write_json(directory / "manifest.json", manifest)
    return manifest


def args_for(root):
    return argparse.Namespace(output=root / "run", upstream=root / "upstream", device="cuda",
                              weights_dtype="bf16", epochs=1, lr=2e-5, seed=0, max_state=2048,
                              smoke=True, minimum_per_outcome=20)


RUNTIME = {"checkpoint": "/local/init", "base": "Qwen/Qwen3.5-4B-Base", "base_revision": "a" * 40,
           "lora": 16, "head_dim": 256, "lora_targets": "all", "option_isolation": False,
           "special_embeddings": False}


class DatasetTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.manifest = make_export(self.root)

    def change_row(self, split, change):
        path = self.root / f"{split}.jsonl"
        rows = [json.loads(line) for line in path.read_text().splitlines()]
        change(rows[0])
        blob = ("\n".join(json.dumps(row) for row in rows) + "\n").encode()
        path.write_bytes(blob)
        self.manifest["partitions"][split]["sha256"] = training.digest(blob)
        training.write_json(self.root / "manifest.json", self.manifest)

    def test_sealed_test_is_never_opened_until_explicit_evaluation(self):
        (self.root / "test.jsonl").unlink()
        result = training.validate_export(self.root)
        self.assertEqual(set(result["blobs"]), {"train", "calibration", "development"})
        self.assertIn("unopened", result["sealed_test"])
        with self.assertRaises(FileNotFoundError):
            training.validate_export(self.root, open_test=True)

    def test_hash_tampering_fails_and_explicit_test_read_verifies_test_hash(self):
        with (self.root / "test.jsonl").open("ab") as stream:
            stream.write(b" ")
        training.validate_export(self.root)
        with self.assertRaisesRegex(training.TrainingError, "test: JSONL hash mismatch"):
            training.validate_export(self.root, open_test=True)
        with (self.root / "train.jsonl").open("ab") as stream:
            stream.write(b" ")
        with self.assertRaisesRegex(training.TrainingError, "train: JSONL hash mismatch"):
            training.validate_export(self.root)

    def test_test_assignment_cannot_be_forwarded_as_training(self):
        self.change_row("train", lambda row: row["_meta"].update(split="test"))
        with self.assertRaisesRegex(training.TrainingError, "assigned to another partition"):
            training.validate_export(self.root)

    def test_model_probability_and_question_drift_fail_even_with_new_file_hash(self):
        self.change_row("train", lambda row: row["questions"]["unfinished"].update(label=0.9))
        with self.assertRaisesRegex(training.TrainingError, "boolean noul"):
            training.validate_export(self.root)
        make_export(self.root)
        self.change_row("train", lambda row: row["questions"]["unfinished"].update(instructions="Changed?"))
        with self.assertRaisesRegex(training.TrainingError, "question hash mismatch"):
            training.validate_export(self.root)

    def test_sealed_manifest_requires_both_outcomes_per_spec(self):
        self.manifest["partitions"]["test"]["by_spec"]["completeness"]["negative"] = 0
        training.write_json(self.root / "manifest.json", self.manifest)
        with self.assertRaisesRegex(training.TrainingError, "test/completeness.*negative"):
            training.validate_export(self.root)

    def test_train_subprocess_receives_only_frozen_train_and_preserves_custom_head_flags(self):
        validated = training.validate_export(self.root)
        args = args_for(self.root)

        def fake_trainer(command, **kwargs):
            self.assertTrue(kwargs["check"])
            self.assertNotIn("stdout", kwargs)  # Inherit and stream real training output.
            self.assertEqual(command[:3], [training.sys.executable, "-m", "kev.train"])
            source = Path(command[command.index("--data") + 1])
            self.assertEqual(source.name, "train.jsonl")
            self.assertEqual(source.read_bytes(), validated["blobs"]["train"])
            self.assertFalse(any("test.jsonl" in value for value in command))
            self.assertEqual(command[command.index("--init_from") + 1], RUNTIME["checkpoint"])
            self.assertEqual(command[command.index("--head_dim") + 1], "256")
            self.assertEqual(command[command.index("--max_steps") + 1], "1")
            self.assertEqual(kwargs["env"]["HF_HUB_OFFLINE"], "1")
            output = Path(command[command.index("--out") + 1])
            output.mkdir()
            for name in ("head.pt", "adapter_config.json", "adapter_model.safetensors"):
                (output / name).write_bytes(b"test artifact")

        runner = Mock(side_effect=fake_trainer)
        report = training.run_training(args, validated, RUNTIME, {}, runner)
        self.assertEqual(report["status"], "trained")
        self.assertFalse(report["release_approved"])
        self.assertTrue(report["smoke_only"])
        self.assertEqual(set((args.output / "data").iterdir()), {args.output / "data" / "train.jsonl"})
        with self.assertRaisesRegex(training.TrainingError, "output already exists"):
            training.run_training(args, validated, RUNTIME, {}, runner)
        self.assertEqual(runner.call_count, 1)

    def test_trainer_failure_is_preserved_without_claiming_a_model(self):
        args = args_for(self.root)
        runner = Mock(side_effect=subprocess.CalledProcessError(7, ["trainer"]))
        with self.assertRaises(subprocess.CalledProcessError):
            training.run_training(args, training.validate_export(self.root), RUNTIME, {}, runner)
        report = json.loads((args.output / "run.json").read_text())
        self.assertEqual(report["status"], "failed")
        self.assertIn("exit status 7", report["error"])
        self.assertNotIn("output_sha256", report)

    def test_evaluation_preserves_explicit_context_and_bf16_checkpoint_dtype(self):
        validated = training.validate_export(self.root)
        args = args_for(self.root)
        args.partition = "development"
        args.weights_dtype = "fp32"
        runtime = {**RUNTIME, "checkpoint_weights_dtype": "bf16",
                   "context": {"max_state": 2048, "max_branch": 2688, "max_packed": 3712}}
        options, predictor = Mock(), Mock()
        evaluator = Mock(return_value=({"coverage": {"evaluated_records": 6, "rejected_records": 0, "truncated_records": 0}}, []))
        modules = {"kev": types.ModuleType("kev"),
                   "kev.benchmark": types.SimpleNamespace(evaluate_records=evaluator),
                   "kev.checkpoint": types.SimpleNamespace(LoadOptions=options),
                   "kev.data": types.SimpleNamespace(load_records=Mock(return_value=validated["records"]["development"])),
                   "kev.predictors": types.SimpleNamespace(LocalPredictor=predictor),
                   "torch": types.SimpleNamespace(bfloat16="bf16", float32="fp32")}
        with patch.dict(training.sys.modules, modules):
            report = training.run_evaluation(args, validated, runtime, {})
        self.assertEqual(predictor.call_args.kwargs["context"], runtime["context"])
        self.assertEqual(options.call_args.kwargs["dtype"], "bf16")
        self.assertFalse(options.call_args.kwargs["merge"])
        self.assertIsNone(options.call_args.kwargs["temperature"])
        self.assertEqual(report["effective_weights_dtype"], "bf16")
        self.assertEqual(report["status"], "evaluated")


class PreflightTests(unittest.TestCase):
    def test_negative_or_ambiguous_gpu_index_fails_before_inventory(self):
        runner = Mock()
        for index in ("-1", "0,1", "01", "GPU-123", " 0", "--help"):
            with self.subTest(index=index), self.assertRaisesRegex(training.TrainingError, "nonnegative decimal"):
                training.memory_preflight("cuda", gpu_index=index, runner=runner)
        runner.assert_not_called()

    @patch.object(training.Path, "read_text", return_value="MemAvailable: 33554432 kB\n")
    def test_gpu_budget_fails_without_stopping_processes(self, _):
        runner = Mock(return_value=subprocess.CompletedProcess([], 0, "0, GPU-123, 9000\n"))
        with self.assertRaisesRegex(training.TrainingError, "need 11200 MiB free, have 9000"):
            training.memory_preflight("cuda", runner=runner)
        self.assertEqual(runner.call_count, 1)
        self.assertEqual(runner.call_args.args[0][0], "nvidia-smi")
        runner.return_value.stdout = "0, GPU-123, 12000\n"
        self.assertEqual(training.memory_preflight("cuda", runner=runner)["gpu_uuid"], "GPU-123")
        with self.assertRaisesRegex(training.TrainingError, "24576 MiB"):
            training.memory_preflight("cuda", weights_dtype="fp32", runner=runner)

    @patch.object(training.Path, "read_text", return_value="MemAvailable: 16777216 kB\n")
    def test_cpu_fp32_requires_24_gib_free(self, _):
        with self.assertRaisesRegex(training.TrainingError, "24576 MiB"):
            training.memory_preflight("cpu", weights_dtype="fp32")

    def test_memory_gate_runs_before_any_framework_import(self):
        with patch.object(training, "check_platform"), patch.object(training, "memory_preflight", side_effect=training.TrainingError("occupied GPU")), patch.object(training, "inspect_runtime") as runtime:
            with self.assertRaisesRegex(training.TrainingError, "occupied GPU"):
                training.main(["preflight", "/export", "--upstream", "/upstream", "--checkpoint", "/checkpoint"])
            runtime.assert_not_called()

    def test_upstream_commit_and_local_modifications_are_checked(self):
        runner = Mock(side_effect=[subprocess.CompletedProcess([], 0, training.KEV_COMMIT + "\n"), subprocess.CompletedProcess([], 0, " M kev/train.py\n")])
        with self.assertRaisesRegex(training.TrainingError, "no silent portability patches"):
            training.check_upstream(".", runner)

    def test_native_windows_fails_with_wsl_guidance(self):
        with patch.object(training.os, "name", "nt"):
            with self.assertRaisesRegex(training.TrainingError, "WSL2/Linux"):
                training.check_platform()

    def test_token_budget_rejects_overflow_and_supplies_upstream_src_without_mutation(self):
        row = {"_meta": {"id": "overflow"}, "state": {}, "questions": {"unfinished": {"label": False}}}
        materialize = Mock(side_effect=lambda request: request)
        fits = Mock(return_value=False)
        with self.assertRaisesRegex(training.TrainingError, "no rows may be silently dropped"):
            training.check_token_budget([row], object(), {"max_state": 384}, fits, materialize)
        self.assertEqual(materialize.call_args.args[0]["questions"]["unfinished"]["src"], "custom_noul")
        self.assertNotIn("src", row["questions"]["unfinished"])

    def test_shard_manifest_rejects_traversal_absolute_names_and_empty_weights(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "model.safetensors").write_bytes(b"weights")
            self.assertEqual(training.checked_base_files(root), {"model.safetensors": 7})
            official_names = ["model.safetensors-00001-of-00002.safetensors",
                              "model.safetensors-00002-of-00002.safetensors"]
            for name in official_names:
                (root / name).write_bytes(b"official shard")
            self.assertEqual(training.checked_base_files(root, dict(enumerate(official_names))),
                             {name: 14 for name in official_names})
            for name in ("../model.safetensors", "/etc/passwd.safetensors", r"C:\secret.safetensors", r"..\secret.safetensors", "model.safetensors:stream", None):
                with self.subTest(name=name), self.assertRaisesRegex(training.TrainingError, "plain safetensors"):
                    training.checked_base_files(root, {"weight": name})
            with self.assertRaisesRegex(training.TrainingError, "empty or invalid"):
                training.checked_base_files(root, {})

    def test_hf_blob_symlink_allowed_but_external_symlink_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            snapshot = root / "model-cache" / "snapshots" / "revision"
            snapshot.mkdir(parents=True)
            blobs = root / "model-cache" / "blobs"
            blobs.mkdir()
            blob = blobs / "hash"
            blob.write_bytes(b"weights")
            link = snapshot / "model.safetensors"
            try:
                link.symlink_to(blob)
            except OSError as error:
                self.skipTest(f"symlink creation unavailable: {error}")
            self.assertEqual(training.checked_base_files(snapshot), {"model.safetensors": 7})
            link.unlink()
            outsider = root / "unrelated.safetensors"
            outsider.write_bytes(b"unrelated")
            link.symlink_to(outsider)
            with self.assertRaisesRegex(training.TrainingError, "escapes"):
                training.checked_base_files(snapshot)

    def test_evaluation_never_enables_upstream_silent_drop(self):
        complete = {"coverage": {"evaluated_records": 2, "rejected_records": 0, "truncated_records": 0}}
        evaluator = Mock(return_value=(complete, []))
        rows = [{"id": "a"}, {"id": "b"}]
        self.assertEqual(training.evaluate_records_strict(rows, "predictor", "/output", evaluator), complete)
        self.assertIs(evaluator.call_args.kwargs["skip_overlong"], False)
        evaluator.return_value = ({"coverage": {"evaluated_records": 1, "rejected_records": 1, "truncated_records": 0}}, [])
        with self.assertRaisesRegex(training.TrainingError, "every record"):
            training.evaluate_records_strict(rows, "predictor", "/output", evaluator)

    def test_shared_hf_content_addressed_blobs_and_legacy_layout(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            hub = root / "hub"
            model = hub / "models--Qwen--Qwen3.5-4B-Base"
            snapshot = model / "snapshots" / ("a" * 40)
            snapshot.mkdir(parents=True)
            digest = "71" + "b" * 62
            shared = hub / "blobs" / "71" / digest
            shared.parent.mkdir(parents=True)
            shared.write_bytes(b"weights")
            name = "model.safetensors-00001-of-00002.safetensors"
            link = snapshot / name
            try:
                link.symlink_to(shared)
            except OSError as error:
                self.skipTest(f"symlink creation unavailable: {error}")
            self.assertEqual(training.checked_base_files(snapshot, {"weight": name}, hf_cache_root=hub), {name: 7})
            link.unlink()
            legacy = model / "blobs" / digest
            legacy.parent.mkdir()
            legacy.write_bytes(b"legacy")
            link.symlink_to(legacy)
            self.assertEqual(training.checked_base_files(snapshot, {"weight": name}, hf_cache_root=hub), {name: 6})
            for invalid in [hub / "blobs" / "19" / digest,
                            hub / "blobs" / "71" / "not-a-digest",
                            hub / "arbitrary" / digest,
                            root / "outside" / digest]:
                link.unlink()
                invalid.parent.mkdir(parents=True, exist_ok=True)
                invalid.write_bytes(b"unrelated")
                link.symlink_to(invalid)
                with self.subTest(invalid=invalid), self.assertRaisesRegex(training.TrainingError, "escapes"):
                    training.checked_base_files(snapshot, {"weight": name}, hf_cache_root=hub)
            link.unlink()
            shared.unlink()
            shared.symlink_to(root / "outside" / digest)
            link.symlink_to(shared)
            with self.assertRaisesRegex(training.TrainingError, "escapes"):
                training.checked_base_files(snapshot, {"weight": name}, hf_cache_root=hub)
            with self.assertRaisesRegex(training.TrainingError, "outside the explicit HF cache"):
                training.checked_base_files(snapshot, {"weight": name}, hf_cache_root=root / "different-hub")


if __name__ == "__main__":
    unittest.main()
