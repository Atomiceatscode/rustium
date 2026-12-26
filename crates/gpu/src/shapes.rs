//! What the boot code (`gpu.js`) says about things to make: the dictionaries of
//! the WebGPU specification as JSON, with numbers in place of objects.

use serde::Deserialize;
use std::collections::HashMap;
use wgpu_core::pipeline::VertexBufferLayout;
use wgpu_types as wgt;

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Device {
    pub label: String,
    pub features: Vec<String>,
    pub limits: wgt::Limits,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Buffer {
    pub label: String,
    pub size: u64,
    pub usage: u32,
    pub mapped_at_creation: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Texture {
    pub label: String,
    pub size: wgt::Extent3d,
    pub mip_level_count: u32,
    pub sample_count: u32,
    pub dimension: wgt::TextureDimension,
    pub format: wgt::TextureFormat,
    pub usage: u32,
    pub view_formats: Vec<wgt::TextureFormat>,
    pub texture_binding_view_dimension: Option<wgt::TextureViewDimension>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub label: String,
    pub texture: u32,
    pub format: Option<wgt::TextureFormat>,
    pub dimension: Option<wgt::TextureViewDimension>,
    pub usage: u32,
    #[serde(flatten)]
    pub range: wgt::ImageSubresourceRange,
    pub swizzle: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sampler {
    pub label: String,
    pub address_mode_u: wgt::AddressMode,
    pub address_mode_v: wgt::AddressMode,
    pub address_mode_w: wgt::AddressMode,
    pub mag_filter: wgt::FilterMode,
    pub min_filter: wgt::FilterMode,
    pub mipmap_filter: wgt::MipmapFilterMode,
    pub lod_min_clamp: f32,
    pub lod_max_clamp: f32,
    pub compare: Option<wgt::CompareFunction>,
    pub max_anisotropy: u16,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BufferLayout {
    pub r#type: String,
    pub has_dynamic_offset: bool,
    pub min_binding_size: u64,
}
#[derive(Deserialize)]
pub struct SamplerLayout {
    pub r#type: wgt::SamplerBindingType,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextureLayout {
    pub sample_type: String,
    pub view_dimension: wgt::TextureViewDimension,
    pub multisampled: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageLayout {
    pub access: wgt::StorageTextureAccess,
    pub format: wgt::TextureFormat,
    pub view_dimension: wgt::TextureViewDimension,
}
#[derive(Deserialize)]
pub struct Nothing {}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutEntry {
    pub binding: u32,
    pub visibility: u32,
    pub buffer: Option<BufferLayout>,
    pub sampler: Option<SamplerLayout>,
    pub texture: Option<TextureLayout>,
    pub storage_texture: Option<StorageLayout>,
    pub external_texture: Option<Nothing>,
}
#[derive(Deserialize)]
pub struct GroupLayout {
    pub label: String,
    pub entries: Vec<LayoutEntry>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineLayout {
    pub label: String,
    pub bind_group_layouts: Vec<Option<u32>>,
    pub immediate_size: u32,
}
/// What a binding is: a buffer with where it begins and its size, or something
/// else that `id` says all about.
#[derive(Deserialize)]
pub struct GroupEntry {
    pub binding: u32,
    pub id: u32,
    pub offset: Option<u64>,
    pub size: Option<u64>,
}
#[derive(Deserialize)]
pub struct Group {
    pub label: String,
    pub layout: u32,
    pub entries: Vec<GroupEntry>,
}
#[derive(Deserialize)]
pub struct Shader {
    pub label: String,
    pub code: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stage {
    pub module: u32,
    pub entry_point: Option<String>,
    pub constants: HashMap<String, f64>,
}
#[derive(Deserialize)]
pub struct Compute {
    pub label: String,
    pub layout: Option<u32>,
    pub compute: Stage,
}
#[derive(Deserialize)]
pub struct Vertex {
    #[serde(flatten)]
    pub stage: Stage,
    pub buffers: Vec<Option<VertexBufferLayout<'static>>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub format: wgt::TextureFormat,
    pub blend: Option<wgt::BlendState>,
    pub write_mask: u32,
}
#[derive(Deserialize)]
pub struct Fragment {
    #[serde(flatten)]
    pub stage: Stage,
    pub targets: Vec<Option<Target>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DepthStencil {
    pub format: wgt::TextureFormat,
    pub depth_write_enabled: Option<bool>,
    pub depth_compare: Option<wgt::CompareFunction>,
    pub stencil_front: wgt::StencilFaceState,
    pub stencil_back: wgt::StencilFaceState,
    pub stencil_read_mask: u32,
    pub stencil_write_mask: u32,
    pub depth_bias: i32,
    pub depth_bias_slope_scale: f32,
    pub depth_bias_clamp: f32,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Render {
    pub label: String,
    pub layout: Option<u32>,
    pub vertex: Vertex,
    pub primitive: wgt::PrimitiveState,
    pub depth_stencil: Option<DepthStencil>,
    pub multisample: wgt::MultisampleState,
    pub fragment: Option<Fragment>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Queries {
    pub label: String,
    pub r#type: String,
    pub count: u32,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleEncoder {
    pub label: String,
    pub color_formats: Vec<Option<wgt::TextureFormat>>,
    pub depth_stencil_format: Option<wgt::TextureFormat>,
    pub sample_count: u32,
    pub depth_read_only: bool,
    pub stencil_read_only: bool,
}
#[derive(Deserialize)]
pub struct Labelled {
    pub label: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Times {
    pub query_set: u32,
    pub beginning_of_pass_write_index: Option<u32>,
    pub end_of_pass_write_index: Option<u32>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputePass {
    pub label: String,
    pub timestamp_writes: Option<Times>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorPart {
    pub view: u32,
    pub depth_slice: Option<u32>,
    pub resolve_target: Option<u32>,
    pub clear_value: Option<wgt::Color>,
    pub load_op: String,
    pub store_op: wgt::StoreOp,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DepthPart {
    pub view: u32,
    pub depth_clear_value: Option<f32>,
    pub depth_load_op: Option<String>,
    pub depth_store_op: Option<wgt::StoreOp>,
    pub depth_read_only: bool,
    pub stencil_clear_value: u32,
    pub stencil_load_op: Option<String>,
    pub stencil_store_op: Option<wgt::StoreOp>,
    pub stencil_read_only: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderPass {
    pub label: String,
    pub color_attachments: Vec<Option<ColorPart>>,
    pub depth_stencil_attachment: Option<DepthPart>,
    pub occlusion_query_set: Option<u32>,
    pub timestamp_writes: Option<Times>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BufferPlace {
    pub buffer: u32,
    pub offset: u64,
    pub bytes_per_row: Option<u32>,
    pub rows_per_image: Option<u32>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TexturePlace {
    pub texture: u32,
    pub mip_level: u32,
    pub origin: wgt::Origin3d,
    pub aspect: wgt::TextureAspect,
}
