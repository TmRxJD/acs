# Offline typed-decision datasets

`acs-training` validates independently reviewed examples and exports native Kev JSONL. It does not call an engine, change memory, train weights, or select production thresholds. Rust owns deterministic preparation; Kev's upstream Python trainer owns its custom pointer head and LoRA training outside ACS.

```bash
cargo run --bin acs-training -- validate training/acs-kritic.json
cargo run --bin acs-training -- export training/acs-kritic.json training/export-v1
```

Export requires a new directory and an existing parent. Validation finishes before files are staged; the completed directory contains `manifest.json` and `train.jsonl`, `calibration.jsonl`, `development.jsonl`, `test.jsonl`. Existing exports are never updated. Record order does not affect bytes. The manifest hashes the typed dataset sorted by record id and each exact JSONL file, and records partition counts, question hashes, and family assignments. Preserve the labelled input with the manifest: exported requests carry evidence hashes, not the complete adjudication artifact.

The CLI reads at most 64 MiB plus one detection byte and rejects larger inputs before JSON parsing. State limits match the deployed Kritic specs and count Unicode scalar values: `file` 300, `code`/`added` 1400, `task` 1500, and `change_summary` 3000. Oversized fields fail validation; no state is truncated or dropped.

The input is `{ "schema_version": 1, "records": [...] }`. Each record requires:

- `id`, `family`, `variant`, and an explicit `split`: `train`, `calibration`, `development`, or `test`.
- `source`: `repository`, immutable `revision`, `path`, and `content_sha256` (lowercase SHA-256 of the exact UTF-8 content field).
- `spec` and exact string `state` fields: `code_chunk` uses `file` and `code`; `code_change` uses `file` and `added`; `completeness` uses `task` and `change_summary`. The last field listed is the hashed content.
- `question`: `instructions`, `yes`, and `no`, copied from the deployed spec. Definitions must be identical within each spec. No defaults are substituted.
- `outcome`: `unfinished`/`no_unfinished_work` for code specs, or `complete`/`incomplete` for completeness. Export maps these to the question's boolean label, including positive `complete` polarity.
- `evidence`: `kind` (`human_review`, `reviewed_case`, or `executable_check`), identified `assessor`, `rationale`, embedded `artifact`, and `artifact_sha256` over its exact UTF-8 bytes. Assistant adjudication must use `reviewed_case` and identify the assistant; it is not human review. Executable evidence identifies the check and records its actual result.

All variants of a family, and all revisions of a repository/path, must share one split. Use canonical repository and path identifiers consistently; hashes cannot discover renamed families or semantic near-duplicates. Repeated decision inputs, even with renamed files, are rejected. Assign splits before making mutations or paraphrases; explicitly review family identity. Keep unseen source families in the sealed test partition. Unknown fields, model-probability outcomes, incompatible outcomes, tampered content/evidence, and empty datasets fail validation. Hashes detect inconsistencies, not forged evidence or incorrect adjudication.

An empty partition is represented and counted, not silently filled. Successful validation is not a claim of enough data or training readiness. Before training, require populated train/calibration/development/test sets, independently checked positive and negative cases, tokenizer/context validation, pinned source/base/head checkpoints, and a GPU memory smoke run. Fit temperature on calibration and select thresholds on development; evaluate once on sealed test with the production serialization and final deployed quantization. Never promote a gate from its training rows. Existing model observations supply candidates for review, never automatic labels.

## Explicit Kev launcher

The launcher records the explicit Hugging Face cache root used for the pinned base snapshot. Shard symlinks may target the model repository's legacy `blobs/<hex-digest>` or the shared `hub/blobs/<two-hex>/<64-hex-digest>` layout, with the fanout prefix matching the digest. Other cache-parent paths and links escaping those layouts are rejected. These checks validate layout; retain independent verification of the model-file hashes. A digest-shaped filename alone does not authenticate file bytes.

`integrations/kev/training.py` uses the real upstream trainer at commit `90512f1c517d977741f2104470a40635408236c9`. Its Python code is an offline integration with Kev's existing Python/PyTorch framework; the deterministic substrate and dataset exporter remain Rust. Standard-library boundary tests need no model installation:

```bash
python -m unittest discover -s integrations/kev -p test_training.py -v
python integrations/kev/training.py validate training/export-v1
```

The launcher validates the Rust manifest's per-spec counts and hashes of train/calibration/development bytes. It never opens sealed test data during validation, preparation, or training; test counts and hash are explicitly reported as declarations until an explicit `evaluate --partition test` invocation. Manifest hashes provide consistency and provenance, not an independent signature. Preserve the trusted original labelled input.

Use a separate Python 3.12/3.13 environment in WSL2/Linux with the pinned upstream dependencies. Native Windows training is rejected because upstream imports Unix `resource`; the launcher never patches upstream. `--prepare-only` permits dependency/checkpoint/tokenizer inspection without a GPU memory check. This requires an already prepared local LoRA checkpoint and cached base; offline environment flags prohibit downloads. An installed GGUF alone is insufficient. Set `KEV_UPSTREAM` to the clean pinned checkout and `KEV_CHECKPOINT` to the independently obtained local directory containing `head.pt`, `adapter_config.json`, and `adapter_model.safetensors`:

Install dependencies into a dedicated environment from the pinned checkout's existing lockfile. Choose explicit cache and environment paths with enough space; keep these separate from Hermes and any other training project. `uv sync --locked` checks lockfile consistency without upgrading it ([uv documentation](https://docs.astral.sh/uv/concepts/projects/sync/)). Set these variables again when launching preflight or training:

```bash
export UV_PROJECT_ENVIRONMENT=/path/to/acs-kev-venv
export UV_CACHE_DIR=/path/to/acs-kev-cache
export HF_HOME=/path/to/acs-kev-model-cache
uv sync --locked --no-dev --python 3.12 --project "$KEV_UPSTREAM"
source "$UV_PROJECT_ENVIRONMENT/bin/activate"
```

```bash
python integrations/kev/training.py preflight training/export-v1 --upstream "$KEV_UPSTREAM" --checkpoint "$KEV_CHECKPOINT" --smoke --prepare-only
python integrations/kev/training.py preflight training/export-v1 --upstream "$KEV_UPSTREAM" --checkpoint "$KEV_CHECKPOINT" --smoke
python integrations/kev/training.py train training/export-v1 --upstream "$KEV_UPSTREAM" --checkpoint "$KEV_CHECKPOINT" --output training/smoke-v1 --smoke
```

The 29-record seed corpus is only a smoke dataset. `--smoke` admits one example per outcome/spec/partition and runs one optimizer step. Candidate training otherwise requires at least 20 examples per outcome/spec/partition by default (`--minimum-per-outcome` changes this explicit data floor); this is not a statistically established quality threshold. Every resulting `run.json` records `release_approved: false`. No command installs packages, starts background services, unloads existing processes, or deploys a model.

CUDA preflight requires at least 11,200 MiB free GPU memory for BF16 weights (24,576 MiB for explicitly selected FP32) and 8 GiB free host RAM before importing the framework. GPU indices must be nonnegative decimal integers; the checked GPU UUID is selected before importing PyTorch. CPU training must be explicitly selected with `--device cpu`; its default FP32 weights require 24 GiB free host RAM (explicit BF16 requires 16 GiB). These are admission floors for the supported Qwen3.5-4B base, not an OOM guarantee. Memory is checked again just before training. The launcher checks dependency versions, exact clean upstream commit, checkpoint architecture/LoRA scaling, cached immutable base revision, and every training record's actual tokenizer limits; any rejected record aborts rather than disappearing from the dataset. Shard manifests accept only plain safetensors filenames and reject escaping symlinks; ordinary Hugging Face snapshot-to-blob links are supported.

Training freezes only the validated `train.jsonl` into a new output directory, then streams `python -m kev.train --init_from ...` with the checkpoint's rank, pointer-head dimension, target modules, and isolation flags. It records checkpoint hashes, base revision/config identity, dependency versions, all arguments, dataset identity, success/failure, and resulting tensor hashes. A fresh output directory is mandatory even after a failed run. There is no implicit fallback to base-only or chat-model training.

After choosing the candidate on development and fitting calibration separately, explicitly evaluate with `evaluate`, the candidate's local checkpoint, a fresh output directory, and `--partition calibration`, `development`, or `test`. Evaluation calls the pinned upstream `LocalPredictor` and `evaluate_records` APIs with explicit context limits and `skip_overlong=False`; the upstream CLI's custom-data mode otherwise silently omits overlong records. The launcher requires complete coverage and records the effective weight dtype. Adapters stay unmerged, a BF16-trained checkpoint retains BF16, and its stored temperature is used without inherited environment overrides. Evaluation never promotes thresholds. The launcher does not enforce a global one-read ledger: keep the test sealed until the candidate and evaluation policy are frozen, and record its one authorized read. Fitted temperature, production Laya/GGUF conversion, quantization parity, and release decisions remain explicit subsequent work; successful tensor training does not establish any of them.
