//! Renderizador WebGL2: instâncias, mapa de sombra e um único shader para plástico, metal e vidro.

use js_sys::{Float32Array, Object, Reflect, Uint16Array};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{
    CanvasRenderingContext2d, HtmlCanvasElement, WebGl2RenderingContext as GL, WebGlBuffer,
    WebGlFramebuffer, WebGlProgram, WebGlTexture, WebGlUniformLocation, WebGlVertexArrayObject,
};

use super::math::{look_at, mat_mul, ortho, Mat4, V3, v3};
use super::mesh::Mesh;

const SHADOW_SIZE: i32 = 1024;
const ATLAS_GRID: u32 = 9;
const ATLAS_TILE: u32 = 128;
pub const TILE_LETTERS: u32 = 75;
pub const TILE_UNKNOWN: u32 = 80;
pub const NO_TILE: f32 = -1.0;

/// Iluminação das cenas de mesa: direção da luz principal e do reflexo grande nas peças.
pub const TABLE_LIGHT: V3 = v3(-0.4, 0.95, 0.55);
pub const TABLE_SOFTBOX: V3 = v3(-0.5, 0.72, 0.55);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Instance {
    pub model: Mat4,
    /// rgb linear + quanto é metal (0..1).
    pub color: [f32; 4],
    /// índice no atlas (ou NO_TILE), oclusão ambiente, rugosidade, material especial
    /// (0 comum; 1 ficha, 2 moeda, 3 feijão, 4 bola da cartela, 5 papel; ver `marks.rs`).
    pub extra: [f32; 4],
}

const INSTANCE_FLOATS: usize = 24;
const INSTANCE_BYTES: i32 = (INSTANCE_FLOATS * 4) as i32;

pub struct Batch {
    pub mesh: usize,
    pub instances: Vec<Instance>,
}

pub struct Frame {
    pub view_proj: Mat4,
    pub eye: V3,
    pub batches: Vec<Batch>,
    pub glass: Option<Instance>,
    pub ground: Option<Instance>,
    /// Centro e meia-largura da região que recebe sombra.
    pub shadow_center: V3,
    pub shadow_half: f32,
    pub shadows: bool,
    pub light: V3,
    pub softbox: V3,
}

struct GpuMesh {
    vao: WebGlVertexArrayObject,
    count: i32,
}

pub struct Renderer {
    gl: GL,
    main: WebGlProgram,
    depth: WebGlProgram,
    u_vp: Option<WebGlUniformLocation>,
    u_light_vp: Option<WebGlUniformLocation>,
    u_eye: Option<WebGlUniformLocation>,
    u_light: Option<WebGlUniformLocation>,
    u_softbox: Option<WebGlUniformLocation>,
    u_pass: Option<WebGlUniformLocation>,
    u_shadow_on: Option<WebGlUniformLocation>,
    u_depth_vp: Option<WebGlUniformLocation>,
    meshes: Vec<GpuMesh>,
    instances: WebGlBuffer,
    shadow_fbo: WebGlFramebuffer,
    shadow_tex: WebGlTexture,
    atlas: WebGlTexture,
}

const VERTEX: &str = r#"#version 300 es
layout(location=0) in vec3 aPos;
layout(location=1) in vec3 aNormal;
layout(location=2) in mat4 aModel;
layout(location=6) in vec4 aColor;
layout(location=7) in vec4 aExtra;
uniform mat4 uVP;
uniform mat4 uLightVP;
out vec3 vWorld;
out vec3 vNormal;
out vec3 vObject;
out vec4 vColor;
out vec4 vExtra;
out vec3 vShadow;
flat out vec2 vCenter;
void main() {
  vec4 world = aModel * vec4(aPos, 1.0);
  vec3 s2 = vec3(dot(aModel[0].xyz, aModel[0].xyz), dot(aModel[1].xyz, aModel[1].xyz), dot(aModel[2].xyz, aModel[2].xyz));
  vNormal = mat3(aModel) * (aNormal / max(s2, vec3(1e-8)));
  vWorld = world.xyz;
  vObject = aPos;
  vCenter = aModel[3].xz;
  vColor = aColor;
  vExtra = aExtra;
  vec4 l = uLightVP * world;
  vShadow = l.xyz * 0.5 + 0.5;
  gl_Position = uVP * world;
}"#;

const FRAGMENT: &str = r#"#version 300 es
precision highp float;
precision highp sampler2DShadow;
in vec3 vWorld;
in vec3 vNormal;
in vec3 vObject;
in vec4 vColor;
in vec4 vExtra;
in vec3 vShadow;
flat in vec2 vCenter;
uniform vec3 uEye;
uniform vec3 uLight;
uniform vec3 uSoftbox;
uniform int uPass;
uniform float uShadowOn;
uniform sampler2D uAtlas;
uniform sampler2DShadow uShadow;
out vec4 outColor;

// Estúdio procedural: gradiente quente, um softbox grande e uma faixa de luz lateral.
vec3 studio(vec3 d, float rough) {
  vec3 c = mix(vec3(0.17, 0.12, 0.08), vec3(0.82, 0.82, 0.84), smoothstep(-0.4 - rough, 0.65 + rough, d.y));
  float box = smoothstep(0.84 - rough * 0.5, 0.92 + rough * 0.1, dot(d, uSoftbox));
  float strip = smoothstep(0.16 + rough * 0.4, 0.04, abs(d.x - 0.78)) * smoothstep(-0.3, 0.3, d.y);
  return c + vec3(1.0, 0.97, 0.9) * (box * 2.6 * (1.0 - rough * 0.8) + strip * 0.7);
}

// Número grande (sem a letra) ou, na casa livre, uma estrela. `p` vai de -1 a 1 no disco.
float faceInk(vec2 p, float tile) {
  if (tile < -0.5) {
    const float k = 6.2831853 / 5.0;
    float a = mod(atan(p.x, -p.y) + k * 0.5, k) - k * 0.5;
    vec2 q = length(p) * vec2(cos(a), abs(sin(a)));
    vec2 tip = vec2(0.72, 0.0), dent = 0.33 * vec2(cos(k * 0.5), sin(k * 0.5));
    vec2 e = dent - tip;
    float d = (e.x * (q.y - tip.y) - e.y * (q.x - tip.x)) / length(e);
    float aa = max(fwidth(length(p)), 0.001);
    return smoothstep(-aa, aa, d);
  }
  vec2 uv = vec2(0.5, 0.535) + clamp(p, -1.1, 1.1) * 0.40;
  vec2 cell = vec2(mod(tile, 9.0), floor(tile / 9.0));
  return texture(uAtlas, (cell + uv) / 9.0).r * step(0.31, uv.y);
}

// `radius` em texels: sombra mais macia quanto maior.
float shadowAt(vec3 p, float radius) {
  if (uShadowOn < 0.5 || any(lessThan(p, vec3(0.0))) || any(greaterThan(p, vec3(1.0)))) return 1.0;
  float t = radius / 1024.0;
  float s = 0.0;
  for (int x = -1; x <= 1; x++)
    for (int y = -1; y <= 1; y++)
      s += texture(uShadow, vec3(p.xy + vec2(x, y) * t, p.z));
  return s / 9.0;
}

void main() {
  if (uPass == 2) {
    bool paper = vExtra.w > 4.5;
    float fade = paper ? 1.35 : 1.0 - smoothstep(0.35, 1.0, length(vObject.xz));
    float dark = 1.0 - shadowAt(vShadow, 1.1);
    // No papel: três raios somados imitam a penumbra de uma lâmpada grande.
    if (paper) dark = (dark + 2.0 * (1.0 - shadowAt(vShadow, 4.0)) + 2.0 * (1.0 - shadowAt(vShadow, 8.0))) / 5.0;
    float a = dark * 0.34 * fade;
    outColor = vec4((paper ? vec3(0.13, 0.06, 0.02) : vec3(0.0)) * a, a);
    return;
  }

  vec3 N = normalize(vNormal);
  vec3 V = normalize(uEye - vWorld);
  if (dot(N, V) < 0.0) N = -N;
  float ndv = clamp(dot(N, V), 0.0, 1.0);
  float fres = pow(1.0 - ndv, 5.0);
  vec3 R = reflect(-V, N);

  if (uPass == 1) {
    float edge = pow(1.0 - ndv, 2.6);
    vec3 refl = studio(R, 0.0);
    // Brilho que se desfaz nas bordas: sobre a mesa escura um disco nítido parecia um objeto.
    float shine = pow(smoothstep(0.80, 1.0, dot(R, uSoftbox)), 1.6) * 0.42;
    float a = clamp(0.03 + edge * 0.34 + shine, 0.0, 0.9);
    vec3 tint = mix(vec3(0.93, 0.97, 1.0), refl, 0.5);
    outColor = vec4(pow(min(tint, vec3(1.0)), vec3(1.0 / 2.2)) * a, a);
    return;
  }

  vec3 base = vColor.rgb;
  float metal = vColor.a;
  float ao = vExtra.y;
  float rough = vExtra.z;

  int kind = int(vExtra.w + 0.5);
  float gloss = 1.0; // tinta impressa não reflete, senão o número desbota
  float tile = floor(vExtra.x + 0.5);
  const vec3 CREAM = vec3(0.93, 0.84, 0.66);
  const vec3 INK = vec3(0.022, 0.014, 0.01);
  if (kind == 1 || kind == 2) {
    float r = length(vObject.xz);
    float aa = max(fwidth(r), 0.001);
    float inlay = 1.0 - smoothstep(0.74 - aa, 0.74 + aa, r);
    float ink = vObject.y > 0.5 ? faceInk(vObject.xz / 0.74, tile) * inlay : 0.0;
    float spokes = cos(atan(vObject.z, vObject.x) * 6.0);
    if (kind == 1) {
      float sa = max(fwidth(spokes), 0.001);
      vec3 body = base;
      base = mix(base, CREAM, smoothstep(0.5 - sa, 0.5 + sa, spokes) * (1.0 - inlay));
      float ring = smoothstep(0.66 - aa, 0.66 + aa, r);
      vec3 face = mix(CREAM * 1.04, body, ring);
      base = mix(base, mix(face, tile < -0.5 ? body : INK, ink), inlay);
      gloss = 1.0 - 0.85 * ink;
    } else {
      // Número em baixo-relevo: fundo fosco e escurecido, com fio de perolado na borda.
      float beads = smoothstep(0.66, 0.68, r) * (1.0 - smoothstep(0.71, 0.73, r)) * (0.5 + 0.5 * cos(atan(vObject.z, vObject.x) * 44.0));
      // Metal torneado: dois feixes de luz opostos varrem a face, sempre do lado da lâmpada.
      float a = atan(vWorld.z - vCenter.y, vWorld.x - vCenter.x) + 2.2;
      float flat_ = smoothstep(0.9, 1.0, abs(normalize(vNormal).y));
      base *= mix(1.0, 0.62 + 1.0 * pow(abs(cos(a)), 5.0), flat_);
      if (vObject.y > 0.5 && r < 0.74) {
        vec2 q = vObject.xz / 0.74;
        float rim = faceInk(q - 0.03, tile) - faceInk(q + 0.03, tile);
        base *= 1.0 + 1.3 * max(rim, 0.0);
      }
      base = mix(base, base * 0.45, beads * inlay);
      base = mix(base, vec3(0.13, 0.05, 0.012), ink);
      metal = mix(metal, 0.0, ink);
      gloss = 1.0 - 0.8 * ink;
    }
  } else if (kind == 3) {
    // Rajado do feijão carioca.
    vec3 o = vObject;
    float flow = sin(o.z * 15.0 + sin(o.x * 5.0 + o.y * 3.0) * 2.0 + o.y * 5.0);
    float broken = 0.5 + 0.5 * sin(o.x * 11.0 + sin(o.z * 7.0) * 2.0);
    float streak = smoothstep(0.25, 0.9, flow) * smoothstep(0.1, 0.7, broken);
    base = mix(base, vec3(0.11, 0.028, 0.012), streak * 0.75);
  } else if (kind == 4) {
    vec3 o = normalize(vObject);
    float r = length(o.xy) / 0.74;
    float aa = max(fwidth(r), 0.001);
    float disc = o.z > 0.0 ? 1.0 - smoothstep(1.0 - aa, 1.0 + aa, r) : 0.0;
    float ring = smoothstep(0.91 - aa, 0.91 + aa, r);
    float ink = faceInk(vec2(o.x, -o.y) / 0.74, tile);
    vec3 face = mix(vec3(0.94, 0.92, 0.86), tile < -0.5 ? base * 0.8 : INK, ink);
    base = mix(base, mix(face, base * 0.55, ring), disc);
    gloss = 1.0 - 0.6 * ink * disc;
  } else if (vExtra.x >= 0.0) {
    // Dois discos brancos opostos, com o número projetado no polo Z da bola.
    vec3 o = normalize(vObject);
    float r = length(o.xy) / 0.66;
    float aa = max(fwidth(r), 0.001);
    float disc = 1.0 - smoothstep(1.0 - aa, 1.0 + aa, r);
    float ring = disc * smoothstep(0.90 - aa, 0.90 + aa, r);
    vec2 p = o.xy / 0.66;
    if (o.z < 0.0) p.x = -p.x;
    vec2 uv = clamp(vec2(p.x, -p.y) * 0.5 + 0.5, 0.01, 0.99);
    vec2 cell = vec2(mod(tile, 9.0), floor(tile / 9.0));
    float ink = texture(uAtlas, (cell + uv) / 9.0).r;
    vec3 face = mix(vec3(0.94, 0.92, 0.86), vec3(0.018, 0.016, 0.02), ink);
    face = mix(face, base * 0.55, ring);
    base = mix(base, face, disc);
  }

  float ndl = max(dot(N, uLight), 0.0);
  float lit = ndl * shadowAt(vShadow, 1.1);
  vec3 ambient = mix(vec3(0.34, 0.28, 0.22), vec3(0.58, 0.60, 0.64), N.y * 0.5 + 0.5) * ao;
  vec3 diffuse = base * (1.0 - metal) * (ambient + vec3(1.0, 0.95, 0.86) * 0.72 * lit);
  vec3 f0 = mix(vec3(0.04), base, metal);
  vec3 f = f0 + (max(vec3(1.0 - rough), f0) - f0) * fres;
  vec3 spec = gloss * studio(R, rough) * f * mix(1.0, ao, 0.7) * mix(0.72 + 0.28 * lit, 1.0, 1.0 - metal);
  vec3 color = diffuse + spec;
  outColor = vec4(pow(clamp(color, 0.0, 1.0), vec3(1.0 / 2.2)), 1.0);
}"#;

const DEPTH_VERTEX: &str = r#"#version 300 es
layout(location=0) in vec3 aPos;
layout(location=2) in mat4 aModel;
uniform mat4 uVP;
void main() { gl_Position = uVP * aModel * vec4(aPos, 1.0); }"#;

const DEPTH_FRAGMENT: &str = r#"#version 300 es
precision mediump float;
void main() {}"#;

fn js_err(what: &str) -> JsValue {
    JsValue::from_str(what)
}

fn compile(gl: &GL, vertex: &str, fragment: &str) -> Result<WebGlProgram, JsValue> {
    let program = gl.create_program().ok_or_else(|| js_err("program"))?;
    for (kind, source) in [(GL::VERTEX_SHADER, vertex), (GL::FRAGMENT_SHADER, fragment)] {
        let shader = gl.create_shader(kind).ok_or_else(|| js_err("shader"))?;
        gl.shader_source(&shader, source);
        gl.compile_shader(&shader);
        if !gl
            .get_shader_parameter(&shader, GL::COMPILE_STATUS)
            .as_bool()
            .unwrap_or(false)
        {
            return Err(js_err(&format!(
                "WebGL shader: {}",
                gl.get_shader_info_log(&shader).unwrap_or_default()
            )));
        }
        gl.attach_shader(&program, &shader);
        gl.delete_shader(Some(&shader));
    }
    gl.link_program(&program);
    if gl
        .get_program_parameter(&program, GL::LINK_STATUS)
        .as_bool()
        .unwrap_or(false)
    {
        Ok(program)
    } else {
        Err(js_err(&format!(
            "WebGL link: {}",
            gl.get_program_info_log(&program).unwrap_or_default()
        )))
    }
}

impl Renderer {
    pub fn new(canvas: &HtmlCanvasElement, meshes: &[Mesh]) -> Result<Self, JsValue> {
        let attrs = Object::new();
        for (k, v) in [
            ("alpha", JsValue::TRUE),
            ("antialias", JsValue::TRUE),
            ("powerPreference", JsValue::from_str("low-power")),
        ] {
            Reflect::set(&attrs, &JsValue::from_str(k), &v)?;
        }
        let gl: GL = canvas
            .get_context_with_context_options("webgl2", &attrs)?
            .ok_or_else(|| js_err("WebGL2 indisponível"))?
            .dyn_into()?;

        let main = compile(&gl, VERTEX, FRAGMENT)?;
        let depth = compile(&gl, DEPTH_VERTEX, DEPTH_FRAGMENT)?;
        let instances = gl.create_buffer().ok_or_else(|| js_err("buffer"))?;
        let meshes = meshes
            .iter()
            .map(|m| upload_mesh(&gl, m, &instances))
            .collect::<Result<Vec<_>, _>>()?;
        let (shadow_fbo, shadow_tex) = create_shadow_target(&gl)?;
        let atlas = gl.create_texture().ok_or_else(|| js_err("texture"))?;

        gl.use_program(Some(&main));
        gl.uniform1i(gl.get_uniform_location(&main, "uAtlas").as_ref(), 0);
        gl.uniform1i(gl.get_uniform_location(&main, "uShadow").as_ref(), 1);

        let loc = |p: &WebGlProgram, name: &str| gl.get_uniform_location(p, name);
        let renderer = Self {
            u_vp: loc(&main, "uVP"),
            u_light_vp: loc(&main, "uLightVP"),
            u_eye: loc(&main, "uEye"),
            u_light: loc(&main, "uLight"),
            u_softbox: loc(&main, "uSoftbox"),
            u_pass: loc(&main, "uPass"),
            u_shadow_on: loc(&main, "uShadowOn"),
            u_depth_vp: loc(&depth, "uVP"),
            gl: gl.clone(),
            main,
            depth,
            meshes,
            instances,
            shadow_fbo,
            shadow_tex,
            atlas,
        };
        renderer.paint_atlas()?;
        Ok(renderer)
    }

    /// Desenha os números num canvas 2D e envia como textura. Repetido quando as fontes carregam.
    pub fn paint_atlas(&self) -> Result<(), JsValue> {
        let size = ATLAS_GRID * ATLAS_TILE;
        let canvas: HtmlCanvasElement = web_sys::window()
            .and_then(|w| w.document())
            .ok_or_else(|| js_err("document"))?
            .create_element("canvas")?
            .dyn_into()?;
        canvas.set_width(size);
        canvas.set_height(size);
        let ctx: CanvasRenderingContext2d = canvas
            .get_context("2d")?
            .ok_or_else(|| js_err("2d"))?
            .dyn_into()?;
        ctx.set_fill_style_str("#000");
        ctx.fill_rect(0.0, 0.0, size as f64, size as f64);
        ctx.set_fill_style_str("#fff");
        ctx.set_text_align("center");
        ctx.set_text_baseline("alphabetic");
        let font = |px: u32| format!("800 {px}px 'Plus Jakarta Sans', system-ui, sans-serif");

        for i in 0..=TILE_UNKNOWN {
            let cx = ((i % ATLAS_GRID) * ATLAS_TILE + ATLAS_TILE / 2) as f64;
            let top = ((i / ATLAS_GRID) * ATLAS_TILE) as f64;
            if i < TILE_LETTERS {
                let num = i as u8 + 1;
                ctx.set_font(&font(30));
                ctx.fill_text(&crate::bingo::letter_for(num).to_string(), cx, top + 36.0)?;
                ctx.set_font(&font(66));
                ctx.fill_text(&num.to_string(), cx, top + 92.0)?;
                // Como nas bolas de verdade, o traço diferencia 6 de 9 (e 66 de 99).
                if matches!(num, 6 | 9) {
                    ctx.fill_rect(cx - 16.0, top + 99.0, 32.0, 6.0);
                }
            } else {
                let text = if i == TILE_UNKNOWN {
                    "?".to_string()
                } else {
                    ['B', 'I', 'N', 'G', 'O'][(i - TILE_LETTERS) as usize].to_string()
                };
                ctx.set_font(&font(92));
                ctx.fill_text(&text, cx, top + 97.0)?;
            }
        }

        let gl = &self.gl;
        gl.active_texture(GL::TEXTURE0);
        gl.bind_texture(GL::TEXTURE_2D, Some(&self.atlas));
        gl.tex_image_2d_with_u32_and_u32_and_html_canvas_element(
            GL::TEXTURE_2D,
            0,
            GL::RGBA as i32,
            GL::RGBA,
            GL::UNSIGNED_BYTE,
            &canvas,
        )?;
        gl.generate_mipmap(GL::TEXTURE_2D);
        for (k, v) in [
            (GL::TEXTURE_MIN_FILTER, GL::LINEAR_MIPMAP_LINEAR),
            (GL::TEXTURE_MAG_FILTER, GL::LINEAR),
            (GL::TEXTURE_WRAP_S, GL::CLAMP_TO_EDGE),
            (GL::TEXTURE_WRAP_T, GL::CLAMP_TO_EDGE),
            // Além disso os blocos vizinhos do atlas começariam a se misturar.
            (GL::TEXTURE_MAX_LEVEL, 4),
        ] {
            gl.tex_parameteri(GL::TEXTURE_2D, k, v as i32);
        }
        Ok(())
    }

    fn draw(&self, mesh: usize, instances: &[Instance]) {
        if instances.is_empty() {
            return;
        }
        let gl = &self.gl;
        let m = &self.meshes[mesh];
        // SAFETY: Instance é repr(C) só com f32, sem preenchimento entre campos.
        let floats = unsafe {
            std::slice::from_raw_parts(
                instances.as_ptr() as *const f32,
                instances.len() * INSTANCE_FLOATS,
            )
        };
        gl.bind_buffer(GL::ARRAY_BUFFER, Some(&self.instances));
        gl.buffer_data_with_array_buffer_view(
            GL::ARRAY_BUFFER,
            &Float32Array::from(floats),
            GL::DYNAMIC_DRAW,
        );
        gl.bind_vertex_array(Some(&m.vao));
        gl.draw_elements_instanced_with_i32(
            GL::TRIANGLES,
            m.count,
            GL::UNSIGNED_SHORT,
            0,
            instances.len() as i32,
        );
    }

    pub fn render(&self, frame: &Frame, width: i32, height: i32, glass_mesh: usize, ground_mesh: usize) {
        let gl = &self.gl;
        let (light, softbox) = (frame.light.normalized(), frame.softbox.normalized());
        let light_vp = mat_mul(
            &ortho(frame.shadow_half, 0.1, 12.0),
            &look_at(frame.shadow_center + light * 6.0, frame.shadow_center),
        );

        gl.disable(GL::BLEND);
        gl.enable(GL::DEPTH_TEST);
        gl.depth_mask(true);

        if frame.shadows {
            gl.bind_framebuffer(GL::FRAMEBUFFER, Some(&self.shadow_fbo));
            gl.viewport(0, 0, SHADOW_SIZE, SHADOW_SIZE);
            gl.clear(GL::DEPTH_BUFFER_BIT);
            gl.enable(GL::POLYGON_OFFSET_FILL);
            gl.polygon_offset(2.0, 6.0);
            gl.use_program(Some(&self.depth));
            gl.uniform_matrix4fv_with_f32_array(self.u_depth_vp.as_ref(), false, &light_vp);
            for b in &frame.batches {
                self.draw(b.mesh, &b.instances);
            }
            gl.disable(GL::POLYGON_OFFSET_FILL);
            gl.bind_framebuffer(GL::FRAMEBUFFER, None);
        }

        gl.viewport(0, 0, width, height);
        gl.clear_color(0.0, 0.0, 0.0, 0.0);
        gl.clear(GL::COLOR_BUFFER_BIT | GL::DEPTH_BUFFER_BIT);
        gl.use_program(Some(&self.main));
        gl.active_texture(GL::TEXTURE0);
        gl.bind_texture(GL::TEXTURE_2D, Some(&self.atlas));
        gl.active_texture(GL::TEXTURE1);
        gl.bind_texture(GL::TEXTURE_2D, Some(&self.shadow_tex));
        gl.uniform_matrix4fv_with_f32_array(self.u_vp.as_ref(), false, &frame.view_proj);
        gl.uniform_matrix4fv_with_f32_array(self.u_light_vp.as_ref(), false, &light_vp);
        gl.uniform3f(self.u_eye.as_ref(), frame.eye.x, frame.eye.y, frame.eye.z);
        gl.uniform3f(self.u_light.as_ref(), light.x, light.y, light.z);
        gl.uniform3f(self.u_softbox.as_ref(), softbox.x, softbox.y, softbox.z);
        gl.uniform1f(self.u_shadow_on.as_ref(), frame.shadows as u8 as f32);

        gl.uniform1i(self.u_pass.as_ref(), 0);
        for b in &frame.batches {
            self.draw(b.mesh, &b.instances);
        }

        // Transparentes: saída com alfa pré-multiplicado.
        gl.enable(GL::BLEND);
        gl.blend_func(GL::ONE, GL::ONE_MINUS_SRC_ALPHA);
        gl.depth_mask(false);
        if let (Some(ground), true) = (frame.ground, frame.shadows) {
            gl.uniform1i(self.u_pass.as_ref(), 2);
            self.draw(ground_mesh, &[ground]);
        }
        if let Some(glass) = frame.glass {
            gl.uniform1i(self.u_pass.as_ref(), 1);
            gl.enable(GL::CULL_FACE);
            for side in [GL::FRONT, GL::BACK] {
                gl.cull_face(side);
                self.draw(glass_mesh, &[glass]);
            }
            gl.disable(GL::CULL_FACE);
        }
        gl.depth_mask(true);
        gl.bind_vertex_array(None);
    }
}

fn upload_mesh(gl: &GL, mesh: &Mesh, instances: &WebGlBuffer) -> Result<GpuMesh, JsValue> {
    let vao = gl.create_vertex_array().ok_or_else(|| js_err("vao"))?;
    gl.bind_vertex_array(Some(&vao));

    gl.bind_buffer(GL::ARRAY_BUFFER, gl.create_buffer().as_ref());
    gl.buffer_data_with_array_buffer_view(
        GL::ARRAY_BUFFER,
        &Float32Array::from(mesh.vertices.as_slice()),
        GL::STATIC_DRAW,
    );
    for (slot, offset) in [(0, 0), (1, 12)] {
        gl.enable_vertex_attrib_array(slot);
        gl.vertex_attrib_pointer_with_i32(slot, 3, GL::FLOAT, false, 24, offset);
    }

    gl.bind_buffer(GL::ELEMENT_ARRAY_BUFFER, gl.create_buffer().as_ref());
    gl.buffer_data_with_array_buffer_view(
        GL::ELEMENT_ARRAY_BUFFER,
        &Uint16Array::from(mesh.indices.as_slice()),
        GL::STATIC_DRAW,
    );

    gl.bind_buffer(GL::ARRAY_BUFFER, Some(instances));
    for slot in 2..8 {
        gl.enable_vertex_attrib_array(slot);
        gl.vertex_attrib_pointer_with_i32(
            slot,
            4,
            GL::FLOAT,
            false,
            INSTANCE_BYTES,
            (slot as i32 - 2) * 16,
        );
        gl.vertex_attrib_divisor(slot, 1);
    }
    gl.bind_vertex_array(None);
    Ok(GpuMesh { vao, count: mesh.indices.len() as i32 })
}

fn create_shadow_target(gl: &GL) -> Result<(WebGlFramebuffer, WebGlTexture), JsValue> {
    let tex = gl.create_texture().ok_or_else(|| js_err("shadow texture"))?;
    gl.bind_texture(GL::TEXTURE_2D, Some(&tex));
    gl.tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_u8_array(
        GL::TEXTURE_2D,
        0,
        GL::DEPTH_COMPONENT16 as i32,
        SHADOW_SIZE,
        SHADOW_SIZE,
        0,
        GL::DEPTH_COMPONENT,
        GL::UNSIGNED_SHORT,
        None,
    )?;
    for (k, v) in [
        (GL::TEXTURE_MIN_FILTER, GL::LINEAR),
        (GL::TEXTURE_MAG_FILTER, GL::LINEAR),
        (GL::TEXTURE_WRAP_S, GL::CLAMP_TO_EDGE),
        (GL::TEXTURE_WRAP_T, GL::CLAMP_TO_EDGE),
        (GL::TEXTURE_COMPARE_MODE, GL::COMPARE_REF_TO_TEXTURE),
        (GL::TEXTURE_COMPARE_FUNC, GL::LEQUAL),
    ] {
        gl.tex_parameteri(GL::TEXTURE_2D, k, v as i32);
    }
    let fbo = gl.create_framebuffer().ok_or_else(|| js_err("fbo"))?;
    gl.bind_framebuffer(GL::FRAMEBUFFER, Some(&fbo));
    gl.framebuffer_texture_2d(
        GL::FRAMEBUFFER,
        GL::DEPTH_ATTACHMENT,
        GL::TEXTURE_2D,
        Some(&tex),
        0,
    );
    gl.draw_buffers(&js_sys::Array::of1(&JsValue::from(GL::NONE)));
    gl.read_buffer(GL::NONE);
    gl.bind_framebuffer(GL::FRAMEBUFFER, None);
    Ok((fbo, tex))
}
