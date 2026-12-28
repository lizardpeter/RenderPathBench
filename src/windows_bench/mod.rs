mod desktop;
mod dx12;
mod interop;
mod vulkan;
mod win;
use anyhow::{Context, Result, ensure};
use renderpathbench::{Actual, Api, Config, Frame, Metadata, PrepareTimes, Times, marker};
use std::{
    io::Write,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub trait Backend {
    fn actual(&self) -> &Actual;
    /// Wait for a reusable frame slot before late sampling the input.
    fn prepare(&mut self, frame: u64) -> Result<PrepareTimes>;
    fn draw_present(&mut self, frame: u64, color: [f32; 4], overlay: Option<&renderpathbench::Overlay>) -> Result<Times>;
    fn finish(&mut self) -> Result<()>;
}
pub fn desktop_worker(config:&Path)->Result<()> {desktop::worker(config)}
pub fn adapters() -> Result<()> {
    win::list_adapters()
}
pub fn run(config: Config) -> Result<()> {
    ensure!(
        !config.out.exists(),
        "output directory already exists: {}",
        config.out.display()
    );
    let window = win::Window::new(&config)?;
    let outputs = win::output_for_window(window.hwnd)?;
    ensure!(
        config.color == renderpathbench::Color::Sdr || outputs.hdr,
        "HDR requested but Windows display output does not report HDR10/PQ"
    );
    let adapter = win::choose_adapter(config.adapter.as_deref(), &outputs.adapter_luid)?;
    let mut backend: Box<dyn Backend> = match config.api {
        Api::Dx12 => Box::new(dx12::Dx12::new(&config, &window, &adapter, &outputs)?),
        Api::Vulkan => Box::new(vulkan::Vulkan::new(&config, &window, &adapter, &outputs)?),
        Api::VulkanDxgiCopy => {
            Box::new(interop::Interop::new(&config, &window, &adapter, &outputs)?)
        }
    };
    let actual = backend.actual().clone();
    ensure!(
        actual.width == window.width && actual.height == window.height,
        "swapchain dimensions differ from window"
    );
    ensure!(
        !config.strict_buffers || actual.buffer_count == config.buffers,
        "actual buffer count differs: {}",
        actual.buffer_count
    );
    std::fs::create_dir_all(&config.out)?;
    println!("{}", serde_json::to_string_pretty(&actual)?);
    let freq = win::frequency()?;
    let stop = Arc::new(AtomicBool::new(false));
    let mut frames = Vec::with_capacity((config.seconds as usize * 5000).min(3_000_000));
    let mut capture = None;
    let mut capture_failure = None;
    if config.pixel_capture {
        if actual.adapter_luid != actual.output_adapter_luid {
            capture_failure = Some("capture requires matching render/output adapter".to_string());
        } else {
            match desktop::Capture::start(actual.output_adapter_luid.clone(),actual.output.clone(),window.hwnd,window.width,window.height,&config.out,config.warmup_seconds+config.seconds+20,config.capture_format) {
                Ok(c)=>capture=Some(c),
                Err(e)=>{eprintln!("Desktop observation unavailable: {e:#}");capture_failure=Some(format!("{e:#}"));}
            }
        }
    }
    if config.cursor_test {println!("Move the mouse inside the benchmark window; green crosshair is the game cursor. Native Windows arrow is unchanged.");}
    let mut overlay=renderpathbench::Overlay::default();
    let warm_start = win::qpc();
    let warm_end = warm_start + freq * i64::from(config.warmup_seconds);
    let mut next_deadline = warm_start;
    let mut frame_id = 0_u64;
    let mut recorded_start = None;
    let mut injector = None;
    let mut end_reason = String::from("completed");
    let outcome = (|| -> Result<()> {
        loop {
            if !window.pump() {
                end_reason = "window closed or Escape".into();
                break;
            }
            let now = win::qpc();
            if now >= warm_end && recorded_start.is_none() {
                window.verify_foreground()?;
                recorded_start = Some(now);
                next_deadline = now;
                injector = Some(win::Injector::start(
                    window.hwnd,
                    stop.clone(),
                    config.seed,
                )?);
            }
            if let Some(start) = recorded_start {
                if now - start >= freq * i64::from(config.seconds) {
                    window.verify_foreground()?;
                    let again = win::output_for_window(window.hwnd)?;
                    ensure!(
                        outputs.adapter_luid == again.adapter_luid
                            && outputs.name == again.name
                            && outputs.refresh == again.refresh
                            && outputs.color_space == again.color_space
                            && outputs.bits == again.bits,
                        "display configuration changed during recording"
                    );
                    break;
                }
            }
            // Pace *every* frame, including warmup. Uncapped warmup can
            // overwhelm a trace before a capped measurement begins.
            if config.cap > 0 {
                win::wait_until(next_deadline, freq, &window)?;
                if !window.pump() {
                    end_reason = "window closed or Escape".into();
                    break;
                }
                let period = (freq / i64::from(config.cap)).max(1);
                // Do not compensate for missed frames with a burst.
                next_deadline = (next_deadline + period).max(win::qpc());
            }
            let start = win::qpc();
            let prepare = backend.prepare(frame_id)?;
            if !window.pump() {
                end_reason = "window closed or Escape".into();
                break;
            }
            let (trigger, trigger_qpc, recv) = win::trigger();
            let cursor=if config.cursor_test {window.cursor_sample()}else{None};
            let latch = win::qpc();
            let (marker_code, rgba) = marker(config.color, trigger, frame_id);
            let overlay_ref=if config.cursor_test || capture.is_some() || config.marker_only {
                overlay.update(frame_id,config.color,cursor.map(|c|(c.0,c.1)),window.width,window.height,capture.is_some()||config.marker_only);
                Some(&overlay)
            }else{None};
            let t = backend.draw_present(frame_id, rgba, overlay_ref)?;
            let cursor_after=if config.cursor_test {window.cursor_sample()}else{None};
            if recorded_start.is_some() {
                ensure!(
                    frames.len() < frames.capacity(),
                    "frame log capacity exceeded; reduce duration or enable cap"
                );
                frames.push(Frame {
                    frame_id,
                    frame_start_qpc: start,
                    latch_qpc: latch,
                    submit_qpc: t.submit,
                    present_start_qpc: t.present_start,
                    present_end_qpc: t.present_end,
                    trigger_id: trigger,
                    trigger_qpc,
                    trigger_received_qpc: recv,
                    marker_code,
                    gpu_fence_wait_ticks: prepare.gpu_fence_wait_ticks,
                    image_acquire_ticks: prepare.image_acquire_ticks,
                    dxgi_waitable_ticks: prepare.dxgi_waitable_ticks,
                    dxgi_index_lookup_ticks: t.dxgi_index_lookup_ticks,
                    cursor_x: cursor.map(|c|c.0),cursor_y:cursor.map(|c|c.1),cursor_sample_qpc:cursor.map(|c|c.2),
                    os_cursor_after_x:cursor_after.map(|c|c.0),os_cursor_after_y:cursor_after.map(|c|c.1),os_cursor_after_qpc:cursor_after.map(|c|c.2),
                });
            }
            frame_id += 1;
        }
        Ok(())
    })();
    stop.store(true, Ordering::Release);
    if let Some(injector) = injector {
        injector.join()?;
    }
    let end = win::qpc();
    if let Err(e) = &outcome {
        end_reason = format!("aborted: {e:#}")
    }
    if let Err(e) = backend.finish() {
        end_reason = format!("device finish failed: {e:#}")
    }
    if let Some(c)=capture {
        // A short observation tail follows the measured render interval.
        std::thread::sleep(std::time::Duration::from_millis(120));
        c.finish()?;
    } else if let Some(e)=capture_failure {desktop::CaptureData::failed(e).save(&config.out)?;}
    // Flush only after measurement, not one filesystem write per frame.
    persist(
        &config.out,
        &frames,
        &Metadata {
            schema: 1,
            config: config.clone(),
            actual,
            qpc_frequency: freq,
            pid: std::process::id(),
            recorded_start_qpc: recorded_start.unwrap_or(end),
            recorded_end_qpc: end,
            end_reason: end_reason.clone(),
        },
    )?;
    outcome?;
    ensure!(end_reason == "completed", "{end_reason}");
    println!(
        "{} frames recorded to {}",
        frames.len(),
        config.out.display()
    );
    Ok(())
}
fn persist(path: &Path, frames: &[Frame], meta: &Metadata) -> Result<()> {
    let mut w = csv::Writer::from_path(path.join("frames.csv"))?;
    for row in frames {
        w.serialize(row)?;
    }
    w.flush()?;
    let mut out = std::fs::File::create(path.join("metadata.json"))?;
    serde_json::to_writer_pretty(&mut out, meta).context("metadata")?;
    out.write_all(b"\n")?;
    Ok(())
}
