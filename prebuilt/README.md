# Windows x64 prebuilt benchmark

- Source commit: [d9d1ba704be1fadd4c1e325a43d2a1b719f8d7a1](https://github.com/lizardpeter/RenderPathBench/commit/d9d1ba704be1fadd4c1e325a43d2a1b719f8d7a1)
- Target: `x86_64-pc-windows-gnu`
- Rust: 1.101.0 (2026-12-22); release profile, ThinLTO.
- Cross-linked with rust-lld and verified Debian MinGW import/static runtime libraries.
- PE32+ x86-64 console executable, ASLR/NX flags present, no external GCC runtime DLL imports. Vulkan is loaded from the installed Windows GPU driver.
- SHA-256: `3097d4092c200e658e197c5872c03658a731e8b817e26b4ac3c4dec5c44a2257`.

**Build verified; revised timed ETW capture awaits Windows validation.** The previous build completed native SDR D3D12 and Vulkan rendering and D3D12 HDR10 rendering; capture termination failed. This revision also paces warmup, preflights ETW via ControlTraceW before launching the renderer, decodes UTF-16 console diagnostics, and passes thirteen Rust tests. This build expands phase timing, queue-depth, workload and HDR suites; native HDR10 rendering has been demonstrated in prior revisions. The new suite and ETW capture still need hardware validation. The explicit DXGI-copy interop path remains experimental.

Download [renderpathbench.exe](renderpathbench.exe) and run:

```powershell
.\renderpathbench.exe adapters
.\renderpathbench.exe matrix --out results\quick --seconds 15 --warmup-seconds 5 --repeats 1
```

Use `--include-interop` to include the explicit copy path. For meaningful ETW capture, add `--presentmon C:\Tools\PresentMon.exe`. The benchmark writes results locally and does not send them anywhere.
