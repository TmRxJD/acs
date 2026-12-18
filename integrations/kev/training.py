"""Offline bridge from Rust-validated datasets to the pinned upstream Kev trainer.

No installation, downloading, background processes, threshold promotion, or deployment.
Run with a separate Python 3.12/3.13 environment containing the pinned upstream dependencies.
"""

import argparse
import hashlib
import importlib.metadata
import json
import os
from pathlib import Path
import re
import subprocess
import sys

KEV_COMMIT = "90512f1c517d977741f2104470a40635408236c9"
PARTITIONS = ("train", "calibration", "development", "test")
SPECS = {"code_chunk": ("unfinished", "file", "code"),
         "code_change": ("unfinished", "file", "added"),
         "completeness": ("complete", "task", "change_summary")}
MAX_BYTES = 64 * 1024 * 1024
MIN_CUDA_FREE_MIB = 11200


class TrainingError(Exception):
    pass


def digest(data):
    return hashlib.sha256(data).hexdigest()


def unique_object(pairs):
    out = {}
    for key, value in pairs:
        if key in out:
            raise TrainingError(f"duplicate JSON key: {key}")
        out[key] = value
    return out


def decode(data):
    return json.loads(data, object_pairs_hook=unique_object)


def read_bytes(path):
    with Path(path).open("rb") as stream:
        data = stream.read(MAX_BYTES + 1)
    if len(data) > MAX_BYTES:
        raise TrainingError(f"{path}: exceeds 64 MiB")
    return data


def file_hash(path):
    hasher = hashlib.sha256()
    with Path(path).open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            hasher.update(block)
    return hasher.hexdigest()


def require(condition, message):
    if not condition:
        raise TrainingError(message)


def canonical(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"), sort_keys=True)


def validate_export(directory, *, open_test=False, minimum=1):
    """Verify opened partitions; sealed test counts remain manifest assertions until evaluation."""
    directory = Path(directory).resolve()
    manifest_bytes = read_bytes(directory / "manifest.json")
    manifest = decode(manifest_bytes)
    require(manifest.get("schema_version") == 1, "unsupported manifest schema_version")
    require(set(manifest.get("partitions", {})) == set(PARTITIONS), "manifest must declare all four partitions")
    specs = set(manifest.get("questions_sha256", {}))
    require(bool(specs) and specs <= SPECS.keys(), "manifest contains missing or unsupported specs")
    require(re.fullmatch(r"[0-9a-f]{64}", manifest.get("dataset_sha256", "")), "invalid dataset hash")
    blobs, records, ids, fingerprints, sources = {}, {}, set(), set(), {}
    families = manifest.get("family_splits", {})
    require(all(value in PARTITIONS for value in families.values()), "invalid family split")
    for split in PARTITIONS:
        info = manifest["partitions"][split]
        require(re.fullmatch(r"[0-9a-f]{64}", info.get("sha256", "")), f"{split}: invalid partition hash")
        by_spec = info.get("by_spec", {})
        require(set(by_spec) == specs, f"{split}: missing per-spec coverage; regenerate Rust export")
        for spec, counts in by_spec.items():
            for outcome in ("positive", "negative"):
                count = counts.get(outcome)
                require(type(count) is int and count >= minimum,
                        f"{split}/{spec}: need at least {minimum} {outcome} examples")
        positive = sum(c["positive"] for c in by_spec.values())
        negative = sum(c["negative"] for c in by_spec.values())
        require((info.get("records"), info.get("positive"), info.get("negative")) ==
                (positive + negative, positive, negative), f"{split}: inconsistent manifest counts")
        if split == "test" and not open_test:
            continue
        blob = read_bytes(directory / f"{split}.jsonl")
        require(digest(blob) == info["sha256"], f"{split}: JSONL hash mismatch")
        require(blob.endswith(b"\n"), f"{split}: missing final LF")
        rows = [decode(line) for line in blob.splitlines()]
        actual = {spec: {"positive": 0, "negative": 0} for spec in specs}
        for row in rows:
            require(set(row) == {"state", "questions", "_meta"}, f"{split}: invalid native request fields")
            meta = row["_meta"]
            spec = meta.get("spec")
            require(spec in specs, f"{split}: undeclared spec")
            require(meta.get("split") == split, f"{split}: record assigned to another partition")
            require(families.get(meta.get("group_id")) == split, f"{split}: family leakage")
            record_id = meta.get("id")
            require(isinstance(record_id, str) and record_id and record_id not in ids, "missing or duplicate record id")
            ids.add(record_id)
            source = (meta.get("source"), meta.get("source_path"))
            require(all(isinstance(v, str) and v for v in source), "missing source identity")
            require(sources.setdefault(source, split) == split, "source leakage across revisions")
            qid, context, content = SPECS[spec]
            state = row["state"]
            require(set(state) == {context, content}, f"{record_id}: invalid state fields")
            require(all(isinstance(v, str) and v.strip() for v in state.values()), "state fields must be nonempty strings")
            limits = (1500, 3000) if spec == "completeness" else (300, 1400)
            require(len(state[context]) <= limits[0] and len(state[content]) <= limits[1], "state exceeds deployed spec limits")
            require(digest(state[content].encode()) == meta.get("source_content_sha256"), "source content hash mismatch")
            fingerprint = canonical([spec, state[context] if spec == "completeness" else "", state[content]])
            require(fingerprint not in fingerprints, "duplicate decision input")
            fingerprints.add(fingerprint)
            require(set(row["questions"]) == {qid}, f"{record_id}: unexpected question")
            question = row["questions"][qid]
            require(set(question) == {"type", "instructions", "criteria", "label"}, "invalid native question fields")
            require(question["type"] == "noul" and type(question["label"]) is bool, "only typed boolean noul labels are accepted")
            require(set(question["criteria"]) == {"true", "false"}, "invalid noul criteria")
            require(all(isinstance(v, str) and v.strip() for v in
                        [question["instructions"], *question["criteria"].values()]), "empty question definition")
            # Rust serializes Question in declaration order, not alphabetical order.
            q = {"instructions": question["instructions"], "yes": question["criteria"]["true"], "no": question["criteria"]["false"]}
            qhash = digest(json.dumps(q, ensure_ascii=False, separators=(",", ":")).encode())
            require(qhash == manifest["questions_sha256"][spec] == meta.get("question_sha256"), "question hash mismatch")
            for key in ("evidence_sha256", "record_sha256"):
                require(re.fullmatch(r"[0-9a-f]{64}", meta.get(key, "")), f"invalid {key}")
            actual[spec]["positive" if question["label"] else "negative"] += 1
        require(actual == by_spec and len(rows) == info["records"], f"{split}: JSONL counts differ from manifest")
        blobs[split], records[split] = blob, rows
    return {"directory": str(directory), "manifest": manifest,
            "manifest_sha256": digest(manifest_bytes), "blobs": blobs, "records": records,
            "sealed_test": "verified for explicit evaluation" if open_test else "unopened; hash/counts declared by Rust manifest"}


def offline_environment(gpu=None):
    env = dict(os.environ)
    env.update(HF_HUB_OFFLINE="1", TRANSFORMERS_OFFLINE="1", HF_DATASETS_OFFLINE="1", PYTHONUNBUFFERED="1")
    if gpu is not None:
        env["CUDA_VISIBLE_DEVICES"] = gpu
    return env


def check_platform():
    require(os.name != "nt", "native Windows training is unsupported: pinned kev.train imports Unix resource; run this launcher in WSL2/Linux with a separate environment")


def memory_preflight(device, gpu_index="0", weights_dtype="bf16", runner=subprocess.run):
    """No torch imports or device allocations before checking available resources."""
    require(device in ("cpu", "cuda"), "unsupported device")
    require(weights_dtype in ("bf16", "fp32"), "unsupported weights dtype")
    require(isinstance(gpu_index, str) and re.fullmatch(r"0|[1-9][0-9]*", gpu_index),
            "GPU index must be a nonnegative decimal integer")
    mem = {}
    for line in Path("/proc/meminfo").read_text().splitlines():
        fields = line.split()
        if len(fields) >= 2:
            mem[fields[0].rstrip(":")] = int(fields[1])
    available = mem["MemAvailable"] // 1024
    required = (24576 if weights_dtype == "fp32" else 16384) if device == "cpu" else 8192
    require(available >= required, f"need {required} MiB free host RAM; available {available} MiB")
    report = {"host_free_mib": available, "host_required_mib": required}
    if device == "cuda":
        result = runner(["nvidia-smi", "--query-gpu=index,uuid,memory.free", "--format=csv,noheader,nounits"],
                        check=True, capture_output=True, text=True)
        found = [line.split(",") for line in result.stdout.splitlines() if line.strip()]
        require(all(len(row) == 3 for row in found), "unexpected nvidia-smi GPU inventory")
        row = next((r for r in found if r[0].strip() == str(gpu_index)), None)
        require(row is not None, f"GPU index {gpu_index} unavailable")
        free = int(row[2].strip())
        require(re.fullmatch(r"GPU-[A-Za-z0-9-]+", row[1].strip()), "invalid nvidia-smi GPU UUID")
        gpu_required = MIN_CUDA_FREE_MIB if weights_dtype == "bf16" else 24576
        require(free >= gpu_required, f"GPU {gpu_index}: need {gpu_required} MiB free, have {free}; existing processes are not stopped")
        report.update(gpu_uuid=row[1].strip(), gpu_free_mib=free, gpu_required_mib=gpu_required)
    return report


def check_upstream(path, runner=subprocess.run):
    path = Path(path).resolve()
    commit = runner(["git", "-C", str(path), "rev-parse", "HEAD"], check=True, capture_output=True, text=True).stdout.strip()
    require(commit == KEV_COMMIT, f"upstream must be pinned to {KEV_COMMIT}, got {commit}")
    dirty = runner(["git", "-C", str(path), "status", "--porcelain"], check=True, capture_output=True, text=True).stdout.strip()
    require(not dirty, "upstream checkout has changes; no silent portability patches are permitted")
    return path


def check_token_budget(records, tokenizer, context, fits, materialize):
    rejected = []
    for row in records:
        # Match load_records()'s src default without changing the frozen native request.
        request = {**row, "questions": {qid: {**q, "src": "custom_noul"} for qid, q in row["questions"].items()}}
        if not fits(materialize(request), tokenizer, **context):
            rejected.append(row["_meta"]["id"])
    require(not rejected, f"training context rejects {len(rejected)} records: {rejected[:10]}; no rows may be silently dropped")


def checked_base_files(base_path, weight_map=None, *, hf_cache_root=None):
    """Allow snapshot files and precisely scoped legacy/shared HF cache blob targets."""
    base_path = Path(base_path).resolve()
    if weight_map is not None:
        require(isinstance(weight_map, dict) and bool(weight_map), "empty or invalid base weight_map")
        names = list(weight_map.values())
    else:
        names = ["model.safetensors"]
    require(all(isinstance(name, str) and re.fullmatch(r"[^/\\:\x00-\x1f]+\.safetensors", name)
                for name in names), "base shard names must be plain safetensors filenames; paths are forbidden")
    allowed_blob_root = base_path.parent.parent / "blobs" if base_path.parent.name == "snapshots" else None
    shared_blob_root = None
    if hf_cache_root is not None:
        cache_root = Path(hf_cache_root).resolve()
        require(base_path.is_relative_to(cache_root), "base snapshot is outside the explicit HF cache root")
        relative = base_path.relative_to(cache_root).parts
        require(len(relative) == 3 and relative[0].startswith("models--") and
                relative[1] == "snapshots" and re.fullmatch(r"[0-9a-f]{40}", relative[2]),
                "base snapshot does not have the expected HF model/snapshots/commit layout")
        shared_blob_root = cache_root / "blobs"
    checked = {}
    for name in sorted(set(names)):
        path = (base_path / name).resolve()
        legacy = allowed_blob_root is not None and path.is_relative_to(allowed_blob_root)
        if legacy and hf_cache_root is not None:
            parts = path.relative_to(allowed_blob_root).parts
            legacy = len(parts) == 1 and re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", parts[0]) is not None
        shared = False
        if shared_blob_root is not None and path.is_relative_to(shared_blob_root):
            parts = path.relative_to(shared_blob_root).parts
            shared = (len(parts) == 2 and re.fullmatch(r"[0-9a-f]{2}", parts[0]) is not None and
                      re.fullmatch(r"[0-9a-f]{64}", parts[1]) is not None and parts[1].startswith(parts[0]))
        require(path.is_relative_to(base_path) or legacy or shared,
                f"base shard symlink escapes the snapshot/cache blobs: {name}")
        require(path.is_file(), f"base weight cache is incomplete: {name}")
        checked[name] = path.stat().st_size
    return checked


def evaluate_records_strict(records, predictor, output, evaluator):
    """Use the pinned evaluation API with explicit complete-coverage enforcement."""
    report, _ = evaluator(records, predictor, output, skip_overlong=False)
    coverage = report.get("coverage", {})
    require(coverage.get("evaluated_records") == len(records) and
            coverage.get("rejected_records") == 0 and coverage.get("truncated_records") == 0,
            "evaluation did not cover every record without rejection/truncation")
    return report


def run_evaluation(args, validated, runtime, resources):
    from kev.benchmark import evaluate_records
    from kev.checkpoint import LoadOptions
    from kev.data import load_records
    from kev.predictors import LocalPredictor
    import torch
    output = args.output.resolve()
    output.mkdir()
    data = output / f"{args.partition}.jsonl"
    data.write_bytes(validated["blobs"][args.partition])
    # BF16-trained checkpoints force BF16 in the upstream loader even if dtype=fp32.
    dtype = "bf16" if runtime["checkpoint_weights_dtype"] == "bf16" else args.weights_dtype
    report = {"partition": args.partition, "manifest_sha256": validated["manifest_sha256"],
              "runtime": runtime, "resources": resources, "upstream_commit": KEV_COMMIT,
              "release_approved": False, "effective_weights_dtype": dtype, "merge": False,
              "context": runtime["context"], "status": "running"}
    report_path = output / "evaluation-input.json"
    write_json(report_path, report)
    try:
        options = LoadOptions(dtype=torch.bfloat16 if dtype == "bf16" else torch.float32,
                              merge=False, backend="torch", temperature=None,
                              cuda_graphs=False, fused=False)
        predictor = LocalPredictor(runtime["checkpoint"], args.device, options, context=runtime["context"])
        rows = load_records(data)
        evaluation = evaluate_records_strict(rows, predictor, output / "benchmark", evaluate_records)
        report.update(status="evaluated", coverage=evaluation["coverage"])
    except BaseException as error:
        report.update(status="failed", error=str(error))
        write_json(report_path, report)
        raise
    write_json(report_path, report)
    return report


def inspect_runtime(upstream, checkpoint, max_state, train_records, *, device):
    """Import installed framework only; load the small head and tokenizer, never base tensors."""
    require((3, 12) <= sys.version_info[:2] < (3, 14), "Kev requires Python 3.12 or 3.13")
    import tomllib
    from packaging.requirements import Requirement
    requirements = tomllib.loads((upstream / "pyproject.toml").read_text())["project"]["dependencies"]
    versions = {}
    for text in requirements:
        req = Requirement(text)
        if req.marker is None or req.marker.evaluate():
            version = importlib.metadata.version(req.name)
            require(version in req.specifier, f"incompatible dependency: {req.name} {version}; required {req.specifier}")
            versions[req.name] = version
    os.environ.update({k: v for k, v in offline_environment().items() if k in
                       ("HF_HUB_OFFLINE", "TRANSFORMERS_OFFLINE", "HF_DATASETS_OFFLINE")})
    sys.path.insert(0, str(upstream))
    import torch
    from huggingface_hub import snapshot_download
    from huggingface_hub.constants import HF_HUB_CACHE
    from kev.data import materialize
    from kev.model import load_tokenizer, fits, training_context
    require(Path(__import__("kev").__file__).resolve().parent == upstream / "kev", "a different Kev installation was imported")
    if device == "cuda":
        require(torch.cuda.is_available(), "installed torch has no available CUDA device")
    checkpoint = Path(checkpoint).resolve()
    require(checkpoint.is_dir(), "--checkpoint must be an existing local trainable checkpoint, not GGUF or a Hub id")
    for name in ("head.pt", "adapter_config.json", "adapter_model.safetensors"):
        require((checkpoint / name).is_file(), f"missing checkpoint file: {name}")
    meta = torch.load(checkpoint / "head.pt", map_location="cpu", weights_only=True)
    require(meta.get("weights_dtype", "fp32") in ("bf16", "fp32"), "unsupported checkpoint weights_dtype")
    require(meta.get("weights", "lora") == "lora" and meta.get("head"), "checkpoint must contain the trained pointer head and LoRA")
    base, revision = meta.get("base"), meta.get("base_revision")
    require(isinstance(base, str) and base and re.fullmatch(r"[0-9a-f]{7,40}", revision or ""), "checkpoint must identify its base and immutable revision")
    require(base == "Qwen/Qwen3.5-4B-Base", "this launcher's memory policy supports only Qwen/Qwen3.5-4B-Base")
    require(meta.get("lora", 0) > 0 and meta.get("head_dim", 0) > 0, "missing LoRA rank or head dimension")
    targets = meta.get("args", {}).get("lora_targets")
    require(targets in ("all", "dense", "attn", "qv"), "checkpoint must record original args.lora_targets")
    adapter = decode(read_bytes(checkpoint / "adapter_config.json"))
    require(adapter.get("r") == meta["lora"] and adapter.get("base_model_name_or_path") == base, "adapter config disagrees with pointer-head metadata")
    require(adapter.get("lora_alpha") == 2 * meta["lora"] and adapter.get("lora_dropout") == 0.05,
            "checkpoint LoRA scaling/dropout differs from pinned upstream trainer")
    # local_files_only forbids implicit downloads even when the cache is incomplete.
    hf_cache_root = Path(HF_HUB_CACHE).resolve()
    base_path = Path(snapshot_download(base, revision=revision, cache_dir=str(hf_cache_root),
                                       local_files_only=True)).resolve()
    index = base_path / "model.safetensors.index.json"
    if index.exists():
        weight_map = decode(read_bytes(index))["weight_map"]
        require(isinstance(weight_map, dict) and bool(weight_map), "empty or invalid base weight_map")
        weight_files = checked_base_files(base_path, weight_map, hf_cache_root=hf_cache_root)
    else:
        weight_files = checked_base_files(base_path, hf_cache_root=hf_cache_root)
    tokenizer = load_tokenizer(base, revision=revision)
    context = training_context(max_state)
    check_token_budget(train_records, tokenizer, context, fits, materialize)
    return {"checkpoint": str(checkpoint), "base": base, "base_revision": revision,
            "base_snapshot": str(base_path), "base_config_sha256": file_hash(base_path / "config.json"),
            "hf_cache_root": str(hf_cache_root),
            "allowed_blob_roots": [str(base_path.parent.parent / "blobs"), str(hf_cache_root / "blobs")],
            "base_weight_files": weight_files, "checkpoint_weights_dtype": meta.get("weights_dtype", "fp32"),
            "checkpoint_sha256": {name: file_hash(checkpoint / name) for name in
                                  ("head.pt", "adapter_config.json", "adapter_model.safetensors")},
            "lora": meta["lora"], "head_dim": meta["head_dim"], "lora_targets": targets,
            "option_isolation": bool(meta.get("option_isolation", False)),
            "special_embeddings": bool(meta.get("special_embeddings", False)),
            "context": context, "versions": versions, "training_records_checked": len(train_records)}


def training_command(args, runtime, train_path, checkpoint_out):
    values = {"data": train_path, "init_from": runtime["checkpoint"], "out": checkpoint_out,
              "base": runtime["base"], "base_revision": runtime["base_revision"],
              "lora": runtime["lora"], "head_dim": runtime["head_dim"], "lora_targets": runtime["lora_targets"],
              "option_isolation": int(runtime["option_isolation"]), "special_embeddings": int(runtime["special_embeddings"]),
              "device": args.device, "dtype": "bf16" if args.device == "cuda" else "fp32",
              "weights_dtype": args.weights_dtype, "epochs": args.epochs, "lr": args.lr,
              "batch": 1, "accum": 8, "checkpointing": 1, "seed": args.seed, "max_state": args.max_state,
              "p_none": 0, "p_none_distract": 0, "p_distract": 0, "p_none_pair": 0,
              "max_steps": 1 if args.smoke else 0}
    return [sys.executable, "-m", "kev.train", *[token for k, v in values.items() for token in (f"--{k}", str(v))]]


def write_json(path, value):
    Path(path).write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def run_training(args, validated, runtime, resources, runner=subprocess.run):
    output = Path(args.output).resolve()
    require(not output.exists(), f"output already exists: {output}")
    output.mkdir()  # Exclusive creation; parent must already exist.
    data_dir = output / "data"
    data_dir.mkdir()
    # Freeze exactly the validated bytes; the sealed test is never copied or passed to training.
    train_path = data_dir / "train.jsonl"
    train_path.write_bytes(validated["blobs"]["train"])
    command = training_command(args, runtime, train_path, output / "checkpoint")
    report = {"status": "running", "release_approved": False, "smoke_only": args.smoke,
              "upstream_commit": KEV_COMMIT, "python": sys.version, "runtime": runtime,
              "resources": resources, "manifest_sha256": validated["manifest_sha256"],
              "dataset_manifest": validated["manifest"], "command": command,
              "minimum_per_outcome": 1 if args.smoke else args.minimum_per_outcome,
              "sealed_test": validated["sealed_test"]}
    report_path = output / "run.json"
    write_json(report_path, report)
    try:
        runner(command, cwd=args.upstream, env=offline_environment(resources.get("gpu_uuid")), check=True)
        files = [output / "checkpoint" / name for name in ("head.pt", "adapter_config.json", "adapter_model.safetensors")]
        require(all(path.is_file() for path in files), "trainer exited without a complete typed checkpoint")
        report.update(status="trained", output_sha256={path.name: file_hash(path) for path in files})
    except BaseException as error:
        report.update(status="failed", error=str(error))
        write_json(report_path, report)
        raise
    write_json(report_path, report)
    return report


def parser():
    root = argparse.ArgumentParser(description=__doc__)
    subs = root.add_subparsers(dest="command", required=True)
    validate = subs.add_parser("validate")
    validate.add_argument("export", type=Path)
    for name in ("preflight", "train", "evaluate"):
        p = subs.add_parser(name)
        p.add_argument("export", type=Path)
        p.add_argument("--upstream", required=True, type=Path)
        p.add_argument("--checkpoint", required=True, type=Path)
        p.add_argument("--device", choices=("cpu", "cuda"), default="cuda")
        p.add_argument("--gpu", default="0")
        p.add_argument("--weights-dtype", choices=("bf16", "fp32"))
        p.add_argument("--max-state", type=int, default=2048)
        p.add_argument("--minimum-per-outcome", type=int, default=20,
                       help="data sufficiency floor per spec/partition/class; not a measured quality gate")
        p.add_argument("--smoke", action="store_true", help="one training optimizer step; never release eligible")
        if name == "preflight":
            p.add_argument("--prepare-only", action="store_true", help="check local dependencies/checkpoint/tokenizer without reserving or checking GPU memory")
        if name in ("train", "evaluate"):
            p.add_argument("--output", required=True, type=Path)
        if name == "train":
            p.add_argument("--epochs", type=int, default=1)
            p.add_argument("--lr", type=float, default=2e-5)
            p.add_argument("--seed", type=int, default=0)
        if name == "evaluate":
            p.add_argument("--partition", required=True, choices=("calibration", "development", "test"))
    return root


def main(argv=None):
    args = parser().parse_args(argv)
    if args.command == "validate":
        result = validate_export(args.export)
        print(json.dumps({"manifest_sha256": result["manifest_sha256"], "sealed_test": result["sealed_test"]}, indent=2))
        return
    require(args.minimum_per_outcome >= 1, "minimum-per-outcome must be positive")
    require(re.fullmatch(r"0|[1-9][0-9]*", args.gpu), "GPU index must be a nonnegative decimal integer")
    if args.command == "train":
        require(args.epochs > 0 and 0 < args.lr <= 2e-5, "epochs must be positive; delta learning rate must be in (0, 2e-5]")
    if hasattr(args, "output"):
        require(not args.output.exists(), f"output already exists: {args.output}")
    args.weights_dtype = args.weights_dtype or ("bf16" if args.device == "cuda" else "fp32")
    prepare_only = getattr(args, "prepare_only", False)
    if not prepare_only:
        check_platform()
    resources = {} if prepare_only else memory_preflight(args.device, args.gpu, args.weights_dtype)
    # Select the checked physical GPU before the first torch import, not only in the child.
    if resources.get("gpu_uuid"):
        os.environ["CUDA_VISIBLE_DEVICES"] = resources["gpu_uuid"]
    elif args.device == "cpu" or prepare_only:
        os.environ["CUDA_VISIBLE_DEVICES"] = "-1"
    validated = validate_export(args.export, open_test=args.command == "evaluate" and args.partition == "test",
                                minimum=1 if args.smoke else args.minimum_per_outcome)
    args.upstream = check_upstream(args.upstream)
    runtime = inspect_runtime(args.upstream, args.checkpoint, args.max_state, validated["records"]["train"],
                              device="cpu" if prepare_only else args.device)
    if args.command == "preflight":
        print(json.dumps({"resources": resources, "runtime": runtime, "sealed_test": validated["sealed_test"],
                          "training_ready": not prepare_only, "release_approved": False}, indent=2))
    elif args.command == "train":
        # Recheck available memory immediately before launching; preflight cannot reserve VRAM.
        resources = memory_preflight(args.device, args.gpu, args.weights_dtype)
        run_training(args, validated, runtime, resources)
    else:
        resources = memory_preflight(args.device, args.gpu, args.weights_dtype)
        run_evaluation(args, validated, runtime, resources)


if __name__ == "__main__":
    try:
        main()
    except (TrainingError, OSError, ValueError, KeyError, TypeError, ImportError, subprocess.CalledProcessError) as error:
        print(f"acs-kev-training: {error}", file=sys.stderr)
        sys.exit(1)
