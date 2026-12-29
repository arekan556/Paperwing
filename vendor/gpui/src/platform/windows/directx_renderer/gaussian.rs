//! Window-local backdrop blur for Paperwing. The renderer owns this
//! object and recreates it with its D3D device. No swap-chain buffer is retained.
use super::*;
use ::windows::{
    Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile},
    core::{PCSTR, s},
};

pub(super) struct Gaussian {
    vertex: ID3D11VertexShader,
    reduce: ID3D11PixelShader,
    horizontal: ID3D11PixelShader,
    vertical: ID3D11PixelShader,
    composite: ID3D11PixelShader,
    params: [Option<ID3D11Buffer>; 1],
    sampler: [Option<ID3D11SamplerState>; 1],
    targets: Option<Targets>,
}

struct Surface {
    read: [Option<ID3D11ShaderResourceView>; 1],
    write: [Option<ID3D11RenderTargetView>; 1],
}

struct Targets {
    size: (u32, u32),
    snapshot: ID3D11Texture2D,
    snapshot_view: [Option<ID3D11ShaderResourceView>; 1],
    viewport: [D3D11_VIEWPORT; 1],
    ping: Surface,
    pong: Surface,
}

impl Targets {
    fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self> {
        let (snapshot, snapshot_view) = create_path_intermediate_texture(device, width, height)?;
        let w = width.div_ceil(4);
        let h = height.div_ceil(4);
        let surface = || -> Result<Surface> {
            let (texture, read) = create_path_intermediate_texture(device, w, h)?;
            let mut view = None;
            unsafe { device.CreateRenderTargetView(&texture, None, Some(&mut view))? };
            Ok(Surface {
                read,
                write: [view],
            })
        };
        Ok(Self {
            size: (width, height),
            snapshot,
            snapshot_view,
            viewport: [D3D11_VIEWPORT {
                Width: w as f32,
                Height: h as f32,
                MaxDepth: 1.,
                ..Default::default()
            }],
            ping: surface()?,
            pong: surface()?,
        })
    }
}

// Keep this buffer in lockstep with GaussianParams in gaussian.hlsl. All
// members occupy exactly one or more complete HLSL constant registers.
#[repr(C)]
struct Params {
    inv_size: [f32; 4],
    region: [f32; 4],
    clip_box: [f32; 4],
    radii: [f32; 4],
    kernel: [f32; 4],
    pairs: [[f32; 4]; 24],
}

impl Params {
    fn new(targets: &Targets, quad: &Quad, sigma: f32, alpha: f32) -> Self {
        let rect = quad.bounds;
        let clip = quad.content_mask.bounds;
        let half_w = rect.size.width.0 * 0.5;
        let half_h = rect.size.height.0 * 0.5;
        let r = quad.corner_radii;
        let viewport = targets.viewport[0];
        let inv_w = 1. / viewport.Width;
        let inv_h = 1. / viewport.Height;
        let mut params = Self {
            inv_size: [
                1. / targets.size.0 as f32,
                1. / targets.size.1 as f32,
                inv_w,
                inv_h,
            ],
            region: [
                rect.origin.x.0 + half_w,
                rect.origin.y.0 + half_h,
                half_w,
                half_h,
            ],
            clip_box: [clip.left().0, clip.top().0, clip.right().0, clip.bottom().0],
            radii: [
                r.top_left.0,
                r.top_right.0,
                r.bottom_right.0,
                r.bottom_left.0,
            ]
            .map(|radius| radius.clamp(0., half_w.min(half_h))),
            kernel: [1., 0., alpha, 0.],
            pairs: [[0.; 4]; 24],
        };

        // Sample the Gaussian to ~3 sigma on the quarter-resolution grid.
        // Bilinear filtering combines each adjacent pair in one texture read.
        // Compensate for the prefilter when the requested radius is tiny.
        let std_dev = (sigma * 0.25).clamp(0.4, 16.);
        let count = (1.5 * std_dev).ceil() as usize;
        let weight = |x: f32| (-0.5 * (x / std_dev).powi(2)).exp();
        let mut total = 1.;
        for (i, pair) in params.pairs[..count].iter_mut().enumerate() {
            let x = (2 * i + 1) as f32;
            let a = weight(x);
            let b = weight(x + 1.);
            let offset = x + b / (a + b);
            *pair = [offset * inv_w, offset * inv_h, a + b, 0.];
            total += 2. * (a + b);
        }
        params.kernel = [1. / total, count as f32, alpha * (sigma / 2.).min(1.), 0.];
        for pair in &mut params.pairs[..count] {
            pair[2] /= total;
        }
        params
    }

    // The shaders sample in absolute SV_POSITION pixels. Restrict rasterization
    // to the visible panel, keeping the original textures and their UV scales.
    fn viewports(
        &self,
        full: D3D11_VIEWPORT,
        small: D3D11_VIEWPORT,
    ) -> Option<[D3D11_VIEWPORT; 2]> {
        let [x, y, rx, ry] = self.region;
        let [l, t, r, b] = self.clip_box;
        // Include the half-pixel coverage ramp before clipping.
        let left = (x - rx - 0.5).max(l).floor().max(0.);
        let top = (y - ry - 0.5).max(t).floor().max(0.);
        let right = (x + rx + 0.5).min(r).ceil().min(full.Width);
        let bottom = (y + ry + 0.5).min(b).ceil().min(full.Height);
        if left >= right || top >= bottom {
            return None;
        }
        let panel = D3D11_VIEWPORT {
            TopLeftX: left,
            TopLeftY: top,
            Width: right - left,
            Height: bottom - top,
            ..full
        };
        // A pair covers two texels. Include both neighbors of the final
        // bilinear sample and account for ceil-divided odd texture sizes.
        let guard = 2. * self.kernel[1] + 2.;
        let sx = small.Width / full.Width;
        let sy = small.Height / full.Height;
        let x0 = ((left * sx).floor() - guard).max(0.);
        let y0 = ((top * sy).floor() - guard).max(0.);
        let x1 = ((right * sx).ceil() + guard).min(small.Width);
        let y1 = ((bottom * sy).ceil() + guard).min(small.Height);
        let reduced = D3D11_VIEWPORT {
            TopLeftX: x0,
            TopLeftY: y0,
            Width: x1 - x0,
            Height: y1 - y0,
            ..small
        };
        Some([reduced, panel])
    }
}

fn compile<T>(
    device: &ID3D11Device,
    entry: PCSTR,
    profile: PCSTR,
    create: fn(&ID3D11Device, &[u8]) -> Result<T>,
) -> Result<T> {
    let source = include_bytes!("gaussian.hlsl");
    let mut code = None;
    let mut errors = None;
    // All strings are static and NUL-terminated. Byte slices are borrowed
    // only while the corresponding D3D blob is alive.
    unsafe {
        let result = D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("gaussian.hlsl"),
            None,
            None,
            entry,
            profile,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        );
        result.with_context(|| {
            errors.map_or_else(
                || "Compiling blur shader".to_owned(),
                |blob| {
                    let bytes = std::slice::from_raw_parts(
                        blob.GetBufferPointer().cast::<u8>(),
                        blob.GetBufferSize(),
                    );
                    String::from_utf8_lossy(bytes).into_owned()
                },
            )
        })?;
        let blob = code.context("Missing Gaussian shader bytecode")?;
        let bytes =
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        create(device, bytes)
    }
}

impl Gaussian {
    pub(super) fn new(device: &ID3D11Device) -> Result<Self> {
        let mut sampler = None;
        let mut params = None;
        unsafe {
            device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    MaxAnisotropy: 1,
                    ComparisonFunc: D3D11_COMPARISON_ALWAYS,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: std::mem::size_of::<Params>() as u32,
                    Usage: D3D11_USAGE_DYNAMIC,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut params),
            )?;
        }
        let pixel = |entry| compile(device, entry, s!("ps_4_1"), create_fragment_shader);
        Ok(Self {
            vertex: compile(
                device,
                s!("screen_vertex"),
                s!("vs_4_1"),
                create_vertex_shader,
            )?,
            reduce: pixel(s!("reduce_fragment"))?,
            horizontal: pixel(s!("horizontal_fragment"))?,
            vertical: pixel(s!("vertical_fragment"))?,
            composite: pixel(s!("composite_fragment"))?,
            params: [params],
            sampler: [sampler],
            targets: None,
        })
    }

    pub(super) fn draw(
        &mut self,
        devices: &DirectXRendererDevices,
        resources: &DirectXResources,
        quad: &Quad,
    ) -> Result<()> {
        let sigma = quad.background.gradient_angle_or_pattern_height;
        let alpha = quad.background.solid.a.clamp(0., 1.);
        let (w, h) = (resources.width, resources.height);
        if !sigma.is_finite()
            || sigma <= 0.
            || !alpha.is_finite()
            || alpha <= 0.
            || w == 0
            || h == 0
            || quad.bounds.size.width.0 <= 0.
            || quad.bounds.size.height.0 <= 0.
        {
            return Ok(());
        }
        if self.targets.as_ref().is_none_or(|t| t.size != (w, h)) {
            self.targets = Some(Targets::new(&devices.device, w, h)?);
        }
        let t = self.targets.as_ref().context("Missing Gaussian targets")?;
        let ctx = &devices.device_context;
        let params = self.params[0]
            .as_ref()
            .context("Missing Gaussian constant buffer")?;
        let values = Params::new(t, quad, sigma, alpha);
        let Some([reduced, panel]) = values.viewports(resources.viewport[0], t.viewport[0]) else {
            return Ok(());
        };
        update_buffer(ctx, params, &[values])?;

        // All fallible work precedes the first pipeline mutation. Each
        // intermediate texture is unbound as input before it becomes an RTV.
        unsafe {
            ctx.OMSetRenderTargets(None, None);
            ctx.CopyResource(&t.snapshot, &*resources.render_target);
            ctx.OMSetBlendState(None, None, u32::MAX);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vertex, None);
            ctx.PSSetConstantBuffers(1, Some(&self.params));
            ctx.PSSetSamplers(1, Some(&self.sampler));
            ctx.RSSetViewports(Some(&[reduced]));
            for (shader, input, output) in [
                (&self.reduce, &t.snapshot_view, &t.ping.write),
                (&self.horizontal, &t.ping.read, &t.pong.write),
                (&self.vertical, &t.pong.read, &t.ping.write),
            ] {
                ctx.OMSetRenderTargets(Some(output), None);
                ctx.PSSetShader(shader, None);
                ctx.PSSetShaderResources(2, Some(input));
                ctx.Draw(3, 0);
                ctx.PSSetShaderResources(2, Some(&[None]));
            }
            ctx.OMSetRenderTargets(Some(&resources.render_target_view), None);
            ctx.RSSetViewports(Some(&[panel]));
            ctx.PSSetShader(&self.composite, None);
            ctx.PSSetShaderResources(2, Some(&t.ping.read));
            ctx.PSSetShaderResources(3, Some(&t.snapshot_view));
            ctx.Draw(3, 0);
            ctx.RSSetViewports(Some(&resources.viewport));
            ctx.PSSetShaderResources(2, Some(&[None, None]));
            ctx.PSSetConstantBuffers(1, Some(&[None]));
            ctx.PSSetSamplers(1, Some(&[None]));
            // GPUI's set_pipeline_state binds the next shaders, topology and
            // blend state on each draw. Its t0/t1, s0 and b0 remain untouched.
        }
        Ok(())
    }
}
