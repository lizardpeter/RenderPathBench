use anyhow::{Context, Result, ensure};
use renderpathbench::{Actual, CapturedFrame, Frame, Metadata, Stats, qpc_ms};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

#[derive(Debug)]
struct PresentRow {
    qpc: i64,
    displayed: Option<f64>,
    gpu_active: Option<f64>,
    render_complete: Option<f64>,
    dropped: bool,
    mode: String,
    swapchain: String,
}
#[derive(Debug, Serialize)]
struct PresentSummary {
    rows: usize,
    shown: usize,
    dropped: usize,
    ambiguous: usize,
    matched: usize,
    trigger_samples: usize,
    modes: BTreeMap<String, usize>,
    present_to_reported_display_ms: Option<Stats>,
    gpu_active_reported_ms: Option<Stats>,
    present_to_render_complete_reported_ms: Option<Stats>,
    trigger_to_reported_display_estimate_ms: Option<Stats>,
}
#[derive(Debug,Serialize)]
struct CursorSummary {
    samples: usize, moving_samples: usize,
    sample_to_present_return_ms: Option<Stats>,
    position_gap_at_present_return_px: Option<Stats>,
    moving_position_gap_at_present_return_px: Option<Stats>,
}
#[derive(Debug,Serialize)]
struct DesktopSummary {
    status: serde_json::Value,
    matched_frames: usize,
    trigger_samples: usize,
    cursor_samples: usize,
    moving_cursor_samples: usize,
    present_to_desktop_timestamp_ms: Option<Stats>,
    present_to_observed_pixels_ms: Option<Stats>,
    trigger_to_desktop_timestamp_ms: Option<Stats>,
    trigger_to_observed_pixels_ms: Option<Stats>,
    cursor_sample_to_desktop_timestamp_ms: Option<Stats>,
    cursor_sample_to_observed_pixels_ms: Option<Stats>,
    cursor_gap_at_capture_px: Option<Stats>,
    moving_cursor_gap_at_capture_px: Option<Stats>,
    observer_pointer_sample_after_desktop_ms: Option<Stats>,
}
fn distance(a:(i32,i32),b:(i32,i32))->f64{
    (f64::from(a.0)-f64::from(b.0)).hypot(f64::from(a.1)-f64::from(b.1))
}
fn cursor_summary(frames:&[Frame],freq:i64)->CursorSummary{
    let(mut ages,mut gaps,mut moving)=(vec![],vec![],vec![]);
    let mut previous=None;
    for f in frames{
        let (Some(x),Some(y),Some(q),Some(ax),Some(ay),Some(aq))=(f.cursor_x,f.cursor_y,f.cursor_sample_qpc,f.os_cursor_after_x,f.os_cursor_after_y,f.os_cursor_after_qpc) else {continue};
        if !(q<=f.latch_qpc&&f.present_end_qpc<=aq){continue;}
        let g=distance((x,y),(ax,ay));ages.push(qpc_ms(f.present_end_qpc-q,freq));gaps.push(g);
        if previous.is_some_and(|p|p!=(x,y)){moving.push(g);}
        previous=Some((x,y));
    }
    CursorSummary{samples:gaps.len(),moving_samples:moving.len(),sample_to_present_return_ms:Stats::of(&ages),
        position_gap_at_present_return_px:Stats::of(&gaps),moving_position_gap_at_present_return_px:Stats::of(&moving)}
}
fn desktop_summary(run:&Path,frames:&[Frame],meta:&Metadata)->Result<Option<DesktopSummary>>{
    let status_file=run.join("desktop-status.json");
    if !status_file.exists(){return Ok(None);}
    let status:serde_json::Value=serde_json::from_reader(fs::File::open(status_file)?)?;
    let p=run.join("desktop-observations.csv");
    let observations:Vec<CapturedFrame>=if p.exists(){csv::Reader::from_path(p)?.deserialize().collect::<Result<_,_>>()?}else{vec![]};
    let freq=meta.qpc_frequency;
    let frame_map:BTreeMap<_,_>=frames.iter().map(|f|(f.frame_id,f)).collect();
    let(mut display,mut observed,mut trigger_display,mut trigger_observed,mut cursor_display,mut cursor_observed,mut gap,mut moving_gap,mut pointer_late)=
        (vec![],vec![],vec![],vec![],vec![],vec![],vec![],vec![],vec![]);
    let(mut matched,mut prior_pointer)=(BTreeSet::new(),None);
    let mut triggers=BTreeSet::new();
    // Failure can leave a useful diagnostic log, but only return latency
    // distributions for a healthy capture, never a partially failed observer.
    if status["error"].is_null(){
        for obs in observations {
            let Some(f)=frame_map.get(&u64::from(obs.frame_id)) else{continue};
            if obs.desktop_present_qpc<f.present_start_qpc || obs.acquire_qpc<obs.desktop_present_qpc
                || obs.readback_qpc<obs.acquire_qpc || !matched.insert(f.frame_id){continue;}
            display.push(qpc_ms(obs.desktop_present_qpc-f.present_start_qpc,freq));
            observed.push(qpc_ms(obs.readback_qpc-f.present_start_qpc,freq));
            if f.trigger_id!=0&&f.trigger_qpc>=meta.recorded_start_qpc&&triggers.insert(f.trigger_id){
                trigger_display.push(qpc_ms(obs.desktop_present_qpc-f.trigger_qpc,freq));
                trigger_observed.push(qpc_ms(obs.readback_qpc-f.trigger_qpc,freq));
            }
            if let (Some(x),Some(y),Some(q))=(f.cursor_x,f.cursor_y,f.cursor_sample_qpc){
                cursor_display.push(qpc_ms(obs.desktop_present_qpc-q,freq));cursor_observed.push(qpc_ms(obs.readback_qpc-q,freq));
                if let (Some(ox),Some(oy),Some(oq))=(obs.os_cursor_x,obs.os_cursor_y,obs.os_cursor_qpc){
                    if oq>=obs.desktop_present_qpc&&oq<=obs.readback_qpc{
                        let g=distance((x,y),(ox,oy));gap.push(g);pointer_late.push(qpc_ms(oq-obs.desktop_present_qpc,freq));
                        if prior_pointer.is_some_and(|p|p!=(ox,oy)){moving_gap.push(g);}
                        prior_pointer=Some((ox,oy));
                    }
                }
            }
        }
    }
    Ok(Some(DesktopSummary{status,matched_frames:matched.len(),trigger_samples:triggers.len(),cursor_samples:gap.len(),moving_cursor_samples:moving_gap.len(),
        present_to_desktop_timestamp_ms:Stats::of(&display),present_to_observed_pixels_ms:Stats::of(&observed),
        trigger_to_desktop_timestamp_ms:Stats::of(&trigger_display),trigger_to_observed_pixels_ms:Stats::of(&trigger_observed),
        cursor_sample_to_desktop_timestamp_ms:Stats::of(&cursor_display),cursor_sample_to_observed_pixels_ms:Stats::of(&cursor_observed),
        cursor_gap_at_capture_px:Stats::of(&gap),moving_cursor_gap_at_capture_px:Stats::of(&moving_gap),observer_pointer_sample_after_desktop_ms:Stats::of(&pointer_late)}))
}
#[derive(Debug, Serialize)]
struct Summary {
    actual: Actual,
    frames: usize,
    seconds: f64,
    fps: f64,
    frame_time_ms: Option<Stats>,
    present_call_ms: Option<Stats>,
    slot_wait_and_latch_ms: Option<Stats>,
    gpu_fence_wait_ms: Option<Stats>,
    image_acquire_ms: Option<Stats>,
    dxgi_waitable_ms: Option<Stats>,
    dxgi_index_lookup_ms: Option<Stats>,
    latch_to_submit_ms: Option<Stats>,
    submit_to_present_call_ms: Option<Stats>,
    trigger_to_latch_ms: Option<Stats>,
    trigger_to_present_call_ms: Option<Stats>,
    trigger_count: usize,
    presentmon: Option<PresentSummary>,
    cursor: Option<CursorSummary>,
    desktop: Option<DesktopSummary>,
    warning: String,
}
fn get<'a>(h: &csv::StringRecord, row: &'a csv::StringRecord, n: &str) -> Option<&'a str> {
    h.iter().position(|v| v.eq_ignore_ascii_case(n)).and_then(|i| row.get(i))
}
fn read_presentmon(path: &Path, pid: u32) -> Result<Vec<PresentRow>> {
    parse_presentmon(csv::Reader::from_path(path)?, pid)
}
fn parse_presentmon<R: std::io::Read>(mut r: csv::Reader<R>, pid: u32) -> Result<Vec<PresentRow>> {
    let h = r.headers()?.clone();
    // PresentMon v2.6.1 v1 metrics use lower-case "ms" prefixes.
    // Treat case variants equivalently, and reject ambiguous duplicate headers.
    let mut seen = BTreeSet::new();
    ensure!(h.iter().all(|v| seen.insert(v.to_ascii_lowercase())), "Duplicate PresentMon column names");
    for k in [
        "ProcessID",
        "QPCTime",
        "Dropped",
        "PresentMode",
        "MsUntilDisplayed",
        "SwapChainAddress",
    ] {
        ensure!(
            h.iter().any(|v| v.eq_ignore_ascii_case(k)),
            "Missing PresentMon column {k}; use --v1_metrics --qpc_time with display tracking"
        );
    }
    let mut out = Vec::new();
    for row in r.records() {
        let row = row?;
        // ETW status is session-wide, not specific to the target process.
        if ["EtwEventsLost", "EtwBuffersLost", "OverflowedPresents"]
            .iter()
            .any(|k| {
                get(&h, &row, k)
                    .and_then(|x| x.parse::<u64>().ok())
                    .is_some_and(|x| x > 0)
            })
        {
            anyhow::bail!("PresentMon reported lost events; rerun trace");
        }
        if get(&h, &row, "ProcessID").and_then(|x| x.parse().ok()) != Some(pid) {
            continue;
        }
        let Some(qpc) = get(&h, &row, "QPCTime").and_then(|s| s.parse::<i64>().ok()) else {
            continue;
        };
        let d = get(&h, &row, "Dropped").unwrap_or("").to_ascii_lowercase();
        let dropped = match d.as_str() {
            "1" | "true" | "dropped" => true,
            "0" | "false" | "presented" => false,
            _ => anyhow::bail!("Unknown PresentMon Dropped field: {d}"),
        };
        let displayed = if dropped {
            None
        } else {
            get(&h, &row, "MsUntilDisplayed")
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|d| d.is_finite() && *d >= 0.0)
        };
        let metric = |names: &[&str]| {
            names
                .iter()
                .find_map(|k| get(&h, &row, k).and_then(|x| x.parse::<f64>().ok()))
                .filter(|v| v.is_finite() && *v >= 0.0)
        };
        out.push(PresentRow {
            qpc,
            displayed,
            gpu_active: metric(&["MsGPUActive", "GPUTime"]),
            render_complete: metric(&["MsUntilRenderComplete"]),
            dropped,
            mode: get(&h, &row, "PresentMode").unwrap().into(),
            swapchain: get(&h, &row, "SwapChainAddress").unwrap().into(),
        })
    }
    out.sort_by_key(|x| x.qpc);
    Ok(out)
}
/// Validate a standalone PresentMon CSV without associating it with unrelated
/// renderer timestamps (e.g. when replaying an upstream ETL fixture).
pub fn inspect_presentmon(path: &Path, pid: u32) -> Result<()> {
    let rows = read_presentmon(path, pid)?;
    ensure!(!rows.is_empty(), "PresentMon had no rows for this PID");
    let displayed: Vec<_> = rows.iter().filter_map(|p| p.displayed).collect();
    let gpu: Vec<_> = rows.iter().filter_map(|p| p.gpu_active).collect();
    let complete: Vec<_> = rows.iter().filter_map(|p| p.render_complete).collect();
    let dropped = rows.iter().filter(|p| p.dropped).count();
    println!("{}", serde_json::to_string_pretty(&serde_json::json!({
        "pid": pid, "rows": rows.len(), "shown": displayed.len(), "dropped": dropped,
        "first_qpc": rows.first().unwrap().qpc, "last_qpc": rows.last().unwrap().qpc,
        "present_to_reported_display_ms": Stats::of(&displayed),
        "gpu_active_reported_ms": Stats::of(&gpu),
        "present_to_render_complete_reported_ms": Stats::of(&complete),
        "scope": "Standalone trace diagnostics only; no application frame association or physical latency measurement"
    }))?);
    Ok(())
}
/// Accept a frame association only if exactly one observed present falls within
/// its app call window or 2 ms after return AND it belongs to no other frame's window.
fn associate(
    frames: &[Frame],
    presents: &[PresentRow],
    freq: i64,
) -> Result<(usize, usize, Vec<f64>)> {
    let grace = (freq as f64 * 0.002).round() as i64;
    let mut ambiguous = 0;
    let mut matches = 0;
    let mut associated: Vec<Option<&PresentRow>> = vec![None; frames.len()];
    for (i, p) in presents.iter().enumerate() {
        let lo = frames.partition_point(|f| f.present_end_qpc.saturating_add(grace) < p.qpc);
        let hi = frames.partition_point(|f| f.present_start_qpc <= p.qpc);
        if hi <= lo {
            continue;
        }
        if hi - lo != 1 {
            ambiguous += 1;
            continue;
        }
        let f = &frames[lo];
        let row_lo = presents.partition_point(|x| x.qpc < f.present_start_qpc);
        let row_hi = presents.partition_point(|x| x.qpc <= f.present_end_qpc.saturating_add(grace));
        if row_hi - row_lo != 1 || row_lo != i {
            ambiguous += 1;
            continue;
        }
        associated[lo] = Some(p);
        matches += 1;
    }
    let mut events = Vec::new();
    let mut active = 0;
    let mut resolved = true;
    for (frame, p) in frames.iter().zip(associated) {
        if frame.trigger_id == 0 {
            continue;
        }
        if frame.trigger_id != active {
            active = frame.trigger_id;
            resolved = false
        }
        if resolved {
            continue;
        }
        match p {
            Some(row) if row.dropped => {}
            Some(row) => {
                if let Some(d) = row.displayed {
                    let latency = qpc_ms(row.qpc - frame.trigger_qpc, freq) + d;
                    if latency >= 0.0 && latency.is_finite() {
                        events.push(latency);
                    }
                }
                resolved = true;
            }
            None => {
                resolved = true;
            } // earlier unknown: no later-frame guess
        }
    }
    Ok((matches, ambiguous, events))
}
pub fn analyze(run: &Path, pm: Option<&Path>) -> Result<()> {
    let meta: Metadata = serde_json::from_reader(fs::File::open(run.join("metadata.json"))?)?;
    ensure!(
        meta.schema == 1 && meta.qpc_frequency > 0,
        "unknown metadata schema or invalid counter rate"
    );
    ensure!(
        meta.end_reason == "completed",
        "run was not completed: {}",
        meta.end_reason
    );
    let mut reader = csv::Reader::from_path(run.join("frames.csv"))?;
    let f: Vec<Frame> = reader.deserialize().collect::<Result<_, _>>()?;
    ensure!(f.len() >= 2, "insufficient recorded frames");
    ensure!(
        f.windows(2)
            .all(|w| w[1].frame_id == w[0].frame_id + 1
                && w[1].frame_start_qpc >= w[0].present_end_qpc),
        "non-monotonic or missing frame IDs"
    );
    ensure!(
        f.iter().all(|x| x.frame_start_qpc <= x.latch_qpc
            && x.latch_qpc <= x.submit_qpc
            && x.submit_qpc <= x.present_start_qpc
            && x.present_start_qpc <= x.present_end_qpc),
        "invalid per-frame timestamps"
    );
    let freq = meta.qpc_frequency;
    let elapsed = qpc_ms(
        f.last().unwrap().frame_start_qpc - f[0].frame_start_qpc,
        freq,
    ) / 1000.;
    ensure!(elapsed > 0., "run duration zero");
    let intervals: Vec<_> = f
        .windows(2)
        .map(|x| qpc_ms(x[1].frame_start_qpc - x[0].frame_start_qpc, freq))
        .collect();
    let calls: Vec<_> = f
        .iter()
        .map(|x| qpc_ms(x.present_end_qpc - x.present_start_qpc, freq))
        .collect();
    let mut events = BTreeSet::new();
    let mut latch = Vec::new();
    let mut submit = Vec::new();
    for x in &f {
        if x.trigger_id != 0
            && x.trigger_qpc >= meta.recorded_start_qpc
            && events.insert(x.trigger_id)
        {
            ensure!(
                x.trigger_qpc <= x.trigger_received_qpc && x.trigger_received_qpc <= x.latch_qpc,
                "invalid trigger timestamp"
            );
            latch.push(qpc_ms(x.latch_qpc - x.trigger_qpc, freq));
            submit.push(qpc_ms(x.present_start_qpc - x.trigger_qpc, freq));
        }
    }
    let presentmon = if let Some(path) = pm {
        let all = read_presentmon(path, meta.pid)?;
        let rows: Vec<_> = all
            .into_iter()
            .filter(|p| p.qpc >= f[0].present_start_qpc && p.qpc <= meta.recorded_end_qpc)
            .collect();
        ensure!(
            !rows.is_empty(),
            "PresentMon had no rows for this PID/recorded time span"
        );
        // Timed captures must span the measured interval rather than silently
        // summarize a truncated recording. Allow two frame intervals or 250 ms
        // for boundary events, whichever is longer.
        let tolerance_ms = (2.0 * intervals.iter().copied().fold(0.0_f64, f64::max)).max(250.0);
        let first_gap = qpc_ms(rows[0].qpc - f[0].present_start_qpc, freq);
        let last_gap = qpc_ms(f.last().unwrap().present_start_qpc - rows.last().unwrap().qpc, freq);
        ensure!(first_gap <= tolerance_ms && last_gap <= tolerance_ms,
            "PresentMon capture did not span the measurement (start gap {first_gap:.2} ms, end gap {last_gap:.2} ms)");
        let chains: BTreeSet<_> = rows.iter().map(|x| x.swapchain.as_str()).collect();
        ensure!(
            chains.len() == 1,
            "multiple swapchains detected; isolate the target swapchain"
        );
        let mut modes = BTreeMap::new();
        for x in &rows {
            *modes.entry(x.mode.clone()).or_insert(0) += 1;
        }
        let displayed: Vec<_> = rows.iter().filter_map(|p| p.displayed).collect();
        let (matched, ambiguous, latency) = associate(&f, &rows, freq)?;
        Some(PresentSummary {
            rows: rows.len(),
            shown: displayed.len(),
            dropped: rows.iter().filter(|p| p.dropped).count(),
            ambiguous,
            matched,
            trigger_samples: latency.len(),
            modes,
            present_to_reported_display_ms: Stats::of(&displayed),
            gpu_active_reported_ms: Stats::of(
                &rows.iter().filter_map(|p| p.gpu_active).collect::<Vec<_>>(),
            ),
            present_to_render_complete_reported_ms: Stats::of(
                &rows
                    .iter()
                    .filter_map(|p| p.render_complete)
                    .collect::<Vec<_>>(),
            ),
            trigger_to_reported_display_estimate_ms: Stats::of(&latency),
        })
    } else {
        None
    };
    let phase = |pick: fn(&Frame) -> Option<i64>| -> Option<Stats> {
        Stats::of(&f.iter().filter_map(pick).filter(|&v| v >= 0).map(|v| qpc_ms(v, freq)).collect::<Vec<_>>())
    };
    let cursor = meta.config.cursor_test.then(||cursor_summary(&f,freq));
    let desktop = desktop_summary(run,&f,&meta)?;
    let result=Summary{actual:meta.actual,frames:f.len(),seconds:elapsed,fps:(f.len()-1) as f64/elapsed,
        frame_time_ms:Stats::of(&intervals),present_call_ms:Stats::of(&calls),
        slot_wait_and_latch_ms:Stats::of(&f.iter().map(|x|qpc_ms(x.latch_qpc-x.frame_start_qpc,freq)).collect::<Vec<_>>()),
        gpu_fence_wait_ms:phase(|x| x.gpu_fence_wait_ticks),
        image_acquire_ms:phase(|x| x.image_acquire_ticks),
        dxgi_waitable_ms:phase(|x| x.dxgi_waitable_ticks),
        dxgi_index_lookup_ms:phase(|x| x.dxgi_index_lookup_ticks),
        latch_to_submit_ms:Stats::of(&f.iter().map(|x|qpc_ms(x.submit_qpc-x.latch_qpc,freq)).collect::<Vec<_>>()),
        submit_to_present_call_ms:Stats::of(&f.iter().map(|x|qpc_ms(x.present_start_qpc-x.submit_qpc,freq)).collect::<Vec<_>>()),
        trigger_to_latch_ms:Stats::of(&latch),
        trigger_to_present_call_ms:Stats::of(&submit),trigger_count:events.len(),presentmon,cursor,desktop,
        warning:"Software timestamps only. Event is app-message injection, not a physical mouse click. PresentMon association is conservative and approximate; desktop observation is separate and optional; no physical monitor scanout or pixel-response measurement. Inspect match coverage, capture status and actual present modes.".into()};
    let json = serde_json::to_string_pretty(&result)?;
    fs::write(run.join("summary.json"), &json).context("write summary")?;
    println!("{json}");
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    // Column spellings/order from PresentMon v2.6.1 CsvOutput.cpp;
    // values below are synthetic to make the expected behavior explicit.
    const V1_HEADER: &str = "Application,ProcessID,SwapChainAddress,Runtime,SyncInterval,PresentFlags,Dropped,TimeInSeconds,msInPresentAPI,msBetweenPresents,AllowsTearing,PresentMode,msUntilRenderComplete,msUntilDisplayed,msBetweenDisplayChange,msFlipDelay,msUntilRenderStart,msGPUActive,msGPUVideoActive,msSinceInput,QPCTime,EtwBufferFillPct,EtwBuffersInUse,EtwTotalBuffers,EtwEventsLost,EtwBuffersLost,OverflowedPresents";
    fn parse_fixture(rows: &str) -> Result<Vec<PresentRow>> {
        let text = format!("\u{feff}{V1_HEADER}\n{rows}");
        parse_presentmon(csv::Reader::from_reader(text.as_bytes()), 42)
    }
    #[test]
    fn real_v1_header_handles_shown_dropped_pid_and_gpu_metrics() {
        let rows = parse_fixture(concat!(
            "bench.exe,42,0x1,DXGI,1,0,1,0.1,0.1,4.0,0,Composed: Flip,0.7,0,0,0,0,0.5,0,0,200,0,2,256,0,0,0\n",
            "other.exe,43,0x2,DXGI,1,0,0,0.1,0.1,4.0,0,Composed: Flip,0.8,4.5,4.5,0,0,0.3,0,0,150,0,2,256,0,0,0\n",
            "bench.exe,42,0x1,DXGI,1,0,0,0.1,0.1,4.0,0,Hardware: Independent Flip,1.25,8.5,8.5,0,0,0.75,0,0,100,0,2,256,0,0,0\n"
        )).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].qpc, 100);
        assert_eq!(rows[0].displayed, Some(8.5));
        assert_eq!(rows[0].gpu_active, Some(0.75));
        assert_eq!(rows[0].render_complete, Some(1.25));
        assert_eq!(rows[0].mode, "Hardware: Independent Flip");
        assert!(rows[1].dropped && rows[1].displayed.is_none());
    }
    #[test]
    fn session_loss_rejected_even_in_non_target_row() {
        let err = parse_fixture(
            "other.exe,43,0x2,DXGI,1,0,0,0.1,0.1,4.0,0,Composed: Flip,0.8,4.5,4.5,0,0,0.3,0,0,150,0,2,256,1,0,0\n"
        ).unwrap_err();
        assert!(err.to_string().contains("lost events"));
    }
    #[test]
    fn legacy_uppercase_headers_and_optional_metrics_remain_supported() {
        let csv = "ProcessID,QPCTime,Dropped,PresentMode,MsUntilDisplayed,SwapChainAddress\n42,100,0,Composed: Flip,3.5,0x1\n";
        let rows = parse_presentmon(csv::Reader::from_reader(csv.as_bytes()), 42).unwrap();
        assert_eq!(rows[0].displayed, Some(3.5));
        assert!(rows[0].gpu_active.is_none() && rows[0].render_complete.is_none());
    }
    #[test]
    fn legacy_csv_inputs_leave_new_phases_missing() {
        let content = "frame_id,frame_start_qpc,latch_qpc,submit_qpc,present_start_qpc,present_end_qpc,trigger_id,trigger_qpc,trigger_received_qpc,marker_code\n0,0,1,2,3,4,0,0,0,0\n";
        let row: Frame = csv::Reader::from_reader(content.as_bytes()).deserialize().next().unwrap().unwrap();
        assert!(row.gpu_fence_wait_ticks.is_none() && row.image_acquire_ticks.is_none());
    }
    fn f(t: i64) -> Frame {
        Frame {
            frame_id: 0,
            frame_start_qpc: t - 10,
            latch_qpc: t - 8,
            submit_qpc: t - 3,
            present_start_qpc: t,
            present_end_qpc: t + 1,
            trigger_id: 1,
            trigger_qpc: t - 5,
            trigger_received_qpc: t - 4,
            marker_code: 1,
            gpu_fence_wait_ticks: None,
            image_acquire_ticks: None,
            dxgi_waitable_ticks: None,
            dxgi_index_lookup_ticks: None,
            cursor_x:None,cursor_y:None,cursor_sample_qpc:None,os_cursor_after_x:None,os_cursor_after_y:None,os_cursor_after_qpc:None,
        }
    }
    fn p(t: i64) -> PresentRow {
        PresentRow {
            qpc: t,
            displayed: Some(2.),
            gpu_active: None,
            render_complete: None,
            dropped: false,
            mode: "test".into(),
            swapchain: "1".into(),
        }
    }
    #[test]
    fn reject_ambiguous() {
        let (n, a, v) = associate(&[f(100), f(101)], &[p(101)], 1000).unwrap();
        assert_eq!((n, a, v.len()), (0, 1, 0));
    }
    #[test]
    fn unique_match() {
        let (n, a, v) = associate(&[f(100), f(110)], &[p(100), p(110)], 1000).unwrap();
        assert_eq!((n, a, v), (2, 0, vec![7.]));
    }
}
