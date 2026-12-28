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

#[derive(Clone, Copy, Debug, Default, ValueEnum, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all="kebab-case")]
pub enum CaptureFormat { #[default] Auto, Bgra8, Rgb10, Fp16 }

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
    /// Explicit CPU Vulkan ICD DLL for SDR Win32 runtime smoke tests only; not a GPU benchmark.
    #[arg(long)]
    #[serde(default)]
    pub software_vulkan_icd: Option<PathBuf>,
    /// User-supplied record of a driver presentation setting; never inferred or changed.
    #[arg(long, default_value = "unrecorded")]
    pub driver_present_label: String,
    /// Require actual requested number of swapchain images instead of logging an override.
    #[arg(long)]
    pub strict_buffers: bool,
    /// D3D12-only experiment: waitable DXGI swapchain, max frame latency matches frames-in-flight.
    #[arg(long)]
    pub waitable: bool,
    /// Render a green game cursor at the sampled OS cursor; keep the native arrow visible.
    #[arg(long)]
    #[serde(default)]
    pub cursor_test: bool,
    /// Encode a frame ID and observe only its small desktop-duplication strip.
    #[arg(long)]
    #[serde(default)]
    pub pixel_capture: bool,
    /// Request desktop duplication format; the actual texture encoding is always logged.
    #[arg(long, value_enum, default_value="auto")]
    #[serde(default)]
    pub capture_format: CaptureFormat,
    /// Draw ID marker without Desktop Duplication, to isolate rendering from capture.
    #[arg(long)]
    #[serde(default)]
    pub marker_only: bool,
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
        anyhow::ensure!(!(self.marker_only && self.pixel_capture),"choose marker-only or pixel-capture");
        anyhow::ensure!(!self.pixel_capture || (self.window == WindowMode::Borderless && self.cap > 0 && self.cap <= 1000),
            "pixel capture requires borderless and a 1..1000 FPS cap; use a separate uncaptured control");
        anyhow::ensure!(self.software_vulkan_icd.is_none() || (self.api == Api::Vulkan && self.color == Color::Sdr), "software ICD is limited to native Vulkan SDR smoke tests");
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
    #[serde(default)]
    pub cursor_x: Option<i32>,
    #[serde(default)]
    pub cursor_y: Option<i32>,
    #[serde(default)]
    pub cursor_sample_qpc: Option<i64>,
    #[serde(default)]
    pub os_cursor_after_x: Option<i32>,
    #[serde(default)]
    pub os_cursor_after_y: Option<i32>,
    #[serde(default)]
    pub os_cursor_after_qpc: Option<i64>,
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

pub const MARKER_CELL: u32 = 4;
pub const MARKER_CELLS: usize = 34;
pub const MARKER_WIDTH: u32 = MARKER_CELL * MARKER_CELLS as u32;
pub const MARKER_HEIGHT: u32 = 6;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRect { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }
#[derive(Default)]
pub struct Overlay {
    pub dark: Vec<PixelRect>, pub light: Vec<PixelRect>, pub crosshair: Vec<PixelRect>,
    pub dark_color: [f32; 4], pub light_color: [f32; 4], pub cursor_color: [f32; 4],
}
fn crc8(id: u32) -> u8 {
    let mut crc = 0u8;
    for byte in id.to_le_bytes().into_iter().take(3) {
        crc ^= byte;
        for _ in 0..8 { crc = if crc & 0x80 != 0 { (crc << 1) ^ 0x07 } else {crc << 1}; }
    }
    crc
}
pub fn marker_bits(frame: u64) -> u32 {
    let id = frame as u32 & 0x00ff_ffff;
    id | ((crc8(id) as u32) << 24)
}
// Desktop Duplication can expose an HDR-native resource despite the
// requested mode. Decode neutral marker refs in the actual pixel encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopPixelFormat { Rgb8, Rgb10Packed, Rgb16Unorm, Rgb16Float }
fn half_to_f32(bits:u16)->f32{
    let sign=if bits&0x8000!=0{-1.0}else{1.0};
    let exponent=((bits>>10)&31) as i32;let mantissa=(bits&1023) as f32;
    match exponent {0=>sign*mantissa*2.0_f32.powi(-24),
        31=>if mantissa==0.0{sign*f32::INFINITY}else{f32::NAN},
        _=>sign*(1.0+mantissa/1024.0)*2.0_f32.powi(exponent-15)}
}
impl DesktopPixelFormat{
    pub fn bytes(self)->usize{match self{Self::Rgb8|Self::Rgb10Packed=>4,Self::Rgb16Unorm|Self::Rgb16Float=>8}}
    pub fn sample(self,pixel:&[u8])->Option<u8>{
        if pixel.len()<self.bytes(){return None;}
        let val=match self{
            Self::Rgb8=>(f32::from(pixel[0])+f32::from(pixel[1])+f32::from(pixel[2]))/3.0,
            Self::Rgb10Packed=>{let p=u32::from_le_bytes(pixel[..4].try_into().ok()?);
                ((p&1023)+((p>>10)&1023)+((p>>20)&1023)) as f32*(255.0/(3.0*1023.0))},
            Self::Rgb16Unorm=>{let c=|i:usize|u16::from_le_bytes([pixel[i],pixel[i+1]]) as f32;
                (c(0)+c(2)+c(4))*(255.0/(3.0*65535.0))},
            Self::Rgb16Float=>{let c=|i:usize|half_to_f32(u16::from_le_bytes([pixel[i],pixel[i+1]]));
                // FP16 desktop surfaces typically use linear scRGB: scale
                // rather than clamp each channel at 1.0. References calibrate
                // the threshold in whichever encoding Windows supplies.
                (c(0)+c(2)+c(4))*(90.0/3.0)},
        };
        val.is_finite().then(||val.clamp(0.0,255.0).round() as u8)
    }
}
/// Decode reference black/white + payload with CRC; ambiguous pixels fail closed.
pub fn decode_marker(samples: &[u8; MARKER_CELLS]) -> Option<u32> {
    let (dark, light) = (samples[0] as i32, samples[1] as i32);
    let span = light - dark;
    if span < 25 { return None; }
    let mut bits = 0u32;
    for (i, &sample) in samples[2..].iter().enumerate() {
        let value = sample as i32 - dark;
        if value * 3 <= span { continue; }
        if value * 3 >= span * 2 { bits |= 1<<i; } else { return None; }
    }
    let id=bits & 0x00ff_ffff;
    if crc8(id)==(bits>>24) as u8 {Some(id)} else {None}
}
fn rect(x0:i32,y0:i32,x1:i32,y1:i32,w:u32,h:u32)->Option<PixelRect>{
    let r=PixelRect{left:x0.clamp(0,w as i32),top:y0.clamp(0,h as i32),
        right:x1.clamp(0,w as i32),bottom:y1.clamp(0,h as i32)};
    (r.right>r.left && r.bottom>r.top).then_some(r)
}
impl Overlay {
    pub fn update(&mut self, frame:u64, format:Color, cursor:Option<(i32,i32)>, w:u32,h:u32, capture:bool) {
        self.dark.clear(); self.light.clear(); self.crosshair.clear();
        let bright=match format {Color::Sdr=>0.85,Color::Hdr10=>pq(160.0),Color::Scrgb=>2.0};
        self.dark_color=[0.,0.,0.,1.]; self.light_color=[bright,bright,bright,1.];
        self.cursor_color=[0.02,bright,0.02,1.];
        if let Some((x,y))=cursor {
            for (a,b,c,d) in [(x-14,y-1,x-4,y+2),(x+5,y-1,x+15,y+2),(x-1,y-14,x+2,y-4),(x-1,y+5,x+2,y+15)] {
                if let Some(r)=rect(a,b,c,d,w,h){self.crosshair.push(r);}
            }
        }
        if capture && w>=MARKER_WIDTH && h>=MARKER_HEIGHT {
            let bits=marker_bits(frame);
            for i in 0..MARKER_CELLS {
                let light=i==1 || (i>=2 && bits & (1<<(i-2)) !=0);
                let r=PixelRect{left:(i as u32*MARKER_CELL) as i32,top:0,right:((i as u32+1)*MARKER_CELL) as i32,bottom:MARKER_HEIGHT as i32};
                if light{self.light.push(r)}else{self.dark.push(r)}
            }
        }
    }
}
#[derive(Clone,Debug,Serialize,Deserialize)]
pub struct CapturedFrame {
    pub frame_id: u32,
    pub desktop_present_qpc: i64,
    pub acquire_qpc: i64,
    pub readback_qpc: i64,
    pub accumulated_frames: u32,
    pub pointer_update_qpc: i64,
    pub os_cursor_x: Option<i32>,
    pub os_cursor_y: Option<i32>,
    pub os_cursor_qpc: Option<i64>,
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

#[cfg(test)]
mod desktop_marker_tests {
    use super::*;
    fn samples(id:u64)->[u8;MARKER_CELLS]{
        let mut s=[16;MARKER_CELLS];s[1]=220;
        let bits=marker_bits(id);for i in 0..32{if bits&(1<<i)!=0{s[i+2]=220;}}s
    }
    #[test] fn coded_marker_roundtrips_and_rejects_corruption(){
        for id in [0,1,12345,0xff_ffff]{let s=samples(id);assert_eq!(decode_marker(&s),Some(id as u32));}
        let mut s=samples(42);s[7]=if s[7]==16{220}else{16};assert_eq!(decode_marker(&s),None);
        let mut s=samples(8);s[3]=120;assert_eq!(decode_marker(&s),None);
    }
    #[test] fn hdr_native_pixel_formats_decode_marker() {
        let id=123456;
        let bits=marker_bits(id);
        for format in [DesktopPixelFormat::Rgb8,DesktopPixelFormat::Rgb10Packed,DesktopPixelFormat::Rgb16Unorm,DesktopPixelFormat::Rgb16Float] {
            let mut samples=[0u8;MARKER_CELLS];
            for (i,s) in samples.iter_mut().enumerate() {
                let bright=i==1||(i>=2&&(bits&(1<<(i-2)))!=0);
                let pixel=match format{
                    DesktopPixelFormat::Rgb8=>vec![if bright{210}else{0};4],
                    DesktopPixelFormat::Rgb10Packed=>{let v=if bright{550u32}else{0};(v|(v<<10)|(v<<20)|(3<<30)).to_le_bytes().to_vec()},
                    DesktopPixelFormat::Rgb16Unorm=>{let v=if bright{50000u16}else{0};[v,v,v,65535].into_iter().flat_map(u16::to_le_bytes).collect()},
                    DesktopPixelFormat::Rgb16Float=>{let v=if bright{0x4000u16}else{0};[v,v,v,0x3c00].into_iter().flat_map(u16::to_le_bytes).collect()},
                };
                *s=format.sample(&pixel).unwrap();
            }
            assert_eq!(decode_marker(&samples),Some(id as u32));
        }
        assert!(DesktopPixelFormat::Rgb16Float.sample(&[0,0x7e,0,0,0,0,0,0]).is_none());
    }
    #[test] fn cursor_clips_at_edges_and_strip_has_all_cells(){
        let mut o=Overlay::default();o.update(1,Color::Hdr10,Some((0,0)),1920,1080,true);
        assert_eq!(o.light.len()+o.dark.len(),MARKER_CELLS);
        assert!(o.crosshair.iter().all(|r|r.left>=0&&r.top>=0&&r.right<=1920&&r.bottom<=1080));
        o.update(2,Color::Sdr,None,1920,1080,false);assert!(o.crosshair.is_empty()&&o.light.is_empty()&&o.dark.is_empty());
    }
}
