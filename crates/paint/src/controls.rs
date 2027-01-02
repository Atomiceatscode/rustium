//! Built-in looks of form controls. Geometry and colours were measured from
//! screenshots of Chrome.

use crate::*;

const ACCENT: Color = Color::rgb(0x00, 0x75, 0xff);
const EDGE: Color = Color::rgb(0x76, 0x76, 0x76);
const FACE: Color = Color::rgb(0xef, 0xef, 0xef);
const DISABLED_EDGE: Color = Color::rgb(0xd1, 0xd1, 0xd1);
const DISABLED_FACE: Color = Color::rgb(0xf8, 0xf8, 0xf8);

/// The tick of a checkbox, as fractions of its size.
const TICK: [(f32, f32); 6] =
    [(0.165, 0.515), (0.245, 0.44), (0.392, 0.572), (0.752, 0.142), (0.868, 0.24), (0.397, 0.815)];

/// Scales a colour's brightness.
fn mix(a: Color, b: Color, t: f32) -> Color {
    let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color::rgba(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b), a.a)
}

fn number(doc: &Document, n: NodeId, attr: &str) -> Option<f32> {
    doc.attr(n, attr).and_then(|v| v.trim().parse().ok()).filter(|v: &f32| v.is_finite())
}

/// How far along its track a range input is.
fn range_fraction(doc: &Document, n: NodeId) -> f32 {
    let min = number(doc, n, "min").unwrap_or(0.0);
    let max = number(doc, n, "max").unwrap_or(100.0);
    let value = doc.control_value(n).trim().parse().unwrap_or((min + max) / 2.0);
    if max > min {
        ((value - min) / (max - min)).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// How full a meter is, and whether that is good, tolerable or bad
/// (HTML Standard §4.10.14).
fn meter_state(doc: &Document, n: NodeId) -> (f32, Color) {
    const COLORS: [Color; 3] =
        [Color::rgb(0x10, 0x7c, 0x10), Color::rgb(0xff, 0xb9, 0x00), Color::rgb(0xd8, 0x3b, 0x01)];
    let min = number(doc, n, "min").unwrap_or(0.0);
    let max = number(doc, n, "max").unwrap_or(1.0).max(min);
    let value = number(doc, n, "value").unwrap_or(0.0).clamp(min, max);
    let low = number(doc, n, "low").unwrap_or(min).clamp(min, max);
    let high = number(doc, n, "high").unwrap_or(max).clamp(low, max);
    let optimum = number(doc, n, "optimum").unwrap_or((min + max) / 2.0).clamp(min, max);
    let region = |v: f32| if v < low { 0i32 } else { 1 + (v > high) as i32 };
    let color = COLORS[(region(value) - region(optimum)).unsigned_abs() as usize];
    (if max > min { (value - min) / (max - min) } else { 0.0 }, color)
}

impl Painter<'_> {
    fn control_box(&mut self, r: &Rect, radius: f32, edge: Color, face: Color, cx: &Context) {
        let outer = Path::rounded(r, &[(radius, radius); 4]);
        self.fill_path(&outer, &premultiply(face), cx);
        let inner = r.inset(1.0, 1.0, 1.0, 1.0);
        let k = (radius - 1.0).max(0.0);
        let ring = Path::rounded(r, &[(radius, radius); 4]).minus(Path::rounded(&inner, &[(k, k); 4]));
        self.fill_path(&ring, &premultiply(edge), cx);
    }

    fn ellipse(&mut self, r: &Rect, color: Color, cx: &Context) {
        self.fill_path(&Path::rounded(r, &[(r.w() / 2.0, r.h() / 2.0); 4]), &premultiply(color), cx);
    }

    /// A horizontal bar filled from the left, as in sliders and progress bars.
    fn bar(&mut self, r: &Rect, fraction: f32, fill: Color, edges: (Color, Color), face: Color, cx: &Context) {
        let radius = r.h() / 2.0;
        self.control_box(r, radius, edges.1, face, cx);
        if fraction > 0.0 {
            let part = Rect { x1: r.x0 + r.w() * fraction, ..*r };
            let mut cx = cx.clone();
            cx.clip = cx.clip.intersect(&part, &[(0.0, 0.0); 4], &cx.m);
            self.control_box(r, radius, edges.0, fill, &cx);
        }
    }

    /// Paints a control's own look. Returns whether that replaces the CSS
    /// background and border.
    pub(crate) fn paint_control(&mut self, f: &Fragment, r: &Rect, cx: &Context) -> bool {
        let s = &f.style;
        if matches!(s.appearance, Appearance::None | Appearance::Auto) {
            return false;
        }
        let doc = self.scene.doc;
        let disabled = f.node.is_some_and(|n| rustium_css::selector::is_disabled(doc, n)) || f.of.is_some() && !s.raw.is_empty() && s.raw("-rustium-disabled").is_some();
        let accent = if disabled { DISABLED_EDGE } else { s.text.accent_color.unwrap_or(ACCENT) };
        let (edge, face) = if disabled { (DISABLED_EDGE, DISABLED_FACE) } else { (EDGE, Color::WHITE) };
        let r = &snap(r, &cx.m);
        // A box of the given height across the middle.
        let middle = |h: f32| Rect::new(r.x0, r.y0 + (r.h() - h) / 2.0, r.w(), h);
        match s.appearance {
            Appearance::TextField | Appearance::ListBox if s.restyled => return false,
            Appearance::TextField | Appearance::ListBox => {
                let face = if disabled { s.background_fill() } else { face };
                self.control_box(r, 2.0, edge, face, cx);
                self.paint_picker_icon(f, r, cx);
            }
            Appearance::Button if s.restyled => return false,
            Appearance::Button => {
                self.control_box(r, 3.0, edge, if disabled { DISABLED_FACE } else { FACE }, cx);
            }
            Appearance::Select => {
                if !s.restyled {
                    self.control_box(r, 2.0, edge, face, cx);
                } else {
                    // The arrow goes on top of the page's own background.
                    let corners = radii(s, r);
                    self.paint_background(f, &Boxes::new(f, r.x0, r.y0), &corners, (r.x0, r.y0), cx);
                    self.paint_border(f, r, &corners, cx);
                }
                let (x, y) = (r.x1 - s.border(RIGHT) - 7.25, (r.y0 + r.y1) / 2.0);
                let p = |dx: f32, dy: f32| (x + dx, y + dy);
                let arrow = [p(-4.0, -1.75), p(-3.25, -2.5), p(0.0, 0.75), p(3.25, -2.5), p(4.0, -1.75), p(0.0, 2.4)];
                self.fill_path(&Path::polygon(arrow.to_vec()), &premultiply(s.text.color), cx);
            }
            Appearance::Checkbox => {
                let e = f.node.and_then(|n| doc.element(n));
                let mixed = e.is_some_and(|e| e.state.indeterminate);
                if mixed || e.is_some_and(|e| e.is_checked()) {
                    self.fill_path(&Path::rounded(r, &[(2.0, 2.0); 4]), &premultiply(accent), cx);
                    let shape = if mixed {
                        let (w, h) = (r.w(), r.h());
                        Path::rect(&Rect::new(r.x0 + w * 0.2, r.y0 + h * 0.42, w * 0.6, h * 0.16))
                    } else {
                        Path::polygon(TICK.iter().map(|t| (r.x0 + t.0 * r.w(), r.y0 + t.1 * r.h())).collect())
                    };
                    let color = if disabled { FACE } else { Color::WHITE };
                    self.fill_path(&shape, &premultiply(color), cx);
                } else {
                    self.control_box(r, 2.0, edge, face, cx);
                }
            }
            Appearance::Radio => {
                let on = f.node.is_some_and(|n| doc.is_checked(n));
                self.ellipse(r, if on { accent } else { edge }, cx);
                self.ellipse(&r.inset(1.0, 1.0, 1.0, 1.0), face, cx);
                if on {
                    let (dx, dy) = (r.w() * 0.2, r.h() * 0.2);
                    self.ellipse(&r.inset(dy, dx, dy, dx), accent, cx);
                }
            }
            Appearance::Range => {
                let at = f.node.map_or(0.5, |n| range_fraction(doc, n));
                let track = middle(8.0);
                let edges = if disabled {
                    (Color::rgb(0xb1, 0xb1, 0xb1), Color::rgb(0xd2, 0xd2, 0xd2))
                } else {
                    (mix(accent, EDGE, 0.5), Color::rgb(0xb2, 0xb2, 0xb2))
                };
                let thumb = 16.0f32.min(r.h());
                let x = r.x0 + (r.w() - thumb) * at;
                let filled = (x + thumb / 2.0 - r.x0) / r.w();
                let accent = if disabled { Color::rgb(0xcb, 0xcb, 0xcb) } else { accent };
                self.bar(&track, filled, accent, edges, if disabled { Color::rgb(0xfa, 0xfa, 0xfa) } else { FACE }, cx);
                self.ellipse(&Rect::new(x, r.y0 + (r.h() - thumb) / 2.0, thumb, thumb), accent, cx);
            }
            Appearance::Progress if !s.restyled => {
                let max = f.node.and_then(|n| number(doc, n, "max")).filter(|m| *m > 0.0).unwrap_or(1.0);
                // Without a value, part of the bar stands for work going on.
                let at = f.node.and_then(|n| number(doc, n, "value")).map_or(0.2, |v| (v / max).clamp(0.0, 1.0));
                let edges = (mix(accent, EDGE, 0.5), Color::rgb(0xb2, 0xb2, 0xb2));
                self.bar(&middle((r.h() / 2.0).round()), at, accent, edges, FACE, cx);
            }
            Appearance::Meter if !s.restyled => {
                let (at, color) = f.node.map_or((0.0, ACCENT), |n| meter_state(doc, n));
                let edge = Color::rgb(0xcb, 0xcb, 0xcb);
                self.bar(&middle((r.h() / 2.0).round()), at, color, (edge, edge), FACE, cx);
            }
            Appearance::Color => {
                if !s.restyled {
                    self.control_box(r, 2.0, edge, FACE, cx);
                }
                let swatch = r.inset(6.0, 5.0, 6.0, 5.0);
                if !swatch.is_empty() {
                    let value = f.node.map(|n| doc.control_value(n)).unwrap_or_default();
                    let color = value.strip_prefix('#').and_then(rustium_css::values::hex_color).unwrap_or(Color::BLACK);
                    self.control_box(&swatch, 0.0, Color::rgb(0x77, 0x77, 0x77), color, cx);
                }
                return !s.restyled;
            }
            _ => return false,
        }
        true
    }

    /// The calendar or clock at the end of a date or time field.
    fn paint_picker_icon(&mut self, f: &Fragment, r: &Rect, cx: &Context) {
        let ty = f.node.and_then(|n| self.scene.doc.attr(n, "type")).unwrap_or("").to_ascii_lowercase();
        let color = f.style.text.color;
        let (x, y) = (r.x1 - 16.0, (r.y0 + r.y1) / 2.0);
        match ty.as_str() {
            "date" | "month" | "week" | "datetime-local" => {
                let page = Rect::new(x, y - 4.5, 11.0, 11.0);
                let frame = Path::rect(&page).minus(Path::rect(&page.inset(3.0, 1.2, 1.2, 1.2)));
                self.fill_path(&frame, &premultiply(color), cx);
                for dx in [1.5, 8.0] {
                    self.fill_rect(&Rect::new(x + dx, y - 6.0, 1.5, 2.0), color, cx);
                }
            }
            "time" => {
                let face = Rect::new(x, y - 5.5, 11.0, 11.0);
                let ring = |r: &Rect| Path::rounded(r, &[(r.w() / 2.0, r.h() / 2.0); 4]);
                let circle = ring(&face).minus(ring(&face.inset(1.2, 1.2, 1.2, 1.2)));
                self.fill_path(&circle, &premultiply(color), cx);
                self.fill_rect(&Rect::new(x + 5.0, y - 3.5, 1.0, 4.0), color, cx);
                self.fill_rect(&Rect::new(x + 5.0, y - 0.5, 3.0, 1.0), color, cx);
            }
            _ => {}
        }
    }

    /// List markers and disclosure triangles.
    pub(crate) fn paint_shape(&mut self, f: &Fragment, shape: Shape, x: f32, y: f32, cx: &Context) {
        if !self.drawing() || !f.style.text.visible {
            return;
        }
        let r = Rect::new(x, y, f.w, f.h);
        let paint = premultiply(f.style.text_fill());
        let ring = |r: &Rect| Path::rounded(r, &[(r.w() / 2.0, r.h() / 2.0); 4]);
        let path = match shape {
            Shape::Disc => ring(&r),
            Shape::Circle => {
                let r = r.inset(-0.5, -0.5, -0.5, -0.5);
                ring(&r).minus(ring(&r.inset(1.0, 1.0, 1.0, 1.0)))
            }
            Shape::Square => return self.fill_rect(&r, f.style.text.color, cx),
            Shape::Open => Path::polygon(vec![(r.x0, r.y0), (r.x1, r.y0), ((r.x0 + r.x1) / 2.0, r.y1)]),
            Shape::Closed => Path::polygon(vec![(r.x0, r.y0), (r.x1, (r.y0 + r.y1) / 2.0), (r.x0, r.y1)]),
        };
        self.fill_path(&path, &paint, cx);
    }
}
