//! Images inside SVG (SVG 2 §12.3).

use super::refs::Mode;
use super::{fit, href, Renderer};
use crate::bitmap::ImagePaint;
use crate::canvas::{Matrix, Path, Rect};
use rustium_css::style::ComputedStyle;
use rustium_dom::Element;

impl Renderer<'_> {
    pub(super) fn image(&mut self, e: &Element, s: &ComputedStyle, m: &Matrix) {
        let Some(url) = href(e) else { return };
        let natural = self.res.as_ref().and_then(|r| r.images.get(url)).map(|b| if b.turned > 4 && rustium_layout::is_plain(s) { (b.size.1, b.size.0) } else { b.size });
        let get = |name: &str| self.geometry(s, name);
        let ratio = natural.filter(|n| n.0 > 0.0 && n.1 > 0.0).map(|n| n.0 / n.1);
        let (w, h) = match (get("width"), get("height")) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, ratio.map_or(0.0, |r| w / r)),
            (None, Some(h)) => (ratio.map_or(0.0, |r| h * r), h),
            _ => natural.unwrap_or_default(),
        };
        let area = Rect::new(get("x").unwrap_or(0.0), get("y").unwrap_or(0.0), w, h);
        match self.mode {
            Mode::Measure(_) => self.mode.measure(area.map(m)),
            Mode::Probe(x, y, _) => {
                let at = m.invert().map(|i| i.apply(x, y));
                if self.reachable(s) && at.is_some_and(|(x, y)| area.contains(x, y)) {
                    self.found();
                }
            }
            Mode::Stencil(_) | Mode::Locate(_) | Mode::Boxes(_) => {}
            Mode::Draw if !s.text.visible => {}
            Mode::Draw => self.picture(url, &area, e.seen("preserveAspectRatio").unwrap_or(""), m, rustium_layout::is_plain(s)),
        }
    }

    /// Fits a loaded image into an area.
    pub(super) fn picture(&mut self, url: &str, area: &Rect, aspect: &str, m: &Matrix, plain: bool) {
        let Some(res) = self.res.as_deref_mut() else { return };
        let Some(b) = res.shown(url, plain) else { return };
        let (w, h) = b.size;
        if area.is_empty() || w <= 0.0 || h <= 0.0 || b.width == 0 || b.height == 0 {
            return;
        }
        let k = fit(&[0.0, 0.0, w, h], aspect, area.w(), area.h());
        let at = Matrix::translate(area.x0, area.y0).then(k);
        let place = m.then(at);
        // Averages the pixels first if there are many for one of the screen.
        let (sx, sy) = (place.0[0].hypot(place.0[1]), place.0[2].hypot(place.0[3]));
        let px = |v: f32| v.round().clamp(1.0, 8192.0) as u32;
        let (pw, ph) = (px(w * sx).min(b.width), px(h * sy).min(b.height));
        let bitmap = res.scaled(&b, pw, ph);
        let Some(inverse) = place.then(Matrix::scale(w, h)).invert() else { return };
        let shown = Rect::new(0.0, 0.0, w, h).map(&at).intersect(area);
        let paint = ImagePaint { bitmap, inverse, repeat: (false, false), smooth: true };
        self.canvas.fill_path(&Path::rect(&shown), m, &paint, &self.clip);
    }
}
