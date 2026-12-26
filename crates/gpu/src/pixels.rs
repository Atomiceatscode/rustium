//! Pictures that go to the card, and those that come back from it.

use super::*;

/// A picture of a page: straight colours, each with 8 bits.
pub struct Image<'a> {
    pub size: (u32, u32),
    pub rgba: &'a [[u8; 4]],
}

fn to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}
fn to_curve(v: f32) -> f32 {
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}
/// Between the primaries of sRGB and Display P3, for light without a curve.
fn to_p3([r, g, b]: [f32; 3]) -> [f32; 3] {
    [0.822_462 * r + 0.177_538 * g, 0.033_194 * r + 0.966_806 * g, 0.017_083 * r + 0.072_397 * g + 0.910_52 * b]
}
pub(crate) fn half(v: f32) -> u16 {
    let b = v.to_bits();
    let (s, e, m) = ((b >> 16 & 0x8000) as u16, (b >> 23 & 0xff) as i32 - 112, b & 0x7f_ffff);
    match e {
        _ if v == 0.0 || e < -10 => s,
        31.. => s | 0x7c00,
        1.. => {
            let r = (e as u32) << 10 | m >> 13;
            s | (r + (m >> 12 & 1 & ((m & 0xfff != 0) as u32 | r & 1))) as u16
        }
        _ => {
            let (m, n) = (m | 0x80_0000, (14 - e) as u32);
            s | (m >> n) as u16 + (m >> (n - 1) & 1) as u16
        }
    }
}
fn from_half(h: u16) -> f32 {
    let (s, e, m) = ((h as u32 & 0x8000) << 16, h as u32 >> 10 & 31, h as u32 & 0x3ff);
    match e {
        0 => f32::from_bits(s) + m as f32 / 16_777_216.0 * if s == 0 { 1.0 } else { -1.0 },
        31 => f32::from_bits(s | 0x7f80_0000 | m << 13),
        _ => f32::from_bits(s | (e + 112) << 23 | m << 13),
    }
}

/// Puts a colour into a texel of a format that pictures can be copied to.
fn encode(f: wgt::TextureFormat, [r, g, b, a]: [f32; 4], out: &mut Vec<u8>) -> bool {
    use wgt::TextureFormat as F;
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let short = |v: f32| ((v.clamp(0.0, 1.0) * 65535.0).round() as u16).to_le_bytes();
    // Formats with a curve are given what it makes of light, which is what
    // colours are already.
    match f {
        F::R8Unorm => out.push(byte(r)),
        F::Rg8Unorm => out.extend([byte(r), byte(g)]),
        F::Rgba8Unorm | F::Rgba8UnormSrgb => out.extend([byte(r), byte(g), byte(b), byte(a)]),
        F::Bgra8Unorm | F::Bgra8UnormSrgb => out.extend([byte(b), byte(g), byte(r), byte(a)]),
        F::R16Unorm => out.extend(short(r)),
        F::Rg16Unorm => [r, g].iter().for_each(|v| out.extend(short(*v))),
        F::Rgba16Unorm => [r, g, b, a].iter().for_each(|v| out.extend(short(*v))),
        F::R16Float => out.extend(half(r).to_le_bytes()),
        F::Rg16Float => [r, g].iter().for_each(|v| out.extend(half(*v).to_le_bytes())),
        F::Rgba16Float => [r, g, b, a].iter().for_each(|v| out.extend(half(*v).to_le_bytes())),
        F::R32Float => out.extend(r.to_le_bytes()),
        F::Rg32Float => [r, g].iter().for_each(|v| out.extend(v.to_le_bytes())),
        F::Rgba32Float => [r, g, b, a].iter().for_each(|v| out.extend(v.to_le_bytes())),
        F::Rgb10a2Unorm => {
            let n = |v: f32, m: f32| (v.clamp(0.0, 1.0) * m).round() as u32;
            out.extend((n(r, 1023.0) | n(g, 1023.0) << 10 | n(b, 1023.0) << 20 | n(a, 3.0) << 30).to_le_bytes())
        }
        F::Rg11b10Ufloat => {
            let small = |v: f32, cut: u32| (half(v.max(0.0)) as u32 + (1 << cut >> 1)) >> cut;
            out.extend((small(r, 4) | small(g, 4) << 11 | small(b, 5) << 22).to_le_bytes())
        }
        _ => return false,
    }
    true
}

/// How a picture is changed on its way to a texture.
#[derive(Clone, Copy, Default)]
pub struct Way {
    pub origin: (u32, u32),
    pub flip: bool,
    pub multiply: bool,
    pub wide: bool,
}

impl Gpu {
    /// `copyExternalImageToTexture`. It is `false` if what is to be copied is not
    /// all within the picture.
    pub fn write_image(&self, device: u32, json: &str, i: &Image, way: Way) -> Result<bool, Wrong> {
        let (to, size): (shapes::TexturePlace, wgt::Extent3d) = of_json(json)?;
        if way.origin.0 as u64 + size.width as u64 > i.size.0 as u64 || way.origin.1 as u64 + size.height as u64 > i.size.1 as u64 || size.depth_or_array_layers > 1 {
            return Ok(false);
        }
        let d = self.device(device)?;
        let to = self.place(to)?;
        let format = to.texture.descriptor().format;
        let (w, h) = (size.width as usize, size.height as usize);
        let mut data = Vec::new();
        for y in 0..h {
            let y = way.origin.1 as usize + if way.flip { h - 1 - y } else { y };
            for x in 0..w {
                let p = i.rgba[y * i.size.0 as usize + way.origin.0 as usize + x].map(|v| v as f32 / 255.0);
                let mut c = [p[0], p[1], p[2]];
                if way.wide {
                    c = to_p3(c.map(to_linear)).map(to_curve);
                }
                if way.multiply {
                    c = c.map(|v| v * p[3]);
                }
                if !encode(format, [c[0], c[1], c[2], p[3]], &mut data) {
                    // The card says what is wrong with the format.
                    break;
                }
            }
        }
        // Also of a picture with no lines.
        let row = format.block_copy_size(None).unwrap_or(4) as usize * w;
        let layout = wgt::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row as u32), rows_per_image: Some(h as u32) };
        d.queue.write_texture(to, &data, &layout, &size);
        Ok(true)
    }
    /// A texture of a frame of a video, for one task.
    pub fn external(&self, device: u32, name: String, i: &Image, wide: bool) -> Result<u32, Wrong> {
        let d = self.device(device)?;
        let (w, h) = i.size;
        let size = wgt::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        let t = d.device.create_texture(&wgt::TextureDescriptor {
            label: label(name),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgt::TextureDimension::D2,
            format: wgt::TextureFormat::Rgba8Unorm,
            usage: wgt::TextureUsages::TEXTURE_BINDING | wgt::TextureUsages::COPY_DST,
            view_formats: vec![],
            texture_binding_view_dimension: None,
        });
        let to = wgt::TexelCopyTextureInfo { texture: t.clone(), mip_level: 0, origin: wgt::Origin3d::ZERO, aspect: wgt::TextureAspect::All };
        let layout = wgt::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) };
        // Light that comes from colours, in the space that the page wants.
        let own: Option<Vec<[u8; 4]>> = wide.then(|| {
            i.rgba.iter().map(|p| {
                let [r, g, b] = to_p3([p[0], p[1], p[2]].map(|v| to_linear(v as f32 / 255.0))).map(|v| (to_curve(v).clamp(0.0, 1.0) * 255.0).round() as u8);
                [r, g, b, p[3]]
            }).collect()
        });
        d.queue.write_texture(to, own.as_deref().unwrap_or(i.rgba).as_flattened(), &layout, &size);
        Ok(self.add(device, Thing::External(t)))
    }
}

/// The texture that a canvas shows, once it was drawn on.
pub struct Shown {
    pub held: Arc<Held>,
    pub texture: Arc<res::Texture>,
}
impl Shown {
    pub fn new(g: &Gpu, device: u32, texture: u32) -> Result<Shown, Wrong> {
        Ok(Shown { held: g.held(device)?, texture: g.texture_of(texture)? })
    }
    /// Its pixels with multiplied colours, or nothing if it cannot be read.
    pub fn read(&self, opaque: bool) -> Option<Vec<[u8; 4]>> {
        let d = self.texture.descriptor();
        let (w, h, wide) = (d.size.width, d.size.height, d.format == wgt::TextureFormat::Rgba16Float);
        let size = if wide { 8 } else { 4 };
        let row = (w * size).next_multiple_of(256);
        if w == 0 || h == 0 {
            return None;
        }
        let dev = &self.held.device;
        // The page does not hear of what goes wrong here.
        dev.push_error_scope(ErrorFilter::Validation);
        let out = self.bytes(size, row).map(|bytes| self.pixels(&bytes, size, row, opaque));
        let _ = dev.pop_error_scope();
        out
    }
    fn bytes(&self, size: u32, row: u32) -> Option<Vec<u8>> {
        let (d, dev) = (self.texture.descriptor(), &self.held.device);
        let _ = size;
        let h = d.size.height;
        let b = dev.create_buffer(&wgt::BufferDescriptor { label: None, size: row as u64 * h as u64, usage: wgt::BufferUsages::COPY_DST | wgt::BufferUsages::MAP_READ, mapped_at_creation: false });
        let e = dev.create_command_encoder(&wgt::CommandEncoderDescriptor { label: None });
        let from = wgt::TexelCopyTextureInfo { texture: self.texture.clone(), mip_level: 0, origin: wgt::Origin3d::ZERO, aspect: wgt::TextureAspect::All };
        let to = wgt::TexelCopyBufferInfo { buffer: b.clone(), layout: wgt::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } };
        e.copy_texture_to_buffer(&from, &to, &d.size);
        self.held.queue.submit(&[e.finish(&wgt::CommandBufferDescriptor { label: None })]);
        b.map_async(res::MapModeFlags::READ, 0, None, None);
        dev.poll(wgt::PollType::Wait { submission_index: None, timeout: Some(Duration::from_secs(5)) }).ok()?;
        let m = b.get_mapped_range(0, None).ok()?;
        let bytes = m.read_slice().to_vec();
        drop(m);
        b.unmap();
        Some(bytes)
    }
    fn pixels(&self, bytes: &[u8], size: u32, row: u32, opaque: bool) -> Vec<[u8; 4]> {
        let d = self.texture.descriptor();
        let (w, h, wide) = (d.size.width, d.size.height, size == 8);
        let swap = matches!(d.format, wgt::TextureFormat::Bgra8Unorm | wgt::TextureFormat::Bgra8UnormSrgb);
        let mut out = Vec::with_capacity((w * h) as usize);
        for y in 0..h as usize {
            let line = &bytes[y * row as usize..][..(w * size) as usize];
            out.extend(line.chunks_exact(size as usize).map(|p| {
                let mut q = if wide { std::array::from_fn(|i| (from_half(u16::from_le_bytes([p[i * 2], p[i * 2 + 1]])).clamp(0.0, 1.0) * 255.0).round() as u8) } else { [p[0], p[1], p[2], p[3]] };
                if swap {
                    q.swap(0, 2);
                }
                if opaque {
                    q[3] = 255;
                } else {
                    // Colours cannot be brighter than their alpha allows.
                    (0..3).for_each(|i| q[i] = q[i].min(q[3]));
                }
                q
            }));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn halves() {
        for (v, h) in [(0.0, 0u16), (1.0, 0x3c00), (-2.0, 0xc000), (0.5, 0x3800), (65504.0, 0x7bff), (1e6, 0x7c00), (6.103_515_6e-5, 0x400), (5.960_464_5e-8, 1)] {
            assert_eq!(half(v), h, "{v}");
            if h != 0x7c00 {
                assert_eq!(from_half(h), v);
            }
        }
    }
}
