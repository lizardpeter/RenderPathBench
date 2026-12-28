# Shader provenance

The original source is `workload.hlsl` (no third-party shader source or assets).
Pinned compiler: [Microsoft DXC v1.10.2611](https://github.com/microsoft/DirectXShaderCompiler/releases/tag/v1.10.2611).
Linux x86_64 release archive SHA-256: `71ee050836a94a9086dd8dfae37c7aa82e7bec55743f4601c3c38d6fb648f005`.
Compiler reported `libdxcompiler.so: 1.10(5607-b6a4228f)(1.10.2611.19)`.

From repository root, with dxc on PATH:

```bash
dxc -T vs_6_0 -E vs_main -O3 shaders/workload.hlsl -Fo shaders/workload.vs.dxil
dxc -T ps_6_0 -E ps_main -O3 shaders/workload.hlsl -Fo shaders/workload.ps.dxil
dxc -spirv -fspv-target-env=vulkan1.3 -fvk-invert-y -T vs_6_0 -E vs_main -O3 shaders/workload.hlsl -Fo shaders/workload.vs.spv
dxc -spirv -fspv-target-env=vulkan1.3 -T ps_6_0 -E ps_main -O3 shaders/workload.hlsl -Fo shaders/workload.ps.spv
sha256sum -c shaders/SHA256SUMS
```

Binary shader blobs are included to ensure ordinary builds do not fetch or invoke a shader compiler. DXIL and SPIR-V are equivalent source-level workloads; they need not compile to identical GPU machine code. The graphics pipeline is created before warmup.
