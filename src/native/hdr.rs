// HDR monitors: how bright their SDR white is and the picture brought back to SDR.
use super::encoder::{Code, resource};
use windows::{
    Win32::{
        Devices::Display::*,
        Graphics::{
            Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob},
            Direct3D11::*,
            Dxgi::{Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, *},
            Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFOEXW},
        },
    },
    core::{HRESULT, Interface, PCSTR, s},
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};

/// Brightness of SDR white on an HDR monitor in scRGB units (1 = 80 nits).
/// None when the monitor is not in HDR.
pub fn white(monitor: HMONITOR) -> Option<f32> {
    unsafe {
        // An older factory keeps reporting the state from before HDR was switched.
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let hdr = outputs(&factory).any(|(_, output)| {
            output
                .cast::<IDXGIOutput6>()
                .and_then(|o| o.GetDesc1())
                .is_ok_and(|d| {
                    d.Monitor == monitor
                        && d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
                })
        });
        // 200 nits is close to the Windows default.
        hdr.then(|| sdr_level(monitor).unwrap_or(2.5))
    }
}
/// Every output of every graphics card.
pub fn outputs(factory: &IDXGIFactory1) -> impl Iterator<Item = (IDXGIAdapter1, IDXGIOutput)> {
    (0..)
        .map_while(|a| unsafe { factory.EnumAdapters1(a) }.ok())
        .flat_map(|adapter| {
            (0..).map_while(move |o| {
                let output = unsafe { adapter.EnumOutputs(o) }.ok()?;
                Some((adapter.clone(), output))
            })
        })
}
/// The brightness of SDR content that the user set for this monitor.
unsafe fn sdr_level(monitor: HMONITOR) -> Option<f32> {
    let header = |kind, size: usize, adapter, id| DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: kind,
        size: size as u32,
        adapterId: adapter,
        id,
    };
    unsafe {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of_val(&info) as u32;
        GetMonitorInfoW(monitor, (&raw mut info).cast()).ok().ok()?;
        let (mut paths, mut modes) = (0, 0);
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes)
            .ok()
            .ok()?;
        let mut path = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut paths,
            path.as_mut_ptr(),
            &mut modes,
            mode.as_mut_ptr(),
            None,
        )
        .ok()
        .ok()?;
        path.iter().take(paths as usize).find_map(|p| {
            let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            name.header = header(
                DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size_of_val(&name),
                p.sourceInfo.adapterId,
                p.sourceInfo.id,
            );
            if DisplayConfigGetDeviceInfo(&mut name.header) != 0
                || name.viewGdiDeviceName != info.szDevice
            {
                return None;
            }
            let mut level = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
            level.header = header(
                DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                size_of_val(&level),
                p.targetInfo.adapterId,
                p.targetInfo.id,
            );
            let known = DisplayConfigGetDeviceInfo(&mut level.header) == 0;
            (known && level.SDRWhiteLevel > 0).then(|| level.SDRWhiteLevel as f32 / 1000.)
        })
    }
}

const SHADER: &str = "
Texture2D<float4> screen : register(t0);
cbuffer Settings : register(b0) { float scale; };
float4 vs(uint i : SV_VertexID) : SV_Position { return float4(i == 1 ? 3 : -1, i == 2 ? -3 : 1, 0, 1); }
float4 ps(float4 p : SV_Position) : SV_Target {
    float3 c = max(screen.Load(int3(p.xy, 0)).rgb * scale, 0);
    float m = max(c.r, max(c.g, c.b));
    if (m > 0.8) { float x = (m - 0.8) / 0.2; c *= (0.8 + 0.2 * x / (1 + x)) / m; }
    return float4(c <= 0.0031308 ? c * 12.92 : 1.055 * pow(c, 1 / 2.4) - 0.055, 1);
}";
type Compile = unsafe extern "system" fn(
    *const u8,
    usize,
    PCSTR,
    usize,
    usize,
    PCSTR,
    PCSTR,
    u32,
    u32,
    *mut Option<ID3DBlob>,
    usize,
) -> HRESULT;
/// Compiles one entry of the shader.
unsafe fn compile(compile: Compile, entry: PCSTR, target: PCSTR) -> Result<Vec<u8>, Code> {
    let (mut blob, none) = (None, PCSTR::null());
    unsafe {
        compile(
            SHADER.as_ptr(),
            SHADER.len(),
            none,
            0,
            0,
            entry,
            target,
            0,
            0,
            &mut blob,
            0,
        )
        .ok()?;
        let blob = blob.ok_or(Code(-1))?;
        let code = std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize());
        Ok(code.to_vec())
    }
}

/// Linear scRGB from an HDR desktop to the SDR picture the encoder expects.
/// Colours up to 80 % of SDR white stay exact, brighter ones are compressed
/// instead of clipped, so highlights keep their detail.
pub struct ToneMap {
    vertex: Option<ID3D11VertexShader>,
    pixel: Option<ID3D11PixelShader>,
    scale: Option<ID3D11Buffer>,
}
impl ToneMap {
    pub fn new(device: &ID3D11Device, white: f32) -> Result<Self, Code> {
        let (mut vertex, mut pixel, mut scale) = (None, None, None);
        unsafe {
            // It stays loaded, a later capture needs it again.
            let dll = LoadLibraryExW(
                windows_sys::core::w!("d3dcompiler_47.dll"),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if dll.is_null() {
                return Err(Code(-7));
            }
            let d3d = GetProcAddress(dll, windows_sys::core::s!("D3DCompile")).ok_or(Code(-7))?;
            let d3d: Compile = std::mem::transmute(d3d);
            let code = compile(d3d, s!("vs"), s!("vs_4_0"))?;
            device.CreateVertexShader(&code, None, Some(&mut vertex))?;
            let code = compile(d3d, s!("ps"), s!("ps_4_0"))?;
            device.CreatePixelShader(&code, None, Some(&mut pixel))?;
            let data = [1. / white, 0., 0., 0.];
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of_val(&data) as u32,
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: data.as_ptr().cast(),
                ..Default::default()
            };
            device.CreateBuffer(&desc, Some(&init), Some(&mut scale))?;
        }
        Ok(Self {
            vertex,
            pixel,
            scale,
        })
    }
    /// Draws the HDR texture `from` into `to`.
    pub fn draw(
        &self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        from: &ID3D11Texture2D,
        to: &ID3D11Texture2D,
        (width, height): (u32, u32),
    ) -> Result<(), Code> {
        unsafe {
            let input = resource(|p| device.CreateShaderResourceView(from, None, p))?;
            let output = resource(|p| device.CreateRenderTargetView(to, None, p))?;
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(self.vertex.as_ref(), None);
            context.PSSetShader(self.pixel.as_ref(), None);
            context.PSSetConstantBuffers(0, Some(std::slice::from_ref(&self.scale)));
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: width as f32,
                Height: height as f32,
                MaxDepth: 1.,
                ..Default::default()
            }]));
            context.PSSetShaderResources(0, Some(&[Some(input)]));
            context.OMSetRenderTargets(Some(&[Some(output)]), None);
            context.Draw(3, 0);
            context.PSSetShaderResources(0, Some(&[None]));
            context.OMSetRenderTargets(None, None);
        }
        Ok(())
    }
}
