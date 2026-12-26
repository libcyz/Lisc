use std::ffi::{c_char, c_void, CStr};
use std::ptr;

use anyhow::{anyhow, Result};
use sdl3_sys::gpu::*;
use sdl3_sys::pixels::SDL_FColor;
use sdl3_sys::properties::SDL_PropertiesID;
use sdl3_sys::video::{SDL_GetWindowSizeInPixels, SDL_Window};

const EMBEDDED_LAIN_PNG: &[u8] = include_bytes!("../../assets/lain.png");
const EMBEDDED_ICON_PNG: &[u8] = include_bytes!("../../assets/icon.png");

const SHADER_UI_VERT_SPV: &[u8] = include_bytes!("../shaders/ui.vert.spv");
const SHADER_QUAD_FRAG_SPV: &[u8] = include_bytes!("../shaders/quad.frag.spv");
const SHADER_ORB_FRAG_SPV: &[u8] = include_bytes!("../shaders/orb.frag.spv");

const SHADER_UI_VERT_MSL: &[u8] = include_bytes!("../shaders/ui.vert.msl");
const SHADER_QUAD_FRAG_MSL: &[u8] = include_bytes!("../shaders/quad.frag.msl");
const SHADER_ORB_FRAG_MSL: &[u8] = include_bytes!("../shaders/orb.frag.msl");

#[cfg(target_os = "windows")]
const SHADER_UI_VERT_HLSL: &[u8] = include_bytes!("../shaders/ui.vert.hlsl");
#[cfg(target_os = "windows")]
const SHADER_QUAD_FRAG_HLSL: &[u8] = include_bytes!("../shaders/quad.frag.hlsl");
#[cfg(target_os = "windows")]
const SHADER_ORB_FRAG_HLSL: &[u8] = include_bytes!("../shaders/orb.frag.hlsl");

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Vertex {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    pub mode: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TextureSlot {
    Atlas,
    Lain,
    Cover,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BatchKind {
    Sdf,
    Quad(TextureSlot),
}

#[derive(Clone, Copy)]
pub struct DrawBatch {
    pub kind: BatchKind,
    pub start: u32,
    pub count: u32,
}

pub struct Gpu {
    dev: *mut SDL_GPUDevice,
    win: *mut SDL_Window,
    quad_pipe: *mut SDL_GPUGraphicsPipeline,
    orb_pipe: *mut SDL_GPUGraphicsPipeline,
    sampler: *mut SDL_GPUSampler,

    vbuf: *mut SDL_GPUBuffer,
    vbuf_cap: u32,
    tbuf: *mut SDL_GPUTransferBuffer,
    tbuf_cap: u32,

    atlas_tex: *mut SDL_GPUTexture,
    atlas_w: u32,
    atlas_h: u32,
    lain_tex: *mut SDL_GPUTexture,
    pub lain_aspect: f32,
    cover_tex: *mut SDL_GPUTexture,
    pub cover_aspect: f32,
    pub driver_name: String,
}

fn sdl_err() -> String {
    unsafe {
        let p = sdl3_sys::error::SDL_GetError();
        if p.is_null() {
            "unknown SDL error".to_string()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

impl Gpu {
    pub fn new(win: *mut SDL_Window, atlas_w: u32, atlas_h: u32) -> Result<Self> {
        let fmts = SDL_GPU_SHADERFORMAT_SPIRV
            | SDL_GPU_SHADERFORMAT_MSL
            | SDL_GPU_SHADERFORMAT_DXBC;
        let dev = unsafe { SDL_CreateGPUDevice(fmts, false, ptr::null()) };
        if dev.is_null() {
            return Err(anyhow!("SDL_CreateGPUDevice failed: {}", sdl_err()));
        }

        if !unsafe { SDL_ClaimWindowForGPUDevice(dev, win) } {
            let err = sdl_err();
            unsafe { SDL_DestroyGPUDevice(dev) };
            return Err(anyhow!("SDL_ClaimWindowForGPUDevice failed: {err}"));
        }

        let driver_name = unsafe {
            let p = SDL_GetGPUDeviceDriver(dev);
            if p.is_null() {
                "unknown".to_string()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        };

        let swap_fmt = unsafe { SDL_GetGPUSwapchainTextureFormat(dev, win) };
        let (quad_pipe, orb_pipe) = create_both_pipelines(dev, swap_fmt)?;

        let smp_info = SDL_GPUSamplerCreateInfo {
            min_filter: SDL_GPU_FILTER_LINEAR,
            mag_filter: SDL_GPU_FILTER_LINEAR,
            mipmap_mode: SDL_GPU_SAMPLERMIPMAPMODE_NEAREST,
            address_mode_u: SDL_GPU_SAMPLERADDRESSMODE_CLAMP_TO_EDGE,
            address_mode_v: SDL_GPU_SAMPLERADDRESSMODE_CLAMP_TO_EDGE,
            address_mode_w: SDL_GPU_SAMPLERADDRESSMODE_CLAMP_TO_EDGE,
            ..Default::default()
        };
        let sampler = unsafe { SDL_CreateGPUSampler(dev, &smp_info) };
        if sampler.is_null() {
            return Err(anyhow!("SDL_CreateGPUSampler failed: {}", sdl_err()));
        }

        let atlas_tex = create_texture(dev, SDL_GPU_TEXTUREFORMAT_R8_UNORM, atlas_w, atlas_h)?;
        let mut gpu = Self {
            dev,
            win,
            quad_pipe,
            orb_pipe,
            sampler,
            vbuf: ptr::null_mut(),
            vbuf_cap: 0,
            tbuf: ptr::null_mut(),
            tbuf_cap: 0,
            atlas_tex,
            atlas_w,
            atlas_h,
            lain_tex: ptr::null_mut(),
            lain_aspect: 1.16,
            cover_tex: ptr::null_mut(),
            cover_aspect: 1.0,
            driver_name,
        };

        gpu.ensure_vertex_capacity(128 * 1024)?;
        gpu.upload_initial_textures()?;
        Ok(gpu)
    }

    pub fn window_pixel_size(&self) -> (u32, u32) {
        let (mut w, mut h) = (1280i32, 720i32);
        unsafe { SDL_GetWindowSizeInPixels(self.win, &mut w, &mut h) };
        (w.max(1) as u32, h.max(1) as u32)
    }

    pub fn has_cover(&self) -> bool {
        !self.cover_tex.is_null()
    }

    pub fn set_cover_png(&mut self, png_bytes: Option<&[u8]>) {
        if !self.cover_tex.is_null() {
            unsafe { SDL_ReleaseGPUTexture(self.dev, self.cover_tex) };
            self.cover_tex = ptr::null_mut();
        }
        self.cover_aspect = 1.0;

        let Some(bytes) = png_bytes else {
            return;
        };
        if let Ok((tex, aspect)) = upload_png_texture(self.dev, bytes) {
            self.cover_tex = tex;
            self.cover_aspect = aspect;
        }
    }

    pub fn render_frame(
        &mut self,
        clear_rgba: [f32; 4],
        verts: &[Vertex],
        batches: &[DrawBatch],
        atlas_dirty: Option<(u32, u32, &[u8])>,
    ) -> Result<()> {
        let cmd = unsafe { SDL_AcquireGPUCommandBuffer(self.dev) };
        if cmd.is_null() {
            return Err(anyhow!("SDL_AcquireGPUCommandBuffer failed: {}", sdl_err()));
        }

        let mut swap_tex: *mut SDL_GPUTexture = ptr::null_mut();
        let (mut sw, mut sh) = (0u32, 0u32);
        if !unsafe { SDL_WaitAndAcquireGPUSwapchainTexture(cmd, self.win, &mut swap_tex, &mut sw, &mut sh) } {
            unsafe { SDL_CancelGPUCommandBuffer(cmd) };
            return Err(anyhow!("SDL_WaitAndAcquireGPUSwapchainTexture failed: {}", sdl_err()));
        }
        if swap_tex.is_null() || sw == 0 || sh == 0 {
            unsafe { SDL_SubmitGPUCommandBuffer(cmd) };
            return Ok(());
        }

        self.encode_frame(
            cmd,
            swap_tex,
            sw,
            sh,
            clear_rgba,
            verts,
            batches,
            atlas_dirty,
            self.quad_pipe,
            self.orb_pipe,
        )?;
        unsafe { SDL_SubmitGPUCommandBuffer(cmd) };
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_frame(
        &mut self,
        cmd: *mut SDL_GPUCommandBuffer,
        target_tex: *mut SDL_GPUTexture,
        sw: u32,
        sh: u32,
        clear_rgba: [f32; 4],
        verts: &[Vertex],
        batches: &[DrawBatch],
        atlas_dirty: Option<(u32, u32, &[u8])>,
        quad_pipe: *mut SDL_GPUGraphicsPipeline,
        orb_pipe: *mut SDL_GPUGraphicsPipeline,
    ) -> Result<()> {
        let vbytes = (verts.len() * size_of::<Vertex>()) as u32;
        if vbytes > 0 {
            self.ensure_vertex_capacity(vbytes)?;
            let mapped = unsafe { SDL_MapGPUTransferBuffer(self.dev, self.tbuf, true) as *mut Vertex };
            if !mapped.is_null() {
                unsafe {
                    ptr::copy_nonoverlapping(verts.as_ptr(), mapped, verts.len());
                    SDL_UnmapGPUTransferBuffer(self.dev, self.tbuf);
                }
            }
        }

        let mut atlas_tb: *mut SDL_GPUTransferBuffer = ptr::null_mut();
        if let Some((_, _, data)) = atlas_dirty {
            if !data.is_empty() {
                let info = SDL_GPUTransferBufferCreateInfo {
                    usage: SDL_GPU_TRANSFERBUFFERUSAGE_UPLOAD,
                    size: data.len() as u32,
                    props: SDL_PropertiesID(0),
                };
                atlas_tb = unsafe { SDL_CreateGPUTransferBuffer(self.dev, &info) };
                if !atlas_tb.is_null() {
                    let dst = unsafe { SDL_MapGPUTransferBuffer(self.dev, atlas_tb, false) as *mut u8 };
                    if !dst.is_null() {
                        unsafe {
                            ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
                            SDL_UnmapGPUTransferBuffer(self.dev, atlas_tb);
                        }
                    }
                }
            }
        }

        if vbytes > 0 || !atlas_tb.is_null() {
            let copy = unsafe { SDL_BeginGPUCopyPass(cmd) };
            if vbytes > 0 {
                let src = SDL_GPUTransferBufferLocation {
                    transfer_buffer: self.tbuf,
                    offset: 0,
                };
                let dst = SDL_GPUBufferRegion {
                    buffer: self.vbuf,
                    offset: 0,
                    size: vbytes,
                };
                unsafe { SDL_UploadToGPUBuffer(copy, &src, &dst, true) };
            }
            if let Some((y0, h, _)) = atlas_dirty {
                if !atlas_tb.is_null() && h > 0 {
                    let src = SDL_GPUTextureTransferInfo {
                        transfer_buffer: atlas_tb,
                        offset: 0,
                        pixels_per_row: self.atlas_w,
                        rows_per_layer: h,
                    };
                    let dst = SDL_GPUTextureRegion {
                        texture: self.atlas_tex,
                        mip_level: 0,
                        layer: 0,
                        x: 0,
                        y: y0,
                        z: 0,
                        w: self.atlas_w,
                        h,
                        d: 1,
                    };
                    unsafe { SDL_UploadToGPUTexture(copy, &src, &dst, false) };
                }
            }
            unsafe { SDL_EndGPUCopyPass(copy) };
        }
        if !atlas_tb.is_null() {
            unsafe { SDL_ReleaseGPUTransferBuffer(self.dev, atlas_tb) };
        }

        let target = SDL_GPUColorTargetInfo {
            texture: target_tex,
            clear_color: SDL_FColor {
                r: clear_rgba[0],
                g: clear_rgba[1],
                b: clear_rgba[2],
                a: clear_rgba[3],
            },
            load_op: SDL_GPU_LOADOP_CLEAR,
            store_op: SDL_GPU_STOREOP_STORE,
            ..Default::default()
        };

        let pass = unsafe { SDL_BeginGPURenderPass(cmd, &target, 1, ptr::null()) };
        let uniforms: [f32; 4] = [sw as f32, sh as f32, 0.0, 0.0];
        unsafe {
            SDL_PushGPUVertexUniformData(cmd, 0, uniforms.as_ptr() as *const c_void, 16);
        }

        if !verts.is_empty() {
            let vbind = SDL_GPUBufferBinding {
                buffer: self.vbuf,
                offset: 0,
            };
            unsafe { SDL_BindGPUVertexBuffers(pass, 0, &vbind, 1) };

            let mut bound_pipe: *mut SDL_GPUGraphicsPipeline = ptr::null_mut();
            for b in batches {
                if b.count == 0 {
                    continue;
                }
                match b.kind {
                    BatchKind::Sdf => {
                        if bound_pipe != orb_pipe {
                            unsafe { SDL_BindGPUGraphicsPipeline(pass, orb_pipe) };
                            bound_pipe = orb_pipe;
                        }
                        unsafe { SDL_DrawGPUPrimitives(pass, b.count, 1, b.start, 0) };
                    }
                    BatchKind::Quad(slot) => {
                        let tex = self.texture_for(slot);
                        if tex.is_null() {
                            continue;
                        }
                        if bound_pipe != quad_pipe {
                            unsafe { SDL_BindGPUGraphicsPipeline(pass, quad_pipe) };
                            bound_pipe = quad_pipe;
                        }
                        let smp = SDL_GPUTextureSamplerBinding {
                            texture: tex,
                            sampler: self.sampler,
                        };
                        unsafe {
                            SDL_BindGPUFragmentSamplers(pass, 0, &smp, 1);
                            SDL_DrawGPUPrimitives(pass, b.count, 1, b.start, 0);
                        }
                    }
                }
            }
        }

        unsafe { SDL_EndGPURenderPass(pass) };
        Ok(())
    }

    fn texture_for(&self, slot: TextureSlot) -> *mut SDL_GPUTexture {
        match slot {
            TextureSlot::Atlas => self.atlas_tex,
            TextureSlot::Lain => self.lain_tex,
            TextureSlot::Cover => self.cover_tex,
        }
    }

    fn ensure_vertex_capacity(&mut self, needed: u32) -> Result<()> {
        if needed <= self.vbuf_cap && !self.vbuf.is_null() && !self.tbuf.is_null() {
            return Ok(());
        }
        let cap = needed.next_power_of_two().max(64 * 1024);
        unsafe {
            if !self.vbuf.is_null() {
                SDL_ReleaseGPUBuffer(self.dev, self.vbuf);
                self.vbuf = ptr::null_mut();
            }
            if !self.tbuf.is_null() {
                SDL_ReleaseGPUTransferBuffer(self.dev, self.tbuf);
                self.tbuf = ptr::null_mut();
            }
        }
        let vb = SDL_GPUBufferCreateInfo {
            usage: SDL_GPU_BUFFERUSAGE_VERTEX,
            size: cap,
            props: SDL_PropertiesID(0),
        };
        let tb = SDL_GPUTransferBufferCreateInfo {
            usage: SDL_GPU_TRANSFERBUFFERUSAGE_UPLOAD,
            size: cap,
            props: SDL_PropertiesID(0),
        };
        let vbuf = unsafe { SDL_CreateGPUBuffer(self.dev, &vb) };
        let tbuf = unsafe { SDL_CreateGPUTransferBuffer(self.dev, &tb) };
        if vbuf.is_null() || tbuf.is_null() {
            return Err(anyhow!("failed to allocate GPU vertex/transfer buffer"));
        }
        self.vbuf = vbuf;
        self.tbuf = tbuf;
        self.vbuf_cap = cap;
        self.tbuf_cap = cap;
        Ok(())
    }

    fn upload_initial_textures(&mut self) -> Result<()> {
        let zeros = vec![0u8; (self.atlas_w * self.atlas_h) as usize];
        upload_raw_texture(self.dev, self.atlas_tex, self.atlas_w, self.atlas_h, &zeros)?;

        let png = load_local_lain_png().unwrap_or_else(|| EMBEDDED_LAIN_PNG.to_vec());
        if let Ok((tex, aspect)) = upload_png_texture(self.dev, &png) {
            self.lain_tex = tex;
            self.lain_aspect = aspect;
        }
        Ok(())
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            if !self.cover_tex.is_null() {
                SDL_ReleaseGPUTexture(self.dev, self.cover_tex);
            }
            if !self.lain_tex.is_null() {
                SDL_ReleaseGPUTexture(self.dev, self.lain_tex);
            }
            if !self.atlas_tex.is_null() {
                SDL_ReleaseGPUTexture(self.dev, self.atlas_tex);
            }
            if !self.vbuf.is_null() {
                SDL_ReleaseGPUBuffer(self.dev, self.vbuf);
            }
            if !self.tbuf.is_null() {
                SDL_ReleaseGPUTransferBuffer(self.dev, self.tbuf);
            }
            if !self.sampler.is_null() {
                SDL_ReleaseGPUSampler(self.dev, self.sampler);
            }
            if !self.orb_pipe.is_null() {
                SDL_ReleaseGPUGraphicsPipeline(self.dev, self.orb_pipe);
            }
            if !self.quad_pipe.is_null() {
                SDL_ReleaseGPUGraphicsPipeline(self.dev, self.quad_pipe);
            }
            SDL_ReleaseWindowFromGPUDevice(self.dev, self.win);
            SDL_DestroyGPUDevice(self.dev);
        }
    }
}

fn create_both_pipelines(
    dev: *mut SDL_GPUDevice,
    fmt: SDL_GPUTextureFormat,
) -> Result<(*mut SDL_GPUGraphicsPipeline, *mut SDL_GPUGraphicsPipeline)> {
    let vs = load_shader(
        dev,
        SDL_GPU_SHADERSTAGE_VERTEX,
        0,
        1,
        SHADER_UI_VERT_SPV,
        SHADER_UI_VERT_MSL,
        #[cfg(target_os = "windows")]
        SHADER_UI_VERT_HLSL,
        #[cfg(not(target_os = "windows"))]
        &[],
    )?;
    let qfs = load_shader(
        dev,
        SDL_GPU_SHADERSTAGE_FRAGMENT,
        1,
        0,
        SHADER_QUAD_FRAG_SPV,
        SHADER_QUAD_FRAG_MSL,
        #[cfg(target_os = "windows")]
        SHADER_QUAD_FRAG_HLSL,
        #[cfg(not(target_os = "windows"))]
        &[],
    )?;
    let ofs = load_shader(
        dev,
        SDL_GPU_SHADERSTAGE_FRAGMENT,
        0,
        0,
        SHADER_ORB_FRAG_SPV,
        SHADER_ORB_FRAG_MSL,
        #[cfg(target_os = "windows")]
        SHADER_ORB_FRAG_HLSL,
        #[cfg(not(target_os = "windows"))]
        &[],
    )?;
    let qp = create_pipeline(dev, vs, qfs, fmt);
    let op = create_pipeline(dev, vs, ofs, fmt);
    unsafe {
        SDL_ReleaseGPUShader(dev, vs);
        SDL_ReleaseGPUShader(dev, qfs);
        SDL_ReleaseGPUShader(dev, ofs);
    }
    Ok((qp?, op?))
}

fn create_texture(
    dev: *mut SDL_GPUDevice,
    format: SDL_GPUTextureFormat,
    w: u32,
    h: u32,
) -> Result<*mut SDL_GPUTexture> {
    let info = SDL_GPUTextureCreateInfo {
        r#type: SDL_GPU_TEXTURETYPE_2D,
        format,
        usage: SDL_GPU_TEXTUREUSAGE_SAMPLER,
        width: w,
        height: h,
        layer_count_or_depth: 1,
        num_levels: 1,
        sample_count: SDL_GPU_SAMPLECOUNT_1,
        props: SDL_PropertiesID(0),
    };
    let tex = unsafe { SDL_CreateGPUTexture(dev, &info) };
    if tex.is_null() {
        return Err(anyhow!("SDL_CreateGPUTexture failed: {}", sdl_err()));
    }
    Ok(tex)
}

fn upload_raw_texture(
    dev: *mut SDL_GPUDevice,
    tex: *mut SDL_GPUTexture,
    w: u32,
    h: u32,
    bytes: &[u8],
) -> Result<()> {
    let tb_info = SDL_GPUTransferBufferCreateInfo {
        usage: SDL_GPU_TRANSFERBUFFERUSAGE_UPLOAD,
        size: bytes.len() as u32,
        props: SDL_PropertiesID(0),
    };
    let tb = unsafe { SDL_CreateGPUTransferBuffer(dev, &tb_info) };
    if tb.is_null() {
        return Err(anyhow!("SDL_CreateGPUTransferBuffer failed: {}", sdl_err()));
    }
    let dst = unsafe { SDL_MapGPUTransferBuffer(dev, tb, false) as *mut u8 };
    if !dst.is_null() {
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            SDL_UnmapGPUTransferBuffer(dev, tb);
        }
    }
    let cmd = unsafe { SDL_AcquireGPUCommandBuffer(dev) };
    let copy = unsafe { SDL_BeginGPUCopyPass(cmd) };
    let src = SDL_GPUTextureTransferInfo {
        transfer_buffer: tb,
        offset: 0,
        pixels_per_row: w,
        rows_per_layer: h,
    };
    let region = SDL_GPUTextureRegion {
        texture: tex,
        mip_level: 0,
        layer: 0,
        x: 0,
        y: 0,
        z: 0,
        w,
        h,
        d: 1,
    };
    unsafe {
        SDL_UploadToGPUTexture(copy, &src, &region, false);
        SDL_EndGPUCopyPass(copy);
        SDL_SubmitGPUCommandBuffer(cmd);
        SDL_ReleaseGPUTransferBuffer(dev, tb);
    }
    Ok(())
}

fn upload_png_texture(dev: *mut SDL_GPUDevice, png: &[u8]) -> Result<(*mut SDL_GPUTexture, f32)> {
    let img = image::load_from_memory(png)?.to_rgba8();
    let (w, h) = img.dimensions();
    let tex = create_texture(dev, SDL_GPU_TEXTUREFORMAT_R8G8B8A8_UNORM, w, h)?;
    upload_raw_texture(dev, tex, w, h, img.as_raw())?;
    Ok((tex, w as f32 / h.max(1) as f32))
}

/// On Linux Wayland (notably GNOME Mutter, which lacks xdg_toplevel_icon_v1),
/// the Dock/Alt-Tab icon is resolved strictly from `<app_id>.desktop` + icon file.
/// Ensure they exist from the embedded icon so standalone release binaries display properly.
#[cfg(target_os = "linux")]
pub fn ensure_linux_desktop_icon() {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share")));
    let Some(data_home) = data_home else {
        return;
    };
    let icon_path = data_home.join("icons/hicolor/256x256/apps/lisc-gui.png");
    let desktop_path = data_home.join("applications/lisc-gui.desktop");

    if !icon_path.exists() {
        if let Some(p) = icon_path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let _ = std::fs::write(&icon_path, EMBEDDED_ICON_PNG);
    }
    if !desktop_path.exists() {
        if let Some(p) = desktop_path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let exec = std::env::current_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "lisc-gui".to_string());
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName=Lisc\nComment=Low-memory Emacs-style NetEase Cloud Music & local audio player\nExec={exec} %F\nIcon={}\nTerminal=false\nCategories=AudioVideo;Audio;Player;\nStartupWMClass=lisc-gui\n",
            icon_path.display()
        );
        let _ = std::fs::write(&desktop_path, entry);
    }
}

#[cfg(not(target_os = "linux"))]
pub fn ensure_linux_desktop_icon() {}

pub fn set_window_icon(win: *mut SDL_Window) {
    use sdl3_sys::pixels::SDL_PIXELFORMAT_RGBA32;
    use sdl3_sys::surface::{SDL_CreateSurfaceFrom, SDL_DestroySurface};
    use sdl3_sys::video::SDL_SetWindowIcon;

    let Ok(img) = image::load_from_memory(EMBEDDED_ICON_PNG) else {
        return;
    };
    let mut rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    unsafe {
        let surf = SDL_CreateSurfaceFrom(
            w as i32,
            h as i32,
            SDL_PIXELFORMAT_RGBA32,
            rgba.as_mut_ptr() as *mut c_void,
            (w * 4) as i32,
        );
        if !surf.is_null() {
            SDL_SetWindowIcon(win, surf);
            SDL_DestroySurface(surf);
        }
    }
}

fn load_local_lain_png() -> Option<Vec<u8>> {
    if let Ok(b) = std::fs::read("assets/lain.png") {
        if !b.is_empty() {
            return Some(b);
        }
    }
    let exe = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let b = std::fs::read(exe.join("assets/lain.png")).ok()?;
    (!b.is_empty()).then_some(b)
}

fn create_pipeline(
    dev: *mut SDL_GPUDevice,
    vs: *mut SDL_GPUShader,
    fs: *mut SDL_GPUShader,
    swap_fmt: SDL_GPUTextureFormat,
) -> Result<*mut SDL_GPUGraphicsPipeline> {
    let vbuf_desc = [SDL_GPUVertexBufferDescription {
        slot: 0,
        pitch: size_of::<Vertex>() as u32,
        input_rate: SDL_GPU_VERTEXINPUTRATE_VERTEX,
        instance_step_rate: 0,
    }];
    let attrs = [
        SDL_GPUVertexAttribute {
            location: 0,
            buffer_slot: 0,
            format: SDL_GPU_VERTEXELEMENTFORMAT_FLOAT2,
            offset: 0,
        },
        SDL_GPUVertexAttribute {
            location: 1,
            buffer_slot: 0,
            format: SDL_GPU_VERTEXELEMENTFORMAT_FLOAT2,
            offset: 8,
        },
        SDL_GPUVertexAttribute {
            location: 2,
            buffer_slot: 0,
            format: SDL_GPU_VERTEXELEMENTFORMAT_FLOAT4,
            offset: 16,
        },
        SDL_GPUVertexAttribute {
            location: 3,
            buffer_slot: 0,
            format: SDL_GPU_VERTEXELEMENTFORMAT_FLOAT,
            offset: 32,
        },
    ];
    let target = [SDL_GPUColorTargetDescription {
        format: swap_fmt,
        blend_state: SDL_GPUColorTargetBlendState {
            src_color_blendfactor: SDL_GPU_BLENDFACTOR_SRC_ALPHA,
            dst_color_blendfactor: SDL_GPU_BLENDFACTOR_ONE_MINUS_SRC_ALPHA,
            color_blend_op: SDL_GPU_BLENDOP_ADD,
            src_alpha_blendfactor: SDL_GPU_BLENDFACTOR_ONE,
            dst_alpha_blendfactor: SDL_GPU_BLENDFACTOR_ONE_MINUS_SRC_ALPHA,
            alpha_blend_op: SDL_GPU_BLENDOP_ADD,
            enable_blend: true,
            ..Default::default()
        },
    }];
    let info = SDL_GPUGraphicsPipelineCreateInfo {
        vertex_shader: vs,
        fragment_shader: fs,
        vertex_input_state: SDL_GPUVertexInputState {
            vertex_buffer_descriptions: vbuf_desc.as_ptr(),
            num_vertex_buffers: vbuf_desc.len() as u32,
            vertex_attributes: attrs.as_ptr(),
            num_vertex_attributes: attrs.len() as u32,
        },
        primitive_type: SDL_GPU_PRIMITIVETYPE_TRIANGLELIST,
        rasterizer_state: SDL_GPURasterizerState {
            fill_mode: SDL_GPU_FILLMODE_FILL,
            cull_mode: SDL_GPU_CULLMODE_NONE,
            front_face: SDL_GPU_FRONTFACE_COUNTER_CLOCKWISE,
            ..Default::default()
        },
        multisample_state: SDL_GPUMultisampleState {
            sample_count: SDL_GPU_SAMPLECOUNT_1,
            ..Default::default()
        },
        target_info: SDL_GPUGraphicsPipelineTargetInfo {
            color_target_descriptions: target.as_ptr(),
            num_color_targets: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    let pipe = unsafe { SDL_CreateGPUGraphicsPipeline(dev, &info) };
    if pipe.is_null() {
        return Err(anyhow!("SDL_CreateGPUGraphicsPipeline failed: {}", sdl_err()));
    }
    Ok(pipe)
}

#[allow(clippy::too_many_arguments)]
fn load_shader(
    dev: *mut SDL_GPUDevice,
    stage: SDL_GPUShaderStage,
    num_samplers: u32,
    num_uniforms: u32,
    spv: &[u8],
    msl: &[u8],
    hlsl: &[u8],
) -> Result<*mut SDL_GPUShader> {
    let fmts = unsafe { SDL_GetGPUShaderFormats(dev) };
    let owned_code: Vec<u8>;
    let (format, code, entry): (SDL_GPUShaderFormat, &[u8], &CStr) =
        if (fmts & SDL_GPU_SHADERFORMAT_SPIRV).0 != 0 {
            (SDL_GPU_SHADERFORMAT_SPIRV, spv, c"main")
        } else if (fmts & SDL_GPU_SHADERFORMAT_MSL).0 != 0 {
            (SDL_GPU_SHADERFORMAT_MSL, msl, c"main0")
        } else if (fmts & SDL_GPU_SHADERFORMAT_DXBC).0 != 0 {
            owned_code = compile_hlsl_dxbc(hlsl, stage)?;
            (SDL_GPU_SHADERFORMAT_DXBC, &owned_code, c"main")
        } else {
            return Err(anyhow!("unsupported SDL_gpu shader format mask: 0x{:x}", fmts.0));
        };

    let info = SDL_GPUShaderCreateInfo {
        code_size: code.len(),
        code: code.as_ptr(),
        entrypoint: entry.as_ptr() as *const c_char,
        format,
        stage,
        num_samplers,
        num_storage_textures: 0,
        num_storage_buffers: 0,
        num_uniform_buffers: num_uniforms,
        props: SDL_PropertiesID(0),
    };
    let sh = unsafe { SDL_CreateGPUShader(dev, &info) };
    if sh.is_null() {
        return Err(anyhow!("SDL_CreateGPUShader failed: {}", sdl_err()));
    }
    Ok(sh)
}

/* Windows D3D12: compile embedded HLSL -> DXBC via OS-builtin d3dcompiler_47.dll. */
#[cfg(target_os = "windows")]
fn compile_hlsl_dxbc(hlsl: &[u8], stage: SDL_GPUShaderStage) -> Result<Vec<u8>> {
    use sdl3_sys::loadso::{SDL_LoadFunction, SDL_LoadObject, SDL_UnloadObject};

    #[repr(C)]
    struct ID3DBlobVtbl {
        _qi: *const c_void,
        _addref: *const c_void,
        release: unsafe extern "system" fn(*mut ID3DBlob) -> u32,
        get_ptr: unsafe extern "system" fn(*mut ID3DBlob) -> *const c_void,
        get_size: unsafe extern "system" fn(*mut ID3DBlob) -> usize,
    }
    #[repr(C)]
    struct ID3DBlob {
        vtbl: *const ID3DBlobVtbl,
    }

    type D3DCompileFn = unsafe extern "system" fn(
        *const c_void,
        usize,
        *const c_char,
        *const c_void,
        *const c_void,
        *const c_char,
        *const c_char,
        u32,
        u32,
        *mut *mut ID3DBlob,
        *mut *mut ID3DBlob,
    ) -> i32;

    let dll = unsafe { SDL_LoadObject(c"d3dcompiler_47.dll".as_ptr()) };
    if dll.is_null() {
        return Err(anyhow!("failed to load d3dcompiler_47.dll: {}", sdl_err()));
    }
    let Some(sym) = (unsafe { SDL_LoadFunction(dll, c"D3DCompile".as_ptr()) }) else {
        unsafe { SDL_UnloadObject(dll) };
        return Err(anyhow!("D3DCompile not found in d3dcompiler_47.dll"));
    };
    let compile: D3DCompileFn = unsafe { std::mem::transmute(sym) };
    let target = if stage == SDL_GPU_SHADERSTAGE_VERTEX {
        c"vs_5_1"
    } else {
        c"ps_5_1"
    };

    let mut blob: *mut ID3DBlob = ptr::null_mut();
    let mut err_blob: *mut ID3DBlob = ptr::null_mut();
    let hr = unsafe {
        compile(
            hlsl.as_ptr() as *const c_void,
            hlsl.len(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            c"main".as_ptr(),
            target.as_ptr(),
            1 << 15,
            0,
            &mut blob,
            &mut err_blob,
        )
    };
    if hr < 0 || blob.is_null() {
        let mut msg = format!("D3DCompile failed (hr=0x{hr:08x})");
        if !err_blob.is_null() {
            unsafe {
                let p = ((*(*err_blob).vtbl).get_ptr)(err_blob) as *const u8;
                let n = ((*(*err_blob).vtbl).get_size)(err_blob);
                if !p.is_null() && n > 0 {
                    msg = String::from_utf8_lossy(std::slice::from_raw_parts(p, n)).into_owned();
                }
                ((*(*err_blob).vtbl).release)(err_blob);
            }
        }
        unsafe { SDL_UnloadObject(dll) };
        return Err(anyhow!("{msg}"));
    }

    let bytes = unsafe {
        let p = ((*(*blob).vtbl).get_ptr)(blob) as *const u8;
        let n = ((*(*blob).vtbl).get_size)(blob);
        let out = std::slice::from_raw_parts(p, n).to_vec();
        ((*(*blob).vtbl).release)(blob);
        if !err_blob.is_null() {
            ((*(*err_blob).vtbl).release)(err_blob);
        }
        SDL_UnloadObject(dll);
        out
    };
    Ok(bytes)
}

#[cfg(not(target_os = "windows"))]
fn compile_hlsl_dxbc(_hlsl: &[u8], _stage: SDL_GPUShaderStage) -> Result<Vec<u8>> {
    Err(anyhow!("DXBC shader compilation is only used on Windows D3D12"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::Canvas;
    use crate::text::{FontAtlas, ATLAS_H, ATLAS_W};
    use crate::ui::{self, GuiState, WinBtn};
    use lisc_core::app::{App, BufferKind};
    use lisc_core::config::AppConfig;
    use lisc_core::lyric::LyricLine;
    use lisc_core::model::{PlaybackState, Track, TrackSource, UserProfile};
    use lisc_core::pcm::PcmRing;
    use lisc_core::viz::FFT_SIZE;
    use sdl3_sys::init::{SDL_Init, SDL_Quit, SDL_INIT_VIDEO};
    use sdl3_sys::video::{SDL_CreateWindow, SDL_DestroyWindow, SDL_WINDOW_HIDDEN};
    use std::f32::consts::TAU;
    use std::sync::{Arc, Mutex};
    use tokio::sync::mpsc;

    fn render_offscreen_rgba(
        gpu: &mut Gpu,
        w: u32,
        h: u32,
        clear_rgba: [f32; 4],
        verts: &[Vertex],
        batches: &[DrawBatch],
        atlas_dirty: Option<(u32, u32, &[u8])>,
    ) -> Vec<u8> {
        let rt_info = SDL_GPUTextureCreateInfo {
            r#type: SDL_GPU_TEXTURETYPE_2D,
            format: SDL_GPU_TEXTUREFORMAT_R8G8B8A8_UNORM,
            usage: SDL_GPU_TEXTUREUSAGE_COLOR_TARGET,
            width: w,
            height: h,
            layer_count_or_depth: 1,
            num_levels: 1,
            sample_count: SDL_GPU_SAMPLECOUNT_1,
            props: SDL_PropertiesID(0),
        };
        let rt = unsafe { SDL_CreateGPUTexture(gpu.dev, &rt_info) };
        assert!(!rt.is_null(), "offscreen render target failed: {}", sdl_err());

        let (qp, op) = create_both_pipelines(gpu.dev, SDL_GPU_TEXTUREFORMAT_R8G8B8A8_UNORM).unwrap();
        let dl_size = w * h * 4;
        let dl_tb = unsafe {
            SDL_CreateGPUTransferBuffer(
                gpu.dev,
                &SDL_GPUTransferBufferCreateInfo {
                    usage: SDL_GPU_TRANSFERBUFFERUSAGE_DOWNLOAD,
                    size: dl_size,
                    props: SDL_PropertiesID(0),
                },
            )
        };
        assert!(!dl_tb.is_null());

        let cmd = unsafe { SDL_AcquireGPUCommandBuffer(gpu.dev) };
        gpu.encode_frame(cmd, rt, w, h, clear_rgba, verts, batches, atlas_dirty, qp, op)
            .unwrap();
        unsafe {
            let dl = SDL_BeginGPUCopyPass(cmd);
            SDL_DownloadFromGPUTexture(
                dl,
                &SDL_GPUTextureRegion {
                    texture: rt,
                    mip_level: 0,
                    layer: 0,
                    x: 0,
                    y: 0,
                    z: 0,
                    w,
                    h,
                    d: 1,
                },
                &SDL_GPUTextureTransferInfo {
                    transfer_buffer: dl_tb,
                    offset: 0,
                    pixels_per_row: w,
                    rows_per_layer: h,
                },
            );
            SDL_EndGPUCopyPass(dl);
            let fence = SDL_SubmitGPUCommandBufferAndAcquireFence(cmd);
            SDL_WaitForGPUFences(gpu.dev, true, &fence, 1);
            SDL_ReleaseGPUFence(gpu.dev, fence);
        }

        let ptr_px = unsafe { SDL_MapGPUTransferBuffer(gpu.dev, dl_tb, false) as *const u8 };
        let rgba = unsafe { std::slice::from_raw_parts(ptr_px, dl_size as usize).to_vec() };
        unsafe {
            SDL_UnmapGPUTransferBuffer(gpu.dev, dl_tb);
            SDL_ReleaseGPUTransferBuffer(gpu.dev, dl_tb);
            SDL_ReleaseGPUGraphicsPipeline(gpu.dev, qp);
            SDL_ReleaseGPUGraphicsPipeline(gpu.dev, op);
            SDL_ReleaseGPUTexture(gpu.dev, rt);
        }
        rgba
    }

    #[test]
    fn test_gpu_renders_rounded_home_and_halo_album_orbs() {
        if !unsafe { SDL_Init(SDL_INIT_VIDEO) } {
            return;
        }
        let win = unsafe { SDL_CreateWindow(c"Lisc GPU Test".as_ptr(), 1280, 720, SDL_WINDOW_HIDDEN) };
        if win.is_null() {
            unsafe { SDL_Quit() };
            return;
        }
        let Ok(mut gpu) = Gpu::new(win, ATLAS_W, ATLAS_H) else {
            unsafe {
                SDL_DestroyWindow(win);
                SDL_Quit();
            }
            return;
        };

        let mut atlas = FontAtlas::load_system().unwrap();
        let mut canvas = Canvas::new();
        let mut gui = GuiState::new();
        gui.hovered_btn = Some(WinBtn::Close);
        let pcm = Arc::new(Mutex::new(PcmRing::new()));
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut app = App::new_with_pcm(&AppConfig::default(), tx, Arc::clone(&pcm));
        app.user = Some(UserProfile {
            uid: 517709668,
            nickname: "Binarydata_cyz".to_string(),
        });

        let c1 = ui::render_ui(&mut app, &mut gui, &gpu, &mut atlas, &mut canvas, 1280.0, 720.0, 1.0);
        let d1 = atlas.take_dirty_rows();
        let home_px = render_offscreen_rgba(&mut gpu, 1280, 720, c1, &canvas.verts, &canvas.batches, d1);
        let lit_home = home_px.chunks_exact(4).filter(|p| p[0] > 30 || p[1] > 30 || p[2] > 30).count();
        assert!(lit_home > 15_000, "Home screen should render Lain + console card (lit={lit_home})");

        let samples: Vec<f32> = (0..FFT_SIZE)
            .map(|i| {
                let t = i as f32 / 44100.0;
                0.35 * (TAU * 110.0 * t).sin()
                    + 0.28 * (TAU * 330.0 * t).sin()
                    + 0.22 * (TAU * 880.0 * t).sin()
            })
            .collect();
        pcm.lock().unwrap().push_samples(&samples);
        app.active_buffer = BufferKind::Album;
        app.playback_state = PlaybackState::Playing;
        app.now_playing = Some(Track {
            source: TrackSource::Netease(1),
            name: "Milan".to_string(),
            artist: "Jay".to_string(),
            album: String::new(),
            duration_ms: 200_000,
            audio_spec: Some("FLAC".to_string()),
            cover_url: None,
        });
        app.duration_secs = 200.0;
        app.position_secs = 52.0;
        app.lyrics = vec![
            LyricLine { time_secs: 45.0, text: "夜色轻轻落下来".into(), trans: None },
            LyricLine { time_secs: 50.0, text: "There is no such thing as silence.".into(), trans: Some("世间本无绝对寂静".into()) },
            LyricLine { time_secs: 58.0, text: "在星光里慢慢漂浮".into(), trans: None },
        ];
        for _ in 0..25 {
            app.viz.update(1.0 / 60.0, true);
        }
        gui.hovered_btn = None;
        let c2 = ui::render_ui(&mut app, &mut gui, &gpu, &mut atlas, &mut canvas, 1280.0, 720.0, 1.0);
        let d2 = atlas.take_dirty_rows();
        let album_px = render_offscreen_rgba(&mut gpu, 1280, 720, c2, &canvas.verts, &canvas.batches, d2);
        let lit_orbs = album_px.chunks_exact(4).filter(|p| p[0] > 45 || p[1] > 45 || p[2] > 45).count();
        assert!(lit_orbs > 8_000, "Album screen should render GPU orbs + halo (lit={lit_orbs})");

        if let Ok(dir) = std::env::var("LISC_DUMP_GPU_FRAMES") {
            let _ = std::fs::create_dir_all(&dir);
            let _ = image::save_buffer(format!("{dir}/home.png"), &home_px, 1280, 720, image::ColorType::Rgba8);
            let _ = image::save_buffer(format!("{dir}/album.png"), &album_px, 1280, 720, image::ColorType::Rgba8);
        }

        drop(gpu);
        unsafe {
            SDL_DestroyWindow(win);
            SDL_Quit();
        }
    }
}
