// The part of NVIDIA's encoder interface (NVENC, version 12.1) that QUANT uses,
// written by hand after nvEncodeAPI.h. Fields without a use here are padding.
// The header carries this notice:
//
// This copyright notice applies to this header file only:
//
// Copyright (c) 2010-2023 NVIDIA Corporation
//
// Permission is hereby granted, free of charge, to any person
// obtaining a copy of this software and associated documentation
// files (the "Software"), to deal in the Software without
// restriction, including without limitation the rights to use,
// copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the software, and to permit persons to whom the
// software is furnished to do so, subject to the following
// conditions:
//
// The above copyright notice and this permission notice shall be
// included in all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
// EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES
// OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
// NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT
// HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
// WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
// FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR
// OTHER DEALINGS IN THE SOFTWARE.
use std::ffi::c_void;
use windows::core::GUID;

pub type Handle = *mut c_void;
pub type Status = i32;

pub const API: u32 = 12 | 1 << 24;
const fn version(n: u32) -> u32 {
    API | n << 16 | 7 << 28
}
const WITH_CONFIG: u32 = 1 << 31;

pub const H264: GUID = GUID::from_u128(0x6bc82762_4e63_4ca4_aa85_1e50f321f6bf);
pub const HEVC: GUID = GUID::from_u128(0x790cdc88_4522_4d7b_9425_bda9975f7603);
pub const PRESET_P1: GUID = GUID::from_u128(0xfc0a8d3e_45f8_4cf8_80c7_298871590ebf);
pub const PRESET_P3: GUID = GUID::from_u128(0x36850110_3a07_441f_94d5_3670631f91f6);
pub const PRESET_P6: GUID = GUID::from_u128(0x8e75c279_6299_4ab6_8302_0b215a335cf5);
pub const HEVC_PROFILE_FREXT: GUID = GUID::from_u128(0x51ec32b5_1b4c_453c_9cbd_b616bd621341);

pub const TUNING_HIGH_QUALITY: u32 = 1;
pub const TUNING_LOW_LATENCY: u32 = 2;
pub const CAPS_YUV444: u32 = 33;
pub const INFINITE_GOP: u32 = u32::MAX;
pub const RATE_VBR: u32 = 1;
pub const ADAPTIVE_TRANSFORM_OFF: u32 = 1;
pub const ENTROPY_CAVLC: u32 = 2;
pub const FORMAT_NV12: u32 = 1;
pub const FORMAT_ARGB: u32 = 0x0100_0000;
pub const WHOLE_FRAME: u32 = 1;
pub const FORCE_IDR: u32 = 2;
pub const OUTPUT_HEADERS: u32 = 4;
// Bit fields.
pub const H264_REPEAT_HEADERS: u32 = 1 << 12;
pub const HEVC_REPEAT_HEADERS: u32 = 1 << 7;
pub const HEVC_CHROMA_444: u32 = 3 << 9;
pub const RATE_AQ: u32 = 1 << 3;
pub const RATE_LOOKAHEAD: u32 = 1 << 5;
pub const RATE_TEMPORAL_AQ: u32 = 1 << 8;
pub const RATE_NO_REORDER_DELAY: u32 = 1 << 9;
pub const RATE_AQ_STRENGTH: u32 = 15 << 12;

/// Declares a structure. Zeros are valid for all of them: integers, plain
/// pointers and optional functions.
macro_rules! structure {
    ($(#[$doc:meta])* $name:ident $(= $version:expr)?, { $($(#[$note:meta])* $field:ident: $kind:ty,)* }) => {
        $(#[$doc])*
        #[repr(C)]
        #[derive(Clone, Copy)]
        pub struct $name {
            $($(#[$note])* pub $field: $kind,)*
        }
        $(impl $name {
            pub fn new() -> Self {
                let mut it: Self = unsafe { std::mem::zeroed() };
                it.version = $version;
                it
            }
        })?
    };
}

type Call<T> = Option<unsafe extern "system" fn(Handle, *mut T) -> Status>;
type Release = Option<unsafe extern "system" fn(Handle, Handle) -> Status>;
structure!(Functions = version(2), {
    version: u32,
    _0: u32,
    _1: [usize; 7],
    caps: Option<unsafe extern "system" fn(Handle, GUID, *mut Caps, *mut i32) -> Status>,
    _2: [usize; 3],
    initialize: Call<Initialize>,
    _3: [usize; 2],
    create_bitstream: Call<CreateBitstream>,
    destroy_bitstream: Release,
    encode: Call<Picture>,
    lock: Call<Lock>,
    unlock: Release,
    _4: [usize; 6],
    map: Call<Map>,
    unmap: Release,
    destroy: Option<unsafe extern "system" fn(Handle) -> Status>,
    _5: usize,
    open: Option<unsafe extern "system" fn(*mut Open, *mut Handle) -> Status>,
    register: Call<Register>,
    unregister: Release,
    _6: [usize; 7],
    preset: Option<unsafe extern "system" fn(Handle, GUID, GUID, u32, *mut Preset) -> Status>,
    _7: [usize; 278],
});
structure!(Open = version(1), {
    version: u32,
    /// 0 is DirectX.
    device_type: u32,
    device: Handle,
    _0: usize,
    api: u32,
    _1: [u32; 253],
    _2: [usize; 64],
});
structure!(Caps = version(1), {
    version: u32,
    query: u32,
    _0: [u32; 62],
});
structure!(Rate, {
    version: u32,
    mode: u32,
    _0: [u32; 3],
    average: u32,
    max: u32,
    _1: [u32; 2],
    flags: u32,
    _2: [u32; 15],
    multi_pass: u32,
    _3: [u32; 6],
});
structure!(Colour, {
    _0: [u32; 2],
    signal_present: u32,
    format: u32,
    full_range: u32,
    description_present: u32,
    primaries: u32,
    transfer: u32,
    matrix: u32,
    _1: [u32; 19],
});
structure!(ConfigH264, {
    flags: u32,
    _0: u32,
    idr_period: u32,
    _1: [u32; 5],
    adaptive_transform: u32,
    _2: [u32; 2],
    entropy: u32,
    _3: [u32; 3],
    max_references: u32,
    _4: [u32; 2],
    colour: Colour,
    _5: [u32; 274],
    _6: [usize; 64],
});
structure!(ConfigHevc, {
    _0: [u32; 4],
    flags: u32,
    idr_period: u32,
    _1: [u32; 10],
    colour: Colour,
    _2: [u32; 218],
    _3: [usize; 64],
});
#[repr(C)]
#[derive(Clone, Copy)]
pub union CodecConfig {
    pub h264: ConfigH264,
    pub hevc: ConfigHevc,
}
structure!(Config = version(8) | WITH_CONFIG, {
    version: u32,
    profile: GUID,
    gop: u32,
    frame_interval: i32,
    _0: [u32; 3],
    rate: Rate,
    codec: CodecConfig,
    _1: [u32; 278],
    _2: [usize; 64],
});
structure!(Preset = version(4) | WITH_CONFIG, {
    version: u32,
    config: Config,
    _0: [u32; 255],
    _1: [usize; 64],
});
structure!(Initialize = version(6) | WITH_CONFIG, {
    version: u32,
    codec: GUID,
    preset: GUID,
    width: u32,
    height: u32,
    aspect_width: u32,
    aspect_height: u32,
    rate: u32,
    rate_scale: u32,
    _0: u32,
    picture_types: u32,
    _1: [u32; 2],
    _2: usize,
    config: *mut Config,
    _3: [u32; 10],
    tuning: u32,
    _4: [u32; 288],
    _5: [usize; 64],
});
structure!(CreateBitstream = version(1), {
    version: u32,
    _0: [u32; 3],
    buffer: Handle,
    _1: usize,
    _2: [u32; 58],
    _3: [usize; 64],
});
structure!(Register = version(4), {
    version: u32,
    /// 0 is DirectX.
    resource_type: u32,
    width: u32,
    height: u32,
    _0: [u32; 2],
    resource: Handle,
    registered: Handle,
    format: u32,
    /// 0 is an input picture.
    usage: u32,
    _1: usize,
    _2: [u32; 247],
    _3: [usize; 61],
});
structure!(Map = version(4), {
    version: u32,
    _0: u32,
    _1: usize,
    registered: Handle,
    mapped: Handle,
    format: u32,
    _2: [u32; 251],
    _3: [usize; 63],
});
structure!(Picture = version(6) | WITH_CONFIG, {
    version: u32,
    width: u32,
    height: u32,
    _0: u32,
    flags: u32,
    index: u32,
    time: u64,
    _1: u64,
    input: Handle,
    output: Handle,
    _2: usize,
    format: u32,
    structure: u32,
    _3: [usize; 411],
});
structure!(Lock = version(1) | WITH_CONFIG, {
    version: u32,
    _0: u32,
    output: Handle,
    _1: usize,
    _2: [u32; 3],
    size: u32,
    _3: [u64; 2],
    data: *const u8,
    _4: [u32; 234],
    _5: [usize; 69],
});

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// Numbers printed by a C++ program built with NVIDIA's header.
    #[test]
    fn layout_matches_the_header() {
        macro_rules! layout {
            ($name:ident $size:literal $(, $field:ident $offset:literal)*) => {
                assert_eq!(size_of::<$name>(), $size, stringify!($name));
                $(assert_eq!(offset_of!($name, $field), $offset, stringify!($name.$field));)*
            };
        }
        layout!(Functions 2552, caps 64, initialize 96, create_bitstream 120, destroy_bitstream 128,
            encode 136, lock 144, unlock 152, map 208, unmap 216, destroy 224, open 240, register 248,
            unregister 256, preset 320);
        layout!(Open 1552, device_type 4, device 8, api 24);
        layout!(Caps 256, query 4);
        layout!(Rate 128, mode 4, average 20, max 24, flags 36, multi_pass 100);
        layout!(Colour 112, signal_present 8, format 12, full_range 16, description_present 20,
            primaries 24, transfer 28, matrix 32);
        layout!(ConfigH264 1792, flags 0, idr_period 8, adaptive_transform 32, entropy 44,
            max_references 60, colour 72);
        layout!(ConfigHevc 1560, flags 16, idr_period 20, colour 64);
        layout!(CodecConfig 1792);
        layout!(Config 3584, profile 4, gop 20, frame_interval 24, rate 40, codec 168);
        layout!(Preset 5128, config 8);
        layout!(Initialize 1808, codec 4, preset 20, width 36, height 40, aspect_width 44,
            aspect_height 48, rate 52, rate_scale 56, picture_types 64, config 88, tuning 136);
        layout!(CreateBitstream 776, buffer 16);
        layout!(Register 1536, resource_type 4, width 8, height 12, resource 24, registered 32,
            format 40, usage 44);
        layout!(Map 1544, registered 16, mapped 24, format 32);
        layout!(Picture 3360, width 4, height 8, flags 16, index 20, time 24, input 40, output 48,
            format 64, structure 68);
        layout!(Lock 1552, output 8, size 36, data 56);
        assert_eq!(API, 0x0100_000c);
        let versions = [
            (Functions::new().version, 0x7102_000c),
            (Open::new().version, 0x7101_000c),
            (Caps::new().version, 0x7101_000c),
            (Config::new().version, 0xf108_000c),
            (Preset::new().version, 0xf104_000c),
            (Initialize::new().version, 0xf106_000c),
            (CreateBitstream::new().version, 0x7101_000c),
            (Register::new().version, 0x7104_000c),
            (Map::new().version, 0x7104_000c),
            (Picture::new().version, 0xf106_000c),
            (Lock::new().version, 0xf101_000c),
        ];
        for (ours, header) in versions {
            assert_eq!(ours, header, "{ours:#x}");
        }
    }
}
