# Windows x64 prebuilt benchmark

- Source commit: [f4918272cfb91181f898b99d775cda390eb27ea7](https://github.com/lizardpeter/RenderPathBench/commit/f4918272cfb91181f898b99d775cda390eb27ea7)
- Target: `x86_64-pc-windows-gnu`
- Rust: 1.101.0 (2026-12-22); release profile, ThinLTO.
- Cross-linked with rust-lld and verified Debian MinGW import/static runtime libraries.
- PE32+ x86-64 console executable, ASLR/NX flags present, no external GCC runtime DLL imports. Vulkan is loaded from the installed Windows GPU driver.
- SHA-256: `ac05236404d36d0afadafe0947a842d14ab565a9a231d5d6edf2ae437fd614b1`.

**Build verified; revised timed ETW capture awaits Windows validation.** The previous build completed native SDR D3D12 and Vulkan rendering and D3D12 HDR10 rendering; capture termination failed. This revision also paces warmup, preflights ETW before launching the renderer, decodes UTF-16 console diagnostics, and passes eight Rust tests. The explicit DXGI-copy interop path remains experimental.

Download [renderpathbench.exe](renderpathbench.exe) and run:

```powershell
.\renderpathbench.exe adapters
.\renderpathbench.exe matrix --out results\quick --seconds 15 --warmup-seconds 5 --repeats 1
```

Use `--include-interop` to include the explicit copy path. For meaningful ETW capture, add `--presentmon C:\Tools\PresentMon.exe`. The benchmark writes results locally and does not send them anywhere.
