// The C++ capture of monitors, see either.rs.
use super::{Frame, Options, codec_id, failure};
use quant::engine::Result;
use std::{ffi::c_void, sync::Arc};
#[repr(C)]
struct Params {
    monitor: u32,
    window: u64,
    fps: u32,
    mbps: u32,
    height: u32,
    cursor: i32,
    test: i32,
    codec: i32,
    preset: i32,
    full: i32,
    hdr: i32,
}
unsafe extern "C" {
    fn vx_open(
        p: *const Params,
        result: *mut *mut c_void,
        w: *mut u32,
        h: *mut u32,
        codec: *mut i32,
    ) -> i32;
    fn vx_frame(d: *mut c_void, flags: i32, ts: i64) -> i32;
    fn vx_packet(
        d: *mut c_void,
        bytes: *mut *const u8,
        len: *mut u32,
        ts: *mut i64,
        key: *mut i32,
    ) -> i32;
    fn vx_close(d: *mut c_void);
    #[cfg(test)]
    fn vx_lose(d: *mut c_void);
    /// The monitor to open instead of a real one, null for none.
    #[cfg(test)]
    pub fn vx_fake(output: *mut c_void);
}
pub struct Encoder {
    ptr: *mut c_void,
    pub w: u32,
    pub h: u32,
    pub hevc: bool,
}
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { vx_close(self.ptr) }
    }
}
impl Encoder {
    /// `WITHOUT_DUPLICATION` captures the monitor as if Windows refused duplication.
    /// `hdr` forces the HDR path, so tests can run it on an SDR monitor.
    pub fn open_as(cfg: &Options, test: u32, hdr: bool) -> Result<Self> {
        let p = Params {
            monitor: cfg.monitor,
            window: cfg.window as u64,
            fps: cfg.fps,
            mbps: cfg.bitrate,
            height: cfg.height,
            cursor: cfg.cursor as i32,
            test: test as i32,
            codec: codec_id(&cfg.encoder),
            preset: match cfg.preset.as_str() {
                "fast" => 0,
                "quality" => 2,
                _ => 1,
            },
            full: cfg.full_color as i32,
            hdr: hdr as i32,
        };
        let mut e = Self {
            ptr: std::ptr::null_mut(),
            w: 0,
            h: 0,
            hevc: false,
        };
        let mut codec = 0;
        let status = unsafe { vx_open(&p, &mut e.ptr, &mut e.w, &mut e.h, &mut codec) };
        if status != 0 {
            return Err(failure(status));
        }
        e.hevc = codec & 0xff == 2;
        Ok(e)
    }
    /// Captures and submits a frame. False when the source did not change.
    /// `repeat` submits an unchanged source again for a constant frame rate.
    pub fn frame(&mut self, key: bool, repeat: bool, ms: u64) -> Result<bool> {
        let flags = key as i32 | (repeat as i32) << 1;
        match unsafe { vx_frame(self.ptr, flags, ms as i64 * 10_000) } {
            0 => Ok(false),
            1 => Ok(true),
            2 => {
                super::note("display reopened");
                Ok(false)
            }
            code => Err(failure(code)),
        }
    }
    #[cfg(test)]
    pub fn lose(&mut self) {
        unsafe { vx_lose(self.ptr) }
    }
    pub fn packet(&mut self) -> Option<Frame> {
        let (mut ptr, mut len, mut ts, mut key) = (std::ptr::null(), 0, 0, 0);
        if unsafe { vx_packet(self.ptr, &mut ptr, &mut len, &mut ts, &mut key) } == 0 {
            return None;
        }
        let data = if ptr.is_null() {
            vec![]
        } else {
            unsafe { std::slice::from_raw_parts(ptr, len as usize) }.to_vec()
        };
        Some(Frame {
            ms: ts.max(0) as u64 / 10_000,
            key: key != 0,
            data: Arc::new(data),
        })
    }
}
