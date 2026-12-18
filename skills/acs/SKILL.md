---
name: acs
description: Carry structured project knowledge across tasks with ACS. Import scoped AGS or Kritic evidence, link exact sources, and retrieve a bounded context bundle.
---

# ACS

Use the supplied ACS checkout or installed binary. From a checkout, invoke `cargo run --locked --bin acs -- <command> ...`. Ask for the snapshot and input paths if they cannot be resolved from the task. Work against the specified snapshot and scope.

- For recall, use `acs context <snapshot> <session> <task> <query>`. Read the returned summaries and provenance. Tell the user which observations have evidence links and which need follow-up.
- To import project knowledge, use the structured export the user named. `acs import-ags <projection> <snapshot> <source-repo> <source-revision>` accepts a v1 AGS projection. `acs import-kritic <report> <snapshot> <compartment> <report-repo> <report-revision> <sequence>` accepts a typed Kritic report. Supply a caller-owned sequence in the snapshot's intended namespace.
- When asked to connect the two sources, use `acs link-reflections <snapshot> <source-repo> <reflection-compartment> <sequence>`. Report exact matches, unresolved references and ambiguities separately. A source match establishes provenance. Keep reported conclusions and local verification distinct.
- Use the host's normal policy for any mutation or disclosure. Import deliberate evidence only. Avoid raw conversations and secrets. Cold records need an explicit archive operation and declared purpose. Consult the ACS handbook for those operations or engine-backed decisions.
