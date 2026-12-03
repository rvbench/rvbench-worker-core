<p align="center">
  <img src="crates/worker-webui/assets/rvbench-logo.svg" alt="rvbench" width="720">
</p>

# rvbench-worker-core

The **single upstream repository** for the rvbench worker: one virtual workspace that carries the
shared wire contract and store, the vendor-neutral worker engine, the two interface crates, the CLI
and static console, and the vendor shells that forks extend.

## Alpha runtime architecture (protocol rev4, 2026-12-03)

The runtime side is split out of the worker: this repository is the **general RISC-V worker**
kernel and does **not** ship any concrete runtime implementation (no llvm/triton/spine drivers).
Runtime implementations live in rvbench-runtime-spine-runtime and are injected through the
RuntimeProvider contract by a vendor fork (e.g. rvbench-worker-spacemit).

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
      worker-contract/     wire types / OpenAPI / validate / Store / canonical JSON / console projection
      worker-cli/          the only CLI entry (and the only crate depending on clap)
      worker-webui/        console.html / logo / /ui route (axum only)
      metal-interface/     machine facts: Metal / BoardProfile / ChipDescriptor / CommandHost (wire-free)
      runtime-interface/   RuntimeProvider / Probe / Build / RuntimeFailure + worker-side validators
      worker-engine/       config / pipeline / executor / control plane / HTTP / flags
    vendors/
      _template/           skeleton for a new vendor (not in the workspace)
      spacemit/            SpacemiT K1 / K3 / K5 board facts (chips + metal; no runtime impl)
      zhihe/ sophgo/       planned vendor shells (descriptors only)
    tools/
      check-boundaries.sh       dependency direction and source boundaries
      check-vendor-scope.sh     fork change whitelist
      xtask/                    vendor.toml <-> Cargo.toml <-> CHIPS consistency
      e2e-smoke.sh              legacy smoke (SKIP after R02; new chain is runtime-spine L2 / spacemit L3)

Dependency direction is one-way:

    vendors/<v> -> worker-cli -> worker-engine -> worker-contract
                                      |-> metal-interface
                                      |-> runtime-interface
                                      |-> worker-webui

worker-engine depends on no vendor crate; metal-interface does not depend on the wire.

## Common commands

    cargo check --workspace --all-targets
    cargo test --workspace                  # 264 tests (alpha)
    cargo clippy --workspace --all-targets -- -D warnings

    cargo run -p xtask -- check             # naming consistency
    sh tools/check-boundaries.sh all        # dependency and source boundaries
    sh tools/check-vendor-scope.sh          # fork change whitelist (upstream CI skips)
    cargo check --manifest-path vendors/_template/Cargo.toml

Note: the template check may rewrite vendors/_template/Cargo.lock; restore it if you keep a clean
tree (git checkout -- vendors/_template/Cargo.lock).

## Fork model

A vendor forks this repository as rvbench-worker-<vendor> and only changes:

- vendors/<vendor>/: board facts, config, RuntimeProvider construction/injection, docs;
- dependency wiring files: root Cargo.toml / Cargo.lock (for linking runtime implementations),
  check-vendor-scope.sh self-bootstrap exception, and top-level README files.

Everything else (wire semantics, engine, interfaces, tools) must go upstream through a PR and be
merged down. A fork may depend on runtime implementation crates (e.g. rvbench-runtime-host from
rvbench-runtime-spine-runtime) so vendors only depend on the CLI plus runtime implementations;
see FINAL-2026-12-03 section 1.2 and tools/check-boundaries.sh.

## Documentation and status

- invariants.md - cross-repo consistency and invariants.
- observability.md / metrics.json - observability contract.
- crates/worker-contract/ - wire contract, generated types, positive/negative cases.
- docs/CHANGELOG-alpha.md - alpha changes and deletions (protocol rev4).
- docs/acceptance/red-lines.md - red-line matrix + section 7 (alpha re-verification).
- docs/adr/0002..0004 - metal run_captured, runtime-interface rev4, engine Runner decisions.
- docs/e2e-smoke.md - legacy smoke (now SKIP; new chain: runtime-spine L2, worker-spacemit L3).

Alpha status (2026-12-03): 264 tests green, fmt/clippy clean, check-boundaries all PASS, xtask
check ok. The K3 end-to-end chain (build -> smoke -> measure -> perf, 11/12 counters) is delivered
by rvbench-worker-spacemit with rvbench-runtime-spine-runtime; evidence lives in the delivery
workspace, not in this repository.
