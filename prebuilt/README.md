# Windows x64 prebuilt benchmark

- Source commit: [4d65c542783cde708948a353deaf48a41cf12a07](https://github.com/lizardpeter/RenderPathBench/commit/4d65c542783cde708948a353deaf48a41cf12a07)
- Target: `x86_64-pc-windows-gnu`
- Rust: 1.101.0 (2026-12-22); release profile, ThinLTO.
- Cross-linked with rust-lld and verified Debian MinGW import/static runtime libraries.
- PE32+ x86-64 console executable, ASLR/NX flags present, no external GCC runtime DLL imports. Vulkan is loaded from the installed Windows GPU driver.
- SHA-256: `93300cd4570df5f4dad7e37611c7ea4bc969a8e2ebcc5c7da09d950b7bace295`.

**Build verified; GPU runtime not yet validated.** This binary was cross-compiled, not executed on a Windows GPU. The explicit DXGI-copy interop path is experimental. Windows-hosted CI is a separate build check; neither suggests measured GPU latency absent a hardware run.

Download [renderpathbench.exe](renderpathbench.exe) and run:

```powershell
.\renderpathbench.exe adapters
.\renderpathbench.exe matrix --out results\quick --seconds 15 --warmup-seconds 5 --repeats 1
```

Use `--include-interop` to include the explicit copy path. For meaningful ETW capture, add `--presentmon C:\Tools\PresentMon.exe`. The benchmark writes results locally and does not send them anywhere.
