//! Drawing on the graphics chip: OpenGL ES 3 without a window system, into buffers (dma-buf) that go to the compositor as they are.
//! The libraries are loaded while running: without them, or with a driver that can't do it, everything is drawn by the processor as before.

use resvg::tiny_skia::Pixmap;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use resvg::tiny_skia::{Color, Transform};

type P = *mut c_void;
const ARGB: u32 = u32::from_le_bytes(*b"AR24");

macro_rules! table {
    ($name:ident { $($f:ident : fn($($a:ty),*) $(-> $r:ty)?;)* }) => {
        #[allow(non_snake_case)]
        pub struct $name { $($f: unsafe extern "C" fn($($a),*) $(-> $r)?,)* }
        impl $name {
            /// SAFETY: `get` returns the functions of these names
            unsafe fn load(get: impl Fn(&CStr) -> P) -> Option<$name> {
                Some($name { $($f: {
                    let p = get(&CString::new(stringify!($f)).ok()?);
                    if p.is_null() { eprintln!("macbar-rs: the graphics driver has no {}", stringify!($f)); return None; }
                    unsafe { std::mem::transmute::<P, unsafe extern "C" fn($($a),*) $(-> $r)?>(p) }
                },)* })
            }
        }
    };
}
table!(Gbm {
    gbm_create_device: fn(c_int) -> P;
    gbm_device_destroy: fn(P);
    gbm_bo_create_with_modifiers2: fn(P, u32, u32, u32, *const u64, c_uint, u32) -> P;
    gbm_bo_destroy: fn(P);
    gbm_bo_get_modifier: fn(P) -> u64;
    gbm_bo_get_plane_count: fn(P) -> c_int;
    gbm_bo_get_fd_for_plane: fn(P, c_int) -> c_int;
    gbm_bo_get_stride_for_plane: fn(P, c_int) -> u32;
    gbm_bo_get_offset: fn(P, c_int) -> u32;
});
table!(Egl {
    eglGetPlatformDisplay: fn(c_uint, P, *const isize) -> P;
    eglInitialize: fn(P, *mut c_int, *mut c_int) -> c_uint;
    eglTerminate: fn(P) -> c_uint;
    eglBindAPI: fn(c_uint) -> c_uint;
    eglQueryString: fn(P, c_int) -> *const c_char;
    eglCreateContext: fn(P, P, P, *const c_int) -> P;
    eglDestroyContext: fn(P, P) -> c_uint;
    eglMakeCurrent: fn(P, P, P, P) -> c_uint;
    eglCreateImageKHR: fn(P, P, c_uint, P, *const c_int) -> P;
    eglDestroyImageKHR: fn(P, P) -> c_uint;
});
table!(Gl {
    glGetError: fn() -> c_uint;
    glGetString: fn(c_uint) -> *const c_char;
    glViewport: fn(c_int, c_int, c_int, c_int);
    glEnable: fn(c_uint);
    glDisable: fn(c_uint);
    glBlendFunc: fn(c_uint, c_uint);
    glClearColor: fn(f32, f32, f32, f32);
    glClear: fn(c_uint);
    glFlush: fn();
    glPixelStorei: fn(c_uint, c_int);
    glReadPixels: fn(c_int, c_int, c_int, c_int, c_uint, c_uint, P);
    glGenTextures: fn(c_int, *mut u32);
    glDeleteTextures: fn(c_int, *const u32);
    glBindTexture: fn(c_uint, u32);
    glActiveTexture: fn(c_uint);
    glTexParameteri: fn(c_uint, c_uint, c_int);
    glTexStorage2D: fn(c_uint, c_int, c_uint, c_int, c_int);
    glTexSubImage2D: fn(c_uint, c_int, c_int, c_int, c_int, c_int, c_uint, c_uint, *const c_void);
    glEGLImageTargetTexture2DOES: fn(c_uint, P);
    glGenFramebuffers: fn(c_int, *mut u32);
    glDeleteFramebuffers: fn(c_int, *const u32);
    glBindFramebuffer: fn(c_uint, u32);
    glFramebufferTexture2D: fn(c_uint, c_uint, c_uint, u32, c_int);
    glCheckFramebufferStatus: fn(c_uint) -> c_uint;
    glGenVertexArrays: fn(c_int, *mut u32);
    glBindVertexArray: fn(u32);
    glDrawArrays: fn(c_uint, c_int, c_int);
    glCreateShader: fn(c_uint) -> u32;
    glShaderSource: fn(u32, c_int, *const *const c_char, *const c_int);
    glCompileShader: fn(u32);
    glGetShaderiv: fn(u32, c_uint, *mut c_int);
    glGetShaderInfoLog: fn(u32, c_int, *mut c_int, *mut c_char);
    glDeleteShader: fn(u32);
    glCreateProgram: fn() -> u32;
    glAttachShader: fn(u32, u32);
    glLinkProgram: fn(u32);
    glGetProgramiv: fn(u32, c_uint, *mut c_int);
    glUseProgram: fn(u32);
    glGetUniformLocation: fn(u32, *const c_char) -> c_int;
    glUniform1i: fn(c_int, c_int);
    glUniform4fv: fn(c_int, c_int, *const f32);
    glGenQueries: fn(c_int, *mut u32);
    glBeginQuery: fn(c_uint, u32);
    glEndQuery: fn(c_uint);
    glGetQueryObjectuiv: fn(u32, c_uint, *mut u32);
});

const TEX2D: u32 = 0x0DE1;
const FB: u32 = 0x8D40;
const COLOR0: u32 = 0x8CE0;
const RGBA: u32 = 0x1908;
const BYTES: u32 = 0x1401;

fn library(name: &CStr) -> Option<impl Fn(&CStr) -> P + Copy + use<>> {
    let h = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    (!h.is_null()).then_some(move |n: &CStr| unsafe { libc::dlsym(h, n.as_ptr()) })
}

/// memory of the graphics chip that other programs can use as well; belongs to no thread
pub struct Dma {
    pub w: u32,
    pub h: u32,
    pub format: u32,
    pub modifier: u64,
    /// file, offset, bytes per line
    pub planes: Vec<(OwnedFd, u32, u32)>,
}

/// a context of its own, current on the thread that made it
struct Core { gl: Gl, egl: Egl, gbm: Gbm, dev: P, dpy: P, ctx: P, _node: OwnedFd }
impl Drop for Core {
    fn drop(&mut self) {
        unsafe {
            (self.egl.eglMakeCurrent)(self.dpy, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            (self.egl.eglDestroyContext)(self.dpy, self.ctx);
            (self.egl.eglTerminate)(self.dpy);
            (self.gbm.gbm_device_destroy)(self.dev);
        }
    }
}
impl Core {
    fn open(node: &std::path::Path) -> Option<Core> {
        let node: OwnedFd = std::fs::File::options().read(true).write(true).open(node).ok()?.into();
        unsafe {
            let gbm = Gbm::load(library(c"libgbm.so.1")?)?;
            let sym = library(c"libEGL.so.1")?;
            let get = sym(c"eglGetProcAddress");
            if get.is_null() { return None; }
            let get = std::mem::transmute::<P, unsafe extern "C" fn(*const c_char) -> P>(get);
            let any = move |n: &CStr| { let p = sym(n); if p.is_null() { get(n.as_ptr()) } else { p } };
            let egl = Egl::load(any)?;
            let dev = (gbm.gbm_create_device)(node.as_raw_fd());
            if dev.is_null() { return None; }
            let null = std::ptr::null_mut();
            let dpy = (egl.eglGetPlatformDisplay)(0x31D7, dev, std::ptr::null());
            let fail = |why: &str| { eprintln!("macbar-rs: no drawing on the graphics chip: {why}"); None };
            if dpy.is_null() || (egl.eglInitialize)(dpy, std::ptr::null_mut(), std::ptr::null_mut()) == 0 {
                (gbm.gbm_device_destroy)(dev);
                return fail("EGL doesn't start");
            }
            let ext = CStr::from_ptr((egl.eglQueryString)(dpy, 0x3055)).to_string_lossy().into_owned();
            let ctx = if ["EGL_KHR_surfaceless_context", "EGL_KHR_no_config_context", "EGL_EXT_image_dma_buf_import_modifiers"].iter().all(|e| ext.contains(e)) {
                (egl.eglBindAPI)(0x30A0);
                (egl.eglCreateContext)(dpy, null, null, [0x3098, 3, 0x30FB, 0, 0x3038].as_ptr())
            } else { null };
            if ctx.is_null() || (egl.eglMakeCurrent)(dpy, null, null, ctx) == 0 {
                (egl.eglTerminate)(dpy);
                (gbm.gbm_device_destroy)(dev);
                return fail("the driver is too old");
            }
            let gl = Gl::load(move |n| get(n.as_ptr()))?;
            let c = Core { gl, egl, gbm, dev, dpy, ctx, _node: node };
            // drawing "on the graphics chip" by the processor would be the slowest way of all
            let name = CStr::from_ptr((c.gl.glGetString)(0x1F01)).to_string_lossy().into_owned();
            if ["llvmpipe", "softpipe", "swrast"].iter().any(|s| name.contains(s)) { return fail(&name); }
            Some(c)
        }
    }
}

/// a picture in the graphics memory
pub struct Tex { core: Rc<Core>, id: u32, fbo: u32, image: P, pub w: u32, pub h: u32, deep: bool }
impl Drop for Tex {
    fn drop(&mut self) {
        let (gl, egl) = (&self.core.gl, &self.core.egl);
        unsafe {
            if self.fbo != 0 { (gl.glDeleteFramebuffers)(1, &self.fbo); }
            (gl.glDeleteTextures)(1, &self.id);
            if !self.image.is_null() { (egl.eglDestroyImageKHR)(self.core.dpy, self.image); }
        }
    }
}

const VERTEX: &str = "#version 300 es
precision highp float;
uniform vec4 u[16];
out vec2 p;
void main() {
    vec2 c = vec2(gl_VertexID & 1, gl_VertexID >> 1);
    p = u[0].xy + c * u[0].zw;
    gl_Position = vec4(p / u[1].xy * 2.0 - 1.0, 0.0, 1.0);
}";
const HEAD: &str = "#version 300 es
precision highp float;
precision highp sampler2D;
uniform vec4 u[16];
uniform sampler2D a, b;
in vec2 p;
out vec4 o;
";

/// the shaders; u[0] is the rectangle in pixels, u[1] the size of what is drawn into and the opacity
#[derive(Clone, Copy, PartialEq)]
pub enum Prog { Copy, Area, Box, Slab, Blur, Bubble, Lifted, Differ, Turned, Dust }
const PROGS: [(&str, Prog); 10] = [
    (include_str!("shaders/copy.frag"), Prog::Copy),
    (include_str!("shaders/area.frag"), Prog::Area),
    (include_str!("shaders/box.frag"), Prog::Box),
    (include_str!("shaders/slab.frag"), Prog::Slab),
    (include_str!("shaders/blur.frag"), Prog::Blur),
    (include_str!("shaders/bubble.frag"), Prog::Bubble),
    (include_str!("shaders/lifted.frag"), Prog::Lifted),
    (include_str!("shaders/differ.frag"), Prog::Differ),
    (include_str!("shaders/turned.frag"), Prog::Turned),
    (include_str!("shaders/dust.frag"), Prog::Dust),
];

pub struct Gpu { core: Rc<Core>, progs: [std::cell::Cell<(u32, i32)>; PROGS.len()], query: u32, broken: std::cell::Cell<bool>,
    /// pictures drawn by the processor that have been handed over; they go when the original does
    kept: RefCell<HashMap<usize, (Weak<Pixmap>, Rc<Tex>)>>,
    /// desktops behind the glass by their number
    /// the frame buffer that is drawn into, 0 = unknown
    into: std::cell::Cell<u32>,
    backs: RefCell<Vec<(u64, Rc<Tex>)>>,
    /// the same, but put together here: the one behind an open panel must not be crowded out by the others
    lives: RefCell<Vec<(u64, Rc<Tex>)>> }
impl Gpu {
    /// `dev`: the device the compositor draws with
    pub fn open(dev: Option<u64>) -> Option<Gpu> {
        if pretend("open") { return None; }
        if std::env::var_os("MACBAR_NO_GPU").is_some() { return None; }
        let core = Rc::new(Core::open(&node(dev)?)?);
        let (mut vao, mut query) = (0, 0);
        let gl = &core.gl;
        unsafe {
            (gl.glGenVertexArrays)(1, &mut vao);
            (gl.glBindVertexArray)(vao);
            (gl.glGenQueries)(1, &mut query);
            (gl.glPixelStorei)(0x0CF5, 1);
            (gl.glDisable)(0x0BD0);
        }
        Some(Gpu { core, progs: std::array::from_fn(|_| (0, 0).into()), query, broken: false.into(), kept: Default::default(), backs: Default::default(), lives: Default::default(), into: 0.into() })
    }
    pub fn name(&self) -> String { unsafe { CStr::from_ptr((self.core.gl.glGetString)(0x1F01)) }.to_string_lossy().into_owned() }
    /// something went wrong since the last question: better not to go on with it
    pub fn failed(&self) -> bool {
        let e = unsafe { (self.core.gl.glGetError)() };
        if e != 0 { eprintln!("macbar-rs: graphics error {e:#x}"); }
        self.broken.get() || e != 0
    }
    fn program(&self, p: Prog) -> (u32, i32) {
        let i = PROGS.iter().position(|q| q.1 == p).unwrap_or(0);
        if self.progs[i].get().0 == 0 {
            let q = self.build(PROGS[i].0).unwrap_or_else(|e| { eprintln!("macbar-rs: shader {i}: {e}"); self.broken.set(true); (0, -1) });
            self.progs[i].set(q);
        }
        self.progs[i].get()
    }
    fn build(&self, frag: &str) -> Result<(u32, i32), String> {
        let gl = &self.core.gl;
        unsafe {
            let prog = (gl.glCreateProgram)();
            for (kind, src) in [(0x8B31, VERTEX.to_owned()), (0x8B30, format!("{HEAD}{frag}"))] {
                let s = (gl.glCreateShader)(kind);
                let c = CString::new(src).map_err(|e| e.to_string())?;
                (gl.glShaderSource)(s, 1, &c.as_ptr(), std::ptr::null());
                (gl.glCompileShader)(s);
                let mut ok = 0;
                (gl.glGetShaderiv)(s, 0x8B81, &mut ok);
                if ok == 0 {
                    let mut log = [0 as c_char; 2048];
                    (gl.glGetShaderInfoLog)(s, 2047, std::ptr::null_mut(), log.as_mut_ptr());
                    return Err(CStr::from_ptr(log.as_ptr()).to_string_lossy().into_owned());
                }
                (gl.glAttachShader)(prog, s);
                (gl.glDeleteShader)(s);
            }
            (gl.glLinkProgram)(prog);
            let mut ok = 0;
            (gl.glGetProgramiv)(prog, 0x8B82, &mut ok);
            if ok == 0 { return Err("doesn't link".into()); }
            (gl.glUseProgram)(prog);
            for (n, i) in [(c"a", 0), (c"b", 1)] { (gl.glUniform1i)((gl.glGetUniformLocation)(prog, n.as_ptr()), i); }
            Ok((prog, (gl.glGetUniformLocation)(prog, c"u".as_ptr())))
        }
    }

    // pictures

    fn tex(&self, w: u32, h: u32) -> Tex {
        let mut id = 0;
        let gl = &self.core.gl;
        unsafe {
            (gl.glGenTextures)(1, &mut id);
            (gl.glActiveTexture)(0x84C0);
            (gl.glBindTexture)(TEX2D, id);
            for (k, v) in [(0x2801, 0x2601), (0x2800, 0x2601), (0x2802, 0x812F), (0x2803, 0x812F)] { (gl.glTexParameteri)(TEX2D, k, v); }
        }
        Tex { core: self.core.clone(), id, fbo: 0, image: std::ptr::null_mut(), w, h, deep: false }
    }
    fn target(&self, mut t: Tex) -> Option<Tex> {
        let gl = &self.core.gl;
        unsafe {
            (gl.glGenFramebuffers)(1, &mut t.fbo);
            self.into.set(0);
            (gl.glBindFramebuffer)(FB, t.fbo);
            (gl.glFramebufferTexture2D)(FB, COLOR0, TEX2D, t.id, 0);
            ((gl.glCheckFramebufferStatus)(FB) == 0x8CD5).then_some(t)
        }
    }
    /// to draw into; `deep`: more than 8 bits for a colour, without transparency
    pub fn canvas(&self, w: u32, h: u32, deep: bool) -> Option<Tex> {
        let mut t = self.tex(w.max(1), h.max(1));
        t.deep = deep;
        unsafe { (self.core.gl.glTexStorage2D)(TEX2D, 1, if deep { 0x8059 } else { 0x8058 }, t.w as i32, t.h as i32) };
        self.target(t)
    }
    pub fn upload(&self, p: &Pixmap) -> Tex {
        let t = self.tex(p.width(), p.height());
        let gl = &self.core.gl;
        unsafe {
            (gl.glTexStorage2D)(TEX2D, 1, 0x8058, t.w as i32, t.h as i32);
            (gl.glTexSubImage2D)(TEX2D, 0, 0, 0, t.w as i32, t.h as i32, RGBA, BYTES, p.data().as_ptr().cast());
        }
        t
    }
    /// left, top, right, bottom of a picture
    pub fn part(&self, p: &Pixmap, [l, t, r, b]: [u32; 4]) -> Tex {
        let x = self.tex(r - l, b - t);
        let gl = &self.core.gl;
        unsafe {
            (gl.glTexStorage2D)(TEX2D, 1, 0x8058, x.w as i32, x.h as i32);
            // the rest of each row is skipped
            (gl.glPixelStorei)(0x0CF2, p.width() as c_int);
            (gl.glTexSubImage2D)(TEX2D, 0, 0, 0, x.w as i32, x.h as i32, RGBA, BYTES, p.data()[((t * p.width() + l) * 4) as usize..].as_ptr().cast());
            (gl.glPixelStorei)(0x0CF2, 0);
        }
        x
    }
    /// the desktop behind the glass, with more than 8 bits: what is this soft shows every step
    pub fn backdrop(&self, b: &super::glass::Backdrop) -> Option<Rc<Tex>> {
        if let Some(t) = self.lives.borrow().iter().find(|t| t.0 == b.id) { return Some(t.1.clone()); }
        if b.px.len() != b.w * b.h || b.w == 0 { return None; }
        let mut v = self.backs.borrow_mut();
        if let Some(i) = v.iter().position(|t| t.0 == b.id) { return Some(v[i].1.clone()); }
        let mut t = self.tex(b.w as u32, b.h as u32);
        t.deep = true;
        let t = Rc::new(t);
        let px: Vec<u32> = b.px.iter().map(|p| { let [r, g, b] = p.map(|v| (v.clamp(0.0, 1.0) * 1023.0 + 0.5) as u32); r | g << 10 | b << 20 | 3 << 30 }).collect();
        unsafe {
            (self.core.gl.glTexStorage2D)(TEX2D, 1, 0x8059, b.w as i32, b.h as i32);
            (self.core.gl.glTexSubImage2D)(TEX2D, 0, 0, 0, b.w as i32, b.h as i32, RGBA, 0x8368, px.as_ptr().cast());
        }
        let t = match b.todo { Some(k) => Rc::new(self.mixed(&t, k)?), None => t };
        // a popover, Spotlight, popups and the volume at most at the same time
        if v.len() >= 5 { v.remove(0); }
        v.push((b.id, t.clone()));
        Some(t)
    }
    /// a finished picture in the place of an older one
    pub fn swap(&self, old: u64, id: u64, t: Tex) {
        let mut v = self.lives.borrow_mut();
        v.retain(|b| b.0 != old);
        if v.len() >= 24 { v.remove(0); }
        v.push((id, Rc::new(t)));
    }
    /// nothing on the screen needs them any more
    pub fn forget(&self) { self.backs.borrow_mut().clear(); self.lives.borrow_mut().clear(); }
    /// a picture that is needed again and again
    pub fn keep(&self, p: &Arc<Pixmap>) -> Rc<Tex> {
        let at = Arc::as_ptr(p) as usize;
        if let Some((_, t)) = self.kept.borrow().get(&at) { return t.clone(); }
        let t = Rc::new(self.upload(p));
        let mut k = self.kept.borrow_mut();
        // the weak reference makes sure that the address isn't used again
        k.retain(|_, v| v.0.strong_count() > 0);
        k.insert(at, (Arc::downgrade(p), t.clone()));
        t
    }
    pub fn read(&self, t: &Tex) -> Option<Pixmap> {
        let mut p = Pixmap::new(t.w, t.h)?;
        let gl = &self.core.gl;
        unsafe {
            self.into.set(0);
            (gl.glBindFramebuffer)(FB, t.fbo);
            (gl.glReadPixels)(0, 0, t.w as i32, t.h as i32, RGBA, BYTES, p.data_mut().as_mut_ptr().cast());
        }
        Some(p)
    }
    /// memory to share, in one of the layouts the other side understands
    pub fn share(&self, w: u32, h: u32, format: u32, modifiers: &[u64]) -> Option<Dma> {
        let g = &self.core.gbm;
        unsafe {
            let bo = (g.gbm_bo_create_with_modifiers2)(self.core.dev, w, h, format, modifiers.as_ptr(), modifiers.len() as u32, 1 << 2);
            if bo.is_null() { return None; }
            let planes = (0..(g.gbm_bo_get_plane_count)(bo)).map(|i| {
                let fd = (g.gbm_bo_get_fd_for_plane)(bo, i);
                (fd >= 0).then(|| (OwnedFd::from_raw_fd(fd), (g.gbm_bo_get_offset)(bo, i), (g.gbm_bo_get_stride_for_plane)(bo, i)))
            }).collect::<Option<Vec<_>>>();
            let modifier = (g.gbm_bo_get_modifier)(bo);
            // the files keep the memory
            (g.gbm_bo_destroy)(bo);
            Some(Dma { w, h, format, modifier, planes: planes? })
        }
    }
    /// shared memory as a picture; `draw`: into it
    pub fn import(&self, d: &Dma, draw: bool) -> Option<Tex> {
        let mut at = vec![0x3057, d.w as i32, 0x3056, d.h as i32, 0x3271, d.format as i32];
        let (lo, hi) = (d.modifier as u32 as i32, (d.modifier >> 32) as u32 as i32);
        for (i, (fd, off, stride)) in d.planes.iter().enumerate().take(4) {
            let i = i as i32;
            let (base, m) = (if i < 3 { 0x3272 + 3 * i } else { 0x3440 }, 0x3443 + 2 * i);
            at.extend([base, fd.as_raw_fd(), base + 1, *off as i32, base + 2, *stride as i32, m, lo, m + 1, hi]);
        }
        at.push(0x3038);
        let null = std::ptr::null_mut();
        let image = unsafe { (self.core.egl.eglCreateImageKHR)(self.core.dpy, null, 0x3270, null, at.as_ptr()) };
        if image.is_null() { return None; }
        let mut t = self.tex(d.w, d.h);
        t.image = image;
        unsafe { (self.core.gl.glEGLImageTargetTexture2DOES)(TEX2D, image) };
        if draw { self.target(t) } else { Some(t) }
    }

    // drawing

    /// everything from now on goes into this
    pub fn on<'a>(&'a self, t: &'a Tex, clear: bool) -> Pass<'a> {
        let gl = &self.core.gl;
        unsafe {
            (gl.glBindFramebuffer)(FB, t.fbo);
            (gl.glViewport)(0, 0, t.w as i32, t.h as i32);
            (gl.glDisable)(0x0C11);
            if clear {
                (gl.glClearColor)(0.0, 0.0, 0.0, 0.0);
                (gl.glClear)(0x4000);
            }
        }
        self.into.set(t.fbo);
        Pass { g: self, t, sum: false }
    }
    /// hand everything over to the chip
    pub fn flush(&self) {
        if pretend("draw") { self.broken.set(true); }
        self.kept.borrow_mut().retain(|_, v| v.0.strong_count() > 0);
        unsafe { (self.core.gl.glFlush)() } }
    /// is a part of two pictures different? `part` in fractions; waits for the answer
    pub fn differ(&self, a: &Tex, b: &Tex, part: [f32; 4], small: &Tex) -> bool {
        let gl = &self.core.gl;
        let mut n = 0;
        unsafe {
            let p = self.on(small, false);
            (gl.glBeginQuery)(0x8C2F, self.query);
            p.draw(Prog::Differ, [0.0, 0.0, small.w as f32, small.h as f32], 1.0, &[part], [Some(a), Some(b)], false);
            (gl.glEndQuery)(0x8C2F);
            (gl.glGetQueryObjectuiv)(self.query, 0x8866, &mut n);
        }
        n != 0
    }
    /// a Gaussian; what is outside repeats the edge
    pub fn blur(&self, src: &Tex, sigma: f32) -> Option<Tex> {
        // as small as the blur allows: four pixels of sigma need nine samples
        let mut k = 1u32;
        while sigma / k as f32 > 5.0 && src.w / k > 16 && src.h / k > 8 { k *= 2; }
        let mut from: Option<Tex> = None;
        let mut n = 1;
        while n < k {
            n *= 2;
            let t = self.canvas(src.w.div_ceil(n), src.h.div_ceil(n), src.deep)?;
            // the corner of a picture with an odd size stays where it is
            let (sw, sh) = from.as_ref().map_or((src.w, src.h), |f| (f.w, f.h));
            let r = [0.0, 0.0, t.w as f32 * 2.0 / sw as f32, t.h as f32 * 2.0 / sh as f32];
            self.on(&t, false).draw(Prog::Copy, [0.0, 0.0, t.w as f32, t.h as f32], 1.0, &[r], [Some(from.as_ref().unwrap_or(src)), None], false);
            from = Some(t);
        }
        // averaging two pixels blurs a little already, and so does stretching the result
        let s = ((sigma / k as f32).powi(2) - if k > 1 { 0.25 } else { 0.0 }).max(0.01).sqrt();
        for dir in [[1.0, 0.0], [0.0, 1.0]] {
            let f = from.as_ref().unwrap_or(src);
            let t = self.canvas(f.w, f.h, src.deep)?;
            self.on(&t, false).draw(Prog::Blur, [0.0, 0.0, t.w as f32, t.h as f32], 1.0, &[[dir[0] / t.w as f32, dir[1] / t.h as f32, s, 0.0]], [Some(f), None], false);
            from = Some(t);
        }
        from
    }
    /// two of them mixed, as MultiEffect does it: weight and sigma of the sharper one, sigma of the wide one
    pub fn mixed(&self, src: &Tex, [k, s1, s2]: [f32; 3]) -> Option<Tex> {
        let (a, b) = (self.blur(src, s1)?, self.blur(src, s2)?);
        let o = self.canvas(src.w, src.h, src.deep)?;
        let p = self.on(&o, false);
        let all = [0.0, 0.0, src.w as f32, src.h as f32];
        // a smaller one may reach a bit over the edge
        let part = |t: &Tex| { let n = (src.w as f32 / t.w as f32).log2().round().exp2(); [0.0, 0.0, src.w as f32 / (t.w as f32 * n), src.h as f32 / (t.h as f32 * n)] };
        // where it is transparent both have to be weighed; the alpha of the deep ones is too coarse for that, and always 1
        p.draw(Prog::Copy, all, if o.deep { 1.0 } else { 1.0 - k }, &[part(&b)], [Some(&b), None], false);
        Pass { sum: !o.deep, ..p }.draw(Prog::Copy, all, k, &[part(&a)], [Some(&a), None], true);
        Some(o)
    }
}

pub struct Pass<'a> { g: &'a Gpu, t: &'a Tex, sum: bool }
impl Pass<'_> {
    /// `r` in pixels; `v`: what the shader finds from u[2] on; `over`: on top of what is there, else instead of it
    pub fn draw(&self, p: Prog, r: [f32; 4], alpha: f32, v: &[[f32; 4]], tex: [Option<&Tex>; 2], over: bool) {
        let (prog, at) = self.g.program(p);
        let gl = &self.g.core.gl;
        let mut u = [[0f32; 4]; 16];
        (u[0], u[1]) = (r, [self.t.w as f32, self.t.h as f32, alpha, 0.0]);
        for (d, s) in u[2..].iter_mut().zip(v) { *d = *s; }
        unsafe {
            // something else was drawn in between, for this picture
            if self.g.into.replace(self.t.fbo) != self.t.fbo {
                (gl.glBindFramebuffer)(FB, self.t.fbo);
                (gl.glViewport)(0, 0, self.t.w as i32, self.t.h as i32);
            }
            (gl.glUseProgram)(prog);
            (gl.glUniform4fv)(at, 16, u.as_ptr().cast());
            for (i, t) in tex.iter().enumerate() {
                let Some(t) = t else { continue };
                (gl.glActiveTexture)(0x84C0 + i as u32);
                (gl.glBindTexture)(TEX2D, t.id);
            }
            if self.sum { (gl.glEnable)(0x0BE2); (gl.glBlendFunc)(1, 1); } else if over { (gl.glEnable)(0x0BE2); (gl.glBlendFunc)(1, 0x0303); } else { (gl.glDisable)(0x0BE2); }
            (gl.glDrawArrays)(5, 0, 4);
        }
    }
}

/// the render node of a device, or the only one there is
fn node(dev: Option<u64>) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let all = || std::fs::read_dir("/dev/dri").ok().into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("renderD")));
    if let Some(d) = dev {
        // the compositor may name the card itself: both belong to the same piece of hardware
        let of = |d: u64| std::fs::canonicalize(format!("/sys/dev/char/{}:{}/device", libc::major(d), libc::minor(d))).ok();
        let want = of(d)?;
        return all().find(|p| std::fs::metadata(p).is_ok_and(|m| of(m.rdev()) == Some(want.clone())));
    }
    let v: Vec<_> = all().collect();
    (v.len() == 1).then(|| v[0].clone())
}

/// `MACBAR_FAIL=capture|draw|open`, for tests: whether the way back to the processor works. `draw` fails after three seconds
pub fn pretend(what: &str) -> bool {
    static F: std::sync::LazyLock<(Option<String>, std::time::Instant)> = std::sync::LazyLock::new(|| (std::env::var("MACBAR_FAIL").ok(), std::time::Instant::now()));
    F.0.as_deref() == Some(what) && (what != "draw" || F.1.elapsed().as_secs() >= 3)
}
/// what a picture is drawn with: both do the same, as far as anyone can see
pub enum Brush<'a> { Cpu(&'a mut Pixmap), Gpu(Pass<'a>) }
impl Brush<'_> {
    pub fn fill(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color, t: Transform) {
        match self {
            Brush::Cpu(p) => super::panel::fill(p, x, y, w, h, r, c, t),
            Brush::Gpu(g) => if w > 0.0 && h > 0.0 { g.rect([x, y, w, h], r, [0.0; 2], c, t) },
        }
    }
    /// inside the edge
    pub fn border(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, l: f32, c: Color, t: Transform) {
        match self {
            Brush::Cpu(p) => super::panel::border(p, x, y, w, h, r, l, c, t),
            Brush::Gpu(g) => g.rect([x + l / 2.0, y + l / 2.0, w - l, h - l], (r - l / 2.0).max(0.0), [l, 0.0], c, t),
        }
    }
    /// pixel by pixel
    pub fn put(&mut self, p: &Arc<Pixmap>, at: (i32, i32), a: f32) {
        match self {
            Brush::Cpu(pm) => super::cc::blit(pm, p, at, a),
            Brush::Gpu(g) => g.picture(&g.g.keep(p), [at.0 as f32, at.1 as f32, p.width() as f32, p.height() as f32], a),
        }
    }
    pub fn scaled(&mut self, p: &Arc<Pixmap>, z: f32, at: (f32, f32), a: f32) {
        match self {
            Brush::Cpu(pm) => super::cc::blit_scaled(pm, p, z, at, a),
            Brush::Gpu(g) => g.picture(&g.g.keep(p), [at.0, at.1, p.width() as f32 * z, p.height() as f32 * z], a),
        }
    }
}
/// a rectangle in pixels, one pixel larger on every side: smooth edges need the room
fn around([x, y, w, h]: [f32; 4], m: f32) -> [f32; 4] {
    let (x0, y0) = ((x - m).floor(), (y - m).floor());
    [x0, y0, (x + w + m).ceil() - x0, (y + h + m).ceil() - y0]
}
impl<'a> Pass<'a> {
    pub fn gpu(&self) -> &'a Gpu { self.g }
    /// `line`: its width (0 = filled) and how far from the sides it fades
    pub fn rect(&self, [x, y, w, h]: [f32; 4], r: f32, [line, fade]: [f32; 2], c: Color, t: Transform) {
        let k = t.sx;
        let q = [t.tx + x * k, t.ty + y * k, w * k, h * k];
        self.draw(Prog::Box, around(q, line * k / 2.0 + 1.0), 1.0, &[q, [r * k, line * k, fade * k, 0.0], [c.red(), c.green(), c.blue(), c.alpha()]], [None, None], true);
    }
    pub fn picture(&self, t: &Tex, r: [f32; 4], a: f32) {
        if a > 0.0 { self.draw(Prog::Copy, r, a.min(1.0), &[[0.0, 0.0, 1.0, 1.0]], [Some(t), None], true); }
    }
    /// every pixel the average of what it covers; `look`: brightness, strength of the tint; `part` in fractions
    pub fn area(&self, t: &Tex, q: [f32; 4], a: f32, look: [f32; 2], tint: [f32; 3], part: [f32; 4]) {
        self.draw(Prog::Area, around(q, 0.5), a.clamp(0.0, 1.0), &[q, [look[0], look[1], 0.0, 0.0], [tint[0], tint[1], tint[2], 0.0], part], [Some(t), None], true);
    }
    /// turned around its middle by an angle (cosine, sine)
    pub fn turned(&self, t: &Tex, m: (f32, f32), w: f32, (c, s): (f32, f32), a: f32) {
        self.draw(Prog::Turned, around([m.0 - w * 0.72, m.1 - w * 0.72, w * 1.44, w * 1.44], 1.0), a.clamp(0.0, 1.0), &[[m.0, m.1, w, 0.0], [c, s, 0.0, 0.0]], [Some(t), None], true);
    }
    /// a card turning to dust, its corner at `x`, `y`; `size` and `far` (how far it flies) in logical pixels, `k` of these to a pixel
    pub fn dust(&self, t: &Tex, (x, y): (f32, f32), size: (f32, f32), k: f32, [far, progress, seed]: [f32; 3], a: f32) {
        self.draw(Prog::Dust, around([x, y - far * k, (size.0 + far) * k, (size.1 + far) * k], 0.0), a.clamp(0.0, 1.0), &[[x, y, k, seed], [size.0, size.1, progress, far], [t.w as f32, t.h as f32, 0.0, 0.0]], [Some(t), None], true);
    }
    /// glass; `back`: the blurred desktop and its place in the glass's units
    pub fn glass(&self, s: &super::glass::Slab, (x, y): (f32, f32), k: f32, back: (&Tex, [f32; 4]), a: f32) {
        self.draw(Prog::Slab, around([x, y, s.w * k, s.h * k], if s.shadow > 0.0 { super::glass::PAD * k } else { 1.0 }), a, &slab(s, (x, y), k, back.1), [Some(back.0), None], true);
    }
}

// ── to the compositor ──

use smithay_client_toolkit::dmabuf::{DmaBufferData, DmabufFeedback, DmabufState};
use smithay_client_toolkit::reexports::{client::{Dispatch, Proxy, QueueHandle, backend::ObjectId, protocol::wl_buffer::WlBuffer}, protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::{Flags, ZwpLinuxBufferParamsV1}};
use std::os::fd::AsFd;

/// the chip and what the compositor accepts from it
pub struct Out { pub g: Rc<Gpu>, modifiers: Vec<u64>, busy: RefCell<std::collections::HashSet<ObjectId>> }
impl Out {
    pub fn open(f: &DmabufFeedback) -> Option<Rc<Out>> {
        let table = f.format_table();
        let mut m: Vec<u64> = f.tranches().iter().flat_map(|t| &t.formats).filter_map(|i| table.get(*i as usize)).filter(|e| e.format == ARGB && e.modifier != 0x00ff_ffff_ffff_ffff).map(|e| e.modifier).collect();
        m.sort();
        m.dedup();
        if m.is_empty() { return None; }
        Some(Rc::new(Out { g: Rc::new(Gpu::open(Some(f.main_device()))?), modifiers: m, busy: Default::default() }))
    }
    pub fn released(&self, b: &WlBuffer) { self.busy.borrow_mut().remove(&b.id()); }
}
/// the buffers of a surface: one is shown while the next is drawn
#[derive(Default)]
pub struct Chain(Vec<(WlBuffer, Tex)>);
impl Drop for Chain { fn drop(&mut self) { self.0.iter().for_each(|b| b.0.destroy()); } }
impl Chain {
    pub fn next<D>(&mut self, o: &Out, dma: &DmabufState, qh: &QueueHandle<D>, w: u32, h: u32) -> Option<(&WlBuffer, &Tex)>
    where D: Dispatch<WlBuffer, DmaBufferData> + Dispatch<ZwpLinuxBufferParamsV1, smithay_client_toolkit::globals::GlobalData> + 'static {
        if self.0.first().is_some_and(|b| (b.1.w, b.1.h) != (w, h)) { *self = Chain::default(); }
        let mut busy = o.busy.borrow_mut();
        let i = match self.0.iter().position(|b| !busy.contains(&b.0.id())) {
            Some(i) => i,
            None => {
                // more than this means that nobody gives them back
                if self.0.len() >= 4 { return None; }
                let d = o.g.share(w, h, ARGB, &o.modifiers)?;
                let t = o.g.import(&d, true)?;
                let p = dma.create_params(qh).ok()?;
                for (i, (fd, off, stride)) in d.planes.iter().enumerate() { p.add(fd.as_fd(), i as u32, *off, *stride, d.modifier); }
                let (b, p) = p.create_immed(w as i32, h as i32, ARGB, Flags::empty(), qh);
                p.destroy();
                self.0.push((b, t));
                self.0.len() - 1
            }
        };
        busy.insert(self.0[i].0.id());
        Some((&self.0[i].0, &self.0[i].1))
    }
}

/// place and settings of a piece of glass for its shader: where its corner is in pixels, pixels per unit
pub fn slab(s: &super::glass::Slab, (x, y): (f32, f32), k: f32, back: [f32; 4]) -> [[f32; 4]; 6] {
    [[x, y, k, 0.0], [s.w, s.h, s.x, s.y], back, [s.radius, s.thickness, s.strength, s.tint], [s.rim, s.grain, s.shadow, s.flat_inner], [s.ring, s.dark as u8 as f32, s.split, s.dock as u8 as f32]]
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::glass::{self, Backdrop, PAD, Slab};
    fn rss() -> u64 { std::fs::read_to_string("/proc/self/status").unwrap().lines().find(|l| l.starts_with("VmRSS")).unwrap().split_whitespace().nth(1).unwrap().parse().unwrap() }
    fn scene(w: usize, h: usize) -> Pixmap {
        let mut p = Pixmap::new(w as u32, h as u32).unwrap();
        for (i, d) in p.data_mut().chunks_exact_mut(4).enumerate() {
            let (x, y) = ((i % w) as f32, (i / w) as f32);
            let v = |a: f32, b: f32| ((0.5 + 0.5 * (x * a + y * b).sin()) * 255.0) as u8;
            let e = if (x as usize / 37 + y as usize / 23) % 2 == 0 { 60 } else { 0 };
            d.copy_from_slice(&[v(0.05, 0.02).saturating_sub(e), v(0.011, 0.07).saturating_sub(e), v(0.03, -0.04), 255]);
        }
        p
    }
    /// mean and largest difference
    fn apart(a: &Pixmap, b: &Pixmap) -> (f32, u8) {
        assert_eq!((a.width(), a.height()), (b.width(), b.height()));
        let d = a.data().iter().zip(b.data()).map(|(a, b)| a.abs_diff(*b));
        (d.clone().map(|v| v as f32).sum::<f32>() / a.data().len() as f32, d.max().unwrap())
    }
    #[test]
    fn it_draws_what_the_processor_draws() {
        let before = rss();
        let t0 = std::time::Instant::now();
        let Some(g) = Gpu::open(None) else { return eprintln!("no graphics chip here") };
        eprintln!("{}: ready after {:?}, {} -> {} KB", g.name(), t0.elapsed(), before, rss());
        let (w, h) = (400usize, 90usize);
        let pic = scene(w, h);
        let src = g.upload(&pic);
        assert_eq!(apart(&{ let c = g.canvas(400, 90, false).unwrap(); g.on(&c, true).draw(Prog::Copy, [0.0, 0.0, 400.0, 90.0], 1.0, &[[0.0, 0.0, 1.0, 1.0]], [Some(&src), None], false); g.read(&c).unwrap() }, &pic), (0.0, 0));
        // blurs, narrow to wide
        for amount in [0.1, 0.3, 0.6, 0.85] {
            let mut px: Vec<[f32; 3]> = pic.data().chunks_exact(4).map(|p| [p[0], p[1], p[2]].map(|v| v as f32 / 255.0)).collect();
            glass::soft_blur_at(&mut px, w, h, amount, 0.5);
            let t = g.mixed(&src, glass::soft(amount, 0.5)).unwrap();
            let c = g.canvas(400, 90, false).unwrap();
            g.on(&c, true).draw(Prog::Copy, [0.0, 0.0, 400.0, 90.0], 1.0, &[[0.0, 0.0, 1.0, 1.0], [1.0, 0.0, 0.0, 0.0]], [Some(&t), None], false);
            let mut want = Pixmap::new(400, 90).unwrap();
            for (d, s) in want.data_mut().chunks_exact_mut(4).zip(&px) { d.copy_from_slice(&[(s[0] * 255.0).round() as u8, (s[1] * 255.0).round() as u8, (s[2] * 255.0).round() as u8, 255]); }
            let d = apart(&g.read(&c).unwrap(), &want);
            eprintln!("blur {amount}: {d:?}");
            assert!(d.0 < 1.5, "blur {amount}: {d:?}");
        }
        // glass, the Dock's and the other
        let bd = Backdrop { x: 0.0, y: 700.0, w, h, px: pic.data().chunks_exact(4).map(|p| [p[0], p[1], p[2]].map(|v| v as f32 / 255.0)).collect(), k: 0.5, id: glass::fresh(), todo: None, ready: Default::default() };
        for (dock, dark, shadow, ring) in [(true, true, 0.0, 0.0), (true, false, 0.0, 0.0), (false, true, 1.0, 1.4), (false, false, 0.5, 0.0)] {
            let s = Slab { w: 400.0, h: 59.0, x: 50.0, y: 760.0, radius: 17.0, thickness: 18.75, strength: 1.5, tint: 0.42, rim: 0.3, grain: 0.0, shadow, flat_inner: 0.0, ring, dark, split: 1.0, dock };
            let (k, m) = (1.2, PAD * 1.2);
            let want = s.render(&bd, k, (0.0, 0.0)).unwrap();
            let c = g.canvas(want.width(), want.height(), false).unwrap();
            g.on(&c, true).draw(Prog::Slab, [0.0, 0.0, c.w as f32, c.h as f32], 1.0, &super::slab(&s, (m, m), k, [0.0, 700.0, 800.0, 180.0]), [Some(&src), None], true);
            let d = apart(&g.read(&c).unwrap(), &want);
            eprintln!("glass {dock} {dark}: {d:?}");
            assert!(d.0 < 0.6 , "glass {dock} {dark}: {d:?}");
        }
        // smaller pictures
        let want = super::super::glyph::resize(&pic, 251, 57).unwrap();
        let c = g.canvas(251, 57, false).unwrap();
        g.on(&c, true).draw(Prog::Area, [0.0, 0.0, 251.0, 57.0], 1.0, &[[0.0, 0.0, 251.0, 57.0], [0.0; 4], [0.0; 4], [0.0, 0.0, 1.0, 1.0]], [Some(&src), None], true);
        let d = apart(&g.read(&c).unwrap(), &want);
        assert!(d.1 <= 2, "{d:?}");
        // round corners and lines
        use resvg::tiny_skia::{Color, Transform};
        let c = g.canvas(200, 80, false).unwrap();
        let mut want = Pixmap::new(200, 80).unwrap();
        let p = g.on(&c, true);
        super::super::panel::fill(&mut want, 10.0, 10.0, 180.0, 60.0, 17.0, Color::from_rgba(0.2, 0.4, 0.9, 0.7).unwrap(), Transform::identity());
        p.draw(Prog::Box, [9.0, 9.0, 182.0, 62.0], 1.0, &[[10.0, 10.0, 180.0, 60.0], [17.0, 0.0, 0.0, 0.0], [0.2, 0.4, 0.9, 0.7]], [None, None], true);
        let d = apart(&g.read(&c).unwrap(), &want);
        eprintln!("box: {d:?}");
        assert!(d.0 < 0.3, "{d:?}");
        // shared memory goes there and back
        let s = g.share(64, 64, ARGB, &[0]).unwrap();
        let (t, u) = (g.import(&s, true).unwrap(), g.import(&s, false).unwrap());
        g.on(&t, true).draw(Prog::Box, [0.0, 0.0, 64.0, 64.0], 1.0, &[[0.0, 0.0, 64.0, 64.0], [0.0; 4], [1.0, 0.5, 0.0, 1.0]], [None, None], false);
        g.flush();
        let small = g.canvas(8, 8, false).unwrap();
        assert!(!g.differ(&t, &u, [0.0, 0.0, 1.0, 1.0], &small));
        let other = g.canvas(64, 64, false).unwrap();
        g.on(&other, true).draw(Prog::Copy, [0.0, 0.0, 64.0, 64.0], 1.0, &[[0.0, 0.0, 1.0, 1.0]], [Some(&u), None], false);
        assert_eq!(&g.read(&other).unwrap().data()[..4], [255, 128, 0, 255]);
        assert!(!g.differ(&other, &u, [0.0, 0.0, 1.0, 1.0], &small));
        g.on(&other, false).draw(Prog::Box, [63.0, 63.0, 1.0, 1.0], 1.0, &[[63.0, 63.0, 1.0, 1.0], [0.0; 4], [0.0, 0.0, 1.0, 1.0]], [None, None], false);
        assert!(g.differ(&other, &u, [0.0, 0.0, 1.0, 1.0], &small));
        assert!(!g.differ(&other, &u, [0.0, 0.0, 0.5, 0.5], &small));
        assert!(!g.failed());
        eprintln!("at the end {} KB", rss());
        if std::env::var_os("SMAPS").is_some() {
            eprintln!("{}", std::fs::read_to_string("/proc/self/smaps_rollup").unwrap());
            let mut m = std::collections::BTreeMap::<String, [u64; 3]>::new();
            let mut n = String::new();
            for l in std::fs::read_to_string("/proc/self/smaps").unwrap().lines() {
                let v: Vec<&str> = l.split_whitespace().collect();
                if v[0].contains('-') && !v[0].ends_with(':') { n = v.get(5).unwrap_or(&"anon").to_string(); }
                let i = match v[0] { "Rss:" => 0, "Pss:" => 1, "Private_Dirty:" => 2, _ => continue };
                m.entry(n.clone()).or_default()[i] += v[1].parse::<u64>().unwrap();
            }
            let mut m: Vec<_> = m.into_iter().collect();
            m.sort_by_key(|e| -(e.1[1] as i64));
            for e in m.iter().take(14) { eprintln!("{:?}", e); }
        }
    }
}
