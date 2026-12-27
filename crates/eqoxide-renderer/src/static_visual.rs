//! Shared GPU inspection of validated static materials and reference-lit PBR factors.
//! This module does not activate a scene or establish gameplay/runtime readiness.
use anyhow::{ensure, Context, Result};
use bytemuck::{Pod, Zeroable};
use eqoxide_assets::static_visual::{
    Bounds, DecodeLimits, StaticAlphaMode, StaticRenderProfile, StaticSurfaceModel, StaticVisual,
    ValidatedStaticVisual, VisualHeader,
};
use glam::{DMat4, DVec3, Mat4};
use std::{
    future::Future,
    io::Cursor,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
    task::{Poll, Wake, Waker},
};
use wgpu::util::DeviceExt;

mod hdr;
mod normal;
pub use hdr::{GpuHdrStaticVisual, HdrFrameLimits, HdrGpuStats};

#[derive(Clone, Copy, PartialEq, Eq)]
enum RenderOutput {
    Display,
    Hdr,
}

/// Renderer-owned reference illumination, independent of archive family or material JSON.
#[derive(Debug, Clone, Copy)]
pub struct ReferenceLighting {
    pub direction_to_light: [f32; 3],
    pub directional_radiance: [f32; 3],
    pub ambient_radiance: [f32; 3],
    pub exposure: f32,
}
impl Default for ReferenceLighting {
    fn default() -> Self {
        Self {
            direction_to_light: [0.4, -0.6, 1.0],
            directional_radiance: [3.0, 2.8, 2.6],
            ambient_radiance: [0.08, 0.10, 0.14],
            exposure: 1.0,
        }
    }
}
impl ReferenceLighting {
    fn uniform(self) -> Result<LightingUniform> {
        let direction = DVec3::from_array(self.direction_to_light.map(f64::from));
        ensure!(
            direction.is_finite() && direction.abs().max_element() > 0.0,
            "reference light direction must be finite and nonzero"
        );
        for value in self
            .directional_radiance
            .into_iter()
            .chain(self.ambient_radiance)
        {
            ensure!(
                value.is_finite() && (0.0..=64.0).contains(&value),
                "reference radiance must be within 0..=64"
            );
        }
        ensure!(
            self.exposure.is_finite() && self.exposure > 0.0 && self.exposure <= 16.0,
            "reference exposure must be within (0,16]"
        );
        let d = reference_direction(direction);
        Ok(LightingUniform {
            direction: [d.x, d.y, d.z, 0.0],
            direct: [
                self.directional_radiance[0],
                self.directional_radiance[1],
                self.directional_radiance[2],
                0.0,
            ],
            ambient: [
                self.ambient_radiance[0],
                self.ambient_radiance[1],
                self.ambient_radiance[2],
                0.0,
            ],
            exposure: [self.exposure, 0.0, 0.0, 0.0],
        })
    }
}
fn reference_direction(direction: DVec3) -> glam::Vec3 {
    // Callers validate finite, nonzero components; scale before squaring.
    (direction / direction.abs().max_element())
        .normalize()
        .as_vec3()
}
fn relative_view_projection(view: Mat4, projection: Mat4, origin: DVec3) -> Mat4 {
    (projection.as_dmat4() * (view.as_dmat4() * DMat4::from_translation(origin))).as_mat4()
}
// A bounded reference-light domain avoids overflowing GPU intermediate geometry.
const PBR_COORDINATE_LIMIT: f64 = 1.0e12;
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CameraUniform {
    view_projection: [[f32; 4]; 4],
    eye_projection: [f32; 4],
    toward_eye: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LightingUniform {
    direction: [f32; 4],
    direct: [f32; 4],
    ambient: [f32; 4],
    exposure: [f32; 4],
}
/// GPU buffer/texture payload limits, independent of total process memory.
#[derive(Debug, Clone)]
pub struct UploadLimits {
    pub max_gpu_bytes: usize,
    /// Maximum encoded draw commands, bounding primitive-instance blend sorting.
    pub max_draw_commands: usize,
    /// Maximum triangles multiplied by instances, including solid instanced draws.
    pub max_triangle_instances: usize,
    /// Individual float32 RGBA image payload, including the white fallback.
    pub max_texture_bytes: usize,
}
impl Default for UploadLimits {
    fn default() -> Self {
        Self {
            max_gpu_bytes: 512 << 20,
            max_texture_bytes: 64 << 20,
            max_draw_commands: 1_000_000,
            max_triangle_instances: 20_000_000,
        }
    }
}
/// Logical resources and allocated GPU payload. Texture aliases share image storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisualGpuStats {
    pub mesh_count: usize,
    pub shared_vertex_buffers: usize,
    pub index_buffers: usize,
    pub color_buffers: usize,
    pub instance_records: usize,
    pub primitive_count: usize,
    pub image_count: usize,
    pub texture_count: usize,
    pub gpu_bytes: usize,
    pub draw_commands: usize,
    pub scene_triangle_instances: usize,
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 3],
    uv: [f32; 2],
    normal: [f32; 3],
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct NormalVertex {
    vertex: Vertex,
    tangent: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaterialUniform {
    factor: [f32; 4],
    cutoff: f32,
    metallic: f32,
    roughness: f32,
    alpha_mode: u32,
    emissive_factor: [f32; 3],
    lit: u32,
}
struct FloatImage {
    width: u32,
    height: u32,
    pixels: Vec<f32>,
}
struct PreparedImage {
    color: Option<FloatImage>,
    normal: Option<FloatImage>,
}
/// Render resources prepared from the bounded common CPU decoder's result.
/// Private fields prevent uploading externally fabricated, unchecked scene data.
pub struct PreparedStaticVisual {
    scene: StaticVisual,
    images: Vec<PreparedImage>,
    tangents: Vec<Vec<Option<Vec<[f32; 4]>>>>,
    stats: VisualGpuStats,
    buffer_sizes: Vec<usize>,
}
fn product(n: usize, stride: usize) -> Result<usize> {
    n.checked_mul(stride)
        .context("GPU payload multiplication overflow")
}
fn add(total: &mut usize, bytes: usize) -> Result<()> {
    *total = total
        .checked_add(bytes)
        .context("GPU payload addition overflow")?;
    Ok(())
}
impl PreparedStaticVisual {
    pub fn decode(bytes: &[u8], limits: &DecodeLimits, upload: &UploadLimits) -> Result<Self> {
        let scene =
            ValidatedStaticVisual::decode(bytes, limits).context("static visual CPU decode")?;
        Self::from_validated(scene, upload)
    }

    /// Prepare an existing decoder result under the normal upload budgets.
    pub fn from_validated(scene: ValidatedStaticVisual, upload: &UploadLimits) -> Result<Self> {
        let (scene, limits) = scene.into_parts();
        // Cache material classification per mesh, before instance-expanded work.
        let mesh_has_pbr: Vec<_> = scene
            .meshes
            .iter()
            .map(|mesh| {
                mesh.primitives.iter().any(|p| {
                    matches!(
                        scene.materials[p.material_index].surface,
                        StaticSurfaceModel::Pbr { .. }
                    )
                })
            })
            .collect();
        let mut stats = VisualGpuStats {
            mesh_count: scene.meshes.len(),
            shared_vertex_buffers: 0,
            index_buffers: 0,
            color_buffers: 0,
            instance_records: scene.instances.len(),
            primitive_count: 0,
            image_count: scene.images.len(),
            texture_count: scene.textures.len(),
            gpu_bytes: 0,
            draw_commands: 0,
            scene_triangle_instances: 0,
        };
        let mut instance_counts = vec![0usize; scene.meshes.len()];
        for instance in &scene.instances {
            instance_counts[instance.mesh_index] += 1;
        }
        let mut buffer_sizes = vec![
            std::mem::size_of::<CameraUniform>(),
            std::mem::size_of::<LightingUniform>(),
        ];
        let mut mapped_corners = 0;
        for (m, mesh) in scene.meshes.iter().enumerate() {
            let mut shared_vertices = false;
            let mut shared_white = false;
            for primitive in &mesh.primitives {
                stats.primitive_count += 1;
                add(
                    &mut stats.scene_triangle_instances,
                    product(primitive.indices.len() / 3, instance_counts[m])?,
                )?;
                ensure!(
                    stats.scene_triangle_instances <= upload.max_triangle_instances,
                    "static triangle-instance work exceeds upload limit"
                );
                let n = if scene.materials[primitive.material_index].alpha_mode
                    == StaticAlphaMode::Blend
                {
                    instance_counts[m]
                } else {
                    usize::from(instance_counts[m] != 0)
                };
                add(&mut stats.draw_commands, n)?;
                ensure!(
                    stats.draw_commands <= upload.max_draw_commands,
                    "static draw commands exceed upload limit"
                );
                ensure!(
                    u32::try_from(primitive.indices.len()).is_ok(),
                    "primitive index count exceeds GPU draw range"
                );
                if scene.materials[primitive.material_index]
                    .normal_texture
                    .is_some()
                {
                    let corners = primitive.indices.len();
                    add(&mut mapped_corners, corners)?;
                    ensure!(
                        mapped_corners <= normal::MAX_MAPPED_CORNERS,
                        "normal texture tangent work exceeds corner limit"
                    );
                    buffer_sizes.push(product(corners, std::mem::size_of::<NormalVertex>())?);
                    buffer_sizes.push(product(corners, 16)?);
                    stats.color_buffers += 1;
                } else {
                    shared_vertices = true;
                    stats.index_buffers += 1;
                    buffer_sizes.push(product(primitive.indices.len(), 4)?);
                    if primitive.colors.is_some() {
                        stats.color_buffers += 1;
                        buffer_sizes.push(product(mesh.positions.len(), 16)?);
                    } else {
                        shared_white = true;
                    }
                }
            }
            if shared_vertices {
                stats.shared_vertex_buffers += 1;
                buffer_sizes.push(product(
                    mesh.positions.len(),
                    std::mem::size_of::<Vertex>(),
                )?);
            }
            if shared_white {
                stats.color_buffers += 1;
                buffer_sizes.push(product(mesh.positions.len(), 16)?);
            }
        }
        for &n in &instance_counts {
            ensure!(
                u32::try_from(n).is_ok(),
                "instance count exceeds GPU draw range"
            );
            // wgpu requires nonempty buffers even for unused meshes.
            buffer_sizes.push(product(n.max(1), 64)?);
        }
        for material in &scene.materials {
            buffer_sizes.push(std::mem::size_of::<MaterialUniform>());
            if material.normal_texture.is_some() {
                buffer_sizes.push(16);
            }
        }
        for &n in &buffer_sizes {
            add(&mut stats.gpu_bytes, n)?;
        }
        ensure!(
            16 <= upload.max_texture_bytes,
            "white fallback exceeds texture payload limit"
        );
        add(&mut stats.gpu_bytes, 16)?;
        let roles = image_roles(&scene);
        for (image, &(color, normal)) in scene.images.iter().zip(&roles) {
            let n = product(product(image.width as usize, image.height as usize)?, 16)?;
            ensure!(
                n <= upload.max_texture_bytes,
                "float image exceeds texture payload limit"
            );
            add(
                &mut stats.gpu_bytes,
                product(n, usize::from(color) + usize::from(normal))?,
            )?;
        }
        ensure!(
            stats.gpu_bytes <= upload.max_gpu_bytes,
            "aggregate GPU payload exceeds upload limit"
        );
        // Refuse excessive upload work/payload before the per-instance point scan.
        for instance in &scene.instances {
            if !mesh_has_pbr[instance.mesh_index] {
                continue;
            }
            let mesh = &scene.meshes[instance.mesh_index];
            for point in &mesh.positions {
                for row in 0..3 {
                    let bound = f64::from(instance.matrix[3][row]).abs()
                        + (0..3)
                            .map(|k| {
                                f64::from(instance.matrix[k][row]).abs() * f64::from(point[k]).abs()
                            })
                            .sum::<f64>();
                    ensure!(
                        bound <= PBR_COORDINATE_LIMIT,
                        "PBR transform intermediate exceeds reference lighting coordinate domain"
                    );
                }
            }
        }
        // Budget preflight precedes float image allocation. The bounded decoder has already
        // validated exact PNG bytes; enforce its decoder limits again while decoding pixels.
        let images = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<PreparedImage>> {
            scene
                .images
                .iter()
                .zip(roles)
                .map(|(source, (color, normal))| {
                    let mut reader = image::ImageReader::with_format(
                        Cursor::new(&source.png_bytes),
                        image::ImageFormat::Png,
                    );
                    let mut image_limits = image::Limits::default();
                    image_limits.max_image_width = Some(limits.max_png_dimension);
                    image_limits.max_image_height = Some(limits.max_png_dimension);
                    image_limits.max_alloc = Some(limits.max_single_png_bytes as u64);
                    reader.limits(image_limits);
                    let decoded = reader
                        .decode()
                        .context("bounded static PNG pixel decode")?
                        .into_rgba32f();
                    ensure!(
                        decoded.width() == source.width && decoded.height() == source.height,
                        "PNG dimensions changed after validation"
                    );
                    let mut pixels = decoded.into_raw();
                    let image = |pixels| FloatImage {
                        width: source.width,
                        height: source.height,
                        pixels,
                    };
                    let normal = normal.then(|| {
                        image(if color {
                            pixels.clone()
                        } else {
                            std::mem::take(&mut pixels)
                        })
                    });
                    let color = color.then(|| {
                        for pixel in pixels.chunks_exact_mut(4) {
                            for channel in &mut pixel[..3] {
                                *channel = srgb_to_linear(*channel);
                            }
                        }
                        image(pixels)
                    });
                    Ok(PreparedImage { color, normal })
                })
                .collect()
        }))
        .map_err(|_| anyhow::anyhow!("PNG dependency panicked during float preparation"))??;
        let tangents = catch_unwind(AssertUnwindSafe(|| {
            scene
                .meshes
                .iter()
                .map(|mesh| {
                    mesh.primitives
                        .iter()
                        .map(|primitive| {
                            scene.materials[primitive.material_index]
                                .normal_texture
                                .map(|_| normal::tangents(mesh, &primitive.indices))
                                .transpose()
                                .with_context(|| format!("normal texture on mesh {:?}", mesh.name))
                        })
                        .collect::<Result<Vec<_>>>()
                })
                .collect::<Result<Vec<_>>>()
        }))
        .map_err(|_| {
            anyhow::anyhow!("MikkTSpace dependency panicked during tangent preparation")
        })??;
        Ok(Self {
            scene,
            images,
            tangents,
            stats,
            buffer_sizes,
        })
    }
    /// Actual material mode; explicit-unlit and legacy inspection bypass illumination.
    pub fn has_pbr_materials(&self) -> bool {
        self.scene
            .materials
            .iter()
            .any(|m| matches!(m.surface, StaticSurfaceModel::Pbr { .. }))
    }
    pub fn profile(&self) -> StaticRenderProfile {
        self.scene.render_profile()
    }
    pub fn render_profile(&self) -> &'static str {
        self.profile().label()
    }
    pub fn header(&self) -> &VisualHeader {
        &self.scene.header
    }
    pub fn bounds(&self) -> &Bounds {
        &self.scene.bounds
    }
    pub fn stats(&self) -> VisualGpuStats {
        self.stats
    }
}
fn image_roles(scene: &StaticVisual) -> Vec<(bool, bool)> {
    let mut roles = vec![(false, false); scene.images.len()];
    for material in &scene.materials {
        for texture in [material.texture_index, material.emission.texture_index]
            .into_iter()
            .flatten()
        {
            roles[scene.textures[texture].image_index].0 = true;
        }
        if let Some(normal) = material.normal_texture {
            roles[scene.textures[normal.texture_index].image_index].1 = true;
        }
    }
    // Keep the legacy allocation for unreferenced images.
    for (color, normal) in &mut roles {
        *color |= !*normal;
    }
    roles
}
fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}
enum GpuGeometry {
    Indexed {
        indices: wgpu::Buffer,
        colors: Option<wgpu::Buffer>,
    },
    NormalMapped {
        vertices: wgpu::Buffer,
        colors: wgpu::Buffer,
    },
}
struct GpuPrimitive {
    geometry: GpuGeometry,
    count: u32,
    material: usize,
    center: DVec3,
}
struct GpuMesh {
    vertices: Option<wgpu::Buffer>,
    white: Option<wgpu::Buffer>,
    instances: wgpu::Buffer,
    matrices: Vec<DMat4>,
    primitives: Vec<GpuPrimitive>,
}
struct GpuMaterial {
    group: wgpu::BindGroup,
    pipeline: usize,
    blend: bool,
}
#[derive(Clone, Copy)]
struct BlendDraw {
    mesh: usize,
    primitive: usize,
    instance: u32,
    depth: f64,
}
/// Complete shared GPU resources. Callers own the pass and submission.
/// The pass must use the upload sRGB color format, Depth32Float and sample count one.
pub struct GpuStaticVisual {
    bounds: Bounds,
    stats: VisualGpuStats,
    meshes: Vec<GpuMesh>,
    materials: Vec<GpuMaterial>,
    pipelines: Vec<wgpu::RenderPipeline>,
    camera: wgpu::Buffer,
    camera_group: wgpu::BindGroup,
    blend_draws: Vec<BlendDraw>,
    camera_prepared: bool,
    has_pbr: bool,
    origin: DVec3,
}
struct ScopeWake(std::thread::Thread);
impl Wake for ScopeWake {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}
// Error-scope futures need device polling to progress on native backends.
// A plain executor wait cannot provide that; pollster is only a dev dependency.
fn scope_result(device: &wgpu::Device) -> Option<wgpu::Error> {
    let future = device.pop_error_scope();
    let mut future = std::pin::pin!(future);
    let waker = Waker::from(Arc::new(ScopeWake(std::thread::current())));
    let mut context = std::task::Context::from_waker(&waker);
    loop {
        device.poll(wgpu::Maintain::Wait);
        match future.as_mut().poll(&mut context) {
            Poll::Ready(error) => return error,
            Poll::Pending => std::thread::park_timeout(std::time::Duration::from_millis(1)),
        }
    }
}
impl GpuStaticVisual {
    /// Upload only after all payload and device-size checks succeed. Scoped GPU
    /// validation/allocation errors and dependency panics return an explicit error.
    pub fn upload(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: PreparedStaticVisual,
        format: wgpu::TextureFormat,
    ) -> Result<Self> {
        Self::upload_with_lighting(device, queue, scene, format, ReferenceLighting::default())
    }
    pub fn upload_with_lighting(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: PreparedStaticVisual,
        format: wgpu::TextureFormat,
        lighting: ReferenceLighting,
    ) -> Result<Self> {
        Self::upload_for_output(
            device,
            queue,
            scene,
            format,
            lighting,
            RenderOutput::Display,
        )
    }
    fn upload_for_output(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: PreparedStaticVisual,
        format: wgpu::TextureFormat,
        lighting: ReferenceLighting,
        output: RenderOutput,
    ) -> Result<Self> {
        ensure!(
            (scene.profile() == StaticRenderProfile::PbrHdrBlendReferenceLight)
                == (output == RenderOutput::Hdr),
            "static visual HDR profile requires the GpuHdrStaticVisual encoder"
        );
        let light_uniform = lighting.uniform()?;
        ensure!(
            match output {
                RenderOutput::Display => matches!(
                    format,
                    wgpu::TextureFormat::Rgba8UnormSrgb | wgpu::TextureFormat::Bgra8UnormSrgb
                ),
                RenderOutput::Hdr => format == wgpu::TextureFormat::Rgba16Float,
            },
            "display inspection requires RGBA8/BGRA8 sRGB output, or the private HDR target"
        );
        let limits = device.limits();
        let normal_mapped = scene
            .scene
            .materials
            .iter()
            .any(|m| m.normal_texture.is_some());
        ensure!(
            limits.max_vertex_buffers >= 3
                && limits.max_vertex_attributes >= if normal_mapped { 9 } else { 8 }
                && limits.max_vertex_buffer_array_stride >= 64,
            "device vertex limits cannot represent shared static instances"
        );
        ensure!(
            limits.max_uniform_buffer_binding_size >= 96
                && limits.max_uniform_buffers_per_shader_stage >= if normal_mapped { 4 } else { 3 }
                && limits.max_bind_groups >= 2
                && limits.max_sampled_textures_per_shader_stage
                    >= if normal_mapped { 3 } else { 2 },
            "device binding limits cannot represent static materials"
        );
        for &n in &scene.buffer_sizes {
            ensure!(
                n as u64 <= limits.max_buffer_size,
                "static buffer exceeds device max_buffer_size"
            );
        }
        for image in &scene.scene.images {
            ensure!(
                image.width <= limits.max_texture_dimension_2d
                    && image.height <= limits.max_texture_dimension_2d,
                "static image exceeds device texture dimension limit"
            );
        }
        for filter in [
            wgpu::ErrorFilter::OutOfMemory,
            wgpu::ErrorFilter::Internal,
            wgpu::ErrorFilter::Validation,
        ] {
            device.push_error_scope(filter);
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            Self::upload_inner(device, queue, scene, format, light_uniform, output)
        }))
        .map_err(|_| anyhow::anyhow!("static GPU dependency panicked during upload"));
        let mut errors = Vec::new();
        for _ in 0..3 {
            if let Some(error) = scope_result(device) {
                errors.push(error.to_string());
            }
        }
        ensure!(
            errors.is_empty(),
            "static GPU upload failed: {}",
            errors.join("; ")
        );
        result?
    }
    fn upload_inner(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        prepared: PreparedStaticVisual,
        format: wgpu::TextureFormat,
        light_uniform: LightingUniform,
        output: RenderOutput,
    ) -> Result<Self> {
        let has_pbr = prepared.has_pbr_materials();
        let PreparedStaticVisual {
            scene,
            images,
            tangents,
            stats,
            ..
        } = prepared;
        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("static visual camera and reference light"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(96),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(64),
                    },
                    count: None,
                },
            ],
        });
        let material_texture_binding = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let material_layout = |normal_mapped: bool| {
            let mut entries = vec![
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<MaterialUniform>() as u64,
                        ),
                    },
                    count: None,
                },
                material_texture_binding(1),
                material_texture_binding(2),
            ];
            if normal_mapped {
                entries.push(material_texture_binding(3));
                entries.push(wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                });
            }
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("static visual material layout"),
                entries: &entries,
            })
        };
        let plain_layout = material_layout(false);
        let normal_layout = scene
            .materials
            .iter()
            .any(|m| m.normal_texture.is_some())
            .then(|| material_layout(true));
        let camera = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("static visual camera"),
            contents: bytemuck::bytes_of(&CameraUniform {
                view_projection: Mat4::IDENTITY.to_cols_array_2d(),
                eye_projection: [0.; 4],
                toward_eye: [0., 0., 1., 0.],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let light = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("static reference light"),
            contents: bytemuck::bytes_of(&light_uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let camera_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("static visual camera and reference light"),
            layout: &camera_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: camera.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: light.as_entire_binding(),
                },
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shared static visual"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/static_visual.wgsl").into()),
        });
        let mut pipelines = Vec::new();
        for (normal_mapped, material_layout) in std::iter::once((false, &plain_layout))
            .chain(normal_layout.as_ref().map(|layout| (true, layout)))
        {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("static visual pipeline"),
                bind_group_layouts: &[&camera_layout, material_layout],
                push_constant_ranges: &[],
            });
            for (blend, double_sided) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                let buffers = [
                    wgpu::VertexBufferLayout {
                        array_stride: if normal_mapped { 48 } else { 32 },
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: if normal_mapped {
                            &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 7 => Float32x3, 8 => Float32x4]
                        } else {
                            &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 7 => Float32x3]
                        },
                    },
                    wgpu::VertexBufferLayout {
                        array_stride: 16,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![2 => Float32x4],
                    },
                    wgpu::VertexBufferLayout {
                        array_stride: 64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &wgpu::vertex_attr_array![3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4],
                    },
                ];
                pipelines.push(
                    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: Some("shared static visual"),
                        layout: Some(&layout),
                        vertex: wgpu::VertexState {
                            module: &shader,
                            entry_point: if normal_mapped {
                                "vs_normal"
                            } else {
                                "vs_main"
                            },
                            buffers: &buffers,
                            compilation_options: Default::default(),
                        },
                        fragment: Some(wgpu::FragmentState {
                            module: &shader,
                            entry_point: match (normal_mapped, output) {
                                (true, RenderOutput::Hdr) => "fs_hdr_normal",
                                (true, RenderOutput::Display) => "fs_normal",
                                (false, RenderOutput::Hdr) => "fs_hdr_main",
                                (false, RenderOutput::Display) => "fs_main",
                            },
                            compilation_options: Default::default(),
                            targets: &[Some(wgpu::ColorTargetState {
                                format,
                                blend: if blend {
                                    Some(if output == RenderOutput::Hdr {
                                        wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING
                                    } else {
                                        wgpu::BlendState::ALPHA_BLENDING
                                    })
                                } else {
                                    None
                                },
                                write_mask: wgpu::ColorWrites::ALL,
                            })],
                        }),
                        primitive: wgpu::PrimitiveState {
                            cull_mode: if double_sided {
                                None
                            } else {
                                Some(wgpu::Face::Back)
                            },
                            ..Default::default()
                        },
                        depth_stencil: Some(wgpu::DepthStencilState {
                            format: wgpu::TextureFormat::Depth32Float,
                            depth_write_enabled: !blend,
                            depth_compare: wgpu::CompareFunction::LessEqual,
                            stencil: Default::default(),
                            bias: Default::default(),
                        }),
                        multisample: Default::default(),
                        multiview: None,
                        cache: None,
                    }),
                );
            }
        }
        let texture_view = |image: FloatImage| {
            let extent = wgpu::Extent3d {
                width: image.width,
                height: image.height,
                depth_or_array_layers: 1,
            };
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("static visual linear float RGBA"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                wgpu::ImageCopyTexture {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytemuck::cast_slice(&image.pixels),
                wgpu::ImageDataLayout {
                    offset: 0,
                    bytes_per_row: Some(image.width * 16),
                    rows_per_image: Some(image.height),
                },
                extent,
            );
            texture.create_view(&Default::default())
        };
        let image_views: Vec<_> = images
            .into_iter()
            .map(|image| {
                (
                    image.color.map(texture_view),
                    image.normal.map(texture_view),
                )
            })
            .collect();
        let white_view = texture_view(FloatImage {
            width: 1,
            height: 1,
            pixels: vec![1.; 4],
        });
        let material_view = |index: Option<usize>| {
            index
                .map(|t| {
                    image_views[scene.textures[t].image_index]
                        .0
                        .as_ref()
                        .expect("prepared color image")
                })
                .unwrap_or(&white_view)
        };
        let materials: Vec<_> = scene
            .materials
            .iter()
            .map(|material| {
                let (mode, cutoff) = match material.alpha_mode {
                    StaticAlphaMode::Opaque => (0, 0.),
                    StaticAlphaMode::Mask { cutoff } => (1, cutoff),
                    StaticAlphaMode::Blend => (2, 0.),
                };
                let (lit, metallic, roughness) = match material.surface {
                    StaticSurfaceModel::Unlit => (0, 0.0, 1.0),
                    StaticSurfaceModel::Pbr {
                        metallic,
                        roughness,
                    } => (1, metallic, roughness),
                };
                let uniform = MaterialUniform {
                    factor: material.base_color,
                    cutoff,
                    metallic,
                    roughness,
                    alpha_mode: mode,
                    emissive_factor: material.emission.factor,
                    lit,
                };
                let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("static material"),
                    contents: bytemuck::bytes_of(&uniform),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                let mut entries = vec![
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(material_view(
                            material.texture_index,
                        )),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(material_view(
                            material.emission.texture_index,
                        )),
                    },
                ];
                let normal_uniform;
                let layout = if let Some(normal) = material.normal_texture {
                    let view = image_views[scene.textures[normal.texture_index].image_index]
                        .1
                        .as_ref()
                        .expect("prepared normal image");
                    normal_uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("static normal scale"),
                        contents: bytemuck::bytes_of(&[normal.scale, 0., 0., 0.]),
                        usage: wgpu::BufferUsages::UNIFORM,
                    });
                    entries.push(wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(view),
                    });
                    entries.push(wgpu::BindGroupEntry {
                        binding: 4,
                        resource: normal_uniform.as_entire_binding(),
                    });
                    normal_layout.as_ref().expect("prepared normal layout")
                } else {
                    &plain_layout
                };
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("static material"),
                    layout,
                    entries: &entries,
                });
                GpuMaterial {
                    group,
                    pipeline: usize::from(material.normal_texture.is_some()) * 4
                        + usize::from(mode == 2) * 2
                        + usize::from(material.double_sided),
                    blend: mode == 2,
                }
            })
            .collect();
        let create_vertex = |label, bytes: &[u8]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytes,
                usage: wgpu::BufferUsages::VERTEX,
            })
        };
        let mut placements = vec![Vec::new(); scene.meshes.len()];
        for instance in &scene.instances {
            placements[instance.mesh_index].push(Mat4::from_cols_array_2d(&instance.matrix));
        }
        let mut meshes = Vec::new();
        for ((mesh, tangents), matrices) in scene.meshes.iter().zip(tangents).zip(placements) {
            let vertex = |index: usize| Vertex {
                position: mesh.positions[index],
                uv: mesh.uvs[index],
                normal: mesh.normals[index],
            };
            let vertices = tangents.iter().any(Option::is_none).then(|| {
                let vertices: Vec<_> = (0..mesh.positions.len()).map(vertex).collect();
                create_vertex("static shared vertex pool", bytemuck::cast_slice(&vertices))
            });
            let packed: Vec<_> = matrices.iter().map(Mat4::to_cols_array_2d).collect();
            let identity = [Mat4::IDENTITY.to_cols_array_2d()];
            let instances = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("static shared instances"),
                contents: bytemuck::cast_slice(if packed.is_empty() {
                    &identity[..]
                } else {
                    &packed
                }),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            });
            let white = mesh
                .primitives
                .iter()
                .zip(&tangents)
                .any(|(p, tangents)| tangents.is_none() && p.colors.is_none())
                .then(|| {
                    create_vertex(
                        "static white vertex RGBA",
                        bytemuck::cast_slice(&vec![[1f32; 4]; mesh.positions.len()]),
                    )
                });
            let primitives = mesh
                .primitives
                .iter()
                .zip(tangents)
                .map(|(p, tangents)| {
                    let mut min = DVec3::splat(f64::INFINITY);
                    let mut max = DVec3::splat(f64::NEG_INFINITY);
                    for &i in &p.indices {
                        let v = DVec3::from_array(mesh.positions[i as usize].map(f64::from));
                        min = min.min(v);
                        max = max.max(v);
                    }
                    let geometry = if let Some(tangents) = tangents {
                        // An indexed vertex can have different tangent signs at
                        // different corners of mirrored UV islands.
                        let vertices: Vec<_> = p
                            .indices
                            .iter()
                            .zip(tangents)
                            .map(|(&index, tangent)| NormalVertex {
                                vertex: vertex(index as usize),
                                tangent,
                            })
                            .collect();
                        let colors: Vec<_> = p
                            .indices
                            .iter()
                            .map(|&index| p.colors.as_ref().map_or([1.; 4], |c| c[index as usize]))
                            .collect();
                        GpuGeometry::NormalMapped {
                            vertices: create_vertex(
                                "static mapped corners",
                                bytemuck::cast_slice(&vertices),
                            ),
                            colors: create_vertex(
                                "static mapped corner RGBA",
                                bytemuck::cast_slice(&colors),
                            ),
                        }
                    } else {
                        GpuGeometry::Indexed {
                            indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("static primitive indices"),
                                contents: bytemuck::cast_slice(&p.indices),
                                usage: wgpu::BufferUsages::INDEX,
                            }),
                            colors: p.colors.as_ref().map(|c| {
                                create_vertex("static primitive RGBA", bytemuck::cast_slice(c))
                            }),
                        }
                    };
                    GpuPrimitive {
                        geometry,
                        count: p.indices.len() as u32,
                        material: p.material_index,
                        center: (min + max) * 0.5,
                    }
                })
                .collect();
            meshes.push(GpuMesh {
                vertices,
                white,
                instances,
                matrices: matrices.iter().map(|m| m.as_dmat4()).collect(),
                primitives,
            });
        }
        Ok(Self {
            bounds: scene.bounds,
            stats,
            meshes,
            materials,
            pipelines,
            camera,
            camera_group,
            blend_draws: Vec::new(),
            camera_prepared: false,
            has_pbr,
            origin: DVec3::ZERO,
        })
    }
    /// Recompute stable back-to-front primitive-instance order in view space.
    /// Requires a right-handed view with negative view-Z forward, and ordinary
    /// WebGPU near-zero/far-one depth. Finiteness is checked; this camera convention
    /// remains the caller's responsibility.
    /// Primitive centers cannot resolve intersecting or within-primitive transparency.
    pub fn prepare_camera(
        &mut self,
        queue: &wgpu::Queue,
        view: Mat4,
        projection: Mat4,
    ) -> Result<()> {
        self.camera_prepared = false;
        ensure!(
            view.is_finite() && projection.is_finite(),
            "static camera matrices must be finite"
        );
        let vp = projection * view;
        ensure!(vp.is_finite(), "static camera view-projection overflow");
        let mut camera_uniform = CameraUniform {
            view_projection: vp.to_cols_array_2d(),
            eye_projection: [0.; 4],
            toward_eye: [0., 0., 1., 0.],
        };
        let mut origin = DVec3::ZERO;
        if self.has_pbr {
            ensure!(
                view.x_axis.w == 0.0
                    && view.y_axis.w == 0.0
                    && view.z_axis.w == 0.0
                    && view.w_axis.w == 1.0,
                "PBR reference view must be affine"
            );
            ensure!(
                vp.to_cols_array()
                    .iter()
                    .all(|v| f64::from(*v).abs() <= PBR_COORDINATE_LIMIT),
                "PBR view-projection exceeds reference coordinate domain"
            );
            let inverse = view.as_dmat4().inverse();
            ensure!(inverse.is_finite(), "PBR reference view must be invertible");
            let eye = inverse.transform_point3(DVec3::ZERO);
            let direction = inverse.transform_vector3(DVec3::Z);
            ensure!(
                eye.is_finite()
                    && eye.abs().max_element() <= PBR_COORDINATE_LIMIT
                    && direction.is_finite()
                    && direction.abs().max_element() > 0.0,
                "PBR reference camera cannot provide a finite view direction"
            );
            let orthographic = projection.x_axis.w == 0.0
                && projection.y_axis.w == 0.0
                && projection.z_axis.w == 0.0
                && projection.w_axis.w != 0.0
                && projection.z_axis.x == 0.0
                && projection.z_axis.y == 0.0;
            let perspective = projection.x_axis.w == 0.0
                && projection.y_axis.w == 0.0
                && projection.z_axis.w != 0.0
                && projection.w_axis.w == 0.0
                && projection.w_axis.x == 0.0
                && projection.w_axis.y == 0.0;
            ensure!(
                orthographic || perspective,
                "unsupported PBR reference projection"
            );
            // Preserve world axes, cancelling camera translation in f64 before
            // packing either the view-projection or instance translations as f32.
            origin = eye;
            let relative_vp = relative_view_projection(view, projection, origin);
            ensure!(
                relative_vp.is_finite(),
                "PBR relative view-projection overflow"
            );
            camera_uniform.view_projection = relative_vp.to_cols_array_2d();
            let direction = reference_direction(direction);
            camera_uniform.eye_projection = [0., 0., 0., if perspective { 1.0 } else { 0.0 }];
            camera_uniform.toward_eye = [direction.x, direction.y, direction.z, 0.0];
        }
        let view = view.as_dmat4();
        let mut draws = Vec::new();
        for (m, mesh) in self.meshes.iter().enumerate() {
            for (p, primitive) in mesh.primitives.iter().enumerate() {
                if self.materials[primitive.material].blend {
                    for (i, matrix) in mesh.matrices.iter().enumerate() {
                        let depth = (view * *matrix * primitive.center.extend(1.)).z;
                        ensure!(depth.is_finite(), "static camera primitive depth overflow");
                        draws.push(BlendDraw {
                            mesh: m,
                            primitive: p,
                            instance: i as u32,
                            depth,
                        });
                    }
                }
            }
        }
        // Equal depths, including signed zero, retain the artifact's stable draw order.
        draws.sort_by(|a, b| {
            if a.depth == b.depth {
                std::cmp::Ordering::Equal
            } else {
                a.depth.total_cmp(&b.depth)
            }
        });
        // Prepare every CPU payload before any queue write. Retain original matrices
        // for world bounds and blend depths, and only refresh placements on origin changes.
        let relative_instances = if origin != self.origin {
            Some(
                self.meshes
                    .iter()
                    .map(|mesh| {
                        mesh.matrices
                            .iter()
                            .map(|matrix| {
                                let mut relative = *matrix;
                                relative.w_axis -= origin.extend(0.);
                                let packed = relative.as_mat4();
                                ensure!(
                                    packed.is_finite(),
                                    "PBR relative instance transform overflow"
                                );
                                Ok(packed.to_cols_array_2d())
                            })
                            .collect::<Result<Vec<_>>>()
                    })
                    .collect::<Result<Vec<_>>>()?,
            )
        } else {
            None
        };
        if let Some(placements) = relative_instances {
            for (mesh, packed) in self.meshes.iter().zip(placements) {
                if !packed.is_empty() {
                    queue.write_buffer(&mesh.instances, 0, bytemuck::cast_slice(&packed));
                }
            }
        }
        queue.write_buffer(&self.camera, 0, bytemuck::bytes_of(&camera_uniform));
        self.origin = origin;
        self.blend_draws = draws;
        self.camera_prepared = true;
        Ok(())
    }
    /// Encode into a caller-owned matching color/depth pass. Does not submit or clear.
    pub fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) -> Result<()> {
        ensure!(
            self.camera_prepared,
            "static visual camera must be successfully prepared before drawing"
        );
        pass.set_bind_group(0, &self.camera_group, &[]);
        for (m, mesh) in self.meshes.iter().enumerate() {
            for (p, primitive) in mesh.primitives.iter().enumerate() {
                if !self.materials[primitive.material].blend && !mesh.matrices.is_empty() {
                    self.draw_primitive(pass, m, p, 0..mesh.matrices.len() as u32);
                }
            }
        }
        for draw in &self.blend_draws {
            self.draw_primitive(
                pass,
                draw.mesh,
                draw.primitive,
                draw.instance..draw.instance + 1,
            );
        }
        Ok(())
    }
    fn draw_primitive<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        m: usize,
        p: usize,
        instances: std::ops::Range<u32>,
    ) {
        let mesh = &self.meshes[m];
        let primitive = &mesh.primitives[p];
        let material = &self.materials[primitive.material];
        pass.set_pipeline(&self.pipelines[material.pipeline]);
        pass.set_bind_group(1, &material.group, &[]);
        pass.set_vertex_buffer(2, mesh.instances.slice(..));
        match &primitive.geometry {
            GpuGeometry::Indexed { indices, colors } => {
                pass.set_vertex_buffer(
                    0,
                    mesh.vertices
                        .as_ref()
                        .expect("prepared vertex pool")
                        .slice(..),
                );
                pass.set_vertex_buffer(
                    1,
                    colors
                        .as_ref()
                        .or(mesh.white.as_ref())
                        .expect("prepared primitive RGBA")
                        .slice(..),
                );
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..primitive.count, 0, instances);
            }
            GpuGeometry::NormalMapped { vertices, colors } => {
                pass.set_vertex_buffer(0, vertices.slice(..));
                pass.set_vertex_buffer(1, colors.slice(..));
                pass.draw(0..primitive.count, instances);
            }
        }
    }
    pub fn bounds(&self) -> &Bounds {
        &self.bounds
    }
    pub fn stats(&self) -> VisualGpuStats {
        self.stats
    }
}

#[cfg(test)]
mod reference_tests {
    use super::*;
    #[test]
    fn pbr_relative_projection_cancels_eye_before_projection_scaling() {
        let mut view = Mat4::from_scale(glam::Vec3::new(7., 1., 1.));
        view.w_axis.x = -7.0e11;
        let projection = Mat4::from_scale(glam::Vec3::new(0.7, 1., 1.));
        let vp = projection * view;
        let inverse = view.as_dmat4().inverse();
        let eye = inverse.transform_point3(DVec3::ZERO);
        assert!(vp.is_finite() && inverse.is_finite());
        assert!(vp
            .to_cols_array()
            .iter()
            .all(|v| f64::from(*v).abs() <= PBR_COORDINATE_LIMIT));
        assert!(eye.is_finite() && eye.abs().max_element() <= PBR_COORDINATE_LIMIT);
        let relative = relative_view_projection(view, projection, eye);
        assert_eq!(
            relative.w_axis,
            glam::Vec4::W,
            "the camera eye {eye:?} must map to projected view-space origin"
        );
    }
    #[test]
    fn pbr_direction_normalization_preserves_finite_extreme_camera_rays() {
        // An invertible finite affine view can produce this inverse-view ray.
        // Its components are finite even though the squared length overflows.
        for vector in [
            DVec3::new(4.208e211, -1.733e128, 7.136e44),
            DVec3::new(f64::MAX, f64::MAX, 0.),
            DVec3::new(f64::MIN_POSITIVE, 0., 0.),
            DVec3::new(0., 0., 1.),
            DVec3::new(1., 2., 3.),
        ] {
            let unit = reference_direction(vector);
            assert!(
                unit.is_finite() && (unit.length() - 1.).abs() < 1.0e-6,
                "{vector:?} -> {unit:?}"
            );
            let largest = vector.abs().max_element();
            let expected = (vector / largest).normalize().as_vec3();
            assert!(unit.abs_diff_eq(expected, 1.0e-6));
        }
    }
}
