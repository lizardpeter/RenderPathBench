# RenderPathBench

**Native Windows D3D12 vs. Vulkan benchmarking, built in Rust.**

RenderPathBench measures the rendering and presentation paths independently on the same machine. It does not use a cross-API rendering abstraction. The goal is to distinguish CPU submission, GPU work, queueing, compositor behavior and approximate software-visible display latency rather than assume a winner from the API name.

## Status

The initial implementation contains direct D3D12 and Ash/Vulkan rendering backends, an experimental explicit Vulkan-to-D3D12-copy-to-DXGI presentation path, shared presentation/graphics workloads, HDR10/scRGB/SDR format selection, deterministic randomized application-message markers, adapter matching by LUID, a balanced automated A/B runner and CSV/JSON/HTML reporting. Both Windows backends are cross-type-checked; CPU analysis tests can run on Linux. **Native Windows SDR rendering and D3D12 HDR10 rendering have been exercised. Both native HDR10 paths have completed uncapped, balanced A/B rendering. ETW display timing and experimental interop remain unverified.** No illustrative numbers are presented as results.

## Quick start (Windows)

[Download the cross-built Windows x64 executable](prebuilt/renderpathbench.exe) ([build identity and SHA-256](prebuilt/README.md)). No external Rust installation is needed to run the prebuilt executable. The revised timed ETW capture remains to be tested on Windows.

Use stable Rust (the manifest requires Rust 1.85 or newer), the Windows MSVC toolchain and the Vulkan driver installed for your GPU.

```powershell
cargo build --release --locked
.\target\release\renderpathbench.exe adapters
.\target\release\renderpathbench.exe matrix --out results\sdr-clear --color sdr --present fifo --workload clear --repeats 3
```

To include the third interop path, add `--include-interop --repeats 6` to a matrix command (all six API order permutations). It requires compatible external D3D12 texture and timeline-fence import on the same adapter and refuses unsupported devices. This is an explicit **full-frame GPU copy**, not a claimed zero-copy path.

For ETW display timing, obtain the official [PresentMon console executable](https://github.com/GameTechDev/PresentMon/releases) and give its local path:

```powershell
.\target\release\renderpathbench.exe matrix --out results\hdr-clear --color hdr10 --present fifo --workload clear --repeats 3 --presentmon C:\Tools\PresentMon.exe
.\target\release\renderpathbench.exe matrix --out results\hdr-fill --color hdr10 --present immediate --workload fill --draw-calls 16 --repeats 3 --presentmon C:\Tools\PresentMon.exe
.\target\release\renderpathbench.exe matrix --out results\hdr-draws --color hdr10 --present immediate --workload draws --draw-calls 4096 --repeats 3 --presentmon C:\Tools\PresentMon.exe
```

**Enable HDR on the Windows display first** for HDR10 or scRGB. If the requested exact format, color space, present mode, Vulkan feature or swapchain count is unavailable, the run refuses instead of silently falling back. The current primary desktop monitor is the target; put the intended HDR display on the primary monitor. Borderless uses its physical size; windowed uses the requested client dimensions. Optionally select an adapter by LUID using `--adapter`. A hybrid render/output configuration is recorded explicitly. Independent flip is an observed result, not a promise.

Use fresh output directories. Push Escape or close the window to abort the run (never considered a completed sample). The benchmark keeps screen-wide marker changes low contrast by design, but anyone sensitive to repeated visual changes should not watch the test. It does not change OS HDR, VRR, display modes, drivers or global power settings.

## Automated diagnostic suite

The queue-only profile isolates 1/2/3 frames in flight without ETW, useful for diagnosing a clear-only FPS gap. Quick additionally includes CPU draw overhead, GPU fill, matched capped FIFO/immediate and a separately labeled DXGI waitable experiment. Presentation runs only bounded-rate display cases. Full adds 2/4 buffers, additional queue depths, 120/360 FPS caps, heavier draw/fill, and windowed mode. The profile is a controlled scenario sweep, not a full factorial.

```powershell
.\renderpathbench.exe suite --out results\queue --profile queue --colors hdr10 --seconds 8 --warmup-seconds 5 --repeats 2
.\renderpathbench.exe suite --out results\display --profile presentation --colors hdr10 --presentmon C:\Tools\PresentMon.exe
.\renderpathbench.exe suite --out results\full --profile full --colors sdr,hdr10,scrgb --include-interop --plan-only
```

Remove `--plan-only` to run the full suite. The plan reports the number of runs and minimum duration. Every case writes a separate comparison; the suite saves `suite.html`, `suite.csv` and `suite.json` incrementally. Unsupported or incomplete cases remain visible; ETW failure retains app-side data, reports the error and skips further capture attempts instead of hiding missing data or repeatedly retrying.

The raw frame log now separates CPU GPU-fence waits, Vulkan image acquisition, DXGI waitable waits and DXGI backbuffer-index lookup. Index lookup is nested inside latch-to-submit; do not add it again. GPU execution is measured separately when PresentMon captures GPU activity; the CPU fence timer is *not* a GPU timestamp query. Matrix also supports `--dx12-waitable` for an intentionally different queue policy and `--allow-capture-failure` to retain application data if ETW fails. Older CSV files remain readable; missing phase measurements stay null.

## Game cursor vs Windows cursor and independent marker capture

```powershell
.\renderpathbench.exe matrix --out results\cursor --color hdr10 --present immediate --cap 240 --cursor-test --pixel-capture --seconds 15 --warmup-seconds 5 --repeats 2
.\renderpathbench.exe suite --out results\cursor-suite --profile cursor --colors hdr10 --display-cap 240 --seconds 10 --repeats 2
```

Move the physical mouse around inside the benchmark window, ideally along a repeated figure-eight or sweep. Windows' normal arrow is visible; a green crosshair drawn into the swapchain follows the OS cursor sampled immediately before recording commands. The cursor profile covers immediate with one/three slots, FIFO, DXGI-waitable FIFO, and a no-pixel-capture control. All comparisons use the same cursor drawing method in the respective backends.

`--pixel-capture` encodes a 24-bit frame ID and CRC8 into a tiny 136×6 reference strip, then uses a separate D3D11 Desktop Duplication worker process on the same monitor. A worker crash or timeout is reported without discarding the render process results. The observer negotiates HDR-capable Desktop Duplication formats, decodes actual BGRA/RGBA8, RGB10A2, RGBA16 UNORM or scRGB FP16 texture data, reads only the marker strip while the app is foreground, validates contrast and CRC, and never saves desktop imagery. It associates the exact observed frame ID with its recorded trigger/cursor sample. Reports include the desktop update timestamp, when decoded pixels became observable, cursor age, and pixel separation from the OS cursor position sampled at observation. Moving-only gap samples are separate from stationary samples. A no-capture control helps expose capture overhead or composition changes; do not compare capture-on and capture-off as equivalent presentation conditions.

Use `--capture-format bgra8` to request a converted 8-bit capture surface without changing Windows HDR or the game swapchain; the actual texture format is still logged. `--marker-only` renders the same strip without starting a capture worker to isolate marker drawing overhead. Windows may use independent hardware cursor planes and Desktop Duplication can tone-map HDR or fail on unsupported configurations. The observer reports errors/missing samples instead of inferring a measurement. It currently requires a borderless, same-adapter, non-rotated output and bounded FPS. The desktop update timestamp is **not** a physical scanout timestamp, and readback includes capture overhead. Cursor gap is a distance at software observation, not click-to-photon delay.

## Native workload comparison

| Workload | What it does |
| --- | --- |
| `clear` | One color attachment clear, one submit/present. Presentation-path floor, not a full game. |
| `draws` | Clear plus configurable fullscreen triangle draws clipped to a 32×32 region, stressing CPU submission. |
| `fill` | Clear plus configurable alpha-blended fullscreen draws, leaving a small marker strip. |
| Shader | Single HLSL source, offline compiled by the same pinned DXC compiler to DXIL and SPIR-V. No runtime shader compilation. |

Both renderers use the matching exact swapchain image format, identical shader source, sample count 1, identical draw counts and scissor dimensions. They use platform-native synchronization and queue APIs. Match in-flight GPU work at the application level; DXGI and Vulkan presentation queue policies are not inherently equivalent. `--strict-buffers` rejects image-count overrides, and the default matrix uses this strict mode. `--allow-different-buffers` is an explicit exploratory mode and the report flags the difference.

### Single run and capture

```powershell
.\target\release\renderpathbench.exe run --api dx12 --color scrgb --present fifo --window borderless --buffers 3 --frames-in-flight 1 --seconds 60 --out results\single
.\target\release\renderpathbench.exe analyze --run results\single
```

For D3D12, `--waitable` is a separate DXGI-only experiment; it sets maximum frame latency to the requested frame permits and waits on the native frame-latency object before latching. Do not mix this with the default matched test. For Vulkan, `--present mailbox` is standalone only, since DXGI does not provide the same contract.

The matrix alternates D3D12/Vulkan and Vulkan/D3D12 pairs. Every pair shares a deterministic trigger schedule seed, configuration, monitor, adapter, and workload. When interop is included, the runner rotates all six three-API permutations. Each child runs in its own process and saves its own raw data. The matrix rejects monitor/adapter/HDR/depth/nominal refresh/resolution/queue count mismatches. FPS caps use a CPU deadline, not a vendor low-latency integration. For full runs, stabilize thermals and repeat pairs; compare per-run distributions rather than pooling frames blindly.

## Results and interpretation

* `frames.csv`: raw QPC frame start, input-latch, submit, present call/return, deterministic trigger ID/send/receive timestamps and visible marker code. No per-frame file writes during measurement.
* `metadata.json`: run parameters, adapter LUID, output-owning adapter LUID, actual swapchain format/color space, monitor name/nominal refresh/depth, actual image count, queue policy, PID, QPC frequency and completion status.
* `*.presentmon.csv`: actual ETW presentation events from official PresentMon. Use console version supporting `--v1_metrics --qpc_time`. The matrix filters by process, starts ETW before the renderer, verifies the uniquely named trace with Windows ControlTraceW, and uses a fixed-duration capture with a post-render tail. It decodes Windows UTF-16 diagnostics and rejects trace loss or truncated recordings. FPS caps apply during both warmup and measurement. Run the console as administrator for real-time ETW capture; uncapped high-FPS captures can overwhelm PresentMon even on otherwise healthy systems. Start with `--cap 240` for display-timing comparisons and keep uncapped throughput runs separate.
* `summary.json`: FPS, frame time mean/P50/P95/P99/P99.9, present call timing, synthetic trigger-to-latch / present call and optional reported-display metrics.
* `comparison.csv`, `comparison.json`, `comparison.html`: raw per-run summary, actual present-mode distribution, dropped frames and display correlation coverage. `system.txt` records OS and display driver inventory.

### The latency boundary

The synthetic event is posted directly to the benchmark's own window, not injected globally with SendInput. It measures **application-message-to-observed-presentation**, not physical mouse-to-photon or USB polling latency. A low-contrast marker changes on the corresponding rendered frame. ETW PresentMon is the primary software observation. Its Vulkan event may begin at a different layer of the presentation stack than DXGI; do not compare its relative latency blindly across APIs.

The analyzer associates an ETW row to an app present only when one row falls inside that app call interval (or a 2 ms post-return allowance) and the row cannot belong to another frame. Ambiguous matches are counted and excluded. Trigger-to-reported-display is an **estimate**, not actual pixel scanout; high FPS can produce few or zero unambiguous samples. Compare match coverage; never promote a sparse estimate to a conclusion. Desktop duplication and a physical photodiode/camera are independent future verification methods. The results cannot establish actual display panel response.

## Roadmap / deliberately not claimed

- Driver-managed layered DXGI setting is explicitly operator-recorded with `--driver-present-label`; test it in separate runs, without assuming which mode the driver actually chose. Explore zero-copy interop if a safe, supported backbuffer-sharing path is available; current explicit interop is a full-frame copy.
- Automated VRR/overlay and exclusive-fullscreen test fixtures with readback of actual mode; native vendor latency APIs, GPU timestamp query diagnostics, low-latency pulse runner.
- Desktop Duplication pixel/frame-marker verification (with non-capture controls), richer equivalent scene/compute workloads and cold/warm pipeline-hitch tests.
- Native hardware runs and confidence intervals across GPUs, displays, driver versions and Windows builds. The built-in benchmark does not establish which API is universally faster.

## References

- [Microsoft DXGI Flip Model](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/for-best-performance--use-dxgi-flip-model)
- [Khronos Vulkan WSI](https://docs.vulkan.org/spec/latest/chapters/VK_KHR_surface/wsi.html)
- [PresentMon console metrics](https://github.com/GameTechDev/PresentMon/blob/main/README-ConsoleApplication.md)
- [DirectX Shader Compiler](https://github.com/microsoft/DirectXShaderCompiler)

## Hosted Windows runtime diagnostics

Public Windows CI runs a real native SDR DX12 smoke on the virtual display. When the standard runner lacks a native Vulkan driver, its browser-bundled SwiftShader DLL can be supplied explicitly with `run --api vulkan --color sdr --software-vulkan-icd <path-to-vk_swiftshader.dll>`. This accepts only a CPU device, marks its adapter as unmatched software, and never changes normal hardware LUID matching or native comparisons. CI also attempts independent SDR desktop capture and DX12 ETW; virtual/software results are functional smoke tests, not physical GPU or HDR latency data.

The Windows workflow also replays a SHA-256-verified PresentMon v2.6.1 upstream ETL fixture using the pinned console executable. `inspect-presentmon --csv <file> --pid <pid>` validates and summarizes that trace alone, without associating it with unrelated renderer timestamps. This tests the real v1 CSV output contract, not the hosted VM's display performance.
