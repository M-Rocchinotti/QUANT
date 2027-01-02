// Scales a picture on the GPU and converts it to what the encoder reads.
use super::{
    encoder::{Code, Quality, Setup, resource},
    picture::Picture,
};
use std::mem::ManuallyDrop;
use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::{Direct3D11::*, Dxgi::Common::*},
    },
    core::Interface,
};

pub struct Converter {
    setup: Setup,
    /// RGB for a 4:4:4 encode, NV12 otherwise.
    full: bool,
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext,
    /// Used in turn: an asynchronous encoder may still read the last one.
    slots: Vec<ID3D11Texture2D>,
    slot: usize,
    processor: ID3D11VideoProcessor,
    input: ID3D11VideoProcessorInputView,
    outputs: Vec<ID3D11VideoProcessorOutputView>,
}
impl Converter {
    pub fn new(source: &Picture, setup: &Setup, full: bool, slots: usize) -> Result<Self, Code> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: setup.width,
            Height: setup.height,
            MipLevels: 1,
            ArraySize: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Format: if full {
                DXGI_FORMAT_B8G8R8A8_UNORM
            } else {
                DXGI_FORMAT_NV12
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let slots = (0..slots)
            .map(|_| resource(|p| unsafe { source.device.CreateTexture2D(&desc, None, p) }))
            .collect::<Result<Vec<_>, _>>()?;
        let device: ID3D11VideoDevice = source.device.cast()?;
        let context: ID3D11VideoContext = source.context.cast()?;
        let (processor, input, outputs) = unsafe { chain(&device, source, setup, &slots)? };
        let it = Self {
            setup: *setup,
            full,
            device,
            context,
            slots,
            slot: 0,
            processor,
            input,
            outputs,
        };
        unsafe { it.arrange(source) };
        Ok(it)
    }
    /// Follows a source of another size. The textures of the encoder stay the same.
    pub fn follow(&mut self, source: &Picture) -> Result<(), Code> {
        unsafe {
            (self.processor, self.input, self.outputs) =
                chain(&self.device, source, &self.setup, &self.slots)?;
            self.arrange(source);
        }
        Ok(())
    }
    /// Sets the colours and the place of the picture.
    unsafe fn arrange(&self, source: &Picture) {
        let (video, processor) = (&self.context, &self.processor);
        let (width, height) = (self.setup.width as i32, self.setup.height as i32);
        unsafe {
            video.VideoProcessorSetStreamAutoProcessingMode(processor, 0, false);
            video.VideoProcessorSetStreamFrameFormat(
                processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            // sRGB desktop in, BT.709 studio range out. The default would be BT.601,
            // which players show with shifted colours for HD video.
            if let Ok(video) = video.cast::<ID3D11VideoContext1>() {
                let rgb = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
                video.VideoProcessorSetStreamColorSpace1(processor, 0, rgb);
                let out = if self.full {
                    rgb
                } else {
                    DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709
                };
                video.VideoProcessorSetOutputColorSpace1(processor, out);
            } else {
                // Bit 2 is the BT.709 matrix, bits 4 and 5 hold the nominal range.
                let studio = 1 << 2 | (D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235.0 as u32) << 4;
                let rgb = D3D11_VIDEO_PROCESSOR_COLOR_SPACE::default();
                let out = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: if self.full { 0 } else { studio },
                };
                video.VideoProcessorSetStreamColorSpace(processor, 0, &rgb);
                video.VideoProcessorSetOutputColorSpace(processor, &out);
            }
            // Keep the aspect ratio. A window resized after the start is letterboxed.
            let from = (source.width as f64, source.height as f64);
            let scale = (width as f64 / from.0).min(height as f64 / from.1);
            let w = ((from.0 * scale + 0.5) as i32).min(width) & !1;
            let h = ((from.1 * scale + 0.5) as i32).min(height) & !1;
            let (x, y) = ((width - w) / 2 & !1, (height - h) / 2 & !1);
            let rect = |left, top, right, bottom| RECT {
                left,
                top,
                right,
                bottom,
            };
            let all = rect(0, 0, source.width as i32, source.height as i32);
            video.VideoProcessorSetStreamSourceRect(processor, 0, true, Some(&all));
            video.VideoProcessorSetStreamDestRect(
                processor,
                0,
                true,
                Some(&rect(x, y, x + w, y + h)),
            );
            video.VideoProcessorSetOutputTargetRect(
                processor,
                true,
                Some(&rect(0, 0, width, height)),
            );
            let black = D3D11_VIDEO_COLOR {
                Anonymous: if self.full {
                    D3D11_VIDEO_COLOR_0 {
                        RGBA: D3D11_VIDEO_COLOR_RGBA {
                            A: 1.,
                            ..Default::default()
                        },
                    }
                } else {
                    D3D11_VIDEO_COLOR_0 {
                        YCbCr: D3D11_VIDEO_COLOR_YCbCrA {
                            Y: 0.0625,
                            Cb: 0.5,
                            Cr: 0.5,
                            A: 1.,
                        },
                    }
                },
            };
            video.VideoProcessorSetOutputBackgroundColor(processor, !self.full, &black);
        }
    }
    /// Converts the source into the next texture.
    pub fn run(&mut self) -> Result<(), Code> {
        self.slot = (self.slot + 1) % self.slots.len();
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(self.input.clone())),
            ..Default::default()
        };
        let output = &self.outputs[self.slot];
        unsafe {
            let result = self.context.VideoProcessorBlt(
                &self.processor,
                output,
                0,
                std::slice::from_ref(&stream),
            );
            ManuallyDrop::drop(&mut stream.pInputSurface);
            Ok(result?)
        }
    }
    /// The last converted picture.
    pub fn result(&self) -> &ID3D11Texture2D {
        &self.slots[self.slot]
    }
}

/// The video processor for the size of the source, with its input and outputs.
unsafe fn chain(
    device: &ID3D11VideoDevice,
    source: &Picture,
    setup: &Setup,
    slots: &[ID3D11Texture2D],
) -> Result<
    (
        ID3D11VideoProcessor,
        ID3D11VideoProcessorInputView,
        Vec<ID3D11VideoProcessorOutputView>,
    ),
    Code,
> {
    let rate = DXGI_RATIONAL {
        Numerator: setup.fps,
        Denominator: 1,
    };
    let scaled = (setup.width, setup.height) != (source.width, source.height);
    let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
        InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        InputFrameRate: rate,
        InputWidth: source.width,
        InputHeight: source.height,
        OutputFrameRate: rate,
        OutputWidth: setup.width,
        OutputHeight: setup.height,
        Usage: if setup.quality == Quality::Best && scaled {
            D3D11_VIDEO_USAGE_OPTIMAL_QUALITY
        } else {
            D3D11_VIDEO_USAGE_OPTIMAL_SPEED
        },
    };
    unsafe {
        let formats = device.CreateVideoProcessorEnumerator(&desc)?;
        let processor = device.CreateVideoProcessor(&formats, 0)?;
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let input = resource(|p| {
            device.CreateVideoProcessorInputView(&source.texture, &formats, &desc, p)
        })?;
        let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let outputs = slots
            .iter()
            .map(|slot| {
                resource(|p| device.CreateVideoProcessorOutputView(slot, &formats, &desc, p))
            })
            .collect::<Result<_, _>>()?;
        Ok((processor, input, outputs))
    }
}
