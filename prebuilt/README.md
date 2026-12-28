# Windows x64 prebuilt benchmark

- Source commit: [4a6dafd31d99732cf7850ddef1ec47cd004c29c7](https://github.com/lizardpeter/RenderPathBench/commit/4a6dafd31d99732cf7850ddef1ec47cd004c29c7)
- Target: `x86_64-pc-windows-gnu`
- Rust 1.101.0, release, ThinLTO, cross-linked with rust-lld and verified Debian MinGW libraries.
- SHA-256: `7fe730cd23c55bb145ac34ef39e75ba240b72eb752ef3c15fdc2008b6057efc2`
- Sixteen Rust tests passed, including marker codec corruption rejection, cursor clipping, sweep planning and older-log compatibility.

Native D3D12/Vulkan HDR10 and 12 hardware queue-depth runs succeeded on an earlier version. The new cursor and independent desktop marker observation paths compile and link but still require Windows GPU validation; they do not measure physical panel response. No desktop imagery is stored. For a focused mouse test, run:

```powershell
.\renderpathbench.exe matrix --out results\cursor --color hdr10 --present immediate --cap 240 --cursor-test --pixel-capture --seconds 15 --warmup-seconds 5 --repeats 2
```

See [README](../README.md) for the full suite. Captured position/time is a software observation, not optical click-to-photon.