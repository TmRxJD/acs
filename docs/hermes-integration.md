# Hermes integration

The [portable ACS skill](../skills/acs/SKILL.md) uses the CLI from an ordinary Hermes session. It works with explicit project files and leaves Hermes's own notes and session search under Hermes control.

## Using ACS with a compatible native host

ACS also ships the Python provider adapter in [`integrations/hermes/acs/`](../integrations/hermes/acs/) and the Rust sidecar in this workspace. The adapter implements the native memory-provider interface and imports host-specific profile, reframing, runtime-context and tracing helpers. Check that your Hermes distribution provides these interfaces before enabling it. A stock Hermes setup can use the portable skill and CLI.

Build the sidecar with `cargo build --locked --release --bin hermes-acs-memory`. For a compatible host, install the provider package with that host's local plugin flow and configure `acs-memory.json` in the active profile. Set `sidecar_exe` to the absolute path of the built executable. The adapter also accepts `workspace`, `prefetch_bytes`, `recall_bytes` and `timeout_seconds`. Select the `acs` provider using the host's native memory configuration only after verifying connectivity. Preserve any existing notes and validate migration before changing a live provider.

Run `bash scripts/verify-hermes.sh <hermes-python> <sidecar-executable>` with the interpreter from the compatible Hermes installation. These tests exercise disposable profiles and structured requests. They need no inference engine.

## Session export and scoped recall

The portable Rust `acs hermes-hook <export-directory> [memory.json]` interface reads a typed request from stdin and writes JSON to stdout. `begin` stores an immutable snapshot of caller-approved native notes for a primary session. `resume` restores that snapshot. `prefetch` retrieves curated ACS context for the matching session, inside its scope and byte budget. The [handbook](handbook.md#hermes-native-memory) describes the Rust API.

Keep native Hermes preferences, session records and permission checks in the host. ACS stores explicitly supplied structured knowledge and observation receipts.
