//! Repeatable matched A/B runs. Operating-system settings are never changed.
use anyhow::{Context, Result, ensure};
use clap::Args;
use renderpathbench::{Api, Color, Config, Metadata, Present, SdrFormat, WindowMode, Workload};
use serde::Serialize;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Args, Debug, Clone)]
pub struct Matrix {
    #[arg(long)]
    pub out: PathBuf,
    /// Path to the official PresentMon console executable. Omit for application timestamps only.
    #[arg(long)]
    pub presentmon: Option<PathBuf>,
    #[arg(long, value_enum, default_value = "sdr")]
    pub color: Color,
    #[arg(long, value_enum, default_value = "bgra8")]
    pub sdr_format: SdrFormat,
    #[arg(long, value_enum, default_value = "fifo")]
    pub present: Present,
    #[arg(long, value_enum, default_value = "borderless")]
    pub window: WindowMode,
    #[arg(long, default_value_t = 1280)]
    pub width: u32,
    #[arg(long, default_value_t = 720)]
    pub height: u32,
    #[arg(long, default_value_t = 3)]
    pub buffers: u32,
    #[arg(long, default_value_t = 1)]
    pub frames_in_flight: u32,
    #[arg(long, default_value_t = 10)]
    pub warmup_seconds: u32,
    #[arg(long, default_value_t = 60)]
    pub seconds: u32,
    /// Pairs per matrix. API order alternates to balance thermal/order effects.
    #[arg(long, default_value_t = 3)]
    pub repeats: u32,
    /// Include the explicit Vulkan shared-texture -> D3D12 copy -> DXGI path; use multiples of six repeats for full order balance.
    #[arg(long)]
    pub include_interop: bool,
    #[arg(long, default_value_t = 0)]
    pub cap: u32,
    #[arg(long, value_enum, default_value = "clear")]
    pub workload: Workload,
    #[arg(long, default_value_t = 64)]
    pub draw_calls: u32,
    #[arg(long, default_value_t = 12345)]
    pub seed: u64,
    #[arg(long)]
    pub adapter: Option<String>,
    #[arg(long, default_value = "unrecorded")]
    pub driver_present_label: String,
    /// Allow unequal actual swapchain buffer counts, clearly flagged as incomparable.
    #[arg(long)]
    pub allow_different_buffers: bool,
    /// Compare DX12's latency waitable swapchain to native Vulkan; intentionally different queue policy.
    #[arg(long)]
    pub dx12_waitable: bool,
    /// Retain app-side results when ETW fails; explicitly flag missing display metrics.
    #[arg(long)]
    pub allow_capture_failure: bool,
    /// Display a software game cursor alongside the Windows arrow.
    #[arg(long)]
    pub cursor_test: bool,
    /// Independently decode frame markers in Desktop Duplication.
    #[arg(long)]
    pub pixel_capture: bool,
    #[arg(long, value_enum, default_value="auto")]
    pub capture_format: renderpathbench::CaptureFormat,
    #[arg(long)]
    pub marker_only: bool,
}
#[derive(Serialize)]
struct Row {
    run: String,
    api: Api,
    pair: u32,
    order: u32,
    fps: f64,
    buffer_count: u32,
    frames_in_flight: u32,
    dxgi_waitable: bool,
    frame_p50_ms: f64,
    frame_p95_ms: f64,
    frame_p99_ms: f64,
    trigger_to_present_p50_ms: Option<f64>,
    trigger_to_present_p95_ms: Option<f64>,
    fence_mean_ms: Option<f64>,
    fence_p95_ms: Option<f64>,
    acquire_mean_ms: Option<f64>,
    acquire_p95_ms: Option<f64>,
    waitable_mean_ms: Option<f64>,
    dxgi_index_mean_ms: Option<f64>,
    record_mean_ms: Option<f64>,
    submit_mean_ms: Option<f64>,
    present_mean_ms: Option<f64>,
    capture_error: Option<String>,
    cursor_present_gap_p95_px: Option<f64>,
    cursor_moving_present_gap_p95_px: Option<f64>,
    desktop_matched_frames: Option<u64>,
    desktop_trigger_samples: Option<u64>,
    desktop_trigger_timestamp_p50_ms: Option<f64>,
    desktop_trigger_readback_p50_ms: Option<f64>,
    desktop_cursor_age_p50_ms: Option<f64>,
    desktop_cursor_gap_p95_px: Option<f64>,
    desktop_moving_cursor_gap_p95_px: Option<f64>,
    desktop_moving_cursor_samples: Option<u64>,
    desktop_capture_error: Option<String>,
    pm_display_p50_ms: Option<f64>,
    pm_gpu_active_p50_ms: Option<f64>,
    pm_gpu_active_p95_ms: Option<f64>,
    pm_display_p95_ms: Option<f64>,
    pm_trigger_p50_ms: Option<f64>,
    pm_trigger_samples: Option<u64>,
    pm_matched_frames: Option<u64>,
    pm_rows: Option<u64>,
    present_modes: String,
}
fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
fn num(j: &Value, ptr: &str) -> Option<f64> {
    j.pointer(ptr).and_then(Value::as_f64)
}
fn req(j: &Value, ptr: &str) -> Result<f64> {
    num(j, ptr).ok_or_else(|| anyhow::anyhow!("missing {ptr}"))
}
fn pathstr(p: &Path) -> Result<&str> {
    p.to_str().context("path is not UTF-8")
}
// Start ETW before the renderer, and use a timed tail rather than relying
// on PresentMon's target-exit heuristic.
fn capture_seconds(warmup: u32, measured: u32) -> u32 {
    warmup + measured + 15
}
// PresentMon 2.x uses UTF-16LE for redirected stdout AND stderr on Windows.
// Decode each independently; sharing a file allows the streams to interleave.
fn decode_console_log(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xff, 0xfe])
        || (bytes.len() > 2 && bytes[1] == 0 && bytes[3.min(bytes.len()-1)] == 0)
    {
        let offset = if bytes.starts_with(&[0xff, 0xfe]) { 2 } else { 0 };
        let units: Vec<_> = bytes[offset..].chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}
fn capture_log(stdout: &Path, stderr: &Path) -> Result<String> {
    Ok(format!("{}\n{}", decode_console_log(&fs::read(stdout)?),
        decode_console_log(&fs::read(stderr)?)))
}
fn trace_health(log: &str) -> Result<()> {
    for token in log.split(|c: char| c.is_whitespace() || c == ',' || c == ']') {
        if let Some((key, value)) = token.split_once('=') {
            if matches!(key, "EventsLost" | "BuffersLost" | "OverflowedPresents")
                && value.parse::<u64>().is_ok_and(|n| n > 0)
            {
                anyhow::bail!("PresentMon capture lost events: {token}; close stale benchmark traces or reduce capture FPS");
            }
        }
    }
    for line in log.lines() {
        if line.contains("ETW events were lost") || line.contains("ETW buffers were lost") {
            anyhow::bail!("PresentMon capture lost events: {line}");
        }
    }
    Ok(())
}
fn clean_capture(child: &mut std::process::Child, exe: &Path, session: &str) {
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    // Stop only this matrix's uniquely named session, never another capture.
    let _ = Command::new(exe)
        .args(["--terminate_existing_session", "--session_name", session])
        .output();
}
// Query the named session directly. PresentMon's redirected output is
// buffered; waiting for a text line can incorrectly reject a healthy trace.
#[cfg(windows)]
fn trace_session_ready(session: &str) -> Result<bool> {
    use windows::{core::PCWSTR, Win32::{Foundation::{ERROR_SUCCESS, ERROR_WMI_INSTANCE_NOT_FOUND},
        System::Diagnostics::Etw::{ControlTraceW, CONTROLTRACE_HANDLE, EVENT_TRACE_PROPERTIES, EVENT_TRACE_CONTROL_QUERY}}};
    #[repr(C)]
    struct QueryBuffer {
        properties: EVENT_TRACE_PROPERTIES,
        logger: [u16; 1024],
        file: [u16; 1024],
    }
    let mut data: QueryBuffer = unsafe { std::mem::zeroed() };
    data.properties.Wnode.BufferSize = std::mem::size_of::<QueryBuffer>() as u32;
    data.properties.LoggerNameOffset = std::mem::offset_of!(QueryBuffer, logger) as u32;
    data.properties.LogFileNameOffset = std::mem::offset_of!(QueryBuffer, file) as u32;
    let name: Vec<_> = session.encode_utf16().chain(std::iter::once(0)).collect();
    let status = unsafe { ControlTraceW(CONTROLTRACE_HANDLE::default(), PCWSTR(name.as_ptr()),
        &mut data.properties, EVENT_TRACE_CONTROL_QUERY) };
    if status == ERROR_WMI_INSTANCE_NOT_FOUND {
        return Ok(false);
    }
    ensure!(status == ERROR_SUCCESS, "ETW session query failed: Win32 error {}", status.0);
    ensure!(data.properties.EventsLost == 0 && data.properties.LogBuffersLost == 0 &&
        data.properties.RealTimeBuffersLost == 0, "ETW lost events before renderer startup");
    Ok(true)
}
#[cfg(not(windows))]
fn trace_session_ready(_session: &str) -> Result<bool> {
    anyhow::bail!("ETW requires Windows")
}
fn wait_capture_ready(child: &mut std::process::Child, stdout: &Path, stderr: &Path, session: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let log = capture_log(stdout, stderr)?;
        if let Some(status) = child.try_wait()? {
            anyhow::bail!("PresentMon exited during startup: {status}\n{log}");
        }
        trace_health(&log)?;
        if trace_session_ready(session)? {
            return Ok(());
        }
        ensure!(Instant::now() < deadline, "ETW session did not start: {log}");
        std::thread::sleep(Duration::from_millis(100));
    }
}
fn wait_capture(child: &mut std::process::Child, stdout: &Path, stderr: &Path, exe: &Path, session: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        if let Some(status) = child.try_wait()? {
            let log = capture_log(stdout, stderr)?;
            ensure!(status.success(), "PresentMon capture failed: {status}\n{log}");
            trace_health(&log)?;
            ensure!(log.contains("Stopped recording."), "PresentMon did not confirm capture completion: {log}");
            return Ok(());
        }
        if Instant::now() >= deadline {
            clean_capture(child, exe, session);
            anyhow::bail!("PresentMon timed capture did not finalize; inspect {} and {}", stdout.display(), stderr.display());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
fn compare(meta: &Metadata, other: &Metadata, allow_buffers: bool, allow_waitable: bool) -> Result<()> {
    let a = &meta.actual;
    let b = &other.actual;
    ensure!(
        a.adapter_luid == b.adapter_luid,
        "different render adapter LUID"
    );
    ensure!(
        a.output == b.output && a.output_adapter_luid == b.output_adapter_luid,
        "different monitor/output adapter"
    );
    ensure!(
        a.output_color_space == b.output_color_space
            && a.desktop_bits_per_color == b.desktop_bits_per_color
            && a.nominal_refresh_hz == b.nominal_refresh_hz,
        "desktop HDR/depth/refresh changed between runs"
    );
    ensure!(
        a.width == b.width && a.height == b.height,
        "different swapchain dimensions"
    );
    ensure!(
        allow_buffers || a.buffer_count == b.buffer_count,
        "different actual swapchain image counts"
    );
    ensure!(
        a.frames_in_flight == b.frames_in_flight,
        "different frame permit counts"
    );
    ensure!(
        a.present_request == b.present_request && (allow_waitable || (!a.waitable && !b.waitable)),
        "different presentation policy"
    );
    Ok(())
}
pub fn run(m: Matrix) -> Result<()> {
    ensure!(cfg!(windows), "matrix requires Windows");
    ensure!((1..=20).contains(&m.repeats), "repeats must be 1..20");
    ensure!(
        m.present != Present::Mailbox,
        "mailbox not matched by a DX12 contract"
    );
    if let Some(p) = &m.presentmon {
        ensure!(p.is_file(), "PresentMon executable not found");
    }
    ensure!(
        m.presentmon.is_none() || m.warmup_seconds >= 5,
        "PresentMon runs need at least 5s warmup to initialize capture"
    );
    ensure!(!m.out.exists(), "matrix output exists");
    fs::create_dir_all(&m.out)?;
    let exe = std::env::current_exe()?;
    // Driver and OS facts are metadata only; no settings or global state changed.
    if let Ok(out)=Command::new("powershell.exe").args(["-NoProfile","-Command","Get-CimInstance Win32_VideoController | Select-Object Name,DriverVersion,PNPDeviceID | ConvertTo-Json -Compress; Get-CimInstance Win32_OperatingSystem | Select-Object Caption,BuildNumber,Version | ConvertTo-Json -Compress"]).output(){
        fs::write(m.out.join("system.txt"),out.stdout)?;
    }
    let mut rows = Vec::new();
    let mut previous: Option<Metadata> = None;
    let mut same_buffers = true;
    let mut capture_unavailable: Option<String> = None;
    for pair in 1..=m.repeats {
        // All six permutations of the three APIs, or AB/BA for the default.
        let orders = [
            [Api::Dx12, Api::Vulkan, Api::VulkanDxgiCopy],
            [Api::Vulkan, Api::VulkanDxgiCopy, Api::Dx12],
            [Api::VulkanDxgiCopy, Api::Dx12, Api::Vulkan],
            [Api::Dx12, Api::VulkanDxgiCopy, Api::Vulkan],
            [Api::VulkanDxgiCopy, Api::Vulkan, Api::Dx12],
            [Api::Vulkan, Api::Dx12, Api::VulkanDxgiCopy],
        ];
        let apis = if m.include_interop {
            orders[(pair as usize - 1) % orders.len()].to_vec()
        } else if pair % 2 == 1 {
            vec![Api::Dx12, Api::Vulkan]
        } else {
            vec![Api::Vulkan, Api::Dx12]
        };
        for (order, api) in apis.into_iter().enumerate() {
            let label = match api {
                Api::Dx12 => "dx12",
                Api::Vulkan => "vulkan",
                Api::VulkanDxgiCopy => "vulkan-dxgi-copy",
            };
            let stem = format!("pair-{pair:02}-{}-{label}", order + 1);
            let out = m.out.join(&stem);
            let cfg = Config {
                api,
                color: m.color,
                sdr_format: m.sdr_format,
                present: m.present,
                window: m.window,
                width: m.width,
                height: m.height,
                buffers: m.buffers,
                frames_in_flight: m.frames_in_flight,
                warmup_seconds: m.warmup_seconds,
                seconds: m.seconds,
                cap: m.cap,
                workload: m.workload,
                draw_calls: m.draw_calls,
                seed: m.seed.wrapping_add(pair as u64),
                adapter: m.adapter.clone(),
                software_vulkan_icd: None,
                driver_present_label: m.driver_present_label.clone(),
                strict_buffers: !m.allow_different_buffers,
                waitable: m.dx12_waitable && api == Api::Dx12,
                cursor_test: m.cursor_test,
                pixel_capture: m.pixel_capture,
                capture_format: m.capture_format,
                marker_only:m.marker_only,
                out: out.clone(),
            };
            cfg.validate()?;
            let config_path = m.out.join(format!("{stem}.config.json"));
            fs::write(&config_path, serde_json::to_string_pretty(&cfg)?)?;
            println!("Running pair {pair}, {label}");
            let pm_csv = m.out.join(format!("{stem}.presentmon.csv"));
            let pm_log = m.out.join(format!("{stem}.presentmon.log"));
            let pm_err = m.out.join(format!("{stem}.presentmon.stderr.log"));
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?.as_millis();
            let pm_session = format!("RenderPathBench-{}-{nonce}", std::process::id());
            let duration = capture_seconds(m.warmup_seconds, m.seconds).to_string();
            let mut capture_error = capture_unavailable.as_ref().map(|s| format!("ETW skipped after previous failure: {s}"));
            let mut pm_child = if let Some(path) = m.presentmon.as_ref().filter(|_| capture_error.is_none()) {
                let log = fs::File::create(&pm_log)?;
                let err = fs::File::create(&pm_err)?;
                // Filter by executable name to let ETW start BEFORE the render
                // process exists; analysis still filters the exact child PID.
                let name = exe.file_name().and_then(|s| s.to_str()).context("benchmark executable name")?;
                let mut child = Command::new(path)
                    .args([
                        "--process_name", name,
                        "--v1_metrics",
                        "--qpc_time",
                        "--timed", &duration,
                        "--terminate_after_timed",
                        "--set_circular_buffer_size", "65536",
                        "--no_console_stats",
                        "--session_name", &pm_session,
                        "--track_etw_status",
                        "--output_file", pathstr(&pm_csv)?,
                    ])
                    .stdout(Stdio::from(log))
                    .stderr(Stdio::from(err))
                    .spawn()?;
                if let Err(e) = wait_capture_ready(&mut child, &pm_log, &pm_err, &pm_session) {
                    clean_capture(&mut child, path, &pm_session);
                    if !m.allow_capture_failure {
                        return Err(e.context("PresentMon preflight failed before renderer startup"));
                    }
                    capture_error = Some(format!("PresentMon preflight: {e:#}"));
                    eprintln!("ETW unavailable; retaining application-only run: {e:#}");
                    None
                } else {
                    Some(child)
                }
            } else {
                None
            };
            let launched = Command::new(&exe)
                .arg("run-config")
                .arg("--config")
                .arg(&config_path)
                .spawn();
            let mut game = match launched {
                Ok(child) => child,
                Err(e) => {
                    if let Some(mut pm) = pm_child.take() {
                        clean_capture(&mut pm, m.presentmon.as_deref().unwrap(), &pm_session);
                    }
                    return Err(e.into());
                }
            };
            let status = game.wait()?;
            if let Some(mut pm) = pm_child.take() {
                if !status.success() {
                    clean_capture(&mut pm, m.presentmon.as_deref().unwrap(), &pm_session);
                } else {
                    let capture = wait_capture(&mut pm, &pm_log, &pm_err, m.presentmon.as_deref().unwrap(), &pm_session)
                        .and_then(|_| { ensure!(pm_csv.is_file(), "PresentMon produced no CSV for target; inspect {} and {}", pm_log.display(), pm_err.display()); Ok(()) });
                    if let Err(e) = capture {
                        if !m.allow_capture_failure { return Err(e); }
                        capture_error = Some(format!("{e:#}"));
                        eprintln!("ETW capture invalid; retaining application-only run: {e:#}");
                    }
                }
            }
            ensure!(status.success(), "benchmark child failed: {stem}: {status}");
            let pm_path = if capture_error.is_none() && m.presentmon.is_some() { Some(pm_csv.as_path()) } else { None };
            if let Err(e) = super::analysis::analyze(&out, pm_path) {
                if !m.allow_capture_failure || pm_path.is_none() { return Err(e); }
                capture_error = Some(format!("ETW analysis: {e:#}"));
                eprintln!("ETW analysis invalid; retaining application-only run: {e:#}");
                super::analysis::analyze(&out, None)?;
            }
            if capture_unavailable.is_none() && capture_error.is_some() {
                capture_unavailable = capture_error.clone();
            }
            let meta: Metadata =
                serde_json::from_reader(fs::File::open(out.join("metadata.json"))?)?;
            if let Some(p) = &previous {
                compare(p, &meta, m.allow_different_buffers, m.dx12_waitable)?;
                same_buffers &= p.actual.buffer_count == meta.actual.buffer_count;
            }
            let actual = meta.actual.clone();
            previous = Some(meta);
            let j: Value = serde_json::from_reader(fs::File::open(out.join("summary.json"))?)?;
            rows.push(Row {
                run: stem,
                api,
                pair,
                order: order as u32,
                fps: req(&j, "/fps")?,
                buffer_count: actual.buffer_count,
                frames_in_flight: actual.frames_in_flight,
                dxgi_waitable: actual.waitable,
                frame_p50_ms: req(&j, "/frame_time_ms/p50")?,
                frame_p95_ms: req(&j, "/frame_time_ms/p95")?,
                frame_p99_ms: req(&j, "/frame_time_ms/p99")?,
                trigger_to_present_p50_ms: num(&j, "/trigger_to_present_call_ms/p50"),
                trigger_to_present_p95_ms: num(&j, "/trigger_to_present_call_ms/p95"),
                fence_mean_ms: num(&j, "/gpu_fence_wait_ms/mean"),
                fence_p95_ms: num(&j, "/gpu_fence_wait_ms/p95"),
                acquire_mean_ms: num(&j, "/image_acquire_ms/mean"),
                acquire_p95_ms: num(&j, "/image_acquire_ms/p95"),
                waitable_mean_ms: num(&j, "/dxgi_waitable_ms/mean"),
                dxgi_index_mean_ms: num(&j, "/dxgi_index_lookup_ms/mean"),
                record_mean_ms: num(&j, "/latch_to_submit_ms/mean"),
                submit_mean_ms: num(&j, "/submit_to_present_call_ms/mean"),
                present_mean_ms: num(&j, "/present_call_ms/mean"),
                capture_error,
                cursor_present_gap_p95_px:num(&j,"/cursor/position_gap_at_present_return_px/p95"),
                cursor_moving_present_gap_p95_px:num(&j,"/cursor/moving_position_gap_at_present_return_px/p95"),
                desktop_matched_frames:j.pointer("/desktop/matched_frames").and_then(Value::as_u64),
                desktop_trigger_samples:j.pointer("/desktop/trigger_samples").and_then(Value::as_u64),
                desktop_trigger_timestamp_p50_ms:num(&j,"/desktop/trigger_to_desktop_timestamp_ms/p50"),
                desktop_trigger_readback_p50_ms:num(&j,"/desktop/trigger_to_observed_pixels_ms/p50"),
                desktop_cursor_age_p50_ms:num(&j,"/desktop/cursor_sample_to_desktop_timestamp_ms/p50"),
                desktop_cursor_gap_p95_px:num(&j,"/desktop/cursor_gap_at_capture_px/p95"),
                desktop_moving_cursor_gap_p95_px:num(&j,"/desktop/moving_cursor_gap_at_capture_px/p95"),
                desktop_moving_cursor_samples:j.pointer("/desktop/moving_cursor_samples").and_then(Value::as_u64),
                desktop_capture_error:j.pointer("/desktop/status/error").and_then(Value::as_str).map(str::to_string),
                pm_display_p50_ms: num(&j, "/presentmon/present_to_reported_display_ms/p50"),
                pm_gpu_active_p50_ms: num(&j, "/presentmon/gpu_active_reported_ms/p50"),
                pm_gpu_active_p95_ms: num(&j, "/presentmon/gpu_active_reported_ms/p95"),
                pm_display_p95_ms: num(&j, "/presentmon/present_to_reported_display_ms/p95"),
                pm_trigger_p50_ms: num(
                    &j,
                    "/presentmon/trigger_to_reported_display_estimate_ms/p50",
                ),
                pm_trigger_samples: j
                    .pointer("/presentmon/trigger_samples")
                    .and_then(Value::as_u64),
                pm_matched_frames: j.pointer("/presentmon/matched").and_then(Value::as_u64),
                pm_rows: j.pointer("/presentmon/rows").and_then(Value::as_u64),
                present_modes: j
                    .pointer("/presentmon/modes")
                    .map(|x| x.to_string())
                    .unwrap_or("not measured".into()),
            });
        }
    }
    let output = serde_json::json!({"schema":1,"equal_buffer_counts":same_buffers,"matched_wait_policy":!m.dx12_waitable,"driver_present_label":m.driver_present_label,"rows":rows,"note":"Per-run metrics, no cross-API winner inferred. Inspect present modes and trigger matching coverage. Physical display latency is unmeasured."});
    fs::write(
        m.out.join("comparison.json"),
        serde_json::to_string_pretty(&output)?,
    )?;
    let mut csv = csv::Writer::from_path(m.out.join("comparison.csv"))?;
    for row in &rows {
        csv.serialize(row)?;
    }
    csv.flush()?;
    fn fmt_opt(x: Option<f64>) -> String {
        x.map(|x| format!("{x:.3}")).unwrap_or("n/a".into())
    }
    let mut html = String::from(
        "<!doctype html><meta charset=utf-8><title>RenderPathBench</title><style>body{font:15px system-ui;background:#10141c;color:#e8eef9;max-width:1400px;margin:40px auto;padding:24px}h1{font-size:40px}table{border-collapse:collapse;width:100%;background:#18212f}td,th{padding:12px;text-align:right;border-bottom:1px solid #344259}td:first-child,th:first-child{text-align:left}code{color:#b0e5ff}p{line-height:1.5}th{color:#b0e5ff}</style><h1>RenderPathBench</h1><p>Matched independent native APIs. Software observations only; no physical click-to-photon claim. Actual presentation modes may differ, even with matched requests.</p>",
    );
    if !same_buffers {
        html.push_str("<p><strong>Not strictly comparable: unequal actual swapchain image counts.</strong></p>");
    }
    if m.dx12_waitable {
        html.push_str("<p><strong>Intentional policy comparison: DX12 uses a latency waitable swapchain; Vulkan does not.</strong></p>");
    }
    html.push_str("<table><thead><tr><th>Run</th><th>API</th><th>FPS</th><th>Frame P95 ms</th><th>Frame P99 ms</th><th>App trigger → Present P50 ms</th><th>PM Present → Display P50 ms</th><th>PM Present → Display P95 ms</th><th>PM trigger → Display estimate P50 ms</th><th>Matched events</th><th>Matched frames / rows</th><th>Presentation modes</th></tr></thead><tbody>");
    for r in &rows {
        html.push_str(&format!("<tr><td><code>{}</code></td><td>{:?}</td><td>{:.1}</td><td>{:.3}</td><td>{:.3}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{} / {}</td><td>{}</td></tr>",
        esc(&r.run),r.api,r.fps,r.frame_p95_ms,r.frame_p99_ms,fmt_opt(r.trigger_to_present_p50_ms),fmt_opt(r.pm_display_p50_ms),fmt_opt(r.pm_display_p95_ms),fmt_opt(r.pm_trigger_p50_ms),r.pm_trigger_samples.map(|x|x.to_string()).unwrap_or("n/a".into()),r.pm_matched_frames.map(|x|x.to_string()).unwrap_or("n/a".into()),r.pm_rows.map(|x|x.to_string()).unwrap_or("n/a".into()),esc(&r.present_modes)));
    }
    html.push_str("</tbody></table><h2>Phase breakdown (mean milliseconds)</h2><table><thead><tr><th>Run</th><th>Buffers / slots</th><th>GPU fence</th><th>Vulkan acquire</th><th>DXGI waitable</th><th>DXGI index*</th><th>Latch → submit*</th><th>Submit → Present</th><th>Present call</th><th>Capture status</th></tr></thead><tbody>");
    for r in &rows {
        html.push_str(&format!("<tr><td>{}</td><td>{} / {}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            esc(&r.run),r.buffer_count,r.frames_in_flight,fmt_opt(r.fence_mean_ms),fmt_opt(r.acquire_mean_ms),
            fmt_opt(r.waitable_mean_ms),fmt_opt(r.dxgi_index_mean_ms),fmt_opt(r.record_mean_ms),
            fmt_opt(r.submit_mean_ms),fmt_opt(r.present_mean_ms),esc(r.capture_error.as_deref().unwrap_or(if r.pm_rows.is_some() {"captured"} else {"app only"}))));
    }
    html.push_str("</tbody></table><h2>Cursor and independent desktop marker observation</h2><table><thead><tr><th>Run</th><th>App cursor gap P95 px</th><th>Moving app gap P95 px</th><th>Desktop frames / triggers</th><th>Trigger → desktop timestamp P50 ms</th><th>Trigger → pixels readback P50 ms</th><th>Cursor age at desktop P50 ms</th><th>Moving cursor gap P95 px</th><th>Moving samples</th><th>Capture error</th></tr></thead><tbody>");
    for r in &rows{
        html.push_str(&format!("<tr><td>{}</td><td>{}</td><td>{}</td><td>{} / {}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            esc(&r.run),fmt_opt(r.cursor_present_gap_p95_px),fmt_opt(r.cursor_moving_present_gap_p95_px),
            r.desktop_matched_frames.map(|x|x.to_string()).unwrap_or("n/a".into()),r.desktop_trigger_samples.map(|x|x.to_string()).unwrap_or("n/a".into()),
            fmt_opt(r.desktop_trigger_timestamp_p50_ms),fmt_opt(r.desktop_trigger_readback_p50_ms),fmt_opt(r.desktop_cursor_age_p50_ms),
            fmt_opt(r.desktop_moving_cursor_gap_p95_px),r.desktop_moving_cursor_samples.map(|x|x.to_string()).unwrap_or("n/a".into()),esc(r.desktop_capture_error.as_deref().unwrap_or(""))));
    }
    html.push_str("</tbody></table><p>Desktop Duplication observes a coded marker, not native cursor scanout. The OS cursor position is sampled when the captured frame is received. The readback includes capture overhead; compare the no-capture control.</p><p>* DXGI index lookup is included in latch-to-submit, not additive. CPU fence/acquire calls measure host-side work and waiting, not GPU execution time.</p><p>Raw frame logs, metadata and PresentMon CSV are retained beside this report. Do not infer a universal API advantage from one machine or presentation configuration.</p>");
    fs::write(m.out.join("comparison.html"), html)?;
    println!("Reports: {}", m.out.display());
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timed_capture_includes_warmup_and_tail() {
        assert_eq!(capture_seconds(5, 15), 35);
        assert_eq!(capture_seconds(120, 600), 735);
    }
    #[test]
    fn windows_utf16_log_cannot_hide_lost_events() {
        let raw = "Started recording.\n[ETW Status] EventsLost=766887 BuffersLost=0, OverflowedPresents=0";
        let mut wide = vec![0xff, 0xfe];
        wide.extend(raw.encode_utf16().flat_map(u16::to_le_bytes));
        let decoded = decode_console_log(&wide);
        assert_eq!(decoded, raw);
        assert!(trace_health(&decoded).is_err());
        assert_eq!(decode_console_log(raw.as_bytes()), raw);
    }
    #[test]
    fn reject_overflow_or_lost_events_even_if_csv_omits_them() {
        let healthy = "[ETW Status] BufferFillPct=3.1% EventsLost=0 BuffersLost=0, OverflowedPresents=0";
        assert!(trace_health(healthy).is_ok());
        assert!(trace_health(&format!("{healthy}\n[ETW Status] EventsLost=0 BuffersLost=0, OverflowedPresents=6750")).is_err());
        assert!(trace_health("EventsLost=1").is_err());
        assert!(trace_health("BuffersLost=1").is_err());
    }
}
