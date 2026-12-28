use anyhow::{Context, Result, ensure};
use renderpathbench::{Actual, Frame, Metadata, Stats, qpc_ms};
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
    warning: String,
}
fn get<'a>(h: &csv::StringRecord, row: &'a csv::StringRecord, n: &str) -> Option<&'a str> {
    h.iter().position(|v| v == n).and_then(|i| row.get(i))
}
fn read_presentmon(path: &Path, pid: u32) -> Result<Vec<PresentRow>> {
    let mut r = csv::Reader::from_path(path)?;
    let h = r.headers()?.clone();
    for k in [
        "ProcessID",
        "QPCTime",
        "Dropped",
        "PresentMode",
        "MsUntilDisplayed",
        "SwapChainAddress",
    ] {
        ensure!(
            h.iter().any(|v| v == k),
            "Missing PresentMon column {k}; use --v1_metrics --qpc_time with display tracking"
        );
    }
    let mut out = Vec::new();
    for row in r.records() {
        let row = row?;
        if get(&h, &row, "ProcessID").and_then(|x| x.parse().ok()) != Some(pid) {
            continue;
        }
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
        trigger_to_present_call_ms:Stats::of(&submit),trigger_count:events.len(),presentmon,
        warning:"Software timestamps only. Event is app-message injection, not a physical mouse click. PresentMon association is conservative and approximate; no physical scanout/pixel measurement. Inspect match coverage and actual present modes.".into()};
    let json = serde_json::to_string_pretty(&result)?;
    fs::write(run.join("summary.json"), &json).context("write summary")?;
    println!("{json}");
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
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
