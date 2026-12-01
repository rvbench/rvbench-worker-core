# vendors/zhihe

知合 Zhihe **Planned 骨架**（PLAN v3 §4.2 / Q5）：`zhihe-a210` 只有 descriptor，
`open()` 一律返回 `ChipUnsupported`，没有 `BoardProfile`、没有 Provider、没有 Metal 实现。

- 能编译：`cargo check -p rvbench-worker-zhihe`
- 启动即显式失败（不伪造能力、不回退别的芯片）：
  `rvbench-worker-zhihe --config config.example.json` → `chip zhihe-a210 is planned: ...`
- 加实现时按 [docs/vendor-template.md](../../docs/vendor-template.md) 的"6 个文件、3 个函数、
  1 个 BoardProfile"清单补：`src/chips/a210.rs` 的 profile、`src/providers/` 的真实 provider、
  `vendor.toml` 的 `providers`，并把 `chips/a210.rs` 的 `STATUS` 从 `Planned` 改成 `Ga`。
