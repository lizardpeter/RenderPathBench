use anyhow::{Context, Result, ensure};
use renderpathbench::{Config, WindowMode};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
    },
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dxgi::Common::*, Dxgi::*, Gdi::*},
        System::{
            LibraryLoader::GetModuleHandleW,
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        },
        UI::{HiDpi::*, WindowsAndMessaging::*},
    },
    core::{Interface, PCWSTR, w},
};
const MSG_TRIGGER: u32 = WM_APP + 17;
static TRIGGER_ID: AtomicU64 = AtomicU64::new(0);
static TRIGGER_QPC: AtomicI64 = AtomicI64::new(0);
static RECEIVED: AtomicI64 = AtomicI64::new(0);
static CLOSED: AtomicBool = AtomicBool::new(false);

pub fn qpc() -> i64 {
    let mut v = 0;
    unsafe {
        QueryPerformanceCounter(&mut v).expect("QPC unavailable");
    }
    v
}
pub fn frequency() -> Result<i64> {
    let mut v = 0;
    unsafe {
        QueryPerformanceFrequency(&mut v)?;
    }
    ensure!(v > 0, "invalid QPC frequency");
    Ok(v)
}
pub fn trigger() -> (u64, i64, i64) {
    (
        TRIGGER_ID.load(Ordering::Acquire),
        TRIGGER_QPC.load(Ordering::Relaxed),
        RECEIVED.load(Ordering::Relaxed),
    )
}
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE => {
            CLOSED.store(true, Ordering::Release);
            LRESULT(0)
        }
        WM_DESTROY => {
            CLOSED.store(true, Ordering::Release);
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == 27 => {
            CLOSED.store(true, Ordering::Release);
            LRESULT(0)
        }
        MSG_TRIGGER => {
            TRIGGER_QPC.store(lparam.0 as i64, Ordering::Relaxed);
            RECEIVED.store(qpc(), Ordering::Relaxed);
            TRIGGER_ID.store(wparam.0 as u64, Ordering::Release);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
pub struct Window {
    pub hwnd: HWND,
    pub width: u32,
    pub height: u32,
    pub instance: HINSTANCE,
}
impl Window {
    pub fn new(c: &Config) -> Result<Self> {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let h = GetModuleHandleW(None)?;
            let instance = HINSTANCE(h.0);
            let class = w!("RenderPathBench.Window");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            ensure!(RegisterClassW(&wc) != 0, "RegisterClassW failed");
            let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            ensure!(
                GetMonitorInfoW(primary, &mut info).as_bool(),
                "GetMonitorInfoW failed"
            );
            let m = info.rcMonitor;
            let (style, x, y, wid, hei) = if c.window == WindowMode::Borderless {
                (
                    WS_POPUP | WS_VISIBLE,
                    m.left,
                    m.top,
                    m.right - m.left,
                    m.bottom - m.top,
                )
            } else {
                let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE;
                let mut rect = RECT {
                    left: 0,
                    top: 0,
                    right: c.width as i32,
                    bottom: c.height as i32,
                };
                AdjustWindowRectEx(&mut rect, style, false, WINDOW_EX_STYLE(0))?;
                let w = rect.right - rect.left;
                let h = rect.bottom - rect.top;
                (
                    style,
                    m.left + (m.right - m.left - w) / 2,
                    m.top + (m.bottom - m.top - h) / 2,
                    w,
                    h,
                )
            };
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("RenderPathBench"),
                style,
                x,
                y,
                wid,
                hei,
                None,
                None,
                instance,
                None,
            )?;
            let mut rect = RECT::default();
            GetClientRect(hwnd, &mut rect)?;
            ensure!(rect.right > 0 && rect.bottom > 0, "invalid client extent");
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            Ok(Self {
                hwnd,
                width: rect.right as u32,
                height: rect.bottom as u32,
                instance,
            })
        }
    }
    pub fn cursor_sample(&self) -> Option<(i32, i32, i64)> {
        unsafe {
            if GetForegroundWindow() != self.hwnd { return None; }
            let mut p = POINT::default();
            GetCursorPos(&mut p).ok()?;
            if !ScreenToClient(self.hwnd, &mut p).as_bool() { return None; }
            if p.x < 0 || p.y < 0 || p.x >= self.width as i32 || p.y >= self.height as i32 { return None; }
            Some((p.x, p.y, qpc()))
        }
    }
    pub fn verify_foreground(&self) -> Result<()> {
        unsafe {
            ensure!(
                GetForegroundWindow() == self.hwnd,
                "benchmark window is not foreground; click the window during warmup and retry"
            );
            let mut r = RECT::default();
            GetClientRect(self.hwnd, &mut r)?;
            ensure!(
                r.right == self.width as i32 && r.bottom == self.height as i32,
                "window extent changed"
            );
            Ok(())
        }
    }
    pub fn pump(&self) -> bool {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return false;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            !CLOSED.load(Ordering::Acquire)
        }
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}
pub struct Injector(std::thread::JoinHandle<Result<()>>);
impl Injector {
    pub fn start(hwnd: HWND, stop: Arc<AtomicBool>, seed: u64) -> Result<Self> {
        let handle = hwnd.0 as usize;
        Ok(Self(
            std::thread::Builder::new()
                .name("marker-sender".into())
                .spawn(move || {
                    let mut state = seed.max(1);
                    let mut seq = 0usize;
                    while !stop.load(Ordering::Acquire) {
                        state ^= state << 13;
                        state ^= state >> 7;
                        state ^= state << 17;
                        let due =
                            std::time::Instant::now() + Duration::from_millis(200 + state % 151);
                        while std::time::Instant::now() < due && !stop.load(Ordering::Acquire) {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        seq += 1;
                        let sent = qpc();
                        unsafe {
                            PostMessageW(
                                HWND(handle as *mut _),
                                MSG_TRIGGER,
                                WPARAM(seq),
                                LPARAM(sent as isize),
                            )
                            .context("post marker")?;
                        }
                    }
                    Ok(())
                })?,
        ))
    }
    pub fn join(self) -> Result<()> {
        self.0
            .join()
            .map_err(|_| anyhow::anyhow!("injector panicked"))?
    }
}
pub fn wait_until(deadline: i64, freq: i64, window: &Window) -> Result<()> {
    loop {
        let remaining = deadline - qpc();
        if remaining <= 0 {
            return Ok(());
        }
        if !window.pump() {
            return Ok(());
        }
        if remaining > freq / 1000 {
            std::thread::sleep(Duration::from_secs_f64(
                (remaining as f64 / freq as f64 - 0.0005).max(0.0),
            ));
        } else {
            std::hint::spin_loop();
        }
    }
}
pub struct Adapter {
    pub native: IDXGIAdapter1,
    pub luid: String,
    pub name: String,
    pub vendor: u32,
    pub device: u32,
}
pub struct Output {
    pub name: String,
    pub adapter_luid: String,
    pub color_space: String,
    pub hdr: bool,
    pub bits: u32,
    pub refresh: u32,
}
pub fn luid(value: LUID) -> String {
    format!("{:08x}{:08x}", value.HighPart as u32, value.LowPart)
}
pub fn vk_luid(bytes: &[u8; 8]) -> String {
    format!(
        "{:08x}{:08x}",
        u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
        u32::from_le_bytes(bytes[0..4].try_into().unwrap())
    )
}
fn factory() -> Result<IDXGIFactory6> {
    Ok(unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))? })
}
fn adapters_internal() -> Result<Vec<Adapter>> {
    unsafe {
        let fac = factory()?;
        let mut out = Vec::new();
        for i in 0.. {
            let a = match fac.EnumAdapters1(i) {
                Ok(a) => a,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => return Err(e.into()),
            };
            let d = a.GetDesc1()?;
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            out.push(Adapter {
                native: a,
                luid: luid(d.AdapterLuid),
                name: String::from_utf16_lossy(&d.Description)
                    .trim_end_matches('\0')
                    .into(),
                vendor: d.VendorId,
                device: d.DeviceId,
            });
        }
        Ok(out)
    }
}
pub fn output_for_window(hwnd: HWND) -> Result<Output> {
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        for a in adapters_internal()? {
            for i in 0.. {
                let out = match a.native.EnumOutputs(i) {
                    Ok(o) => o,
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(e) => return Err(e.into()),
                };
                let desc = out.GetDesc()?;
                if desc.Monitor == monitor {
                    let d = out.cast::<IDXGIOutput6>()?.GetDesc1()?;
                    let mut mode = DEVMODEW {
                        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
                        ..Default::default()
                    };
                    let refresh = if EnumDisplaySettingsW(
                        PCWSTR(d.DeviceName.as_ptr()),
                        ENUM_CURRENT_SETTINGS,
                        &mut mode,
                    )
                    .as_bool()
                    {
                        mode.dmDisplayFrequency
                    } else {
                        0
                    };
                    return Ok(Output {
                        name: String::from_utf16_lossy(&d.DeviceName)
                            .trim_end_matches('\0')
                            .into(),
                        adapter_luid: a.luid,
                        color_space: format!("{:?}", d.ColorSpace),
                        hdr: d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
                        bits: d.BitsPerColor,
                        refresh,
                    });
                }
            }
        }
        anyhow::bail!("Cannot match window to a physical DXGI monitor")
    }
}
pub fn choose_adapter(request: Option<&str>, default: &str) -> Result<Adapter> {
    let want = request.unwrap_or(default);
    adapters_internal()?
        .into_iter()
        .find(|x| x.luid.eq_ignore_ascii_case(want))
        .ok_or_else(|| anyhow::anyhow!("No physical DXGI adapter matches LUID {want}"))
}
pub fn list_adapters() -> Result<()> {
    for a in adapters_internal()? {
        println!(
            "{}  {} (vendor {:04x}, device {:04x})",
            a.luid, a.name, a.vendor, a.device
        );
        unsafe {
            for i in 0.. {
                let out = match a.native.EnumOutputs(i) {
                    Ok(o) => o,
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(e) => return Err(e.into()),
                };
                if let Ok(d) = out.cast::<IDXGIOutput6>().and_then(|o| o.GetDesc1()) {
                    println!(
                        "  {} color={:?} {}bpc",
                        String::from_utf16_lossy(&d.DeviceName).trim_end_matches('\0'),
                        d.ColorSpace,
                        d.BitsPerColor
                    );
                }
            }
        }
    }
    Ok(())
}
