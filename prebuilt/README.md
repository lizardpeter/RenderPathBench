# Windows x64 prebuilt benchmark

- Source commit: [df680e0b452194e09a9d8b575280152853e0dd92](https://github.com/lizardpeter/RenderPathBench/commit/df680e0b452194e09a9d8b575280152853e0dd92)
- Target: `x86_64-pc-windows-gnu`
- Rust 1.101.0, release, ThinLTO, cross-linked with rust-lld and verified Debian MinGW libraries.
- SHA-256: `144537f8d8b980bbc63ca824c91a76bfeb61d823b223ed0713cf081ec07055b0`
- Seventeen Rust tests passed, including marker codec corruption rejection, cursor clipping, sweep planning and older-log compatibility.

Native D3D12/Vulkan HDR10 and 12 hardware queue-depth runs succeeded on an earlier version. The native cursor overlay was exercised at a matched 240 FPS on both renderers. This revision negotiates HDR-capable desktop duplication and decodes the actual texture, with four format codec tests; desktop marker observations still require Windows GPU validation. The observer now runs in a monitored separate process so capture-worker faults are isolated. All three app-side backends completed at 240 FPS in an earlier revision; they do not measure physical panel response. No desktop imagery is stored. For a focused mouse test, run:

```powershell
.\renderpathbench.exe matrix --out results\cursor --color hdr10 --present immediate --cap 240 --cursor-test --pixel-capture --seconds 15 --warmup-seconds 5 --repeats 2
```

See [README](../README.md) for the full suite. Captured position/time is a software observation, not optical click-to-photon.