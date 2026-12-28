//! Reproducible native presentation experiment. No rendering abstraction or simulated results.
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, ValueEnum, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Api {
    Dx12,
    Vulkan,
    VulkanDxgiCopy,
}

#[derive(Clone, Copy, Debug, ValueEnum, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Color {
    Sdr,
    Hdr10,
    Scrgb,
}

#[derive(Clone, Copy, Debug, ValueEnum, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum SdrFormat {
    Bgra8,
    Rgba8,
}

#[derive(Clone, Copy, Debug, ValueEnum, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Present {
    Fifo,
    Immediate,
    Mailbox,
}

#[derive(Clone, Copy, Debug, ValueEnum, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum WindowMode {
    Borderless,
    Windowed,
}

#[derive(Clone, Copy, Debug, ValueEnum, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Workload {
    Clear,
    Draws,
    Fill,
}

#[derive(Args, Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    #[arg(long, value_enum)]
    pub api: Api,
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
    #[arg(long, default_value_t = 0)]
    pub cap: u32,
    #[arg(long, value_enum, default_value = "clear")]
    pub workload: Workload,
    /// Draws per frame in draws/fill modes; clear ignores this.
    #[arg(long, default_value_t = 64)]
    pub draw_calls: u32,
    #[arg(long, default_value_t = 12345)]
    pub seed: u64,
    /// DXGI adapter LUID as 16 lowercase hexadecimal digits (see --list-adapters).
    #[arg(long)]
    pub adapter: Option<String>,
    /// User-supplied record of a driver presentation setting; never inferred or changed.
    #[arg(long, default_value = "unrecorded")]
    pub driver_present_label: String,
    /// Require actual requested number of swapchain images instead of logging an override.
    #[arg(long)]
    pub strict_buffers: bool,
    /// D3D12-only experiment: waitable DXGI swapchain, max frame latency matches frames-in-flight.
    #[arg(long)]
    pub waitable: bool,
    /// Save only non-overlapping run directory; existing data is not overwritten.
    #[arg(long)]
    pub out: PathBuf,
}
impl Config {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!((1..=600).contains(&self.seconds), "seconds must be 1..600");
        anyhow::ensure!(self.warmup_seconds <= 120, "warm-up must be <=120s");
        anyhow::ensure!(
            (64..=8192).contains(&self.width) && (64..=8192).contains(&self.height),
            "invalid dimensions"
        );
        anyhow::ensure!((2..=8).contains(&self.buffers), "buffers must be 2..8");
        anyhow::ensure!(
            (1..=self.buffers).contains(&self.frames_in_flight),
            "invalid frames-in-flight"
        );
        anyhow::ensure!(self.cap <= 5000, "FPS cap must be <= 5000");
        anyhow::ensure!(
            (1..=20000).contains(&self.draw_calls),
            "draw_calls outside 1..20000"
        );
        anyhow::ensure!(
            self.api == Api::Vulkan || self.present != Present::Mailbox,
            "DXGI does not expose the same mailbox contract"
        );
        anyhow::ensure!(
            !self.waitable || self.api != Api::Vulkan,
            "waitable is a DXGI-only experiment"
        );
        if let Some(a) = &self.adapter {
            anyhow::ensure!(
                a.len() == 16 && a.bytes().all(|b| b.is_ascii_hexdigit()),
                "adapter must be 16 hex digits"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Actual {
    pub backend: Api,
    pub adapter: String,
    pub adapter_luid: String,
    pub driver: String,
    pub present_request: Present,
    pub swapchain_format: String,
    pub color_space: String,
    pub output_color_space: String,
    pub desktop_bits_per_color: u32,
    pub nominal_refresh_hz: u32,
    pub output: String,
    pub output_adapter_luid: String,
    pub width: u32,
    pub height: u32,
    pub buffer_count: u32,
    pub frames_in_flight: u32,
    pub waitable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Metadata {
    pub schema: u32,
    pub config: Config,
    pub actual: Actual,
    pub qpc_frequency: i64,
    pub pid: u32,
    pub recorded_start_qpc: i64,
    pub recorded_end_qpc: i64,
    pub end_reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Frame {
    pub frame_id: u64,
    pub frame_start_qpc: i64,
    pub latch_qpc: i64,
    pub submit_qpc: i64,
    pub present_start_qpc: i64,
    pub present_end_qpc: i64,
    pub trigger_id: u64,
    pub trigger_qpc: i64,
    pub trigger_received_qpc: i64,
    pub marker_code: u32,
    // Optional for compatibility with previously recorded CSVs.
    #[serde(default)]
    pub gpu_fence_wait_ticks: Option<i64>,
    #[serde(default)]
    pub image_acquire_ticks: Option<i64>,
    #[serde(default)]
    pub dxgi_waitable_ticks: Option<i64>,
    #[serde(default)]
    pub dxgi_index_lookup_ticks: Option<i64>,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct PrepareTimes {
    pub gpu_fence_wait_ticks: Option<i64>,
    pub image_acquire_ticks: Option<i64>,
    pub dxgi_waitable_ticks: Option<i64>,
}
#[derive(Clone, Copy, Debug)]
pub struct Times {
    pub submit: i64,
    pub present_start: i64,
    pub present_end: i64,
    pub dxgi_index_lookup_ticks: Option<i64>,
}

/// ST-2084 encoding from luminance in cd/m². No OS/display response is inferred.
pub fn pq(nits: f32) -> f32 {
    const M1: f32 = 2610.0 / 16384.0;
    const M2: f32 = 2523.0 / 32.0;
    const C1: f32 = 3424.0 / 4096.0;
    const C2: f32 = 2413.0 / 128.0;
    const C3: f32 = 2392.0 / 128.0;
    let y = (nits.clamp(0.0, 10000.0) / 10000.0).powf(M1);
    ((C1 + C2 * y) / (1.0 + C3 * y)).powf(M2)
}
/// A low-contrast neutral marker alternates with each trigger. RGB blue encodes a low-amplitude frame counter.
pub fn marker(color: Color, trigger: u64, frame: u64) -> (u32, [f32; 4]) {
    let code = (frame & 15) as u32;
    let nits = if trigger & 1 == 0 { 18.0 } else { 30.0 };
    let blue = nits + code as f32 * 0.5;
    let encode = |v: f32| match color {
        Color::Scrgb => v / 80.0,
        Color::Hdr10 => pq(v),
        Color::Sdr => {
            let v = (v / 80.0).clamp(0.0, 1.0);
            if v <= 0.0031308 {
                12.92 * v
            } else {
                1.055 * v.powf(1.0 / 2.4) - 0.055
            }
        }
    };
    (code, [encode(nits), encode(nits), encode(blue), 1.0])
}

pub fn qpc_ms(ticks: i64, freq: i64) -> f64 {
    ticks as f64 * 1000.0 / freq as f64
}
pub fn quantile(values: &[f64], p: f64) -> Option<f64> {
    if values.is_empty() || !(0.0..=1.0).contains(&p) || values.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let x = p * (sorted.len() - 1) as f64;
    let i = x.floor() as usize;
    let j = x.ceil() as usize;
    Some(sorted[i] + (sorted[j] - sorted[i]) * (x - i as f64))
}
#[derive(Debug, Serialize)]
pub struct Stats {
    pub n: usize,
    pub mean: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub p999: f64,
}
impl Stats {
    pub fn of(v: &[f64]) -> Option<Self> {
        let q = |p| quantile(v, p);
        Some(Self {
            n: v.len(),
            mean: v.iter().sum::<f64>() / v.len() as f64,
            p50: q(0.5)?,
            p95: q(0.95)?,
            p99: q(0.99)?,
            p999: q(0.999)?,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quantiles() {
        assert_eq!(quantile(&[4., 1., 3., 2.], 0.5), Some(2.5));
        assert_eq!(quantile(&[2.], 0.99), Some(2.));
        assert_eq!(quantile(&[], 0.5), None);
    }
    #[test]
    fn hdr_marker() {
        assert!((pq(100.0) - 0.50808).abs() < 0.0001);
        assert!((marker(Color::Scrgb, 0, 0).1[0] - 0.225).abs() < 1e-6);
    }
    #[test]
    fn timestamp_units() {
        assert_eq!(qpc_ms(10000, 10_000_000), 1.0);
    }
}
