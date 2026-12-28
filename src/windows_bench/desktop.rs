//! Optional observation of only our frame-ID strip via Desktop Duplication.
//! Never save desktop images, and sample only while the benchmark is foreground.
use anyhow::{Context,Result,ensure};
use renderpathbench::{CaptureFormat,CapturedFrame,DesktopPixelFormat,MARKER_CELL,MARKER_CELLS,MARKER_WIDTH,MARKER_HEIGHT,decode_marker};
use serde::{Serialize,Deserialize};
use std::{path::{Path,PathBuf},process::{Child,Command,Stdio},os::windows::process::CommandExt,thread,time::{Duration,Instant}};
use windows::{core::Interface, Win32::{Foundation::{HWND,POINT,HMODULE,HANDLE,WAIT_TIMEOUT,CloseHandle},
    Graphics::{Direct3D::{D3D_DRIVER_TYPE_UNKNOWN},Direct3D11::*,Dxgi::*,Dxgi::Common::*},
    System::Threading::{OpenProcess,PROCESS_SYNCHRONIZE,WaitForSingleObject,CREATE_NO_WINDOW},
    UI::WindowsAndMessaging::{GetCursorPos,GetForegroundWindow,GetWindowThreadProcessId,GetClassNameW}}};

pub struct CaptureData { frames:Vec<CapturedFrame>, invalid:u64, error:Option<String>, capture_api:Option<String>, advertised_format:Option<String>, texture_format:Option<String> }
impl CaptureData {
    pub fn save(&self, out:&Path)->Result<()> {
        if !self.frames.is_empty() {
            let mut w=csv::Writer::from_path(out.join("desktop-observations.csv"))?;
            for f in &self.frames {w.serialize(f)?;} w.flush()?;
        }
        std::fs::write(out.join("desktop-status.json"),serde_json::to_vec_pretty(&serde_json::json!({
            "valid_observations":self.frames.len(),"invalid_markers":self.invalid,"error":self.error,
            "capture_api":self.capture_api,"advertised_format":self.advertised_format,"texture_format":self.texture_format,
            "scope":"desktop duplication native-format tiny marker strip only; no screenshots saved; capture timestamps not panel scanout"
        }))?)?;
        Ok(())
    }
    pub fn failed(error:String)->Self{Self{frames:vec![],invalid:0,error:Some(error),capture_api:None,advertised_format:None,texture_format:None}}
}
#[derive(Serialize,Deserialize)]
struct WorkerConfig {
    parent_pid:u32, hwnd:usize, luid:String, display:String, width:u32,height:u32,
    out:PathBuf, max_seconds:u32, capture_format:CaptureFormat,
}
// Separate OS process: driver fail-fast in observation no longer kills renderer.
pub struct Capture { child:Child, out:PathBuf }
impl Capture {
    pub fn start(luid:String, display:String, hwnd:HWND, width:u32,height:u32,out:&Path,max_seconds:u32,capture_format:CaptureFormat)->Result<Self>{
        ensure!(width>=MARKER_WIDTH && height>=MARKER_HEIGHT,"output too small for marker strip");
        let out=out.canonicalize()?;
        let cfg=WorkerConfig{parent_pid:std::process::id(),hwnd:hwnd.0 as usize,luid,display,width,height,out:out.clone(),max_seconds,capture_format};
        let path=out.join("desktop-worker.json");
        std::fs::write(&path,serde_json::to_vec_pretty(&cfg)?)?;
        let mut child=Command::new(std::env::current_exe()?)
            .arg("desktop-capture-worker").arg("--config").arg(&path)
            .creation_flags(CREATE_NO_WINDOW.0)
            .stdout(Stdio::from(std::fs::File::create(out.join("desktop-worker.log"))?))
            .stderr(Stdio::from(std::fs::File::create(out.join("desktop-worker.stderr.log"))?))
            .spawn()?;
        let deadline=Instant::now()+Duration::from_secs(10);
        loop {
            if let Some(status)=child.try_wait()?{
                anyhow::bail!("desktop capture worker exited during startup: {status}; see desktop-worker logs")
            }
            if out.join("desktop-ready").exists(){
                println!("Desktop capture worker ready ({capture_format:?}); separate process");
                return Ok(Self{child,out})
            }
            if Instant::now()>=deadline{
                let _=child.kill();let _=child.wait();
                anyhow::bail!("desktop capture worker did not become ready; see desktop-worker logs")
            }
            thread::sleep(Duration::from_millis(30));
        }
    }
    pub fn finish(mut self)->Result<()>{
        std::fs::write(self.out.join("desktop-stop"),b"stop")?;
        let deadline=Instant::now()+Duration::from_secs(5);
        loop{
            if let Some(status)=self.child.try_wait()?{
                if status.success()&&self.out.join("desktop-status.json").exists(){return Ok(())}
                return CaptureData::failed(format!("desktop capture worker exited {status}; renderer results retained; see desktop-worker logs")).save(&self.out);
            }
            if Instant::now()>=deadline{
                let _=self.child.kill();let _=self.child.wait();
                return CaptureData::failed("desktop capture worker did not finalize; renderer results retained".into()).save(&self.out);
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}
pub fn worker(path:&Path)->Result<()>{
    let c:WorkerConfig=serde_json::from_reader(std::fs::File::open(path)?)?;
    let hwnd=HWND(c.hwnd as *mut _);
    let parent=unsafe{
        let mut pid=0;
        GetWindowThreadProcessId(hwnd,Some(&mut pid));
        let mut class=[0u16;64];
        let n=GetClassNameW(hwnd,&mut class);
        ensure!(pid==c.parent_pid&&n>0&&String::from_utf16_lossy(&class[..n as usize])=="RenderPathBench.Window","capture worker must target its parent benchmark window");
        OpenProcess(PROCESS_SYNCHRONIZE,false,c.parent_pid)?
    };
    let work=(||->Result<()>{
        let observer=unsafe{Observer::new(&c.luid,&c.display,c.width,c.height,c.capture_format)}?;
        std::fs::write(c.out.join("desktop-ready"),b"ready")?;
        let data=observer.run(c.hwnd,parent,&c.out.join("desktop-stop"),c.max_seconds);
        data.save(&c.out)
    })();
    unsafe{let _=CloseHandle(parent);}
    work
}
struct Observer{
    device:ID3D11Device,ctx:ID3D11DeviceContext,dup:IDXGIOutputDuplication,
    staging:Option<(DXGI_FORMAT,DesktopPixelFormat,ID3D11Texture2D)>,
    capture_api:String,advertised_format:String,
    left:i32,top:i32,width:u32,height:u32,
}
impl Observer {
    unsafe fn new(luid:&str,display:&str,width:u32,height:u32,requested:CaptureFormat)->Result<Self>{unsafe{
        let adapter=super::win::choose_adapter(Some(luid),luid)?;
        let mut output=None;
        for i in 0.. {
            match adapter.native.EnumOutputs(i){
                Ok(out)=>{let desc=out.GetDesc()?; let name=String::from_utf16_lossy(&desc.DeviceName).trim_end_matches('\0').to_string();if name==display{output=Some((out,desc));break}}
                Err(e) if e.code()==DXGI_ERROR_NOT_FOUND=>break,
                Err(e)=>return Err(e.into())
            }
        }
        let (output,desc)=output.context("desktop output not found")?;
        ensure!(desc.Rotation==DXGI_MODE_ROTATION_IDENTITY,"rotated outputs not yet supported");
        ensure!(desc.DesktopCoordinates.right-desc.DesktopCoordinates.left==width as i32 && desc.DesktopCoordinates.bottom-desc.DesktopCoordinates.top==height as i32,"desktop extent differs from benchmark");
        let mut dev=None;let mut context=None;
        D3D11CreateDevice(&adapter.native,D3D_DRIVER_TYPE_UNKNOWN,HMODULE::default(),D3D11_CREATE_DEVICE_BGRA_SUPPORT,None,D3D11_SDK_VERSION,Some(&mut dev),None,Some(&mut context))?;
        let dev=dev.context("D3D11 capture device")?;
        let ctx=context.context("D3D11 capture context")?;
        // Request native HDR formats first, always include BGRA8. Some
        // Windows/driver combinations expose a different resource format than
        // GetDesc advertises; inspect the actual acquired texture each time.
        let formats:Vec<DXGI_FORMAT>=match requested{
            CaptureFormat::Auto=>vec![DXGI_FORMAT_R16G16B16A16_FLOAT,DXGI_FORMAT_R10G10B10A2_UNORM,DXGI_FORMAT_R16G16B16A16_UNORM,DXGI_FORMAT_R8G8B8A8_UNORM,DXGI_FORMAT_B8G8R8A8_UNORM],
            CaptureFormat::Bgra8=>vec![DXGI_FORMAT_B8G8R8A8_UNORM],
            CaptureFormat::Rgb10=>vec![DXGI_FORMAT_R10G10B10A2_UNORM,DXGI_FORMAT_B8G8R8A8_UNORM],
            CaptureFormat::Fp16=>vec![DXGI_FORMAT_R16G16B16A16_FLOAT,DXGI_FORMAT_B8G8R8A8_UNORM],
        };
        let (dup,capture_api)=match output.cast::<IDXGIOutput5>().and_then(|o|o.DuplicateOutput1(&dev,0,&formats)){
            Ok(d)=>(d,"DuplicateOutput1".to_string()),
            Err(e)=>{
                ensure!(requested==CaptureFormat::Auto,"requested format {requested:?} unavailable: {e}");
                eprintln!("DuplicateOutput1 unavailable ({e}); trying DuplicateOutput");
                (output.cast::<IDXGIOutput1>()?.DuplicateOutput(&dev).context("Desktop Duplication unavailable")?,"DuplicateOutput".to_string())
            }
        };
        let d=dup.GetDesc();
        let advertised_format=format!("{:?}",d.ModeDesc.Format);
        println!("Desktop capture: {capture_api}, advertised format {advertised_format}");
        Ok(Self{device:dev,ctx,dup,staging:None,capture_api,advertised_format,
            left:desc.DesktopCoordinates.left,top:desc.DesktopCoordinates.top,width,height})
    }}
    fn run(mut self,hwnd:usize,parent:HANDLE,stop:&Path,max_seconds:u32)->CaptureData{
        let mut data=CaptureData{frames:vec![],invalid:0,error:None,capture_api:Some(self.capture_api.clone()),advertised_format:Some(self.advertised_format.clone()),texture_format:None};
        let hwnd=HWND(hwnd as *mut _);
        let mut last_id=None;
        let deadline=Instant::now()+Duration::from_secs(u64::from(max_seconds));
        while Instant::now()<deadline && !stop.exists() && unsafe{WaitForSingleObject(parent,0)}==WAIT_TIMEOUT{
            match unsafe{self.observe(hwnd)}{
                Ok(Observation::Valid(f))=>{if last_id!=Some(f.frame_id){last_id=Some(f.frame_id);data.frames.push(f);}},
                Ok(Observation::Invalid)=>data.invalid+=1,
                Ok(Observation::Skip)=>{},
                Err(e)=>{data.error=Some(format!("{e:#}"));break}
            }
        }
        data.texture_format=self.staging.as_ref().map(|(f,_,_)|format!("{f:?}"));
        data
    }
    unsafe fn observe(&mut self, hwnd:HWND)->Result<Observation>{unsafe{
        let mut info=DXGI_OUTDUPL_FRAME_INFO::default();let mut resource=None;
        match self.dup.AcquireNextFrame(30,&mut info,&mut resource){
            Ok(())=>{},
            Err(e) if e.code()==DXGI_ERROR_WAIT_TIMEOUT=>return Ok(Observation::Skip),
            Err(e)=>return Err(e.into()),
        }
        // Always release the acquired frame, even when decoding/map fails.
        let acquired=super::win::qpc();
        let result=(||->Result<Observation>{
            if info.LastPresentTime==0 || info.ProtectedContentMaskedOut.as_bool() || GetForegroundWindow()!=hwnd {
                return Ok(Observation::Skip);
            }
            let mut p=POINT::default();
            let cursor=if GetCursorPos(&mut p).is_ok() {
                let (x,y)=(p.x-self.left,p.y-self.top);
                if x>=0&&y>=0&&x<self.width as i32&&y<self.height as i32{Some((x,y,super::win::qpc()))}else{None}
            }else{None};
            let texture:ID3D11Texture2D=resource.context("missing desktop frame")?.cast()?;
            let mut desc=D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            ensure!(desc.Width==self.width&&desc.Height==self.height&&desc.SampleDesc.Count==1,
                "desktop texture dimensions/sample count changed: {}x{} count {}",desc.Width,desc.Height,desc.SampleDesc.Count);
            if self.staging.as_ref().is_none_or(|(format,_,_)|*format!=desc.Format){
                let encoding=match desc.Format {
                    DXGI_FORMAT_B8G8R8A8_UNORM|DXGI_FORMAT_B8G8R8A8_UNORM_SRGB|DXGI_FORMAT_B8G8R8X8_UNORM|DXGI_FORMAT_B8G8R8X8_UNORM_SRGB|DXGI_FORMAT_R8G8B8A8_UNORM|DXGI_FORMAT_R8G8B8A8_UNORM_SRGB=>DesktopPixelFormat::Rgb8,
                    DXGI_FORMAT_R10G10B10A2_UNORM=>DesktopPixelFormat::Rgb10Packed,
                    DXGI_FORMAT_R16G16B16A16_UNORM=>DesktopPixelFormat::Rgb16Unorm,
                    DXGI_FORMAT_R16G16B16A16_FLOAT=>DesktopPixelFormat::Rgb16Float,
                    other=>anyhow::bail!("unsupported actual desktop texture format {other:?}; advertised {}",self.advertised_format),
                };
                let mut staging=None;
                self.device.CreateTexture2D(&D3D11_TEXTURE2D_DESC{Width:MARKER_WIDTH,Height:MARKER_HEIGHT,
                    MipLevels:1,ArraySize:1,Format:desc.Format,SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},
                    Usage:D3D11_USAGE_STAGING,CPUAccessFlags:D3D11_CPU_ACCESS_READ.0 as u32,..Default::default()},None,Some(&mut staging))?;
                println!("Desktop marker actual texture format: {:?}",desc.Format);
                self.staging=Some((desc.Format,encoding,staging.context("marker staging")?));
            }
            let (_,encoding,staging)=self.staging.as_ref().context("capture staging")?;
            let region=D3D11_BOX{left:0,top:0,front:0,right:MARKER_WIDTH,bottom:MARKER_HEIGHT,back:1};
            // Only the 136x6 native-format marker strip crosses to CPU memory.
            self.ctx.CopySubresourceRegion(staging,0,0,0,0,&texture,0,Some(&region));
            let mut mapped=D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(staging,0,D3D11_MAP_READ,0,Some(&mut mapped))?;
            let samples_result=(||->Result<[u8;MARKER_CELLS]>{
                let bpp=encoding.bytes();
                ensure!(!mapped.pData.is_null()&&mapped.RowPitch as usize>=MARKER_WIDTH as usize*bpp,"invalid desktop mapped pitch");
                let mut samples=[0u8;MARKER_CELLS];
                for (i,v) in samples.iter_mut().enumerate(){
                    let offset=(MARKER_HEIGHT/2*mapped.RowPitch) as usize+(i*MARKER_CELL as usize+MARKER_CELL as usize/2)*bpp;
                    let bytes=std::slice::from_raw_parts((mapped.pData as *const u8).add(offset),bpp);
                    *v=encoding.sample(bytes).context("invalid marker sample")?;
                }
                Ok(samples)
            })();
            self.ctx.Unmap(staging,0);
            let samples=samples_result?;
            let readback=super::win::qpc();
            // Do not retain marker information if focus was lost during readback.
            if GetForegroundWindow()!=hwnd{return Ok(Observation::Skip)}
            let Some(id)=decode_marker(&samples) else{return Ok(Observation::Invalid)};
            Ok(Observation::Valid(CapturedFrame{frame_id:id,desktop_present_qpc:info.LastPresentTime,
                acquire_qpc:acquired,readback_qpc:readback,accumulated_frames:info.AccumulatedFrames,
                pointer_update_qpc:info.LastMouseUpdateTime,
                os_cursor_x:cursor.map(|c|c.0),os_cursor_y:cursor.map(|c|c.1),os_cursor_qpc:cursor.map(|c|c.2)}))
        })();
        let release=self.dup.ReleaseFrame();
        release?;result
    }}
}
enum Observation{Valid(CapturedFrame),Invalid,Skip}
