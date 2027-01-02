// Monitors are still captured by the C++ code, everything else by the Rust code.
// Goes away with desktop.cpp once the Rust one has captured real monitors.
use super::{Frame, Options, encoder, old};
use quant::engine::Result;

/// What both versions can do.
trait Capture {
    fn frame(&mut self, key: bool, repeat: bool, ms: u64) -> Result<bool>;
    fn packet(&mut self) -> Option<Frame>;
    #[cfg(test)]
    fn lose(&mut self);
}
macro_rules! capture {
    ($kind:ty) => {
        impl Capture for $kind {
            fn frame(&mut self, key: bool, repeat: bool, ms: u64) -> Result<bool> {
                self.frame(key, repeat, ms)
            }
            fn packet(&mut self) -> Option<Frame> {
                self.packet()
            }
            #[cfg(test)]
            fn lose(&mut self) {
                self.lose()
            }
        }
    };
}
capture!(encoder::Encoder);
capture!(old::Encoder);

pub struct Encoder {
    pub w: u32,
    pub h: u32,
    pub hevc: bool,
    inner: Box<dyn Capture>,
}
impl Encoder {
    /// `test` > 0 encodes generated frames of that width instead of a display.
    pub fn open(cfg: &Options, test: u32) -> Result<Self> {
        Self::open_as(cfg, test, false)
    }
    /// `hdr` takes the HDR path, so tests can run it on an SDR monitor.
    pub fn open_as(cfg: &Options, test: u32, hdr: bool) -> Result<Self> {
        let monitor = cfg.window == 0 && (test == 0 || test == encoder::WITHOUT_DUPLICATION);
        // The monitor tests run with both versions.
        let rust = cfg!(test) && std::env::var_os("QUANT_RUST_MONITOR").is_some();
        Ok(if monitor && !rust {
            let it = old::Encoder::open_as(cfg, test, hdr)?;
            Self {
                w: it.w,
                h: it.h,
                hevc: it.hevc,
                inner: Box::new(it),
            }
        } else {
            let it = encoder::Encoder::open_as(cfg, test, hdr)?;
            Self {
                w: it.w,
                h: it.h,
                hevc: it.hevc,
                inner: Box::new(it),
            }
        })
    }
    /// Captures and submits a frame. False when the source did not change.
    pub fn frame(&mut self, key: bool, repeat: bool, ms: u64) -> Result<bool> {
        self.inner.frame(key, repeat, ms)
    }
    pub fn packet(&mut self) -> Option<Frame> {
        self.inner.packet()
    }
    #[cfg(test)]
    pub fn lose(&mut self) {
        self.inner.lose()
    }
}
