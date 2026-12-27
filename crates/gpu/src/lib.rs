//! What stands behind the classes of WebGPU (https://gpuweb.github.io/gpuweb/):
//! the graphics card by way of `wgpu-core`, which also checks all that pages
//! ask for. Objects have numbers here, as scripts cannot hold them; errors and
//! answers that come later are told as [`News`].

mod warnings;
mod pixels;
pub mod shapes;

pub use pixels::{Image, Shown, Way};
use serde::de::DeserializeOwned;
use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use wgpu_core::binding_model as bind;
use wgpu_core::command as cmd;
use wgpu_core::device::queue::Queue;
use wgpu_core::device::resource::Device;
use wgpu_core::instance::{Adapter, Instance};
use wgpu_core::pipeline as pipe;
use wgpu_core::resource as res;
use wgpu_types as wgt;
use wgt::error::{Error, ErrorFilter, ErrorType, WebGpuError};

/// Something that happened, for the script that waits for it.
#[derive(Debug)]
pub enum News {
    /// The answer to a question about a graphics card: its number and what it
    /// can do.
    Adapter(u32, Option<(u32, String)>),
    /// That about a device: its number and that of its queue, or why not.
    Device(u32, Result<(u32, u32, String), String>),
    /// An error of a device that no scope caught: its kind and text.
    Error(u32, &'static str, String),
    /// A device is gone, whether the page wanted that or not.
    Lost(u32, bool, String),
    /// What was asked for is done, or did not work.
    Done(u32, Result<(), String>),
    /// A pipeline was made, or why not (`true` if the page is to blame).
    Pipeline(u32, Result<u32, (bool, String)>),
}

/// Why something cannot be done, which is never the page's fault. Nothing means
/// that the thing is gone, along with its device.
pub type Wrong = Option<String>;

/// Told when there is news.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

struct Board {
    news: Mutex<VecDeque<News>>,
    wake: Wake,
    /// How many answers are still to come.
    open: AtomicUsize,
}
impl Board {
    fn tell(&self, n: News) {
        self.news.lock().unwrap_or_else(|e| e.into_inner()).push_back(n);
        (self.wake)();
    }
}

/// A device with what looks after it.
pub struct Held {
    pub device: Arc<Device>,
    pub queue: Arc<Queue>,
    /// Wakes the thread that waits for the card.
    poke: Sender<()>,
    waits: Arc<AtomicUsize>,
}

#[derive(Clone)]
pub enum Thing {
    Adapter(Arc<Adapter>),
    Device(Arc<Held>),
    Buffer(Arc<res::Buffer>),
    Texture(Arc<res::Texture>),
    View(Arc<res::TextureView>),
    /// A picture of a video, which shaders see as an ordinary texture.
    External(Arc<res::Texture>),
    Sampler(Arc<res::Sampler>),
    GroupLayout(Arc<bind::BindGroupLayout>),
    PipelineLayout(Arc<bind::PipelineLayout>),
    Group(Arc<bind::BindGroup>),
    Shader(Arc<pipe::ShaderModule>),
    Compute(Arc<pipe::ComputePipeline>),
    Render(Arc<pipe::RenderPipeline>),
    Encoder(Arc<cmd::CommandEncoder>),
    Commands(Arc<cmd::CommandBuffer>),
    Bundle(Arc<cmd::RenderBundle>),
    Queries(Arc<res::QuerySet>),
}
/// Those that commands are put into, which only one has.
enum Pass {
    Compute(cmd::ComputePass),
    Render(cmd::RenderPass),
    Bundle(Box<cmd::RenderBundleEncoder>),
}

/// All that the pages of a thread have made.
pub struct Gpu {
    things: Arc<Mutex<Things>>,
    /// Those with their devices.
    passes: HashMap<u32, (u32, Pass)>,
    board: Arc<Board>,
}
#[derive(Default)]
struct Things {
    next: u32,
    /// What there is, with the device that it is of.
    all: HashMap<u32, (u32, Thing)>,
}
impl Things {
    fn add(&mut self, of: u32, t: Thing) -> u32 {
        self.next += 1;
        self.all.insert(self.next, (of, t));
        self.next
    }
}

/// The way to all graphics cards. Drivers take a while to begin, so this is
/// only made when a page asks.
fn instance() -> &'static Arc<Instance> {
    static ONE: OnceLock<Arc<Instance>> = OnceLock::new();
    ONE.get_or_init(|| {
        let backends = match std::env::var("RUSTIUM_GPU").as_deref() {
            Ok("dx12") => wgt::Backends::DX12,
            Ok("off") => wgt::Backends::empty(),
            _ => wgt::Backends::VULKAN | wgt::Backends::DX12,
        };
        let d = wgt::InstanceDescriptor {
            backends,
            flags: wgt::InstanceFlags::STRICT_WEBGPU_COMPLIANCE | wgt::InstanceFlags::VALIDATION_INDIRECT_CALL | wgt::InstanceFlags::AUTOMATIC_TIMESTAMP_NORMALIZATION,
            memory_budget_thresholds: wgt::MemoryBudgetThresholds { for_resource_creation: Some(90), for_device_loss: Some(97) },
            backend_options: wgt::BackendOptions::default(),
            display: None,
        };
        Instance::new("rustium", d, None)
    })
}

/// Held while a device is opened or closed: some drivers crash when several
/// threads do that at once.
fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// The names that pages know features by.
const FEATURES: &[(&str, wgt::Features)] = &[
    ("core-features-and-limits", wgt::Features::CORE_FEATURES_AND_LIMITS),
    ("depth-clip-control", wgt::Features::DEPTH_CLIP_CONTROL),
    ("depth32float-stencil8", wgt::Features::DEPTH32FLOAT_STENCIL8),
    ("texture-compression-bc", wgt::Features::TEXTURE_COMPRESSION_BC),
    ("texture-compression-bc-sliced-3d", wgt::Features::TEXTURE_COMPRESSION_BC_SLICED_3D),
    ("texture-compression-etc2", wgt::Features::TEXTURE_COMPRESSION_ETC2),
    ("texture-compression-astc", wgt::Features::TEXTURE_COMPRESSION_ASTC),
    ("texture-compression-astc-sliced-3d", wgt::Features::TEXTURE_COMPRESSION_ASTC_SLICED_3D),
    ("timestamp-query", wgt::Features::TIMESTAMP_QUERY),
    ("indirect-first-instance", wgt::Features::INDIRECT_FIRST_INSTANCE),
    ("shader-f16", wgt::Features::SHADER_F16),
    ("rg11b10ufloat-renderable", wgt::Features::RG11B10UFLOAT_RENDERABLE),
    ("bgra8unorm-storage", wgt::Features::BGRA8UNORM_STORAGE),
    ("float32-filterable", wgt::Features::FLOAT32_FILTERABLE),
    ("float32-blendable", wgt::Features::FLOAT32_BLENDABLE),
    ("clip-distances", wgt::Features::CLIP_DISTANCES),
    ("dual-source-blending", wgt::Features::DUAL_SOURCE_BLENDING),
    ("subgroups", wgt::Features::SUBGROUP),
    ("primitive-index", wgt::Features::PRIMITIVE_INDEX),
    ("texture-component-swizzle", wgt::Features::TEXTURE_COMPONENT_SWIZZLE),
];
/// What all devices have, as pages need not ask for it.
fn silent_features() -> wgt::Features {
    wgt::Features::IMMEDIATES
}

/// An error that was not found by `wgpu-core`.
#[derive(Debug)]
struct Refused(String);
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Refused {}
impl WebGpuError for Refused {
    fn webgpu_error_type(&self) -> ErrorType {
        ErrorType::Validation
    }
}

fn kind_of(e: &Error) -> (&'static str, String) {
    match e {
        Error::OutOfMemory { source } => ("out-of-memory", chain(&**source)),
        Error::Validation { description, .. } => ("validation", description.clone()),
        Error::Internal { description, .. } => ("internal", description.clone()),
    }
}
/// An error with what led to it.
fn chain(e: &(dyn std::error::Error + 'static)) -> String {
    let (mut s, mut e) = (e.to_string(), e);
    while let Some(n) = e.source() {
        s.push_str(": ");
        s.push_str(&n.to_string());
        e = n;
    }
    s
}

type Label = Option<Cow<'static, str>>;
fn label(s: String) -> Label {
    (!s.is_empty()).then_some(Cow::Owned(s))
}
fn of_json<T: DeserializeOwned>(s: &str) -> Result<T, String> {
    serde_json::from_str(s).map_err(|e| format!("{e} in {s}"))
}

/// A device that nothing waits for any longer lets its thread end.
fn watch(device: &Arc<Device>, waits: Arc<AtomicUsize>) -> Sender<()> {
    let (poke, poked) = channel();
    let device = Arc::downgrade(device);
    std::thread::Builder::new()
        .name("gpu".into())
        .spawn(move || {
            while poked.recv().is_ok() {
                while waits.load(Ordering::Acquire) > 0 {
                    let Some(d) = device.upgrade() else { return };
                    // Others cannot destroy anything meanwhile, so this is short.
                    let _ = d.poll(wgt::PollType::Wait { submission_index: None, timeout: Some(Duration::from_millis(2)) });
                    drop(d);
                    if waits.load(Ordering::Acquire) > 0 {
                        std::thread::yield_now();
                    }
                }
            }
        })
        .expect("a thread");
    poke
}

macro_rules! getters {
    ($($name:ident $kind:ident $t:ty;)*) => { $(
        fn $name(&self, id: u32) -> Result<$t, Wrong> {
            match self.thing(id) {
                Some(Thing::$kind(t)) => Ok(t),
                None => Err(None),
                _ => Err(Some(format!("{id} is not a {}", stringify!($name)))),
            }
        }
    )* };
}

impl Gpu {
    pub fn new(wake: Wake) -> Gpu {
        let board = Arc::new(Board { news: Mutex::default(), wake, open: AtomicUsize::new(0) });
        Gpu { things: Arc::default(), passes: HashMap::new(), board }
    }
    pub fn take(&self) -> Option<News> {
        self.board.news.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
    }
    /// Whether answers are still to come, or were not taken yet.
    pub fn is_busy(&self) -> bool {
        self.board.open.load(Ordering::Acquire) > 0 || !self.board.news.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }
    fn things(&self) -> std::sync::MutexGuard<'_, Things> {
        self.things.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Notes something that was made with something else.
    pub fn add(&self, on: u32, t: Thing) -> u32 {
        let mut l = self.things();
        let of = l.all.get(&on).map_or(0, |x| x.0);
        l.add(of, t)
    }
    fn thing(&self, id: u32) -> Option<Thing> {
        self.things().all.get(&id).map(|x| x.1.clone())
    }
    fn device_of(&self, id: u32) -> Option<Arc<Held>> {
        let of = self.things().all.get(&id)?.0;
        self.device(of).ok()
    }
    /// A number for something of a device that is gone.
    pub fn nothing(&self) -> u32 {
        let mut l = self.things();
        l.next += 1;
        l.next
    }
    /// The script cannot reach an object any more.
    pub fn drop_thing(&mut self, id: u32) {
        self.passes.remove(&id);
        let t = self.things().all.remove(&id);
        drop(t);
    }
    getters! {
        adapter Adapter Arc<Adapter>;
        device Device Arc<Held>;
        buffer Buffer Arc<res::Buffer>;
        texture Texture Arc<res::Texture>;
        group_layout GroupLayout Arc<bind::BindGroupLayout>;
        pipeline_layout PipelineLayout Arc<bind::PipelineLayout>;
        shader Shader Arc<pipe::ShaderModule>;
        encoder Encoder Arc<cmd::CommandEncoder>;
        commands Commands Arc<cmd::CommandBuffer>;
        queries Queries Arc<res::QuerySet>;
    }
    pub fn held(&self, id: u32) -> Result<Arc<Held>, Wrong> {
        self.device(id)
    }
    pub fn texture_of(&self, id: u32) -> Result<Arc<res::Texture>, Wrong> {
        self.texture(id)
    }
    /// A view, or that of a whole texture.
    fn view(&self, id: u32) -> Result<Arc<res::TextureView>, Wrong> {
        match self.thing(id) {
            Some(Thing::View(v)) => Ok(v),
            Some(Thing::Texture(t) | Thing::External(t)) => Ok(t.create_view(&res::TextureViewDescriptor::default())),
            None => Err(None),
            _ => Err(format!("{id} is not a view").into()),
        }
    }

    // ---- cards and devices -----------------------------------------------

    /// Looks for a graphics card; the answer is told later.
    pub fn find(&self, ask: u32, power: &str, fallback: bool) {
        let (things, board) = (self.things.clone(), self.board.clone());
        let power_preference = match power {
            "low-power" => wgt::PowerPreference::LowPower,
            _ => wgt::PowerPreference::HighPerformance,
        };
        board.open.fetch_add(1, Ordering::AcqRel);
        std::thread::spawn(move || {
            let d = wgt::RequestAdapterOptions { power_preference, force_fallback_adapter: fallback, compatible_surface: None, apply_limit_buckets: false };
            let lock = one_at_a_time();
            let a = instance().request_adapter(&d, wgt::Backends::all()).ok();
            let a = a.map(|a| {
                let info = about(&a.get_info(), a.features(), &a.limits());
                (things.lock().unwrap_or_else(|e| e.into_inner()).add(0, Thing::Adapter(a)), info)
            });
            drop(lock);
            board.tell(News::Adapter(ask, a));
            board.open.fetch_sub(1, Ordering::AcqRel);
        });
    }
    /// Opens a card. Those who ask get to hear when it is lost.
    pub fn open(&self, ask: u32, adapter: u32, json: &str) -> Result<(), Wrong> {
        let (a, d): (_, shapes::Device) = (self.adapter(adapter)?, of_json(json)?);
        let (things, board) = (self.things.clone(), self.board.clone());
        board.open.fetch_add(1, Ordering::AcqRel);
        std::thread::spawn(move || {
            let mut features = a.features() & silent_features();
            for f in &d.features {
                if let Some((_, f)) = FEATURES.iter().find(|x| x.0 == f) {
                    features |= *f;
                }
            }
            features |= a.features() & wgt::Features::CORE_FEATURES_AND_LIMITS;
            let most = a.limits();
            let desc = wgt::DeviceDescriptor {
                label: label(d.label),
                required_features: features,
                // Those that pages do not know of are as the card has them.
                required_limits: wgt::Limits { max_immediate_size: d.limits.max_immediate_size.max(64).min(most.max_immediate_size), max_non_sampler_bindings: most.max_non_sampler_bindings, max_buffers_and_acceleration_structures_per_shader_stage: most.max_buffers_and_acceleration_structures_per_shader_stage, ..d.limits },
                ..Default::default()
            };
            let lock = one_at_a_time();
            let r = a.request_device(&desc).map(|(device, queue)| {
                let info = about(&device.adapter_info(), *device.features(), device.limits());
                let waits = Arc::new(AtomicUsize::new(0));
                let poke = watch(&device, waits.clone());
                let mut l = things.lock().unwrap_or_else(|e| e.into_inner());
                let id = l.next + 1;
                l.add(id, Thing::Device(Arc::new(Held { device: device.clone(), queue, poke, waits })));
                drop(l);
                let b = board.clone();
                device.on_uncaptured_error(Arc::new(move |e: Error| {
                    let (kind, text) = kind_of(&e);
                    b.tell(News::Error(id, kind, text));
                }));
                let b = board.clone();
                device.set_device_lost_closure(Box::new(move |why, text| b.tell(News::Lost(id, why == wgt::DeviceLostReason::Destroyed, text))));
                (id, id, info)
            });
            drop(lock);
            board.tell(News::Device(ask, r.map_err(|e| chain(&e))));
            board.open.fetch_sub(1, Ordering::AcqRel);
        });
        Ok(())
    }

    // ---- things ----------------------------------------------------------

    /// Makes what a method of a device makes, which is named `kind`.
    pub fn make(&mut self, kind: &str, on: u32, json: &str) -> Result<u32, Wrong> {
        if kind == "view" {
            let d: shapes::View = of_json(json)?;
            let t = self.texture(on)?;
            let one = |i: usize| match d.swizzle.as_bytes()[i] {
                b'0' => wgt::ComponentSwizzle::Zero,
                b'1' => wgt::ComponentSwizzle::One,
                b'r' => wgt::ComponentSwizzle::R,
                b'g' => wgt::ComponentSwizzle::G,
                b'b' => wgt::ComponentSwizzle::B,
                _ => wgt::ComponentSwizzle::A,
            };
            let swizzle = wgt::TextureComponentSwizzle { r: one(0), g: one(1), b: one(2), a: one(3) };
            let usage = (d.usage != 0).then(|| wgt::TextureUsages::from_bits_retain(d.usage));
            let d = res::TextureViewDescriptor { label: label(d.label), format: d.format, dimension: d.dimension, usage, range: d.range, swizzle };
            let v = match self.device_of(on) {
                Some(dev) => Self::forgiving(&dev.device, || t.create_view(&d)),
                None => t.create_view(&d),
            };
            return Ok(self.add(on, Thing::View(v)));
        }
        let held = self.device(on)?;
        let dev = &held.device;
        let t = match kind {
            "buffer" => {
                let d: shapes::Buffer = of_json(json)?;
                let usage = wgt::BufferUsages::from_bits_retain(wgt::BufferUsagesBits([d.usage, 0]));
                Thing::Buffer(dev.create_buffer(&wgt::BufferDescriptor { label: label(d.label), size: d.size, usage, mapped_at_creation: d.mapped_at_creation }))
            }
            "texture" => {
                let d: shapes::Texture = of_json(json)?;
                Thing::Texture(dev.create_texture(&wgt::TextureDescriptor {
                    label: label(d.label),
                    size: d.size,
                    mip_level_count: d.mip_level_count,
                    sample_count: d.sample_count,
                    dimension: d.dimension,
                    format: d.format,
                    usage: wgt::TextureUsages::from_bits_retain(d.usage),
                    view_formats: d.view_formats,
                    texture_binding_view_dimension: d.texture_binding_view_dimension,
                }))
            }
            "sampler" => {
                let d: shapes::Sampler = of_json(json)?;
                Thing::Sampler(dev.create_sampler(&res::SamplerDescriptor {
                    label: label(d.label),
                    address_modes: [d.address_mode_u, d.address_mode_v, d.address_mode_w],
                    mag_filter: d.mag_filter,
                    min_filter: d.min_filter,
                    mipmap_filter: d.mipmap_filter,
                    lod_min_clamp: d.lod_min_clamp,
                    lod_max_clamp: d.lod_max_clamp,
                    compare: d.compare,
                    anisotropy_clamp: d.max_anisotropy,
                    border_color: None,
                }))
            }
            "groupLayout" => {
                let d: shapes::GroupLayout = of_json(json)?;
                let entries: Vec<_> = d.entries.into_iter().map(layout_entry).collect();
                Thing::GroupLayout(dev.create_bind_group_layout(&bind::BindGroupLayoutDescriptor { label: label(d.label), entries: entries.into() }))
            }
            "pipelineLayout" => {
                let d: shapes::PipelineLayout = of_json(json)?;
                let l: Vec<_> = d.bind_group_layouts.into_iter().map(|l| l.map(|l| self.group_layout(l)).transpose()).collect::<Result<_, _>>()?;
                Thing::PipelineLayout(dev.create_pipeline_layout(&bind::PipelineLayoutDescriptor { label: label(d.label), bind_group_layouts: l.into(), immediate_size: d.immediate_size }))
            }
            "group" => {
                let d: shapes::Group = of_json(json)?;
                let mut entries = Vec::new();
                for e in d.entries {
                    let resource = match self.thing(e.id).ok_or(None)? {
                        Thing::Buffer(buffer) => bind::BindingResource::Buffer(bind::BufferBinding { buffer, offset: e.offset.unwrap_or(0), size: e.size }),
                        Thing::Sampler(s) => bind::BindingResource::Sampler(s),
                        _ => bind::BindingResource::TextureView(self.view(e.id)?),
                    };
                    entries.push(bind::BindGroupEntry { binding: e.binding, resource });
                }
                let d = bind::BindGroupDescriptor { label: label(d.label), layout: self.group_layout(d.layout)?, entries: entries.into() };
                Thing::Group(Self::forgiving(dev, || dev.create_bind_group(&d)))
            }
            "shader" => {
                let d: shapes::Shader = of_json(json)?;
                let desc = pipe::ShaderModuleDescriptor { label: label(d.label), runtime_checks: wgt::ShaderRuntimeChecks::checked() };
                warnings::listen();
                let s = dev.create_shader_module(&desc, pipe::ShaderModuleSource::Wgsl(plain_textures(d.code).into()));
                warnings::keep(&s);
                Thing::Shader(s)
            }
            "compute" => Thing::Compute(dev.create_compute_pipeline(self.compute(json)?)),
            "render" => Thing::Render(dev.create_render_pipeline(self.render(json)?)),
            "encoder" => {
                let d: shapes::Labelled = of_json(json)?;
                Thing::Encoder(dev.create_command_encoder(&wgt::CommandEncoderDescriptor { label: label(d.label) }))
            }
            "queries" => {
                let d: shapes::Queries = of_json(json)?;
                let ty = if d.r#type == "occlusion" { wgt::QueryType::Occlusion } else { wgt::QueryType::Timestamp };
                Thing::Queries(dev.create_query_set(&wgt::QuerySetDescriptor { label: label(d.label), ty, count: d.count }))
            }
            "bundles" => {
                let d: shapes::BundleEncoder = of_json(json)?;
                let e = dev.create_render_bundle_encoder(&cmd::RenderBundleEncoderDescriptor {
                    label: label(d.label),
                    color_formats: d.color_formats.into(),
                    depth_stencil: d.depth_stencil_format.map(|format| wgt::RenderBundleDepthStencil { format, depth_read_only: d.depth_read_only, stencil_read_only: d.stencil_read_only }),
                    sample_count: d.sample_count,
                    multiview: None,
                });
                return Ok(self.pass(on, Pass::Bundle(e)));
            }
            _ => return Err(format!("nothing makes a {kind}").into()),
        };
        Ok(self.add(on, t))
    }
    fn pass(&mut self, on: u32, p: Pass) -> u32 {
        let id = self.nothing();
        let of = self.things().all.get(&on).map_or(0, |x| x.0);
        self.passes.insert(id, (of, p));
        id
    }
    fn pass_of(&mut self, id: u32) -> Option<&mut Pass> {
        self.passes.get_mut(&id).map(|x| &mut x.1)
    }
    fn stage(&self, s: shapes::Stage) -> Result<pipe::ProgrammableStageDescriptor<'static>, Wrong> {
        Ok(pipe::ProgrammableStageDescriptor {
            module: self.shader(s.module)?,
            entry_point: s.entry_point.map(Cow::Owned),
            constants: s.constants.into_iter().collect(),
            zero_initialize_workgroup_memory: true,
        })
    }
    fn compute(&self, json: &str) -> Result<pipe::ComputePipelineDescriptor<'static>, Wrong> {
        let d: shapes::Compute = of_json(json)?;
        let layout = d.layout.map(|l| self.pipeline_layout(l)).transpose()?;
        Ok(pipe::ComputePipelineDescriptor { label: label(d.label), layout, stage: self.stage(d.compute)?, cache: None })
    }
    fn render(&self, json: &str) -> Result<pipe::ResolvedGeneralRenderPipelineDescriptor<'static>, Wrong> {
        let d: shapes::Render = of_json(json)?;
        let layout = d.layout.map(|l| self.pipeline_layout(l)).transpose()?;
        let fragment = match d.fragment {
            Some(f) => Some(pipe::FragmentState {
                stage: self.stage(f.stage)?,
                targets: f.targets.into_iter().map(|t| t.map(|t| wgt::ColorTargetState { format: t.format, blend: t.blend, write_mask: wgt::ColorWrites::from_bits_retain(t.write_mask) })).collect(),
            }),
            None => None,
        };
        Ok(pipe::RenderPipelineDescriptor {
            label: label(d.label),
            layout,
            vertex: pipe::VertexState { stage: self.stage(d.vertex.stage)?, buffers: d.vertex.buffers.into() },
            primitive: d.primitive,
            depth_stencil: d.depth_stencil.map(|d| wgt::DepthStencilState {
                format: d.format,
                depth_write_enabled: d.depth_write_enabled,
                depth_compare: d.depth_compare,
                stencil: wgt::StencilState { front: d.stencil_front, back: d.stencil_back, read_mask: d.stencil_read_mask, write_mask: d.stencil_write_mask },
                bias: wgt::DepthBiasState { constant: d.depth_bias, slope_scale: d.depth_bias_slope_scale, clamp: d.depth_bias_clamp },
            }),
            multisample: d.multisample,
            fragment,
            multiview_mask: None,
            cache: None,
        }
        .into())
    }
    /// Makes a pipeline on another thread, as compiling can take long.
    pub fn make_later(&self, ask: u32, kind: &str, on: u32, json: &str) -> Result<(), Wrong> {
        let Ok(held) = self.device(on) else {
            // Those of lost devices seem to work.
            self.board.tell(News::Pipeline(ask, Ok(self.nothing())));
            return Ok(());
        };
        let (things, board) = (self.things.clone(), self.board.clone());
        let done = move |r: Result<Thing, pipe::CreatePipelineError>| {
            board.tell(News::Pipeline(ask, r.map(|t| things.lock().unwrap_or_else(|e| e.into_inner()).add(on, t)).map_err(|e| (e.webgpu_error_type() != ErrorType::Internal, chain(&e)))));
            board.open.fetch_sub(1, Ordering::AcqRel);
        };
        let go: Box<dyn FnOnce() + Send> = if kind == "compute" {
            let d = self.compute(json)?;
            Box::new(move || done(held.device.create_compute_pipeline_or_error(d).map(Thing::Compute)))
        } else {
            let d = self.render(json)?;
            Box::new(move || done(held.device.create_render_pipeline_or_error(d).map(Thing::Render)))
        };
        self.board.open.fetch_add(1, Ordering::AcqRel);
        std::thread::Builder::new().stack_size(16 << 20).spawn(go).map_err(|e| e.to_string())?;
        Ok(())
    }
    /// The layout that a pipeline has at a place.
    pub fn layout_of(&self, pipeline: u32, index: u32) -> Result<u32, Wrong> {
        let l = match self.thing(pipeline) {
            Some(Thing::Compute(p)) => p.get_bind_group_layout(index),
            Some(Thing::Render(p)) => p.get_bind_group_layout(index),
            None => return Err(None),
            _ => return Err(Some("not a pipeline".into())),
        };
        Ok(self.add(pipeline, Thing::GroupLayout(l)))
    }
    /// What the compiler says about a shader: kind, line, column, offset,
    /// length and text of each message.
    pub fn messages(&self, shader: u32) -> Result<Vec<(&'static str, [u32; 4], String)>, Wrong> {
        let s = self.shader(shader)?;
        let kind = |t| match t {
            wgt::CompilationMessageType::Error => "error",
            wgt::CompilationMessageType::Warning => "warning",
            wgt::CompilationMessageType::Info => "info",
        };
        let warned = warnings::of(&s).into_iter().map(|w| ("warning", [0; 4], w));
        Ok(s.compilation_info().messages.iter().map(|m| (kind(m.message_type), m.location.map_or([0; 4], |l| [l.line_number, l.line_position, l.offset, l.length]), m.message.clone())).chain(warned).collect())
    }
    pub fn destroy(&mut self, id: u32) {
        match self.thing(id) {
            Some(Thing::Buffer(b)) => b.destroy(),
            Some(Thing::Texture(t)) => t.destroy(),
            Some(Thing::Queries(q)) => q.destroy(),
            Some(Thing::External(t)) => t.destroy(),
            Some(Thing::Device(d)) => {
                d.device.destroy();
                // Those who wait for it still hear that it ends.
                let device = d.device.clone();
                std::thread::spawn(move || {
                    let _ = device.poll(wgt::PollType::Wait { submission_index: None, timeout: Some(Duration::from_secs(10)) });
                    let _lock = one_at_a_time();
                    drop(device);
                });
                // Nothing of it can be used any more, and the card may need the
                // memory.
                self.passes.retain(|_, x| x.0 != id);
                let gone: Vec<_> = {
                    let mut l = self.things();
                    let ids: Vec<u32> = l.all.iter().filter(|x| x.1 .0 == id).map(|x| *x.0).collect();
                    ids.iter().filter_map(|i| l.all.remove(i)).collect()
                };
                let _lock = one_at_a_time();
                drop(gone);
            }
            _ => {}
        }
    }
    /// Does something that fails with what was destroyed, though nobody should
    /// hear of that until it is used.
    fn forgiving<T>(d: &Device, f: impl FnOnce() -> T) -> T {
        d.push_error_scope(ErrorFilter::Validation);
        let out = f();
        if let Ok(Some(e)) = d.pop_error_scope() {
            let (_, text) = kind_of(&e);
            if !text.contains("has been destroyed") {
                d.handle_error_nolabel(Refused(text), "");
            }
        }
        out
    }

    // ---- errors ----------------------------------------------------------

    /// Has a device tell of something that is wrong.
    pub fn complain(&self, device: u32, text: String) -> Result<(), Wrong> {
        self.device(device)?.device.handle_error_nolabel(Refused(text), "");
        Ok(())
    }
    pub fn push_scope(&self, device: u32, filter: &str) -> Result<(), Wrong> {
        self.device(device)?.device.push_error_scope(match filter {
            "validation" => ErrorFilter::Validation,
            "internal" => ErrorFilter::Internal,
            _ => ErrorFilter::OutOfMemory,
        });
        Ok(())
    }
    /// What the innermost scope caught. Fails if there is none.
    pub fn pop_scope(&self, device: u32) -> Result<Option<(&'static str, String)>, Wrong> {
        self.device(device)?.device.pop_error_scope().map(|e| e.as_ref().map(kind_of)).map_err(|e| Some(e.to_string()))
    }

    // ---- memory ----------------------------------------------------------

    fn wait_for(&self, d: &Arc<Held>, ask: u32) -> impl Fn(Result<(), String>) + Send + 'static {
        let (board, waits) = (self.board.clone(), d.waits.clone());
        board.open.fetch_add(1, Ordering::AcqRel);
        waits.fetch_add(1, Ordering::AcqRel);
        move |r| {
            waits.fetch_sub(1, Ordering::AcqRel);
            board.tell(News::Done(ask, r));
            board.open.fetch_sub(1, Ordering::AcqRel);
        }
    }
    pub fn map(&self, ask: u32, device: u32, buffer: u32, mode: u32, offset: u64, size: Option<u64>) -> Result<(), Wrong> {
        let (Ok(d), Ok(b)) = (self.device(device), self.buffer(buffer)) else {
            self.board.tell(News::Done(ask, Err("The device is lost.".into())));
            return Ok(());
        };
        let done = self.wait_for(&d, ask);
        b.map_async(res::MapModeFlags::from_bits_retain(mode), offset, size, Some(Box::new(move |r| done(r.map(|_| ()).map_err(|e| chain(&e))))));
        let _ = d.poke.send(());
        Ok(())
    }
    /// The bytes of a part of a mapped buffer.
    pub fn mapped(&self, buffer: u32, offset: u64, size: Option<u64>) -> Result<Vec<u8>, Wrong> {
        let m = self.buffer(buffer)?.get_mapped_range(offset, size).map_err(|e| chain(&e))?;
        // Safety: the range is mapped as long as `m` is there.
        Ok(unsafe { std::slice::from_raw_parts(m.ptr().as_ptr(), m.len() as usize) }.to_vec())
    }
    /// Puts bytes into a buffer that is mapped for writing.
    pub fn put_mapped(&self, buffer: u32, offset: u64, data: &[u8]) -> Result<(), Wrong> {
        let m = self.buffer(buffer)?.get_mapped_range(offset, Some(data.len() as u64)).map_err(|e| chain(&e))?;
        // Safety: as above, and nobody else has it.
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), m.ptr().as_ptr(), data.len().min(m.len() as usize)) };
        Ok(())
    }
    pub fn unmap(&self, buffer: u32) -> Result<(), Wrong> {
        self.buffer(buffer)?.unmap();
        Ok(())
    }

    // ---- the queue -------------------------------------------------------

    pub fn submit(&self, device: u32, l: &[u32]) -> Result<(), Wrong> {
        let d = self.device(device)?;
        let l: Vec<_> = l.iter().map(|c| self.commands(*c)).collect::<Result<_, _>>()?;
        d.queue.submit(&l);
        // Memory that is no longer needed is given back now and then.
        let _ = d.device.poll(wgt::PollType::Poll);
        Ok(())
    }
    pub fn when_done(&self, ask: u32, device: u32) -> Result<(), Wrong> {
        let Ok(d) = self.device(device) else {
            self.board.tell(News::Done(ask, Ok(())));
            return Ok(());
        };
        let done = self.wait_for(&d, ask);
        d.queue.on_submitted_work_done(Box::new(move || done(Ok(()))));
        let _ = d.poke.send(());
        Ok(())
    }
    pub fn write_buffer(&self, device: u32, buffer: u32, offset: u64, data: &[u8]) -> Result<(), Wrong> {
        self.device(device)?.queue.write_buffer(self.buffer(buffer)?, offset, data);
        Ok(())
    }
    fn place(&self, p: shapes::TexturePlace) -> Result<wgt::TexelCopyTextureInfo<Arc<res::Texture>>, Wrong> {
        Ok(wgt::TexelCopyTextureInfo { texture: self.texture(p.texture)?, mip_level: p.mip_level, origin: p.origin, aspect: p.aspect })
    }
    fn buffer_place(&self, p: shapes::BufferPlace) -> Result<wgt::TexelCopyBufferInfo<Arc<res::Buffer>>, Wrong> {
        let layout = wgt::TexelCopyBufferLayout { offset: p.offset, bytes_per_row: p.bytes_per_row, rows_per_image: p.rows_per_image };
        Ok(wgt::TexelCopyBufferInfo { buffer: self.buffer(p.buffer)?, layout })
    }
    /// `json` is where to, how the bytes lie, and how large it is.
    pub fn write_texture(&self, device: u32, json: &str, data: &[u8]) -> Result<(), Wrong> {
        let (to, layout, size): (shapes::TexturePlace, shapes::BufferPlace, wgt::Extent3d) = of_json(json)?;
        let layout = wgt::TexelCopyBufferLayout { offset: layout.offset, bytes_per_row: layout.bytes_per_row, rows_per_image: layout.rows_per_image };
        self.device(device)?.queue.write_texture(self.place(to)?, data, &layout, &size);
        Ok(())
    }

    // ---- commands --------------------------------------------------------

    /// A command of an encoder that only has numbers.
    pub fn encode(&mut self, op: &str, on: u32, a: &[f64]) -> Result<(), Wrong> {
        let e = self.encoder(on)?;
        let (id, n, some) = (|i: usize| a[i] as u32, |i: usize| a[i] as u64, |i: usize| (a[i] >= 0.0).then_some(a[i] as u64));
        match op {
            "copy" => e.copy_buffer_to_buffer(self.buffer(id(0))?, n(1), self.buffer(id(2))?, n(3), some(4)),
            "clear" => e.clear_buffer(self.buffer(id(0))?, n(1), some(2)),
            "resolve" => e.resolve_query_set(self.queries(id(0))?, id(1), id(2), self.buffer(id(3))?, n(4)),
            _ => return Err(format!("no command {op}").into()),
        }
        Ok(())
    }
    /// Copies from or to textures.
    pub fn copy(&mut self, op: &str, on: u32, json: &str) -> Result<(), Wrong> {
        let e = self.encoder(on)?;
        match op {
            "in" => {
                let (from, to, size): (shapes::BufferPlace, shapes::TexturePlace, wgt::Extent3d) = of_json(json)?;
                e.copy_buffer_to_texture(&self.buffer_place(from)?, &self.place(to)?, &size);
            }
            "out" => {
                let (from, to, size): (shapes::TexturePlace, shapes::BufferPlace, wgt::Extent3d) = of_json(json)?;
                e.copy_texture_to_buffer(&self.place(from)?, &self.buffer_place(to)?, &size);
            }
            _ => {
                let (from, to, size): (shapes::TexturePlace, shapes::TexturePlace, wgt::Extent3d) = of_json(json)?;
                e.copy_texture_to_texture(&self.place(from)?, &self.place(to)?, &size);
            }
        }
        Ok(())
    }
    /// Marks for those who look for faults: `None` ends a group.
    pub fn mark(&mut self, on: u32, text: Option<&str>, group: bool) -> Result<(), Wrong> {
        if let Some(p) = self.pass_of(on) {
            match (p, text) {
                (Pass::Compute(p), Some(t)) if group => p.push_debug_group(t, 0),
                (Pass::Compute(p), Some(t)) => p.insert_debug_marker(t, 0),
                (Pass::Compute(p), None) => p.pop_debug_group(),
                (Pass::Render(p), Some(t)) if group => p.push_debug_group(t, 0),
                (Pass::Render(p), Some(t)) => p.insert_debug_marker(t, 0),
                (Pass::Render(p), None) => p.pop_debug_group(),
                (Pass::Bundle(p), Some(t)) if group => p.push_debug_group(t),
                (Pass::Bundle(p), Some(t)) => p.insert_debug_marker(t),
                (Pass::Bundle(p), None) => p.pop_debug_group(),
            }
            return Ok(());
        }
        let e = self.encoder(on)?;
        match text {
            Some(t) if group => e.push_debug_group(t),
            Some(t) => e.insert_debug_marker(t),
            None => e.pop_debug_group(),
        }
        Ok(())
    }
    fn times(&self, t: Option<shapes::Times>) -> Result<Option<cmd::PassTimestampWrites>, Wrong> {
        let Some(t) = t else { return Ok(None) };
        Ok(Some(cmd::PassTimestampWrites { query_set: self.queries(t.query_set)?, beginning_of_pass_write_index: t.beginning_of_pass_write_index, end_of_pass_write_index: t.end_of_pass_write_index }))
    }
    pub fn begin_compute(&mut self, on: u32, json: &str) -> Result<u32, Wrong> {
        let d: shapes::ComputePass = of_json(json)?;
        let p = self.encoder(on)?.begin_compute_pass(&cmd::ComputePassDescriptor { label: label(d.label), timestamp_writes: self.times(d.timestamp_writes)? });
        Ok(self.pass(on, Pass::Compute(p)))
    }
    pub fn begin_render(&mut self, on: u32, json: &str) -> Result<u32, Wrong> {
        let d: shapes::RenderPass = of_json(json)?;
        let mut colors = Vec::new();
        for c in d.color_attachments {
            colors.push(match c {
                Some(c) => Some(cmd::RenderPassColorAttachment {
                    view: self.view(c.view)?,
                    depth_slice: c.depth_slice,
                    resolve_target: c.resolve_target.map(|t| self.view(t)).transpose()?,
                    load_op: if c.load_op == "clear" { wgt::LoadOp::Clear(c.clear_value.unwrap_or_default()) } else { wgt::LoadOp::Load },
                    store_op: c.store_op,
                }),
                None => None,
            });
        }
        fn load<V>(op: Option<String>, v: V) -> Option<wgt::LoadOp<Option<V>>> {
            op.map(|o| if o == "clear" { wgt::LoadOp::Clear(Some(v)) } else { wgt::LoadOp::Load })
        }
        let depth_stencil_attachment = match d.depth_stencil_attachment {
            Some(p) => Some(cmd::RenderPassDepthStencilAttachment {
                view: self.view(p.view)?,
                depth: cmd::PassChannel {
                    load_op: match p.depth_clear_value {
                        Some(v) => load(p.depth_load_op, v),
                        None => p.depth_load_op.map(|o| if o == "clear" { wgt::LoadOp::Clear(None) } else { wgt::LoadOp::Load }),
                    },
                    store_op: p.depth_store_op,
                    read_only: p.depth_read_only,
                },
                stencil: cmd::PassChannel { load_op: load(p.stencil_load_op, p.stencil_clear_value), store_op: p.stencil_store_op, read_only: p.stencil_read_only },
            }),
            None => None,
        };
        let mut p = self.encoder(on)?.begin_render_pass(cmd::ResolvedRenderPassDescriptor {
            label: label(d.label),
            color_attachments: colors.into(),
            depth_stencil_attachment,
            timestamp_writes: self.times(d.timestamp_writes)?,
            occlusion_query_set: d.occlusion_query_set.map(|q| self.queries(q)).transpose()?,
            multiview_mask: None,
        });
        // This is what it is until the page says something else.
        p.set_blend_constant(wgt::Color::TRANSPARENT);
        Ok(self.pass(on, Pass::Render(p)))
    }
    pub fn finish(&mut self, on: u32, json: &str) -> Result<u32, Wrong> {
        let d: shapes::Labelled = of_json(json)?;
        let d_of = self.passes.get(&on).map_or(0, |x| x.0);
        if let Some(Pass::Bundle(b)) = self.pass_of(on) {
            let b = b.finish(&wgt::RenderBundleDescriptor { label: label(d.label) });
            return Ok(self.add(d_of, Thing::Bundle(b)));
        }
        let c = self.encoder(on)?.finish(&wgt::CommandBufferDescriptor { label: label(d.label) });
        Ok(self.add(on, Thing::Commands(c)))
    }
    pub fn end(&mut self, on: u32) {
        match self.pass_of(on) {
            Some(Pass::Compute(p)) => p.end(),
            Some(Pass::Render(p)) => p.end(),
            _ => {}
        }
    }
    pub fn set_group(&mut self, on: u32, index: u32, group: Option<u32>, offsets: &[u32]) -> Result<(), Wrong> {
        let g = match group.map(|g| self.thing(g)) {
            Some(Some(Thing::Group(g))) => Some(g),
            None => None,
            Some(None) => return Err(None),
            _ => return Err(Some("not a bind group".into())),
        };
        match self.pass_of(on) {
            Some(Pass::Compute(p)) => p.set_bind_group(index, g, offsets),
            Some(Pass::Render(p)) => p.set_bind_group(index, g, offsets),
            Some(Pass::Bundle(p)) => p.set_bind_group(index, g, offsets),
            None => {}
        }
        Ok(())
    }
    pub fn set_immediates(&mut self, on: u32, offset: u32, data: &[u8]) {
        match self.pass_of(on) {
            Some(Pass::Compute(p)) => p.set_immediates(offset, data),
            Some(Pass::Render(p)) => p.set_immediates(offset, data),
            Some(Pass::Bundle(p)) => p.set_immediates(offset, data),
            None => {}
        }
    }
    pub fn run_bundles(&mut self, on: u32, l: &[u32]) -> Result<(), Wrong> {
        let mut out = Vec::new();
        for b in l {
            let Some(Thing::Bundle(b)) = self.thing(*b) else { return Err(None) };
            out.push(b);
        }
        if let Some(Pass::Render(p)) = self.pass_of(on) {
            p.execute_bundles(&out);
        }
        Ok(())
    }
    /// A command within a pass that only has numbers. They are in the order
    /// that the methods have them; negative sizes were not given.
    pub fn draw(&mut self, on: u32, op: Op, a: [f64; 6]) -> Result<(), Wrong> {
        let (id, n, some) = (|i: usize| a[i] as u32, |i: usize| a[i] as u64, |i: usize| (a[i] >= 0.0).then_some(a[i] as u64));
        let thing = match op {
            Op::Pipeline | Op::Vertices | Op::Indices | Op::Indirect | Op::IndexedIndirect => {
                let at = if op == Op::Vertices { 1 } else { 0 };
                if a[at] == 0.0 { None } else { self.thing(a[at] as u32) }
            }
            _ => None,
        };
        let buffer = match &thing {
            Some(Thing::Buffer(b)) => Some(b.clone()),
            _ => None,
        };
        let need = || buffer.clone().ok_or_else(|| Wrong::None);
        let format = if a[1] == 0.0 { wgt::IndexFormat::Uint16 } else { wgt::IndexFormat::Uint32 };
        match (self.pass_of(on), op) {
            (Some(Pass::Compute(p)), Op::Pipeline) => {
                let Some(Thing::Compute(t)) = thing else { return Err(None) };
                p.set_pipeline(t);
            }
            (Some(Pass::Compute(p)), Op::Draw) => p.dispatch_workgroups(id(0), id(1), id(2)),
            (Some(Pass::Compute(p)), Op::Indirect) => p.dispatch_workgroups_indirect(need()?, n(1)),
            (Some(Pass::Render(p)), Op::Pipeline) => {
                let Some(Thing::Render(t)) = thing else { return Err(None) };
                p.set_pipeline(t);
            }
            (Some(Pass::Render(p)), Op::Vertices) => p.set_vertex_buffer(id(0), buffer, n(2), some(3)),
            (Some(Pass::Render(p)), Op::Indices) => p.set_index_buffer(need()?, format, n(2), some(3)),
            (Some(Pass::Render(p)), Op::Draw) => p.draw(id(0), id(1), id(2), id(3)),
            (Some(Pass::Render(p)), Op::Indexed) => p.draw_indexed(id(0), id(1), id(2), a[3] as i32, id(4)),
            (Some(Pass::Render(p)), Op::Indirect) => p.draw_indirect(need()?, n(1)),
            (Some(Pass::Render(p)), Op::IndexedIndirect) => p.draw_indexed_indirect(need()?, n(1)),
            (Some(Pass::Render(p)), Op::Viewport) => p.set_viewport(a[0] as f32, a[1] as f32, a[2] as f32, a[3] as f32, a[4] as f32, a[5] as f32),
            (Some(Pass::Render(p)), Op::Scissor) => p.set_scissor_rect(id(0), id(1), id(2), id(3)),
            (Some(Pass::Render(p)), Op::Blend) => p.set_blend_constant(wgt::Color { r: a[0], g: a[1], b: a[2], a: a[3] }),
            (Some(Pass::Render(p)), Op::Stencil) => p.set_stencil_reference(id(0)),
            (Some(Pass::Render(p)), Op::Query) => p.begin_occlusion_query(id(0)),
            (Some(Pass::Render(p)), Op::EndQuery) => p.end_occlusion_query(),
            (Some(Pass::Bundle(p)), Op::Pipeline) => {
                let Some(Thing::Render(t)) = thing else { return Err(None) };
                p.set_pipeline(t);
            }
            (Some(Pass::Bundle(p)), Op::Vertices) => p.set_vertex_buffer(id(0), buffer, n(2), some(3)),
            (Some(Pass::Bundle(p)), Op::Indices) => p.set_index_buffer(need()?, format, n(2), some(3)),
            (Some(Pass::Bundle(p)), Op::Draw) => p.draw(id(0), id(1), id(2), id(3)),
            (Some(Pass::Bundle(p)), Op::Indexed) => p.draw_indexed(id(0), id(1), id(2), a[3] as i32, id(4)),
            (Some(Pass::Bundle(p)), Op::Indirect) => p.draw_indirect(need()?, n(1)),
            (Some(Pass::Bundle(p)), Op::IndexedIndirect) => p.draw_indexed_indirect(need()?, n(1)),
            (None, _) => return Err(None),
            _ => return Err(format!("no {op:?} here").into()),
        }
        Ok(())
    }
}

/// The commands that [`Gpu::draw`] takes. The boot code has their numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Pipeline,
    Vertices,
    Indices,
    /// Also for dispatching work.
    Draw,
    Indexed,
    Indirect,
    IndexedIndirect,
    Viewport,
    Scissor,
    Blend,
    Stencil,
    Query,
    EndQuery,
}
impl Op {
    pub fn of(n: u32) -> Option<Op> {
        use Op::*;
        [Pipeline, Vertices, Indices, Draw, Indexed, Indirect, IndexedIndirect, Viewport, Scissor, Blend, Stencil, Query, EndQuery].get(n as usize).copied()
    }
}

/// Parts of the shading language that came later, by their names.
pub fn language() -> Vec<&'static str> {
    naga::front::wgsl::ImplementedLanguageExtension::VARIANTS.iter().map(|e| e.to_ident()).collect()
}
/// The limits of devices that ask for nothing, as JSON.
pub fn usual_limits() -> String {
    serde_json::to_string(&wgt::Limits { max_immediate_size: 64, ..Default::default() }).unwrap_or_default()
}

/// What pages may know about a card or device, as JSON.
fn about(i: &wgt::AdapterInfo, f: wgt::Features, l: &wgt::Limits) -> String {
    let vendor = match i.vendor {
        0x10DE => "nvidia",
        0x1002 | 0x1022 => "amd",
        0x8086 => "intel",
        0x5143 => "qualcomm",
        0x1414 => "microsoft",
        0x13B5 => "arm",
        0x106B => "apple",
        _ => "",
    };
    // Cards that can do nearly everything say so with numbers that no page is
    // ready for. Others are only exact in scripts up to a size.
    let few = |n: u32, most: u32| n.min(most);
    let l = wgt::Limits { max_buffer_size: l.max_buffer_size.min((1 << 53) - 1), max_storage_buffer_binding_size: l.max_storage_buffer_binding_size.min((1 << 53) - 1), max_samplers_per_shader_stage: few(l.max_samplers_per_shader_stage, 16),
        max_sampled_textures_per_shader_stage: few(l.max_sampled_textures_per_shader_stage, 48),
        max_storage_buffers_per_shader_stage: few(l.max_storage_buffers_per_shader_stage, 16),
        max_storage_buffers_in_vertex_stage: few(l.max_storage_buffers_in_vertex_stage, 16),
        max_storage_buffers_in_fragment_stage: few(l.max_storage_buffers_in_fragment_stage, 16),
        max_storage_textures_per_shader_stage: few(l.max_storage_textures_per_shader_stage, 8),
        max_storage_textures_in_vertex_stage: few(l.max_storage_textures_in_vertex_stage, 8),
        max_storage_textures_in_fragment_stage: few(l.max_storage_textures_in_fragment_stage, 8),
        max_uniform_buffers_per_shader_stage: few(l.max_uniform_buffers_per_shader_stage, 16),
        max_bindings_per_bind_group: few(l.max_bindings_per_bind_group, 1000),
        max_dynamic_uniform_buffers_per_pipeline_layout: few(l.max_dynamic_uniform_buffers_per_pipeline_layout, 16),
        max_dynamic_storage_buffers_per_pipeline_layout: few(l.max_dynamic_storage_buffers_per_pipeline_layout, 16),
        ..l.clone()
    };
    let features: Vec<&str> = FEATURES.iter().filter(|x| f.contains(x.1)).map(|x| x.0).collect();
    serde_json::json!({
        "vendor": vendor,
        "fallback": i.device_type == wgt::DeviceType::Cpu,
        "groups": [i.subgroup_min_size, i.subgroup_max_size],
        "features": features,
        "limits": l,
    })
    .to_string()
}

/// Has a shader see pictures of videos as ordinary textures: only some systems
/// know textures of that kind, and the pictures are RGBA by then anyway.
fn plain_textures(code: String) -> String {
    const KIND: &str = "texture_external";
    if !code.contains(KIND) {
        return code;
    }
    let word = |c: char| c.is_alphanumeric() || c == '_';
    // Those that are loaded from need to have a level given.
    let mut names = Vec::new();
    for (i, _) in code.match_indices(KIND) {
        if let Some(before) = code[..i].trim_end().strip_suffix(':') {
            let before = before.trim_end();
            names.push(before.rsplit(|c| !word(c)).next().unwrap_or("").to_string());
        }
    }
    let (mut out, mut rest) = (String::with_capacity(code.len() + 64), &*code);
    while let Some(i) = rest.find("textureLoad") {
        let (head, tail) = rest.split_at(i + "textureLoad".len());
        out.push_str(head);
        rest = tail;
        let Some(open) = tail.trim_start().strip_prefix('(') else { continue };
        let name: String = open.trim_start().chars().take_while(|c| word(*c)).collect();
        if !names.contains(&name) {
            continue;
        }
        let mut deep = 0;
        let end = open.char_indices().find(|(_, c)| {
            deep += match c {
                '(' | '[' => 1,
                ')' | ']' => -1,
                _ => 0,
            };
            deep < 0
        });
        if let Some((end, _)) = end {
            let at = tail.len() - open.len() + end;
            out.push_str(&tail[..at]);
            out.push_str(", 0");
            rest = &tail[at..];
        }
    }
    out.push_str(rest);
    out.replace(KIND, "texture_2d<f32>")
}
#[test]
fn external_textures() {
    let s = "var a: texture_external; fn f(b : texture_external) { textureLoad(b, vec2(g(1), 2)); textureLoad(c, x); textureLoad(a,p) }";
    assert_eq!(plain_textures(s.into()), "var a: texture_2d<f32>; fn f(b : texture_2d<f32>) { textureLoad(b, vec2(g(1), 2), 0); textureLoad(c, x); textureLoad(a,p, 0) }");
}

fn layout_entry(e: shapes::LayoutEntry) -> bind::BindGroupLayoutEntry {
    bind::BindGroupLayoutEntry {
        binding: e.binding,
        visibility: wgt::ShaderStages::from_bits_retain(wgt::ShaderStagesBits([e.visibility, 0])),
        buffer: e.buffer.map(|b| bind::BufferBindingLayout {
            ty: match &*b.r#type {
                "uniform" => wgt::BufferBindingType::Uniform,
                k => wgt::BufferBindingType::Storage { read_only: k == "read-only-storage" },
            },
            has_dynamic_offset: b.has_dynamic_offset,
            min_binding_size: wgt::BufferSize::new(b.min_binding_size),
        }),
        sampler: e.sampler.map(|s| bind::SamplerBindingLayout { ty: s.r#type }),
        // See `plain_textures`.
        texture: e.external_texture.as_ref().map(|_| bind::TextureBindingLayout { sample_type: wgt::TextureSampleType::Float { filterable: true }, view_dimension: wgt::TextureViewDimension::D2, multisampled: false }).or_else(|| e.texture.map(|t| bind::TextureBindingLayout {
            sample_type: match &*t.sample_type {
                "float" => wgt::TextureSampleType::Float { filterable: true },
                "unfilterable-float" => wgt::TextureSampleType::Float { filterable: false },
                "depth" => wgt::TextureSampleType::Depth,
                "sint" => wgt::TextureSampleType::Sint,
                _ => wgt::TextureSampleType::Uint,
            },
            view_dimension: t.view_dimension,
            multisampled: t.multisampled,
        })),
        storage_texture: e.storage_texture.map(|s| bind::StorageTextureBindingLayout { access: s.access, format: s.format, view_dimension: s.view_dimension }),
        external_texture: None,
        acceleration_structure: None,
        count: None,
    }
}
