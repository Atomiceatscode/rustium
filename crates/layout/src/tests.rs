use super::*;
use rustium_css::{MatchContext, Stylist, Viewport};

/// Lays out a page in an 800x600 viewport and returns the border boxes of
/// elements with an `id`, as `id: x y w h`.
fn boxes(html: &str) -> Vec<(String, [f32; 4])> {
    let html = format!("<!doctype html><style>body{{margin:0}} div,p{{font:20px/20px Arial}}</style>{html}");
    let mut doc = rustium_html::parse(&html, false);
    for n in doc.descendants(Document::ROOT).filter(|&n| doc.is_html(n, "img")).collect::<Vec<_>>() {
        let src = doc.attr(n, "src").map(str::to_string);
        doc.element_mut(n).unwrap().current_src = src;
    }
    let sheets: Vec<_> = doc
        .descendants(Document::ROOT)
        .filter(|&n| doc.is_html(n, "style"))
        .map(|n| Rc::new(rustium_css::Stylesheet::parse(&doc.text_content(n))))
        .collect();
    let vp = Viewport { width: 800.0, height: 600.0, scale: 1.0, ..Default::default() };
    let mut fonts = FontContext::new();
    let units = PageUnits::new(&mut fonts);
    let styles = Stylist::new(&sheets, vp, false, false, false).style_document(&doc, &MatchContext::default(), &units, None);
    let images = |url: &str| (url == "a.png").then_some(Outline { size: (100.0, 50.0), ratio: Some(2.0), fills: false, swapped: false });
    let page = layout_document(&doc, &styles, &mut fonts, &images, &|_| None, &Scrollbars::default(), &mut Vec::new(), 800.0, 600.0, &mut Kept::default(), None).unwrap();
    let mut out = Vec::new();
    collect(&doc, &page, 0.0, 0.0, &mut out);
    out
}

fn collect(doc: &Document, f: &Fragment, x: f32, y: f32, out: &mut Vec<(String, [f32; 4])>) {
    let (x, y) = (x + f.x, y + f.y);
    if !matches!(f.kind, FragmentKind::Text(_)) {
        if let Some(id) = f.node.and_then(|n| doc.attr(n, "id")) {
            out.push((id.to_string(), [x, y, f.w, f.h].map(|v| (v * 100.0).round() / 100.0)));
        }
    }
    for c in &f.children {
        collect(doc, c, x, y, out);
    }
}

#[track_caller]
fn check(html: &str, expected: &[(&str, [f32; 4])]) {
    let got = boxes(html);
    for (id, rect) in expected {
        let found: Vec<_> = got.iter().filter(|g| g.0 == *id).map(|g| g.1).collect();
        assert_eq!(found.first(), Some(rect), "#{id} in {html}");
    }
}

#[test]
fn block_flow_and_margins() {
    check(
        "<div id=a style='margin:10px 20px 30px;height:50px'></div><div id=b style='margin-top:20px;height:10px'></div>",
        &[("a", [20.0, 10.0, 760.0, 50.0]), ("b", [0.0, 90.0, 800.0, 10.0])],
    );
    // Margins collapse through parents and empty blocks.
    check(
        "<div id=p><div id=c style='margin:40px 0;height:10px'></div></div><div style='margin:60px 0'></div><div id=n style='height:1px'></div>",
        &[("p", [0.0, 40.0, 800.0, 10.0]), ("c", [0.0, 40.0, 800.0, 10.0]), ("n", [0.0, 110.0, 800.0, 1.0])],
    );
    // Padding stops them, and negative margins subtract.
    check(
        "<div id=p style='padding-top:1px'><div id=c style='margin-top:40px;height:10px;margin-bottom:-5px'></div></div><div id=n style='height:1px'></div>",
        &[("p", [0.0, 0.0, 800.0, 51.0]), ("c", [0.0, 41.0, 800.0, 10.0]), ("n", [0.0, 46.0, 800.0, 1.0])],
    );
}

#[test]
fn widths() {
    check(
        "<div id=a style='width:50%;padding:10px;border:1px solid;margin:auto'><div id=b style='box-sizing:border-box;width:100%;padding:5px;height:20px'></div></div>",
        &[("a", [189.0, 0.0, 422.0, 42.0]), ("b", [200.0, 11.0, 400.0, 20.0])],
    );
    check("<div id=a style='max-width:300px;min-height:40px;margin:0 auto'></div>", &[("a", [250.0, 0.0, 300.0, 40.0])]);
    check("<div style='height:200px'><div id=a style='height:25%'></div></div>", &[("a", [0.0, 0.0, 800.0, 50.0])]);
    check("<div id=a style='width:100px;aspect-ratio:2/1'></div>", &[("a", [0.0, 0.0, 100.0, 50.0])]);
}

#[test]
fn floats() {
    check(
        "<div id=l style='float:left;width:100px;height:50px'></div><div id=r style='float:right;width:60px;height:30px'></div>\
         <div id=b style='overflow:hidden;height:10px'></div><div id=c style='clear:both;height:5px'></div>",
        &[
            ("l", [0.0, 0.0, 100.0, 50.0]),
            ("r", [740.0, 0.0, 60.0, 30.0]),
            ("b", [100.0, 0.0, 640.0, 10.0]),
            ("c", [0.0, 50.0, 800.0, 5.0]),
        ],
    );
    // A float that does not fit goes below every earlier float on its side
    // (CSS 2 §9.5.1 rule 2), and a formatting context contains them all.
    check(
        "<div id=w style='display:flow-root;width:250px'><div style='float:left;width:100px;height:10px'></div>\
         <div style='float:left;width:100px;height:20px'></div><div id=x style='float:left;width:100px;height:10px'></div></div>",
        &[("w", [0.0, 0.0, 250.0, 30.0]), ("x", [0.0, 20.0, 100.0, 10.0])],
    );
}

#[test]
fn inline_lines() {
    // Inline blocks wrap at spaces; the strut keeps lines at 20px.
    let ib = "display:inline-block;width:300px;height:10px;vertical-align:top";
    check(
        &format!("<div id=d><span id=a style='{ib}'></span> <span style='{ib}'></span> <span id=c style='{ib}'></span></div>"),
        &[("d", [0.0, 0.0, 800.0, 40.0]), ("a", [0.0, 0.0, 300.0, 10.0]), ("c", [0.0, 20.0, 300.0, 10.0])],
    );
    check(
        &format!("<div style='text-align:center'><span id=a style='{ib}'></span></div>"),
        &[("a", [250.0, 0.0, 300.0, 10.0])],
    );
    check("<div id=d>one<br>two<br></div>", &[("d", [0.0, 0.0, 800.0, 40.0])]);
    check("<div id=d>  \n </div>", &[("d", [0.0, 0.0, 800.0, 0.0])]);
    check("<div id=d style='width:1px'>a b c</div>", &[("d", [0.0, 0.0, 1.0, 60.0])]);
    check("<div id=d style='width:1px;white-space:nowrap'>a b c</div>", &[("d", [0.0, 0.0, 1.0, 20.0])]);
    check("<div id=d style='white-space:pre'>a\nb\n</div>", &[("d", [0.0, 0.0, 800.0, 40.0])]);
}

#[test]
fn inline_wraps_around_floats() {
    let ib = "display:inline-block;width:450px;height:20px;vertical-align:top";
    check(
        &format!("<div><i id=f style='float:left;width:400px;height:30px'></i><span id=a style='{ib}'></span></div>"),
        &[("f", [0.0, 0.0, 400.0, 30.0]), ("a", [0.0, 30.0, 450.0, 20.0])],
    );
}

#[test]
fn images() {
    check("<img id=a src=a.png style='display:block'>", &[("a", [0.0, 0.0, 100.0, 50.0])]);
    check("<img id=a src=a.png width=50 style='display:block'>", &[("a", [0.0, 0.0, 50.0, 25.0])]);
    check(
        "<div style='width:60px'><img id=a src=a.png style='display:block;max-width:100%;height:auto'></div>",
        &[("a", [0.0, 0.0, 60.0, 30.0])],
    );
}

#[test]
fn positioned() {
    check(
        "<div style='position:relative;width:200px;height:100px;border:5px solid'>\
         <div id=a style='position:absolute;right:10px;bottom:0;width:20px;height:20px'></div>\
         <div id=b style='position:absolute;inset:10px'></div>\
         <div id=c style='position:absolute;left:0;right:0;width:50px;margin:auto;height:1px'></div>\
         <div id=s style='height:7px;position:relative;left:3px;top:-2px'></div>\
         <div id=t style='position:absolute'></div></div>\
         <div id=f style='position:fixed;bottom:0;width:100%;height:10px'></div>",
        &[
            ("a", [175.0, 85.0, 20.0, 20.0]),
            ("b", [15.0, 15.0, 180.0, 80.0]),
            ("c", [80.0, 5.0, 50.0, 1.0]),
            ("s", [8.0, 3.0, 200.0, 7.0]),
            ("t", [5.0, 12.0, 0.0, 0.0]),
            ("f", [0.0, 590.0, 800.0, 10.0]),
        ],
    );
}

#[test]
fn flex_rows() {
    check(
        "<div id=f style='display:flex;gap:10px;height:40px'><div id=a style='flex:1'></div>\
         <div id=b style='flex:2'></div><div id=c style='width:80px;align-self:center;height:20px'></div></div>",
        &[
            ("a", [0.0, 0.0, 233.33, 40.0]),
            ("b", [243.33, 0.0, 466.67, 40.0]),
            ("c", [720.0, 10.0, 80.0, 20.0]),
        ],
    );
    check(
        "<div style='display:flex;justify-content:space-between'><div id=a style='width:100px;height:10px'></div>\
         <div id=b style='width:100px'></div><div id=c style='width:100px'></div></div>",
        &[("b", [350.0, 0.0, 100.0, 10.0]), ("c", [700.0, 0.0, 100.0, 10.0])],
    );
    // Shrinking is weighted by base size and stops at the minimum.
    check(
        "<div style='display:flex;width:300px'><div id=a style='width:200px;height:5px'></div>\
         <div id=b style='width:400px'></div><div id=c style='width:50px;flex-shrink:0'></div></div>",
        &[("a", [0.0, 0.0, 83.33, 5.0]), ("b", [83.33, 0.0, 166.67, 5.0]), ("c", [250.0, 0.0, 50.0, 5.0])],
    );
    check(
        "<div id=f style='display:flex;flex-wrap:wrap;width:250px'><div id=a style='width:200px;height:10px'></div>\
         <div id=b style='width:100px;height:20px;margin-left:auto'></div></div>",
        &[("f", [0.0, 0.0, 250.0, 30.0]), ("b", [150.0, 10.0, 100.0, 20.0])],
    );
}

#[test]
fn flex_columns() {
    check(
        "<div id=f style='display:flex;flex-direction:column;min-height:100px'><div id=a style='height:10px'></div>\
         <div id=b style='flex:1'></div><div id=c style='height:20px;width:30px;align-self:flex-end'></div></div>",
        &[
            ("f", [0.0, 0.0, 800.0, 100.0]),
            ("b", [0.0, 10.0, 800.0, 70.0]),
            ("c", [770.0, 80.0, 30.0, 20.0]),
        ],
    );
}

#[test]
fn grids() {
    check(
        "<div id=g style='display:grid;grid-template-columns:100px 1fr 2fr;gap:10px'><div id=a style='height:30px'></div>\
         <div id=b></div><div id=c></div><div id=d style='grid-column:2/-1;height:5px'></div></div>",
        &[
            ("g", [0.0, 0.0, 800.0, 45.0]),
            ("b", [110.0, 0.0, 226.67, 30.0]),
            ("c", [346.67, 0.0, 453.33, 30.0]),
            ("d", [110.0, 40.0, 690.0, 5.0]),
        ],
    );
    check(
        "<div style='display:grid;grid-template-columns:repeat(auto-fill,minmax(150px,1fr));gap:20px;width:500px'>\
         <div id=a></div><div id=b></div><div id=c></div><div id=d style='height:9px'></div></div>",
        &[("b", [173.33, 0.0, 153.33, 0.0]), ("d", [0.0, 20.0, 153.33, 9.0])],
    );
    check(
        "<div style='display:grid;grid-template-areas:\"h h\" \"s m\";grid-template-columns:200px auto;grid-template-rows:20px 50px'>\
         <div id=m style='grid-area:m'></div><div id=h style='grid-area:h'></div><div id=s style='grid-area:s'></div></div>",
        &[("m", [200.0, 20.0, 600.0, 50.0]), ("h", [0.0, 0.0, 800.0, 20.0]), ("s", [0.0, 20.0, 200.0, 50.0])],
    );
    check(
        "<div style='display:grid;place-items:center;height:100px'><div id=a style='width:20px;height:20px'></div></div>",
        &[("a", [390.0, 40.0, 20.0, 20.0])],
    );
}

#[test]
fn tables() {
    check(
        "<table id=t style='width:400px;border-spacing:0'><tr><td id=a style='padding:0;width:100px;height:20px'><td id=b style='padding:0'>\
         <tr><td id=c colspan=2 style='padding:0;height:10px'></table>",
        &[
            ("t", [0.0, 0.0, 400.0, 30.0]),
            ("a", [0.0, 0.0, 100.0, 20.0]),
            ("b", [100.0, 0.0, 300.0, 20.0]),
            ("c", [0.0, 20.0, 400.0, 10.0]),
        ],
    );
    check(
        "<table id=t style='border-collapse:collapse'><tr><td id=a style='border:1px solid;padding:0;width:50px;height:10px'>\
         <td id=b rowspan=2 style='border:1px solid;padding:0;width:50px'><tr><td id=c style='border:1px solid;padding:0;height:10px'></table>",
        &[
            ("t", [0.0, 0.0, 103.0, 23.0]),
            ("b", [51.5, 0.5, 51.0, 22.0]),
            ("c", [0.5, 11.5, 51.0, 11.0]),
        ],
    );
}

#[test]
fn deep_nesting_is_fast() {
    let mut html = String::new();
    for i in 0..60 {
        html.push_str(if i % 2 == 0 {
            "<div style='display:flex'>"
        } else {
            "<div style='display:flex;flex-direction:column'>"
        });
    }
    html.push_str("<div id=x style='height:10px;width:10px'></div>");
    let start = std::time::Instant::now();
    check(&html, &[("x", [0.0, 0.0, 10.0, 10.0])]);
    assert!(start.elapsed().as_secs() < 5, "took {:?}", start.elapsed());
}

#[test]
fn clearance() {
    // An empty cleared box moves what follows below the float.
    check(
        "<div id=a><div style='float:left;width:50px;height:70px'></div><div style='clear:both'></div></div><div id=b>x</div>",
        &[("a", [0.0, 0.0, 800.0, 70.0]), ("b", [0.0, 70.0, 800.0, 20.0])],
    );
    // Without floats, `clear` does not stop margins from collapsing.
    check(
        "<div id=a><p id=p style='clear:both;margin:30px 0'>x</p></div>",
        &[("a", [0.0, 30.0, 800.0, 20.0]), ("p", [0.0, 30.0, 800.0, 20.0])],
    );
}

#[test]
fn controls_and_images_in_blocks() {
    check(
        "<button id=b style='display:block;width:auto;border:0;padding:0;height:20px'><div style='width:70px'></div></button>",
        &[("b", [0.0, 0.0, 70.0, 20.0])],
    );
    // A percentage limit lets an image shrink below its natural size.
    check(
        "<div style='display:flex;width:200px'><div id=a style='flex:1'><img src=a.png style='max-width:100%;width:512px'></div>\
         <div id=b style='flex:1'></div></div>",
        &[("a", [0.0, 0.0, 100.0, 53.0]), ("b", [100.0, 0.0, 100.0, 53.0])],
    );
}

#[test]
fn clamped_lines() {
    check(
        "<div id=a style='display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:2;overflow:hidden;width:60px'>\
         some words that take many lines</div><div id=b>x</div>",
        &[("a", [0.0, 0.0, 60.0, 40.0]), ("b", [0.0, 40.0, 800.0, 20.0])],
    );
}

#[test]
fn trailing_newlines_do_not_extend_elements() {
    check(
        "<div style='white-space:pre'><span id=a>ab\n</span><span id=b>cd</span></div>",
        &[("a", [0.0, -1.0, 22.25, 22.0]), ("b", [0.0, 19.0, 21.13, 22.0])],
    );
}

#[test]
fn columns() {
    // Blocks go to the next column, and a tall one is divided.
    check(
        "<div id=a style='columns:2;column-gap:10px;width:210px'><div id=b style='height:30px'></div>\
         <div id=c style='height:30px'></div></div>",
        &[("a", [0.0, 0.0, 210.0, 30.0]), ("b", [0.0, 0.0, 100.0, 30.0]), ("c", [110.0, 0.0, 100.0, 30.0])],
    );
    check(
        "<div id=a style='columns:2 60px;column-gap:0;width:200px;height:50px;column-fill:auto'>\
         <div id=b style='height:20px'></div><div id=c style='height:20px;break-before:column'></div></div>",
        &[("a", [0.0, 0.0, 200.0, 50.0]), ("b", [0.0, 0.0, 100.0, 20.0]), ("c", [100.0, 0.0, 100.0, 20.0])],
    );
    // Four lines of text, and a box across all columns.
    check(
        "<div id=a style='columns:2;column-gap:0;width:200px'><div>a<br>b<br>c<br>d</div><div id=b style='column-span:all'>e</div></div>",
        &[("a", [0.0, 0.0, 200.0, 60.0]), ("b", [0.0, 40.0, 200.0, 20.0])],
    );
}

#[test]
fn text_box_trim() {
    // The text is taller than its lines are.
    check(
        "<div id=a style='text-box:trim-both'>x<br>y</div><div id=b style='text-box-trim:trim-start'><div>x</div></div>",
        &[("a", [0.0, 0.0, 800.0, 42.0]), ("b", [0.0, 42.0, 800.0, 21.0])],
    );
}

#[test]
fn initial_letter() {
    // Three lines go around it, the next paragraph too.
    check(
        "<style>p{margin:0}#a::first-letter{initial-letter:3}</style><p id=a>xy</p><p id=b>z</p><p style='clear:both' id=c>z</p>",
        &[("a", [0.0, 0.0, 800.0, 20.0]), ("b", [0.0, 20.0, 800.0, 20.0]), ("c", [0.0, 40.0, 800.0, 20.0])],
    );
}
