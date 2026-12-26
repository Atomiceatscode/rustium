use super::*;

fn run(vertex: bool, source: &str) -> Result<Shader, String> {
    let limits = Limits { attributes: 16, vertex_uniforms: 1024, varyings: 15, vertex_textures: 16, textures: 16, all_textures: 32, fragment_uniforms: 1024, draw_buffers: 8, least_offset: -8, most_offset: 7, ..Limits::default() };
    translate(source, &Options { vertex, two: true, extensions: &|_| vec!["GL_OES_standard_derivatives"], allows: &|n, three| n == "GL_OES_standard_derivatives" && !three, limits })
}
#[track_caller]
fn good(vertex: bool, source: &str) -> Shader {
    match run(vertex, source) {
        Ok(s) => s,
        Err(e) => panic!("{e}{source}"),
    }
}
#[track_caller]
fn bad(vertex: bool, source: &str, why: &str) {
    match run(vertex, source) {
        Ok(_) => panic!("should be wrong: {source}"),
        Err(e) => assert!(e.contains(why), "{e}"),
    }
}

#[test]
fn right_shaders() {
    let s = good(true, "attribute vec4 a; uniform mat4 m[2]; varying vec2 v; void main() { for (int i = 0; i < 2; ++i) { v += (m[i] * a).xy; } gl_Position = a; }");
    assert_eq!(s.outer.len(), 3);
    assert!(s.text.contains("_um[_ui ]") || s.text.contains("_um [ _ui ]"), "{}", s.text);
    good(false, "precision mediump float; uniform sampler2D s; varying vec2 v; struct A { float x; vec3 y; }; float f(in A a, out float b) { b = a.x; return b; } void main() { A a = A(1.0, vec3(0)); float c; f(a, c); gl_FragColor = texture2D(s, v) * c; }");
    good(false, "#version 300 es\nprecision highp float; const int n = 2 + 1; out vec4 o; layout(std140) uniform B { vec4 c[n]; }; void main() { float l[] = float[](1., 2., 3.); switch (int(l[0])) { case 0: o = c[1]; break; default: o = vec4(l.length()); } do { o.x++; } while (o.x < 3.0); }");
    good(false, "#extension GL_OES_standard_derivatives : enable\n#ifdef GL_ES\nprecision highp float;\n#endif\n#define F(x) dFdx(x)\nvoid main() { gl_FragColor = vec4(F(gl_FragCoord.x)); }");
}
#[test]
fn names_of_gl_as_macros() {
    // three.js begins its shaders like this.
    good(false, "#version 300 es\n#define varying in\nlayout(location = 0) out highp vec4 pc_fragColor;\n#define gl_FragColor pc_fragColor\nprecision highp float; varying vec2 v; void main() { gl_FragColor = vec4(v, 0, 1); }");
    bad(false, "#define GL_x 1\nvoid main() {}", "reserved");
}
#[test]
fn wrong_shaders() {
    bad(false, "void main() { gl_FragColor = vec4(0); float a = 1.0; }", "No precision");
    bad(true, "void main() { gl_Position = vec3(0); }", "cannot convert");
    bad(true, "void main() { while (true) {} }", "loop");
    bad(true, "float f(); void main() { f(); }", "Undefined");
    bad(true, "void f() { f(); } void main() { f(); }", "Recursive");
    bad(true, "void main() { int gl_x = 1; }", "reserved");
    bad(true, "\nvoid main() { a = 1; }", "0:2: 'a' : undeclared");
    bad(true, "uniform float u; void main() { u = 1.0; }", "l-value");
    bad(true, "void main() { for (int i = 0; i < 4; i++) { i = 2; } }", "Loop index");
}
#[test]
fn linking() {
    let l = Limits { attributes: 2, varyings: 8, vertex_uniforms: 64, fragment_uniforms: 64, ..Limits::default() };
    let v = good(true, "varying vec2 v; attribute vec4 a, b; void main() { v = a.xy + b.xy; }");
    let f = good(false, "precision highp float; varying vec2 v; void main() { gl_FragColor = v.xyxy; }");
    let g = good(false, "precision highp float; varying vec3 v; void main() { gl_FragColor = v.xyxy; }");
    assert_eq!(link(&v, &f, &l, &[]), Ok(()));
    assert!(link(&v, &g, &l, &[]).is_err());
    assert!(link(&v, &f, &l, &[("a".into(), 1), ("b".into(), 1)]).is_err());
}
