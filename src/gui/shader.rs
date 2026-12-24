use std::sync::Arc;

use iced::mouse;
use iced::wgpu;
use iced::widget::shader::{Pipeline, Primitive, Program, Viewport};
use iced::Rectangle;

use crate::visualizer::{GpuOrb, MAX_BINS};

/// 传给 WGSL 的全局参数（16 字节对齐）。
#[repr(C)]
#[derive(Clone, Copy)]
struct ShaderParams {
    size: [f32; 2],
    bin_count: f32,
    is_srgb: f32,
}

#[inline]
fn pod_as_bytes<T: Copy>(val: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts((val as *const T) as *const u8, std::mem::size_of::<T>()) }
}

#[inline]
fn pod_slice_as_bytes<T: Copy>(slice: &[T]) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(
            slice.as_ptr() as *const u8,
            std::mem::size_of_val(slice),
        )
    }
}

/// Iced 频谱发光球 GPU 着色器组件，直接复用 `Musializer` 物理状态在显卡端实例化绘制。
pub struct OrbVisualizer {
    pub orbs: Arc<Vec<GpuOrb>>,
    pub bin_count: usize,
}

impl<Message> Program<Message> for OrbVisualizer {
    type State = ();
    type Primitive = OrbPrimitive;

    fn draw(
        &self,
        _state: &Self::State,
        _cursor: mouse::Cursor,
        _bounds: Rectangle,
    ) -> Self::Primitive {
        OrbPrimitive {
            orbs: Arc::clone(&self.orbs),
            bin_count: self.bin_count.max(1),
        }
    }
}

#[derive(Debug)]
pub struct OrbPrimitive {
    orbs: Arc<Vec<GpuOrb>>,
    bin_count: usize,
}

pub struct OrbPipeline {
    bg_pipeline: wgpu::RenderPipeline,
    stem_pipeline: wgpu::RenderPipeline,
    smear_pipeline: wgpu::RenderPipeline,
    orb_pipeline: wgpu::RenderPipeline,
    params_buf: wgpu::Buffer,
    orbs_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    instance_count: u32,
    is_srgb: f32,
}

impl Pipeline for OrbPipeline {
    fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("lisc_orb_wgsl"),
            source: wgpu::ShaderSource::Wgsl(ORB_WGSL.into()),
        });

        let params_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lisc_orb_params"),
            size: std::mem::size_of::<ShaderParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let orbs_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lisc_orb_storage"),
            size: (std::mem::size_of::<GpuOrb>() * MAX_BINS) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lisc_orb_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lisc_orb_bg"),
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: orbs_buf.as_entire_binding(),
                },
            ],
        });

        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("lisc_orb_layout"),
            bind_group_layouts: &[&bgl],
            push_constant_ranges: &[],
        });

        let make_pipeline = |label, vs, fs, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vs),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            })
        };

        Self {
            bg_pipeline: make_pipeline("lisc_bg", "vs_bg", "fs_bg", wgpu::BlendState::REPLACE),
            stem_pipeline: make_pipeline(
                "lisc_stem",
                "vs_stem",
                "fs_stem",
                wgpu::BlendState::ALPHA_BLENDING,
            ),
            smear_pipeline: make_pipeline(
                "lisc_smear",
                "vs_smear",
                "fs_smear",
                wgpu::BlendState::ALPHA_BLENDING,
            ),
            orb_pipeline: make_pipeline(
                "lisc_orb",
                "vs_orb",
                "fs_orb",
                wgpu::BlendState::ALPHA_BLENDING,
            ),
            params_buf,
            orbs_buf,
            bind_group,
            instance_count: 0,
            is_srgb: if format.is_srgb() { 1.0 } else { 0.0 },
        }
    }
}

impl Primitive for OrbPrimitive {
    type Pipeline = OrbPipeline;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        _viewport: &Viewport,
    ) {
        let params = ShaderParams {
            size: [bounds.width.max(1.0), bounds.height.max(1.0)],
            bin_count: self.bin_count as f32,
            is_srgb: pipeline.is_srgb,
        };
        queue.write_buffer(&pipeline.params_buf, 0, pod_as_bytes(&params));

        let n = self.orbs.len().min(MAX_BINS);
        if n > 0 {
            queue.write_buffer(&pipeline.orbs_buf, 0, pod_slice_as_bytes(&self.orbs[..n]));
        }
        pipeline.instance_count = n as u32;
    }

    fn draw(&self, pipeline: &Self::Pipeline, render_pass: &mut wgpu::RenderPass<'_>) -> bool {
        render_pass.set_bind_group(0, &pipeline.bind_group, &[]);
        render_pass.set_pipeline(&pipeline.bg_pipeline);
        render_pass.draw(0..3, 0..1);

        if pipeline.instance_count > 0 {
            render_pass.set_pipeline(&pipeline.stem_pipeline);
            render_pass.draw(0..6, 0..pipeline.instance_count);

            render_pass.set_pipeline(&pipeline.smear_pipeline);
            render_pass.draw(0..6, 0..pipeline.instance_count);

            render_pass.set_pipeline(&pipeline.orb_pipeline);
            render_pass.draw(0..6, 0..pipeline.instance_count);
        }
        true
    }
}

/// 三层 GPU 实例化光栅着色器：纯暗背景 + 频谱柱 + 2D 运动拖尾 + 清晰抗锯齿发光球。
const ORB_WGSL: &str = r#"
struct Params {
    size: vec2<f32>,
    bin_count: f32,
    is_srgb: f32,
};

struct OrbData {
    home_x: f32,
    ball_x: f32,
    ball_y: f32,
    smear_x: f32,
    smear_y: f32,
    stem_y: f32,
    radius_t: f32,
    show_circle: f32,
    color: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> orbs: array<OrbData>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) color: vec3<f32>,
    @location(2) extra: f32,
};

fn quad_uv(vid: u32) -> vec2<f32> {
    switch vid {
        case 0u: { return vec2<f32>(-1.0, -1.0); }
        case 1u: { return vec2<f32>( 1.0, -1.0); }
        case 2u: { return vec2<f32>( 1.0,  1.0); }
        case 3u: { return vec2<f32>(-1.0, -1.0); }
        case 4u: { return vec2<f32>( 1.0,  1.0); }
        default: { return vec2<f32>(-1.0,  1.0); }
    }
}

fn px_to_ndc(p: vec2<f32>) -> vec4<f32> {
    let ndc = vec2<f32>(
        (p.x / params.size.x) * 2.0 - 1.0,
        1.0 - (p.y / params.size.y) * 2.0,
    );
    return vec4<f32>(ndc, 0.0, 1.0);
}

fn to_output(rgb: vec3<f32>) -> vec3<f32> {
    if (params.is_srgb > 0.5) {
        return pow(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.2));
    }
    return rgb;
}

@vertex
fn vs_bg(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    var p = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    return vec4<f32>(p[vid], 0.0, 1.0);
}

@fragment
fn fs_bg() -> @location(0) vec4<f32> {
    return vec4<f32>(to_output(vec3<f32>(21.0 / 255.0)), 1.0);
}

@vertex
fn vs_stem(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    var out: VsOut;
    let o = orbs[iid];
    if (o.stem_y <= 0.003) {
        out.pos = vec4<f32>(2.0, 2.0, 0.0, 1.0);
        return out;
    }
    let w = params.size.x;
    let h = params.size.y;
    let cell_w = w / max(params.bin_count, 1.0);
    let cx = o.home_x * w;
    let top_y = h - o.stem_y * h;
    let t_thick = clamp(o.stem_y * 1.5, 0.0, 1.0);
    let half_t = max(cell_w / 3.0 * sqrt(t_thick) * 0.5, 0.65);
    let pad = half_t + 1.2;

    let uv = quad_uv(vid);
    let px = vec2<f32>(cx + uv.x * pad, select(top_y, h, uv.y > 0.0));
    out.pos = px_to_ndc(px);
    out.local = vec2<f32>(uv.x * pad, 0.0);
    out.color = o.color.rgb;
    out.extra = half_t;
    return out;
}

@fragment
fn fs_stem(in: VsOut) -> @location(0) vec4<f32> {
    let dx = abs(in.local.x);
    let cov = clamp(1.0 - max(dx - in.extra, 0.0) / 0.65, 0.0, 1.0);
    if (cov <= 0.001) { discard; }
    return vec4<f32>(to_output(in.color), cov);
}

@vertex
fn vs_smear(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    var out: VsOut;
    let o = orbs[iid];
    if (o.radius_t <= 0.003) {
        out.pos = vec4<f32>(2.0, 2.0, 0.0, 1.0);
        return out;
    }
    let w = params.size.x;
    let h = params.size.y;
    let cell_w = w / max(params.bin_count, 1.0);
    let b = vec2<f32>(o.ball_x * w, h - o.ball_y * h);
    let s = vec2<f32>(o.smear_x * w, h - o.smear_y * h);
    let v = s - b;
    let len = length(v);
    let half_w = cell_w * 1.18 * sqrt(o.radius_t);
    if (len < 1.2 || half_w < 0.8) {
        out.pos = vec4<f32>(2.0, 2.0, 0.0, 1.0);
        return out;
    }
    let u = v / len;
    let perp = vec2<f32>(-u.y, u.x);
    let uv = quad_uv(vid);
    let along = uv.y * 0.5 + 0.5;
    let across = uv.x;
    let px = b + u * (along * len) + perp * (across * half_w);
    out.pos = px_to_ndc(px);
    out.local = vec2<f32>(across, along);
    out.color = o.color.rgb;
    out.extra = 0.0;
    return out;
}

@fragment
fn fs_smear(in: VsOut) -> @location(0) vec4<f32> {
    let d = 0.5 * length(in.local);
    if (d >= 0.5) { discard; }
    let s = max(d - 0.24, 0.0);
    let f = pow(clamp(1.0 - s / 0.26, 0.0, 1.0), 3.5);
    let alpha = min(1.5 * f, 1.0);
    if (alpha <= 0.002) { discard; }
    let col = min(in.color * (1.0 + 0.5 * f), vec3<f32>(1.0));
    return vec4<f32>(to_output(col), alpha);
}

@vertex
fn vs_orb(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    var out: VsOut;
    let o = orbs[iid];
    if (o.show_circle < 0.5 || o.radius_t <= 0.003) {
        out.pos = vec4<f32>(2.0, 2.0, 0.0, 1.0);
        return out;
    }
    let w = params.size.x;
    let h = params.size.y;
    let cell_w = w / max(params.bin_count, 1.0);
    let r = cell_w * 6.0 * sqrt(o.radius_t);
    if (r < 1.2) {
        out.pos = vec4<f32>(2.0, 2.0, 0.0, 1.0);
        return out;
    }
    // 按物理像素等比半径展开四边形（裁剪在 HALO_END=0.20 外圈，完全正圆不拉伸）
    let vis_r = r * 0.40;
    let uv = quad_uv(vid);
    let center = vec2<f32>(o.ball_x * w, h - o.ball_y * h);
    out.pos = px_to_ndc(center + uv * vis_r);
    out.local = uv * 0.20;
    out.color = o.color.rgb;
    out.extra = 0.0;
    return out;
}

@fragment
fn fs_orb(in: VsOut) -> @location(0) vec4<f32> {
    const CORE_R: f32 = 0.118;
    const EDGE_W: f32 = 0.007;
    const HALO_END: f32 = 0.20;

    let d = length(in.local);
    if (d >= HALO_END) { discard; }
    let body = 1.0 - smoothstep(CORE_R, CORE_R + EDGE_W, d);
    let halo_t = clamp(1.0 - max(d - CORE_R, 0.0) / (HALO_END - CORE_R), 0.0, 1.0);
    let halo = 0.14 * pow(halo_t, 3.0);
    let alpha = clamp(max(body, halo), 0.0, 1.0);
    if (alpha <= 0.002) { discard; }

    let center = max(1.0 - pow(d / (CORE_R + EDGE_W), 2.0), 0.0);
    let boost = 1.0 + 0.35 * center + 0.06 * halo;
    let col = min(in.color * boost, vec3<f32>(1.0));
    return vec4<f32>(to_output(col), alpha);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_orb_wgsl_validates_on_wgpu_if_available() {
        assert_eq!(std::mem::size_of::<ShaderParams>(), 16);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let instance = wgpu::Instance::default();
            let Ok(adapter) = instance
                .request_adapter(&wgpu::RequestAdapterOptions::default())
                .await
            else {
                return;
            };
            let Ok((device, queue)) = adapter
                .request_device(&wgpu::DeviceDescriptor::default())
                .await
            else {
                return;
            };
            // 在真实驱动与 naga 校验器上编译全部 4 条管线，确保 WGSL 零语法/绑定错误
            let _pipeline = OrbPipeline::new(&device, &queue, wgpu::TextureFormat::Bgra8UnormSrgb);
        });
    }
}
