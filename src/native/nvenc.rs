// H.264 and HEVC from the encoder of NVIDIA cards.
use super::{
    Frame,
    encoder::{Code, Codec, Quality, Setup},
    nvenc_api::*,
};
use std::{collections::VecDeque, ptr::null_mut, sync::Arc};
use windows::{Win32::Graphics::Direct3D11::*, core::Interface};
use windows_sys::{
    Win32::{
        Foundation::{FreeLibrary, HMODULE},
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    },
    core::{s, w},
};

fn check(status: Status) -> Result<(), Code> {
    if status == 0 {
        Ok(())
    } else {
        Err(Code(-1000 - status))
    }
}
/// Calls an entry of the function table.
macro_rules! call {
    ($api:expr, $name:ident, $($arg:expr),*) => {
        match $api.$name {
            Some(f) => check(unsafe { f($($arg),*) }),
            None => Err(Code(-5)),
        }
    };
}

struct Library(HMODULE);
impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

pub struct Nvenc {
    width: u32,
    height: u32,
    /// Full colour: NVENC converts RGB input to 4:4:4, so thin coloured text keeps its edges.
    full: bool,
    index: u32,
    session: Handle,
    output: Handle,
    /// The textures stay alive as long as the encoder knows them.
    registered: Vec<(ID3D11Texture2D, Handle)>,
    api: Functions,
    _device: ID3D11Device,
    _library: Library,
}
impl Nvenc {
    pub fn new(device: &ID3D11Device, setup: &Setup, hevc: bool, full: bool) -> Result<Self, Code> {
        let library = unsafe {
            LoadLibraryExW(
                w!("nvEncodeAPI64.dll"),
                null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if library.is_null() {
            return Err(Code(-4));
        }
        let library = Library(library);
        let create = unsafe { GetProcAddress(library.0, s!("NvEncodeAPICreateInstance")) };
        let create = create.ok_or(Code(-5))?;
        let create: unsafe extern "system" fn(*mut Functions) -> Status =
            unsafe { std::mem::transmute(create) };
        let mut api = Functions::new();
        check(unsafe { create(&mut api) })?;
        // From here on every return closes the session.
        let mut it = Self {
            width: setup.width,
            height: setup.height,
            full,
            index: 0,
            session: null_mut(),
            output: null_mut(),
            registered: vec![],
            api,
            _device: device.clone(),
            _library: library,
        };
        let mut open = Open::new();
        (open.device, open.api) = (device.as_raw(), API);
        call!(it.api, open, &mut open, &mut it.session)?;
        it.initialize(setup, hevc)?;
        let mut bitstream = CreateBitstream::new();
        call!(it.api, create_bitstream, it.session, &mut bitstream)?;
        it.output = bitstream.buffer;
        Ok(it)
    }
    fn initialize(&mut self, setup: &Setup, hevc: bool) -> Result<(), Code> {
        let codec = if hevc { HEVC } else { H264 };
        if self.full {
            let mut caps = Caps::new();
            caps.query = CAPS_YUV444;
            let mut yes = 0;
            call!(self.api, caps, self.session, codec, &mut caps, &mut yes)?;
            if yes == 0 {
                return Err(Code(-9));
            }
        }
        // Measured on a GTX 1660 SUPER with 1080p60 gameplay at 12 Mb/s, load of
        // the video encoder: P3 13.6 %, P1 9.4 %, P1 light 7.6 %, P6 28 %. P1 loses
        // 0.002 SSIM against P3, the light profile 0.013.
        // Keep 4:4:4 off P6 as it already needs RGB conversion.
        let light = setup.quality == Quality::Fast && !self.full;
        let (preset, tuning) = match setup.quality {
            Quality::Fast | Quality::Balanced => (PRESET_P1, TUNING_LOW_LATENCY),
            Quality::Best if self.full => (PRESET_P3, TUNING_LOW_LATENCY),
            Quality::Best => (PRESET_P6, TUNING_HIGH_QUALITY),
        };
        let mut config = Preset::new();
        config.config.version = Config::new().version;
        call!(
            self.api,
            preset,
            self.session,
            codec,
            preset,
            tuning,
            &mut config
        )?;
        let cfg = &mut config.config;
        (cfg.gop, cfg.frame_interval) = (INFINITE_GOP, 1);
        cfg.rate.mode = RATE_VBR;
        cfg.rate.average = setup.mbps * 1_000_000;
        cfg.rate.max = (setup.mbps * 2).min(200) * 1_000_000;
        cfg.rate.multi_pass = 0;
        cfg.rate.flags &= !(RATE_AQ | RATE_AQ_STRENGTH | RATE_TEMPORAL_AQ | RATE_LOOKAHEAD);
        cfg.rate.flags |= RATE_NO_REORDER_DELAY;
        let colour = if hevc {
            let hevc: &mut ConfigHevc = unsafe { &mut cfg.codec.hevc };
            hevc.flags |= HEVC_REPEAT_HEADERS;
            hevc.idr_period = INFINITE_GOP;
            if self.full {
                hevc.flags |= HEVC_CHROMA_444;
                cfg.profile = HEVC_PROFILE_FREXT;
            }
            &mut hevc.colour
        } else {
            let h264: &mut ConfigH264 = unsafe { &mut cfg.codec.h264 };
            h264.flags |= H264_REPEAT_HEADERS;
            h264.idr_period = INFINITE_GOP;
            if light {
                h264.adaptive_transform = ADAPTIVE_TRANSFORM_OFF;
                h264.entropy = ENTROPY_CAVLC;
                h264.max_references = 1;
            }
            &mut h264.colour
        };
        // The video processor writes BT.709 limited range. Say so in the stream.
        (colour.signal_present, colour.format, colour.full_range) = (1, 5, 0);
        colour.description_present = 1;
        (colour.primaries, colour.transfer, colour.matrix) = (1, 1, 1);
        let mut init = Initialize::new();
        (init.codec, init.preset, init.tuning) = (codec, preset, tuning);
        (init.width, init.height) = (self.width, self.height);
        (init.aspect_width, init.aspect_height) = (self.width, self.height);
        (init.rate, init.rate_scale, init.picture_types) = (setup.fps, 1, 1);
        init.config = cfg;
        call!(self.api, initialize, self.session, &mut init)
    }
    fn resource(&mut self, texture: &ID3D11Texture2D) -> Result<Handle, Code> {
        if let Some((_, known)) = self.registered.iter().find(|(t, _)| t == texture) {
            return Ok(*known);
        }
        let mut reg = Register::new();
        (reg.width, reg.height, reg.resource) = (self.width, self.height, texture.as_raw());
        reg.format = if self.full { FORMAT_ARGB } else { FORMAT_NV12 };
        call!(self.api, register, self.session, &mut reg)?;
        self.registered.push((texture.clone(), reg.registered));
        Ok(reg.registered)
    }
    /// Encodes a mapped picture and copies the result.
    fn submit(&mut self, map: &Map, ms: u64, key: bool) -> Result<Vec<u8>, Code> {
        let mut pic = Picture::new();
        (pic.width, pic.height, pic.index) = (self.width, self.height, self.index);
        self.index = self.index.wrapping_add(1);
        pic.time = ms * 10_000;
        (pic.input, pic.format, pic.output) = (map.mapped, map.format, self.output);
        pic.structure = WHOLE_FRAME;
        if key {
            pic.flags = FORCE_IDR | OUTPUT_HEADERS;
        }
        call!(self.api, encode, self.session, &mut pic)?;
        let mut lock = Lock::new();
        lock.output = self.output;
        call!(self.api, lock, self.session, &mut lock)?;
        // The encoder owns this memory only until the unlock.
        let data = unsafe { std::slice::from_raw_parts(lock.data, lock.size as usize) }.to_vec();
        call!(self.api, unlock, self.session, self.output)?;
        Ok(data)
    }
}
impl Codec for Nvenc {
    fn encode(
        &mut self,
        picture: &ID3D11Texture2D,
        ms: u64,
        key: bool,
        out: &mut VecDeque<Frame>,
    ) -> Result<(), Code> {
        let mut map = Map::new();
        map.registered = self.resource(picture)?;
        call!(self.api, map, self.session, &mut map)?;
        let data = self.submit(&map, ms, key);
        call!(self.api, unmap, self.session, map.mapped)?;
        out.push_back(Frame {
            ms,
            key,
            data: Arc::new(data?),
        });
        Ok(())
    }
}
impl Drop for Nvenc {
    fn drop(&mut self) {
        if self.session.is_null() {
            return;
        }
        for (_, resource) in &self.registered {
            let _ = call!(self.api, unregister, self.session, *resource);
        }
        if !self.output.is_null() {
            let _ = call!(self.api, destroy_bitstream, self.session, self.output);
        }
        let _ = call!(self.api, destroy, self.session);
    }
}
