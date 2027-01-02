// Any H.264 encoder of Media Foundation: the one of the graphics card (AMD,
// Intel or NVIDIA) or the software encoder of Windows.
use super::{
    Frame,
    encoder::{Code, Codec, Quality, Setup},
    fill,
};
use std::{
    collections::VecDeque,
    mem::ManuallyDrop,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{E_NOTIMPL, LUID},
        Graphics::{Direct3D11::*, Dxgi::DXGI_ERROR_DEVICE_REMOVED},
        Media::MediaFoundation::*,
        System::{Com::CoTaskMemFree, Variant::VARIANT},
    },
    core::{GUID, Interface},
};

pub struct Mft {
    mft: IMFTransform,
    /// Set for an encoder which asks for pictures instead of taking them at any time.
    events: Option<IMFMediaEventGenerator>,
    demand: usize,
    control: Option<ICodecAPI>,
    /// Set when the encoder reads textures. Others get a copy in memory.
    manager: Option<IMFDXGIDeviceManager>,
    staging: Option<ID3D11Texture2D>,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// SPS and PPS for keyframes that come without them.
    header: Vec<u8>,
    input: u32,
    output: u32,
    /// Size of an output buffer, 0 when the encoder brings its own.
    size: u32,
    width: u32,
    height: u32,
    fps: u32,
}
impl Mft {
    /// `card` asks for the hardware encoder of that graphics card.
    pub fn new(device: &ID3D11Device, card: Option<LUID>, setup: &Setup) -> Result<Self, Code> {
        unsafe {
            let mft = find(card)?;
            let (mut events, mut textures) = (None, false);
            if let Ok(attrs) = mft.GetAttributes() {
                if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).is_ok_and(|v| v != 0) {
                    attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
                    events = Some(mft.cast()?);
                }
                textures = attrs.GetUINT32(&MF_SA_D3D11_AWARE).is_ok_and(|v| v != 0);
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            // From here on every return shuts the encoder down.
            let mut it = Self {
                events,
                demand: 0,
                control: mft.cast().ok(),
                manager: None,
                staging: None,
                device: device.clone(),
                context: device.GetImmediateContext()?,
                header: vec![],
                input: 0,
                output: 0,
                size: 0,
                width: setup.width,
                height: setup.height,
                fps: setup.fps,
                mft,
            };
            if textures {
                let (mut token, mut manager) = (0, None);
                MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
                let manager = manager.ok_or(Code(-1))?;
                manager.ResetDevice(device, token)?;
                let message = MFT_MESSAGE_SET_D3D_MANAGER;
                if it
                    .mft
                    .ProcessMessage(message, manager.as_raw() as usize)
                    .is_ok()
                {
                    it.manager = Some(manager);
                }
            }
            let (mut input, mut output) = ([0], [0]);
            match it.mft.GetStreamIDs(&mut input, &mut output) {
                Err(e) if e.code() == E_NOTIMPL => {}
                _ => (it.input, it.output) = (input[0], output[0]),
            }
            it.configure(setup)?;
            Ok(it)
        }
    }
    unsafe fn configure(&mut self, setup: &Setup) -> Result<(), Code> {
        let bitrate = setup.mbps * 1_000_000;
        // Not every encoder knows all of these.
        self.set(
            &CODECAPI_AVEncCommonRateControlMode,
            eAVEncCommonRateControlMode_UnconstrainedVBR.0 as u32,
        );
        self.set(&CODECAPI_AVEncCommonMeanBitRate, bitrate);
        self.set(&CODECAPI_AVLowLatencyMode, true);
        self.set(&CODECAPI_AVEncMPVDefaultBPictureCount, 0);
        self.set(&CODECAPI_AVEncMPVGOPSize, setup.fps);
        let quality: u32 = match setup.quality {
            Quality::Fast => 0,
            Quality::Balanced => 50,
            Quality::Best => 100,
        };
        self.set(&CODECAPI_AVEncCommonQualityVsSpeed, quality);
        unsafe {
            let video = |subtype: &GUID| -> windows::core::Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
                t.SetUINT64(
                    &MF_MT_FRAME_SIZE,
                    (setup.width as u64) << 32 | setup.height as u64,
                )?;
                t.SetUINT64(&MF_MT_FRAME_RATE, (setup.fps as u64) << 32 | 1)?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
                t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                Ok(t)
            };
            let out = video(&MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            if self.mft.SetOutputType(self.output, &out, 0).is_err() {
                out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
                self.mft.SetOutputType(self.output, &out, 0)?;
            }
            self.mft
                .SetInputType(self.input, &video(&MFVideoFormat_NV12)?, 0)?;
            self.read_format()?;
            self.mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            self.mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        Ok(())
    }
    fn set(&self, key: &GUID, value: impl Into<VARIANT>) {
        if let Some(control) = &self.control {
            let _ = unsafe { control.SetValue(key, &value.into()) };
        }
    }
    unsafe fn read_format(&mut self) -> Result<(), Code> {
        unsafe {
            let info = self.mft.GetOutputStreamInfo(self.output)?;
            let provides =
                MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
            self.size = if info.dwFlags & provides as u32 != 0 {
                0
            } else {
                info.cbSize.max(self.width * self.height * 3 / 2)
            };
            if let Ok(t) = self.mft.GetOutputCurrentType(self.output)
                && let Ok(n @ 1..) = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER)
            {
                self.header = vec![0; n as usize];
                if t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut self.header, None)
                    .is_err()
                {
                    self.header.clear();
                }
            }
        }
        Ok(())
    }
    /// Takes one finished picture. False when the encoder needs more input.
    unsafe fn collect(&mut self, out: &mut VecDeque<Frame>) -> Result<bool, Code> {
        unsafe {
            let mut data = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: self.output,
                ..Default::default()
            };
            if self.size > 0 {
                let own = MFCreateSample()?;
                own.AddBuffer(&MFCreateMemoryBuffer(self.size)?)?;
                data.pSample = ManuallyDrop::new(Some(own));
            }
            let result = self
                .mft
                .ProcessOutput(0, std::slice::from_mut(&mut data), &mut 0);
            drop(ManuallyDrop::into_inner(data.pEvents));
            let sample = ManuallyDrop::into_inner(data.pSample);
            match result.map_err(|e| e.code()) {
                Err(MF_E_TRANSFORM_NEED_MORE_INPUT) => return Ok(false),
                Err(MF_E_TRANSFORM_STREAM_CHANGE) => {
                    let t = self.mft.GetOutputAvailableType(self.output, 0)?;
                    self.mft.SetOutputType(self.output, &t, 0)?;
                    self.read_format()?;
                    return Ok(true);
                }
                result => result?,
            }
            let sample = sample.ok_or(Code(-1))?;
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut ptr, mut len) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut ptr, None, Some(&mut len))?;
            let mut bytes = std::slice::from_raw_parts(ptr, len as usize).to_vec();
            buffer.Unlock()?;
            let key = sample
                .GetUINT32(&MFSampleExtension_CleanPoint)
                .is_ok_and(|v| v != 0);
            if self.header.is_empty() {
                self.read_format()?;
            }
            if key && !has_header(&bytes) {
                bytes.splice(0..0, self.header.iter().copied());
            }
            if !bytes.is_empty() {
                let ms = sample.GetSampleTime().unwrap_or(0).max(0) as u64 / 10_000;
                out.push_back(Frame {
                    ms,
                    key,
                    data: Arc::new(bytes),
                });
            }
            Ok(true)
        }
    }
    /// Handles the waiting events of an asynchronous encoder. `wait` stays until
    /// it asks for a picture.
    unsafe fn pump(
        &mut self,
        events: &IMFMediaEventGenerator,
        wait: bool,
        out: &mut VecDeque<Frame>,
    ) -> Result<(), Code> {
        let start = Instant::now();
        loop {
            let event = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if !wait {
                        return Ok(());
                    }
                    // A driver that restarts, as when a game takes the screen, never answers.
                    // Waiting without a limit would freeze the capture. A new one starts instead.
                    if start.elapsed() > Duration::from_secs(3) {
                        return Err(DXGI_ERROR_DEVICE_REMOVED.into());
                    }
                    thread::sleep(Duration::from_millis(1));
                    continue;
                }
                event => event?,
            };
            let kind = MF_EVENT_TYPE(unsafe { event.GetType()? } as i32);
            if kind == METransformNeedInput {
                self.demand += 1;
                if wait {
                    return Ok(());
                }
            } else if kind == METransformHaveOutput {
                unsafe { self.collect(out)? };
            }
        }
    }
    /// The picture as a Media Foundation buffer, in memory for encoders without Direct3D.
    unsafe fn buffer(&mut self, picture: &ID3D11Texture2D) -> Result<IMFMediaBuffer, Code> {
        unsafe {
            if self.manager.is_some() {
                let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, picture, 0, false)?;
                if let Ok(length) = buffer
                    .cast::<IMF2DBuffer>()
                    .and_then(|b| b.GetContiguousLength())
                {
                    let _ = buffer.SetCurrentLength(length);
                }
                return Ok(buffer);
            }
            if self.staging.is_none() {
                let mut desc = Default::default();
                picture.GetDesc(&mut desc);
                desc.Usage = D3D11_USAGE_STAGING;
                desc.BindFlags = 0;
                desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                desc.MiscFlags = 0;
                self.device
                    .CreateTexture2D(&desc, None, Some(&mut self.staging))?;
            }
            let staging = self.staging.as_ref().ok_or(Code(-1))?;
            self.context.CopyResource(staging, picture);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let (width, rows) = (self.width as usize, self.height as usize * 3 / 2);
            let buffer = fill(width * rows, |memory| {
                for (y, row) in memory.chunks_exact_mut(width).enumerate() {
                    let from = map.pData.cast::<u8>().add(y * map.RowPitch as usize);
                    row.copy_from_slice(std::slice::from_raw_parts(from, width));
                }
            });
            self.context.Unmap(staging, 0);
            Ok(buffer?)
        }
    }
}
impl Codec for Mft {
    fn encode(
        &mut self,
        picture: &ID3D11Texture2D,
        ms: u64,
        key: bool,
        out: &mut VecDeque<Frame>,
    ) -> Result<(), Code> {
        unsafe {
            let sample = MFCreateSample()?;
            sample.AddBuffer(&self.buffer(picture)?)?;
            sample.SetSampleTime(ms as i64 * 10_000)?;
            sample.SetSampleDuration(10_000_000 / self.fps as i64)?;
            if key {
                self.set(&CODECAPI_AVEncVideoForceKeyFrame, 1u32);
            }
            if let Some(events) = self.events.clone() {
                while self.demand == 0 {
                    self.pump(&events, true, out)?;
                }
                self.mft.ProcessInput(self.input, &sample, 0)?;
                self.demand -= 1;
                self.pump(&events, false, out)
            } else {
                self.mft.ProcessInput(self.input, &sample, 0)?;
                while self.collect(out)? {}
                Ok(())
            }
        }
    }
}
impl Mft {
    /// Waits until the encoder has no work left. NVIDIA's crashes in a thread of its
    /// own when it is released earlier. AMD's may never answer, so not for long.
    unsafe fn finish(&mut self, events: &IMFMediaEventGenerator) {
        let start = Instant::now();
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            if self
                .mft
                .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)
                .is_err()
            {
                return;
            }
            while start.elapsed() < Duration::from_millis(500) {
                match events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                    Ok(event) => {
                        let kind = MF_EVENT_TYPE(event.GetType().unwrap_or_default() as i32);
                        if kind == METransformDrainComplete {
                            return;
                        }
                        if kind == METransformHaveOutput {
                            let _ = self.collect(&mut VecDeque::new());
                        }
                    }
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                        thread::sleep(Duration::from_millis(1))
                    }
                    Err(_) => return,
                }
            }
        }
    }
}
impl Drop for Mft {
    fn drop(&mut self) {
        unsafe {
            if let Some(events) = self.events.clone() {
                self.finish(&events);
            }
            // AMD's encoder can wait forever in END_STREAMING while a frame is still inside.
            // Drop that frame, Shutdown below ends the stream.
            if self.events.is_some() {
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            } else {
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            }
            if self.manager.is_some() {
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
            }
            if self.events.is_some()
                && let Ok(stop) = self.mft.cast::<IMFShutdown>()
            {
                let _ = stop.Shutdown();
            }
        }
    }
}

/// The best H.264 encoder of Windows, or of the graphics card `card`.
unsafe fn find(card: Option<LUID>) -> Result<IMFTransform, Code> {
    let wanted = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let (mut list, mut count) = (std::ptr::null_mut(), 0);
    unsafe {
        if let Some(card) = card {
            let mut filter = None;
            MFCreateAttributes(&mut filter, 1)?;
            let filter = filter.ok_or(Code(-1))?;
            let luid = [card.LowPart.to_le_bytes(), card.HighPart.to_le_bytes()].concat();
            filter.SetBlob(&MFT_ENUM_ADAPTER_LUID, &luid)?;
            let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
            MFTEnum2(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags,
                None,
                Some(&wanted),
                &filter,
                &mut list,
                &mut count,
            )?;
        } else {
            let flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags,
                None,
                Some(&wanted),
                &mut list,
                &mut count,
            )?;
        }
        // Taking the entries out releases them, the list itself is COM memory.
        let found: Vec<IMFActivate> = (0..count as usize)
            .filter_map(|i| (*list.add(i)).take())
            .collect();
        CoTaskMemFree(Some(list.cast()));
        Ok(found
            .first()
            .ok_or(MF_E_TOPO_CODEC_NOT_FOUND)?
            .ActivateObject()?)
    }
}

/// True when the H.264 data carries its own parameter sets.
fn has_header(data: &[u8]) -> bool {
    data.windows(4)
        .any(|w| w[..3] == [0, 0, 1] && w[3] & 31 == 7)
}
