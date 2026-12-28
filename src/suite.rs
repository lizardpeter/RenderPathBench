//! A capability-aware experiment plan: separate high-FPS throughput from
//! bounded-rate ETW display observations. Preserve partial results.
use anyhow::{Context, Result, ensure};
use clap::{Args, ValueEnum};
use renderpathbench::{Color, Present, SdrFormat, WindowMode, Workload};
use serde::Serialize;
use serde_json::{Value, json};
use std::{fs, path::{Path, PathBuf}};
use crate::matrix::Matrix;

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Profile { Queue, Presentation, Cursor, Quick, Full }
#[derive(Args, Debug)]
pub struct Suite {
    #[arg(long)]
    pub out: PathBuf,
    #[arg(long, value_enum, default_value = "quick")]
    pub profile: Profile,
    /// Comma-separated swapchain formats. HDR modes require Windows HDR on.
    #[arg(long, value_enum, value_delimiter = ',', default_value = "hdr10")]
    pub colors: Vec<Color>,
    #[arg(long, default_value_t = 10)]
    pub seconds: u32,
    #[arg(long, default_value_t = 5)]
    pub warmup_seconds: u32,
    #[arg(long, default_value_t = 2)]
    pub repeats: u32,
    #[arg(long, default_value_t = 240)]
    pub display_cap: u32,
    #[arg(long)]
    pub presentmon: Option<PathBuf>,
    #[arg(long)]
    pub adapter: Option<String>,
    #[arg(long, default_value = "unrecorded")]
    pub driver_present_label: String,
    /// Add two explicit Vulkan-to-DXGI copy cases (except in queue-only profile).
    #[arg(long)]
    pub include_interop: bool,
    /// Add independent marker capture to bounded-rate scenarios (may change presentation mode).
    #[arg(long)]
    pub pixel_capture: bool,
    #[arg(long, value_enum, default_value="auto")]
    pub capture_format:renderpathbench::CaptureFormat,
    /// Print the scenario plan and estimated minimum render time; do not run.
    #[arg(long)]
    pub plan_only: bool,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
struct Case {
    id: String, color: Color, present: Present, workload: Workload, draw_calls: u32,
    buffers: u32, slots: u32, cap: u32, dx12_waitable: bool, window: WindowMode, interop: bool, cursor_test: bool, pixel_capture: bool,
}
fn plan(s: &Suite) -> Vec<Case> {
    let mut cases = Vec::new();
    for &color in &s.colors {
        let c = |name: &str, present, workload, draw_calls, buffers, slots, cap, dx12_waitable, window, interop| Case {
            id: format!("{color:?}-{name}").to_lowercase(), color, present, workload,
            draw_calls, buffers, slots, cap, dx12_waitable, window, interop, cursor_test: matches!(s.profile,Profile::Cursor), pixel_capture: cap>0 && window==WindowMode::Borderless && (s.pixel_capture || matches!(s.profile,Profile::Cursor))
        };
        let i=Present::Immediate; let f=Present::Fifo; let b=WindowMode::Borderless;
        let clear=Workload::Clear; let draws=Workload::Draws; let fill=Workload::Fill;
        if matches!(s.profile,Profile::Cursor) {
            for n in [1,3] {cases.push(c(&format!("cursor-immediate-{n}"),i,clear,1,3,n,s.display_cap,false,b,false));}
            cases.push(c("cursor-fifo",f,clear,1,3,1,s.display_cap,false,b,false));
            cases.push(c("cursor-dxgi-waitable",f,clear,1,3,1,s.display_cap,true,b,false));
            // A no-capture control exposes capture-induced overhead.
            let mut control=c("cursor-no-capture-control",i,clear,1,3,1,s.display_cap,false,b,false);
            control.pixel_capture=false;cases.push(control);
            continue;
        }
        if !matches!(s.profile,Profile::Presentation) {
            for n in 1..=3 {
                cases.push(c(&format!("queue-{n}"),i,clear,1,3,n,0,false,b,false));
            }
        }
        if matches!(s.profile,Profile::Queue) { continue; }
        if !matches!(s.profile,Profile::Presentation) {
            cases.push(c("draws",i,draws,1024,3,2,0,false,b,false));
            cases.push(c("fill",i,fill,8,3,2,0,false,b,false));
        }
        cases.push(c("display-fifo",f,clear,1,3,1,s.display_cap,false,b,false));
        cases.push(c("display-immediate",i,clear,1,3,1,s.display_cap,false,b,false));
        cases.push(c("display-dxgi-waitable",f,clear,1,3,1,s.display_cap,true,b,false));
        if matches!(s.profile,Profile::Full) {
            for slots in 1..=3 {
                cases.push(c(&format!("fifo-uncapped-slots-{slots}"),f,clear,1,3,slots,0,false,b,false));
            }
            for buffers in [2,4] {
                for slots in 1..=buffers {
                    cases.push(c(&format!("buffers-{buffers}-slots-{slots}"),i,clear,1,buffers,slots,0,false,b,false));
                }
            }
            for slots in 2..=3 {
                cases.push(c(&format!("display-fifo-slots-{slots}"),f,clear,1,3,slots,s.display_cap,false,b,false));
                cases.push(c(&format!("display-immediate-slots-{slots}"),i,clear,1,3,slots,s.display_cap,false,b,false));
            }
            cases.push(c("display-draws",i,draws,1024,3,2,s.display_cap,false,b,false));
            cases.push(c("display-fill",i,fill,8,3,2,s.display_cap,false,b,false));
            cases.push(c("draws-heavy",i,draws,4096,3,2,0,false,b,false));
            cases.push(c("fill-heavy",i,fill,32,3,2,0,false,b,false));
            for cap in [120,360] {
                if cap != s.display_cap { cases.push(c(&format!("display-cap-{cap}"),i,clear,1,3,1,cap,false,b,false)); }
            }
            cases.push(c("windowed-display",i,clear,1,3,1,s.display_cap,false,WindowMode::Windowed,false));
        }
        if s.include_interop {
            cases.push(c("interop-throughput",i,clear,1,3,2,0,false,b,true));
            cases.push(c("interop-display",i,clear,1,3,2,s.display_cap,false,b,true));
        }
    }
    // Users can repeat a color in CLI input: don't duplicate directory names.
    cases.dedup_by(|a,b| a.id == b.id);
    let mut seen=std::collections::BTreeSet::new();
    cases.retain(|c| seen.insert(c.id.clone()));
    cases
}

fn mean(rows: &[&Value], key: &str) -> Option<f64> {
    let v: Vec<_> = rows.iter().filter_map(|r| r.get(key).and_then(Value::as_f64)).collect();
    if v.is_empty() {None} else {Some(v.iter().sum::<f64>() / v.len() as f64)}
}
fn range(rows: &[&Value], key: &str) -> Option<(f64,f64)> {
    let v: Vec<_> = rows.iter().filter_map(|r| r.get(key).and_then(Value::as_f64)).collect();
    if v.is_empty() {None} else {Some((v.iter().copied().fold(f64::INFINITY,f64::min),v.iter().copied().fold(f64::NEG_INFINITY,f64::max)))}
}
fn aggregate(rows: &[Value]) -> Vec<Value> {
    ["dx12","vulkan","vulkan-dxgi-copy"].into_iter().filter_map(|api|{
        let r: Vec<_> = rows.iter().filter(|r|r["api"].as_str()==Some(api)).collect();
        if r.is_empty() { return None; }
        Some(json!({"api":api,"runs":r.len(),"fps_mean":mean(&r,"fps"),"fps_min_max":range(&r,"fps"),
            "frame_p50_mean_ms":mean(&r,"frame_p50_ms"),"frame_p95_mean_ms":mean(&r,"frame_p95_ms"),"frame_p99_mean_ms":mean(&r,"frame_p99_ms"),
            "fence_mean_ms":mean(&r,"fence_mean_ms"),"acquire_mean_ms":mean(&r,"acquire_mean_ms"),
            "dxgi_waitable_mean_ms":mean(&r,"waitable_mean_ms"),"record_mean_ms":mean(&r,"record_mean_ms"),
            "submission_mean_ms":mean(&r,"submit_mean_ms"),"present_mean_ms":mean(&r,"present_mean_ms"),
            "trigger_present_mean_p50_ms":mean(&r,"trigger_to_present_p50_ms"),
            "etw_display_mean_p50_ms":mean(&r,"pm_display_p50_ms"),
            "etw_gpu_active_mean_p50_ms":mean(&r,"pm_gpu_active_p50_ms"),
            "etw_trigger_display_mean_p50_ms":mean(&r,"pm_trigger_p50_ms"),
            "etw_runs":r.iter().filter(|r|r["pm_rows"].as_u64().is_some()).count(),
            "desktop_frames":r.iter().filter_map(|r|r["desktop_matched_frames"].as_u64()).sum::<u64>(),
            "desktop_trigger_timestamp_mean_p50_ms":mean(&r,"desktop_trigger_timestamp_p50_ms"),
            "desktop_trigger_readback_mean_p50_ms":mean(&r,"desktop_trigger_readback_p50_ms"),
            "desktop_cursor_age_mean_p50_ms":mean(&r,"desktop_cursor_age_p50_ms"),
            "desktop_moving_cursor_gap_mean_p95_px":mean(&r,"desktop_moving_cursor_gap_p95_px"),
            "app_moving_cursor_gap_mean_p95_px":mean(&r,"cursor_moving_present_gap_p95_px"),
            "desktop_moving_cursor_samples":r.iter().filter_map(|r|r["desktop_moving_cursor_samples"].as_u64()).sum::<u64>(),
            "etw_trigger_samples":r.iter().filter_map(|r|r["pm_trigger_samples"].as_u64()).sum::<u64>(),
            "capture_failures":r.iter().filter(|r|r["capture_error"].as_str().is_some()).count()}))
    }).collect()
}
fn esc(x:&str)->String{x.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;").replace('"',"&quot;")}
fn fmt(v:&Value,key:&str)->String{v[key].as_f64().map(|x|format!("{x:.3}")).unwrap_or_else(||"n/a".into())}
fn report(out:&Path, results:&[Value])->Result<()>{
    fs::write(out.join("suite.json"),serde_json::to_string_pretty(&json!({"schema":1,"note":"Mean of per-run statistics; no pooled percentiles or physical display claim.","cases":results}))?)?;
    let mut html=String::from("<!doctype html><meta charset=utf-8><title>RenderPathBench Suite</title><style>body{font:15px system-ui;background:#10141c;color:#e8eef9;padding:28px}table{border-collapse:collapse;width:100%}td,th{padding:10px;border-bottom:1px solid #41516a;text-align:right}td:first-child,th:first-child{text-align:left}a{color:#a4d8ff}p{max-width:1100px}</style><h1>RenderPathBench suite</h1><p>Each row is the mean of independent, order-balanced runs. Unsupported cases remain visible. Uncapped throughput does not use ETW; display rows are software-only estimates. An empty/no-ETW value is not zero. Waitable DXGI is an explicitly different presentation policy.</p><table><thead><tr><th>Case</th><th>API</th><th>Runs</th><th>FPS</th><th>Frame P50 ms</th><th>Frame P99 ms</th><th>Fence ms</th><th>Acquire ms</th><th>Waitable ms</th><th>Record ms</th><th>Submit ms</th><th>Present ms</th><th>Trigger→Present ms</th><th>ETW Display ms</th><th>ETW GPU ms</th><th>ETW runs / events</th></tr></thead><tbody>");
    let mut csv=csv::Writer::from_path(out.join("suite.csv"))?;
    csv.write_record(["case","status","api","runs","fps_mean","frame_p50_mean_ms","frame_p99_mean_ms","fence_mean_ms","acquire_mean_ms","dxgi_waitable_mean_ms","record_mean_ms","submission_mean_ms","present_mean_ms","trigger_present_mean_p50_ms","etw_display_mean_p50_ms","etw_gpu_active_mean_p50_ms","etw_runs","etw_trigger_samples","capture_failures"])?;
    for case in results {
        let id=case["case"]["id"].as_str().unwrap_or("unknown");
        let status=case["status"].as_str().unwrap_or("unknown");
        let Some(a)=case["aggregate"].as_array() else {
            html.push_str(&format!("<tr><td>{}</td><td colspan=15>{}: {}</td></tr>",esc(id),esc(status),esc(case["error"].as_str().unwrap_or(""))));
            let mut row=vec![id.to_string(),status.to_string()];row.resize(19,String::new());csv.write_record(&row)?;
            continue;
        };
        for r in a {
            let keys=["fps_mean","frame_p50_mean_ms","frame_p99_mean_ms","fence_mean_ms","acquire_mean_ms","dxgi_waitable_mean_ms","record_mean_ms","submission_mean_ms","present_mean_ms","trigger_present_mean_p50_ms","etw_display_mean_p50_ms","etw_gpu_active_mean_p50_ms"];
            let api=r["api"].as_str().unwrap_or("unknown");
            html.push_str(&format!("<tr><td><a href=\"{}/comparison.html\">{}</a></td><td>{}</td><td>{}</td>",esc(id),esc(id),esc(api),r["runs"]));
            let mut row=vec![id.into(),status.into(),api.into(),r["runs"].to_string()];
            for key in keys {let value=fmt(r,key);html.push_str(&format!("<td>{value}</td>"));row.push(value);}
            html.push_str(&format!("<td>{} / {}</td></tr>",r["etw_runs"],r["etw_trigger_samples"]));
            row.extend(["etw_runs","etw_trigger_samples","capture_failures"].map(|k|r[k].to_string()));csv.write_record(&row)?;
        }
    }
    csv.flush()?;
    html.push_str("</tbody></table><h2>Desktop marker and cursor observations</h2><table><thead><tr><th>Case</th><th>API</th><th>Matched desktop frames</th><th>Desktop trigger P50 ms</th><th>Readback trigger P50 ms</th><th>Cursor age P50 ms</th><th>Moving cursor gap P95 px</th><th>App moving gap P95 px</th><th>Moving samples</th></tr></thead><tbody>");
    for case in results {
        let id=case["case"]["id"].as_str().unwrap_or("unknown");
        if let Some(rows)=case["aggregate"].as_array(){for r in rows{
            if !case["case"]["pixel_capture"].as_bool().unwrap_or(false)&&!case["case"]["cursor_test"].as_bool().unwrap_or(false){continue;}
            html.push_str(&format!("<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                esc(id),esc(r["api"].as_str().unwrap_or("")),r["desktop_frames"],fmt(r,"desktop_trigger_timestamp_mean_p50_ms"),
                fmt(r,"desktop_trigger_readback_mean_p50_ms"),fmt(r,"desktop_cursor_age_mean_p50_ms"),fmt(r,"desktop_moving_cursor_gap_mean_p95_px"),fmt(r,"app_moving_cursor_gap_mean_p95_px"),r["desktop_moving_cursor_samples"]));
        }}
    }
    html.push_str("</tbody></table><p>See per-case and per-run reports for actual formats, presentation modes, dropped events, match coverage and queue depth. Do not generalize to game FPS or panel latency.</p>");
    fs::write(out.join("suite.html"),html)?;
    Ok(())
}

pub fn run(s:Suite)->Result<()>{
    ensure!((1..=20).contains(&s.repeats),"repeats must be 1..20");
    ensure!((1..=600).contains(&s.seconds)&&s.warmup_seconds<=120,"invalid test duration");
    ensure!((1..=1000).contains(&s.display_cap),"display cap must be 1..1000");
    if s.presentmon.is_some(){ensure!(s.warmup_seconds>=5,"ETW needs at least 5 seconds warmup")}
    let cases=plan(&s);
    let render_runs: u64=cases.iter().map(|c|if c.interop {3} else {2}).sum::<u64>()*u64::from(s.repeats);
    let min_seconds=render_runs*u64::from(s.seconds+s.warmup_seconds);
    println!("{}",serde_json::to_string_pretty(&json!({"runs":render_runs,"minimum_render_seconds":min_seconds,"cases":cases,"note":"ETW adds capture tail. Unsupported cases are recorded, not silently substituted."}))?);
    if s.plan_only{return Ok(())}
    ensure!(cfg!(windows),"suite requires Windows; use --plan-only elsewhere");
    ensure!(!s.out.exists(),"suite output exists");
    fs::create_dir_all(&s.out)?;
    let mut results=Vec::new();
    let mut etw_blocked=None::<String>;
    for c in cases {
        println!("\n=== {} ===",c.id);
        let out=s.out.join(&c.id);
        let want_etw=c.cap>0 && s.presentmon.is_some();
        let presentmon=if want_etw&&etw_blocked.is_none(){s.presentmon.clone()}else{None};
        let cfg=Matrix{out:out.clone(),presentmon:presentmon.clone(),color:c.color,sdr_format:SdrFormat::Bgra8,present:c.present,
            window:c.window,width:1280,height:720,buffers:c.buffers,frames_in_flight:c.slots,warmup_seconds:s.warmup_seconds,
            seconds:s.seconds,repeats:s.repeats,include_interop:c.interop,cap:c.cap,workload:c.workload,draw_calls:c.draw_calls,
            seed:12345,adapter:s.adapter.clone(),driver_present_label:s.driver_present_label.clone(),allow_different_buffers:false,
            dx12_waitable:c.dx12_waitable,allow_capture_failure:true,cursor_test:c.cursor_test,pixel_capture:c.pixel_capture,capture_format:s.capture_format,marker_only:false};
        let result=match crate::matrix::run(cfg) {
            Ok(())=>{
                let comparison:Value=serde_json::from_reader(fs::File::open(out.join("comparison.json"))?).context("case report")?;
                let rows=comparison["rows"].as_array().context("case rows")?;
                if presentmon.is_some()&&rows.iter().any(|r|r["capture_error"].as_str().is_some()){
                    etw_blocked=Some("earlier ETW capture failed; skipped later capture attempts to preserve throughput results".into());
                }
                json!({"case":c,"status":if want_etw&&presentmon.is_none() {"app_only_etw_skipped"}else if rows.iter().any(|r|r["capture_error"].as_str().is_some()){"app_only_etw_failed"}else{"complete"},"aggregate":aggregate(rows),"comparison":comparison,"etw_blocker":etw_blocked})
            },
            Err(e)=>{eprintln!("Case {} not complete: {e:#}",c.id);json!({"case":c,"status":"not_complete","error":format!("{e:#}")})}
        };
        results.push(result);report(&s.out,&results)?;
    }
    println!("Suite report: {}",s.out.join("suite.html").display());
    ensure!(results.iter().any(|r|r["aggregate"].is_array()),"all cases failed; see suite.json");
    Ok(())
}

#[cfg(test)]
mod tests{
    use super::*;
    fn args()->Suite{Suite{out:"unused".into(),profile:Profile::Quick,colors:vec![Color::Hdr10],seconds:10,warmup_seconds:5,repeats:2,display_cap:240,presentmon:None,adapter:None,driver_present_label:"test".into(),include_interop:false,pixel_capture:false,capture_format:renderpathbench::CaptureFormat::Auto,plan_only:true}}
    #[test] fn focused_profiles_have_three_cases(){let mut s=args();s.profile=Profile::Queue;assert!(plan(&s).iter().all(|c|c.cap==0));assert_eq!(plan(&s).len(),3);s.profile=Profile::Presentation;assert!(plan(&s).iter().all(|c|c.cap==240));assert_eq!(plan(&s).len(),3);}
    #[test] fn cursor_plan_uses_capture_controls(){let mut s=args();s.profile=Profile::Cursor;let p=plan(&s);assert_eq!(p.len(),5);assert!(p.iter().all(|c|c.cursor_test&&c.cap>0));assert_eq!(p.iter().filter(|c|c.pixel_capture).count(),4);}
    #[test] fn quick_covers_depth_workload_and_presentation(){let p=plan(&args());assert_eq!(p.len(),8);assert!((1..=3).all(|n|p.iter().any(|c|c.slots==n&&c.cap==0&&c.workload==Workload::Clear)));assert!(p.iter().any(|c|c.workload==Workload::Fill));assert!(p.iter().any(|c|c.workload==Workload::Draws));assert!(p.iter().any(|c|c.dx12_waitable&&c.cap==240));}
    #[test] fn full_plan_unique_and_valid(){let mut s=args();s.profile=Profile::Full;s.colors=vec![Color::Sdr,Color::Hdr10,Color::Scrgb,Color::Hdr10];s.include_interop=true;let p=plan(&s);let ids=p.iter().map(|c|&c.id).collect::<std::collections::BTreeSet<_>>();assert_eq!(p.len(),ids.len());assert!(p.iter().all(|c|c.slots<=c.buffers));assert!(p.iter().any(|c|c.color==Color::Scrgb&&c.interop));}
    #[test] fn aggregation_distinguishes_missing_etw(){let p=aggregate(&[json!({"api":"dx12","fps":100.,"pm_rows":100,"pm_trigger_samples":3}),json!({"api":"dx12","fps":200.,"capture_error":"loss"})]);assert_eq!(p[0]["fps_mean"],150.);assert_eq!(p[0]["etw_runs"],1);assert_eq!(p[0]["capture_failures"],1);assert!(p[0]["etw_display_mean_p50_ms"].is_null());}
}
