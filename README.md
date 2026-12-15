[简体中文](README_ZH.md) | English

<p align="center">
  <img src="crates/worker-webui/assets/rvbench-logo.svg" alt="rvbench" width="720">
</p>

# rvbench-worker-core

The **single upstream repository** for the rvbench worker: one virtual workspace that carries the
shared wire contract and store, the vendor-neutral worker engine, the two interface crates, the CLI
and static console, and the vendor shells that forks extend.

## Alpha runtime architecture (wire protocol `v0.1.0-alpha.0`)

The runtime side is split out of the worker: this repository is the **general RISC-V worker**
kernel and does **not** ship any concrete runtime implementation (no llvm/triton/spine drivers).
Runtime implementations live in the sibling repo `runtime-spine-runtime` (crates such as
`rvbench-runtime-host`) and are injected through the RuntimeProvider contract by a vendor fork
(e.g. `rvbench-worker-spacemit`).

Version anchors, as stated by the code:

- **Wire contract `v0.1.0-alpha.0`** - `crates/worker-contract/openapi.json` (`info.version`, shared schemas, `paths: {}`) and `crates/worker-contract/worker-openapi.yaml` (14 worker HTTP operations); `WorkerRegistration.protocol_version` strictly requires `v0.1.0-alpha.0`.
- **Runtime protocol id `rvbench-runtime/0.1.0-alpha`** - `crates/runtime-interface/src/program.rs`
  (`PROTOCOL`); result schema `rvbench-run-result/0.1.0-alpha` (`RESULT_SCHEMA`).
- The alpha milestone is still called *rev4* inside the docs
  (`docs/CHANGELOG-alpha.md`, `docs/acceptance/red-lines.md` section 7); that label describes the
  rev4 alpha delivery, while the wire contract has since moved to 1.5.0.

Contract 1.5.0 (commit `98c0904`) changed the wire surface:

- `JobRequest.runtime` is **required** - there is no implicit default runtime any more
  (`crates/worker-contract/src/lib.rs`, `runtime_ref` / `admit`).
- `RuntimeDecl.default` is **removed** - no runtime is flagged as the default
  (`crates/runtime-interface/src/provider.rs`, `unavailable`).
- `mm` accepts shape rank 2 `[M,K]` or rank 3 `[M,K,N]`; `mv` stays rank 2
  (`crates/worker-contract/src/lib.rs`, rank constraints).

Worker-side responsibilities after the split:

- **metal-interface**: CommandHost::run_captured with bounded output reads (1 GiB must not OOM;
  truncation notice only on stderr), plus the provided run() compatibility facade.
- **runtime-interface**: RuntimeProvider contract with accepts / probe / build only (Prepared,
  Bench and evaluate were removed); RuntimeFailure{kind, details} for build-phase failures.
  Worker-side mirrors of program.json / result / env.json / compile-manifest validators live here
  and are kept byte-aligned with runtime-core conformance fixtures without depending on
  runtime-core.
- **worker-engine**: the Runner owns execution semantics: build -> validate -> smoke (kind=func,
  25% of remaining budget) -> measure (job kind) -> perf (independent capture budget, same argv as
  measure). The worker writes request.json, evaluation.json, smoke.json and replay.sh; times the
  candidate (the runtime never does); injects RVBENCH_THREADS / RVBENCH_BACKEND; discovers installs
  from envs_root (missing env = not-ready, never a crash); maps failures to the protocol failure
  kinds (no string matching).
- **vendors/<vendor>/**: board facts only (chip descriptors, board profiles, metal, perf capture).
  Concrete runtime implementations are gone from upstream; forks add dependency wiring and inject
  RuntimeProvider implementations from runtime repositories.

## Layout

    crates/
      worker-contract/     rvbench-worker-contract      wire types / OpenAPI / validate / Store / canonical JSON / console projection
      worker-cli/          rvbench-worker-cli           the only crate with clap; exposes main::<Vendor>() (vendor crates own the [[bin]])
      worker-webui/        rvbench-worker-webui         console.html / logo / /ui route (axum only)
      metal-interface/     rvbench-metal-interface      machine facts: Metal / BoardProfile / ChipDescriptor / CommandHost (wire-free)
      runtime-interface/   rvbench-runtime-interface    RuntimeProvider / Probe / Build / RuntimeFailure + worker-side validators
      worker-engine/       rvbench-worker-engine        config / pipeline / executor / control plane / HTTP / flags
    vendors/
      _template/           rvbench-worker-template      skeleton for a new vendor (excluded from the workspace)
      spacemit/            rvbench-worker-spacemit      SpacemiT K1 / K3 / K5 board facts (chips + metal; no runtime impl)
      zhihe/ sophgo/       rvbench-worker-zhihe/-sophgo planned vendor shells (descriptors only)
    tools/
      check-boundaries.sh       dependency direction and source boundaries
      check-vendor-scope.sh     fork change whitelist
      capture-baseline.sh       K3 baseline snapshot capture (HTTP side)
      xtask/                    crate `xtask`: vendor.toml <-> Cargo.toml <-> CHIPS consistency
      e2e-smoke.sh              legacy smoke (SKIP after R02; new chain is runtime-spine L2 / spacemit L3)

Root manifest: virtual workspace, `members = ["crates/*", "vendors/*", "tools/xtask"]`,
`exclude = ["vendors/_template"]`, workspace `version = "0.1.0"`, `edition = "2024"`.

Dependency direction is one-way:

    vendors/<v> -> worker-cli -> worker-engine -> worker-contract
                                     |-> metal-interface
                                     |-> runtime-interface -> worker-contract
                                                        |-> metal-interface
                                     |-> worker-webui

worker-engine depends on no vendor crate; metal-interface does not depend on the wire.

## Common commands

    cargo fmt --all --check
    cargo check --workspace --all-targets
    cargo test --workspace                  # 265 unit/integration test functions in the workspace crates
    cargo clippy --workspace --all-targets -- -D warnings

    cargo run -p xtask -- check             # naming consistency
    cargo run -p xtask -- vendors           # vendor table
    sh tools/check-boundaries.sh all        # dependency and source boundaries
    sh tools/check-vendor-scope.sh <vendor> # fork change whitelist (upstream CI skips without an `upstream` remote)
    cargo check --manifest-path vendors/_template/Cargo.toml

Note: the template check may rewrite vendors/_template/Cargo.lock; restore it if you keep a clean
tree (git checkout -- vendors/_template/Cargo.lock).

## Fork model

A vendor forks this repository as rvbench-worker-<vendor> and only changes:

- vendors/<vendor>/: board facts, config, RuntimeProvider construction/injection, docs;
- dependency wiring files: root Cargo.toml / Cargo.lock (for linking runtime implementations),
  check-vendor-scope.sh self-bootstrap exception, and top-level README files.

Everything else (wire semantics, engine, interfaces, tools) must go upstream through a PR and be
merged down. A fork may depend on runtime implementation crates (e.g. `rvbench-runtime-host` from
`runtime-spine-runtime`) so vendors only depend on the CLI plus runtime implementations; see
tools/check-boundaries.sh (the `rvbench-runtime-<id>` whitelist) and docs/acceptance/red-lines.md
red line 5.

## Documentation and status

- invariants.md - cross-repo consistency and invariants.
- observability.md / metrics.json - observability contract.
- crates/worker-contract/ - wire contract, generated types, positive/negative cases.
- docs/CHANGELOG-alpha.md - alpha changes and deletions (rev4 alpha milestone).
- docs/acceptance/red-lines.md - red-line matrix + section 7 (alpha re-verification).
- docs/adr/0001-backend-id.md - backend id axis.
- docs/adr/0002-r02-metal-run-captured.md - metal run_captured + bounded output.
- docs/adr/0003-r03-runtime-interface-contract.md - runtime-interface contract (probe/build).
- docs/adr/0004-r04-worker-pipeline.md - engine Runner / pipeline.
- docs/e2e-smoke.md - legacy smoke (now SKIP; new chain: runtime-spine L2, worker-spacemit L3).
- docs/baseline.md - K3 baseline snapshot plan and measurements.
- docs/dev-env.md - toolchain and environment facts.
- docs/flags.md - worker flag registry ledger.
- docs/phase0-acceptance.md - Phase 0 acceptance checklist.
- docs/vendor-template.md - how to add a new vendor.

Alpha status recorded in this repo (measured 2026-12-01 / rev4 re-verification 2026-12-03, i.e.
before contract 1.5.0 landed): fmt/clippy clean, check-boundaries all PASS, xtask check ok, and
264 test functions in the workspace at that snapshot. The current tree has 265 test functions
(265 = `#[test]` + `#[tokio::test]` attributes across the workspace crates, vendors/_template
excluded because it is not a workspace member). The K3 end-to-end chain (build -> smoke -> measure
-> perf, 11/12 counters) is delivered by rvbench-worker-spacemit with runtime-spine-runtime; its
evidence lives in the delivery workspace, not in this repository.
