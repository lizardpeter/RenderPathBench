# Windows x64 prebuilt benchmark

- Source commit: [b3dee8a2a1dd7e46c17f4f57f215d180944393fa](https://github.com/lizardpeter/RenderPathBench/commit/b3dee8a2a1dd7e46c17f4f57f215d180944393fa)
- Target: `x86_64-pc-windows-gnu`
- Rust: 1.101.0 (2026-12-22); release profile, ThinLTO.
- Cross-linked with rust-lld and verified Debian MinGW import/static runtime libraries.
- PE32+ x86-64 console executable, ASLR/NX flags present, no external GCC runtime DLL imports. Vulkan is loaded from the installed Windows GPU driver.
- SHA-256: `0d6987bac95f5f0c1128044d031108102a1adaabe1142b1ae3f63ef9a16d8fdf`.

**Build verified; revised timed ETW capture awaits Windows validation.** The previous build completed native SDR D3D12 and Vulkan rendering and D3D12 HDR10 rendering; capture termination failed. This revision uses timed capture, rejects event loss, and passes seven Rust tests. The explicit DXGI-copy interop path remains experimental.

Download [renderpathbench.exe](renderpathbench.exe) and run:

```powershell
.\renderpathbench.exe adapters
.\renderpathbench.exe matrix --out results\quick --seconds 15 --warmup-seconds 5 --repeats 1
```

Use `--include-interop` to include the explicit copy path. For meaningful ETW capture, add `--presentmon C:\Tools\PresentMon.exe`. The benchmark writes results locally and does not send them anywhere.
