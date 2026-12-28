# Windows x64 prebuilt benchmark

- Source commit: [36029e425ad3b392b9c6257a628485a363871f7b](https://github.com/lizardpeter/RenderPathBench/commit/36029e425ad3b392b9c6257a628485a363871f7b)
- Target: `x86_64-pc-windows-gnu`
- Rust 1.101.0, release, ThinLTO, cross-linked with rust-lld and verified Debian MinGW libraries.
- SHA-256: `6853bf0eeb4ce26d645f3ea9e71e3cb2fd0a2ae082221441004b10894873b0f7`
- Seventeen Rust tests passed, including marker codec corruption rejection, cursor clipping, sweep planning and older-log compatibility.

Native D3D12/Vulkan HDR10 and 12 hardware queue-depth runs succeeded on an earlier version. The native cursor overlay was exercised at a matched 240 FPS on both renderers. This revision negotiates HDR-capable desktop duplication and decodes the actual texture, with four format codec tests; desktop marker observations still require Windows GPU validation; they do not measure physical panel response. No desktop imagery is stored. For a focused mouse test, run:

```powershell
.\renderpathbench.exe matrix --out results\cursor --color hdr10 --present immediate --cap 240 --cursor-test --pixel-capture --seconds 15 --warmup-seconds 5 --repeats 2
```

See [README](../README.md) for the full suite. Captured position/time is a software observation, not optical click-to-photon.