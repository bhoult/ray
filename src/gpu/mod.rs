//! The GPU half of the renderer: a wgpu compute shader that traces the bands
//! of rows it is given (lib.wgsl, the CPU renderer ported per pixel) and hands
//! back each pixel's samples, which the CPU accumulates and post-processes with
//! its own rows. The scene is uploaded when it changes; the shader is rebuilt
//! only when the scene's distance-program structures change (codegen.rs).

pub mod codegen;

use crate::scene::Scene;
use std::sync::Arc;
use std::time::Instant;

/// What one frame of GPU work needs besides the scene.
pub struct FrameParams {
    /// the uniform block of lib.wgsl's `Frame`, as words
    pub words: Vec<u32>,
    /// padded frame width (pixels per row)
    pub width: u32,
    /// runs of the scene buffer that change every frame (a fractal's detail,
    /// the anchor tables): (first word, words)
    pub patches: Vec<(u32, Vec<u32>)>,
    /// the frame's mode and flags (the kernel built for them draws it)
    pub spec: Spec,
    /// the samples a pixel gets in this pass, and where in `words` the two
    /// words are that say which of them a dispatch draws (lib.wgsl's Frame
    /// `part` and `sample`; `sample` holds the pass's first)
    pub spp: u32,
    pub sample_at: usize,
}

/// lib.wgsl's PART_ADD and PART_MORE.
const PART_ADD: u32 = 1;
const PART_MORE: u32 = 2;

/// A mode and lighting flags (lib.wgsl's Frame `mode` and `flags`) that a
/// kernel is built for: lib.wgsl's SPEC_MODE and SPEC_FLAGS, so that the
/// driver drops the code they turn off. The general kernel reads them from
/// the frame and draws any; it has to reserve registers for the costliest
/// path whatever the mode.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Spec {
    pub mode: u32,
    pub flags: u32,
}

/// wgpu's runtime checks, but for its loop counters: it would add one to
/// every loop, so that a loop that never ends cannot hang the driver, and
/// they cost (a fifth of a path-traced showcase's time, nearly half of
/// nurbs-booleans': docs/GPU_PERFORMANCE.md).
/// lib.wgsl's loops all have hard bounds: a count, or MAX_VISITS for the
/// BVH walks. Its bounds checks stay: off, they measured no faster, and
/// where the platform does not bound buffer reads itself they are wgpu's.
const CHECKS: wgpu::ShaderRuntimeChecks = wgpu::ShaderRuntimeChecks { bounds_checks: true, force_loop_bounding: false };

/// How many shader texts' kernels are kept beside the ones in use. A scene
/// whose structures go back and forth finds its kernels built: an emitter's
/// objects growing in (water's ducks go round three texts, three times a
/// second), an edit undone and redone, an object hidden and shown.
pub(crate) const KEPT: usize = 8;

/// How many kernels are built at once at most (a build cannot be stopped,
/// and a cold one takes the driver seconds on a core): past that, a new one
/// waits for a frame on which fewer run.
const BUILDS: usize = 16;

/// The kernels built from one generated shader text: the general one, and
/// the ones built for a mode (None: its build failed, and the general one
/// draws it).
#[derive(Default)]
struct Kernels {
    general: Option<wgpu::ComputePipeline>,
    special: std::collections::HashMap<Spec, Option<wgpu::ComputePipeline>>,
}

impl Kernels {
    /// Whether any kernel is built.
    fn any(&self) -> bool {
        self.general.is_some() || self.special.values().any(Option::is_some)
    }

    /// The kernel that draws `spec`: its own, else the general one.
    fn of(&self, spec: Spec) -> Option<&wgpu::ComputePipeline> {
        self.special.get(&spec).and_then(Option::as_ref).or(self.general.as_ref())
    }

    fn put(&mut self, spec: Option<Spec>, kernel: wgpu::ComputePipeline) {
        match spec {
            None => self.general = Some(kernel),
            Some(s) => _ = self.special.insert(s, Some(kernel)),
        }
    }
}

/// How many distinct distance-program structures a generated text has.
fn structures_in(generated: &str) -> usize {
    generated.matches("_t(p0").count()
}

/// A pipeline being built on a thread: for which generated shader text and
/// mode (None: the general kernel), since when, and where it arrives.
struct Compile {
    generated: String,
    spec: Option<Spec>,
    started: Instant,
    rx: std::sync::Mutex<std::sync::mpsc::Receiver<Result<wgpu::ComputePipeline, String>>>,
}

/// A submitted frame (or a chunk of one): which readback buffer it comes
/// back in and how many rows it has.
pub struct Pending {
    pub index: wgpu::SubmissionIndex,
    pub rows: u32,
    pub width: u32,
    /// the readback buffer (`Gpu::staging`)
    slot: usize,
    /// set when the readback mapping succeeded
    mapped: Arc<std::sync::atomic::AtomicBool>,
}

pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pub name: String,
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    /// the kernels in use: those of `generated`
    now: Kernels,
    /// the kernels of other texts, each under its own: the KEPT last in use
    /// (the last of them last)
    kept: Vec<(String, Kernels)>,
    /// the kernels being built (of one text, at most one general and one
    /// for a mode; those of a text the scene has left are built to the end,
    /// and kept), the generated text the current scene needs, and the last
    /// frame's mode
    compiling: Vec<Compile>,
    want: String,
    spec: Option<Spec>,
    /// how many kernels have been begun
    pub kernel_builds: u32,
    /// build shaders on a thread and report not ready meanwhile (the viewer
    /// renders on the CPU until then: a cold build takes seconds), then the
    /// kernel for the mode, while the general one draws; off, the build
    /// blocks, and is only of the kernel for the mode (headless renders)
    pub background: bool,
    /// build kernels for the mode (off: the general kernel draws every mode;
    /// RAY_GENERAL_KERNEL in the environment, for comparing the two)
    pub specialize: bool,
    /// the generated part of the shader of the kernels in use (empty while
    /// there are none)
    generated: String,
    scene_buf: Option<wgpu::Buffer>,
    terrain_buf: Option<wgpu::Buffer>,
    bands_buf: Option<wgpu::Buffer>,
    out_buf: Option<wgpu::Buffer>,
    /// the samples' sum so far within a pass of several samples (lib.wgsl's
    /// A): as large as the output's pixels need once such a pass is drawn,
    /// a few bytes until then
    sum_buf: Option<wgpu::Buffer>,
    /// the readback buffers: one for a frame traced whole, one for each
    /// chunk of a frame traced in chunks (the next chunk is traced while
    /// the last waits to be read)
    staging: Vec<wgpu::Buffer>,
    uniform: wgpu::Buffer,
    bind: Option<wgpu::BindGroup>,
    pub layout_info: codegen::Layout,
    /// per object, its anchor table's header word in the scene buffer (codegen::Upload::tables)
    pub tables: Vec<u32>,
    /// the terrain maps in the terrain buffer (codegen::Upload::terrain_same)
    terrains: Vec<std::sync::Arc<crate::scene::terrain::Terrain>>,
    /// and the flame grids after them, each with the word it begins at;
    /// and how many words the buffer is (0: none yet)
    grids: Vec<(std::sync::Arc<crate::scene::flame::FlameGrid>, u32)>,
    terrain_room: usize,
    /// how many times the terrain buffer was made, and how many flame
    /// grids were written into one that stayed
    pub terrain_uploads: (u32, u32),
    /// how many times the scene buffer was made with the NURBS surfaces'
    /// part in it, and how many surfaces were written over themselves in
    /// one that stays (tests)
    pub surface_uploads: (u32, u32),
    /// the NURBS surfaces in the scene buffer's second part, and where (an
    /// edit that leaves them be writes only the first part)
    surfaces: Option<codegen::Surfaces>,
    scene_id: u64,
    /// the most bytes one buffer may be (the device's limit)
    max_buffer: usize,
    pub error: Option<String>,
    pub compile_ms: f32,
    /// distinct distance-program structures in the shader
    pub structures: usize,
}

/// The device limits ray asks for: everything the adapter offers (large
/// terrain maps need big storage buffers).
pub fn limits(adapter: &wgpu::Adapter) -> wgpu::Limits {
    adapter.limits()
}

impl Gpu {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, name: String) -> Gpu {
        // errors are reported, never fatal: a bad shader falls back to the CPU
        device.on_uncaptured_error(Arc::new(|e| eprintln!("ray: GPU error: {e}")));
        let storage = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ray"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                storage(1, true),
                storage(2, true),
                storage(3, true),
                storage(4, false),
                storage(5, true),
                storage(6, false),
            ],
        });
        let pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("ray"), bind_group_layouts: &[&layout], push_constant_ranges: &[] });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ray frame"),
            size: 1024,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Gpu {
            max_buffer: device.limits().max_storage_buffer_binding_size as usize,
            device,
            queue,
            name,
            layout,
            pipeline_layout,
            now: Kernels::default(),
            kept: Vec::new(),
            compiling: Vec::new(),
            want: String::new(),
            spec: None,
            kernel_builds: 0,
            background: false,
            specialize: std::env::var_os("RAY_GENERAL_KERNEL").is_none(),
            generated: String::new(),
            scene_buf: None,
            terrain_buf: None,
            terrain_room: 0,
            terrain_uploads: (0, 0),
            surface_uploads: (0, 0),
            bands_buf: None,
            out_buf: None,
            sum_buf: None,
            staging: Vec::new(),
            uniform,
            bind: None,
            layout_info: codegen::Layout::default(),
            tables: Vec::new(),
            terrains: Vec::new(),
            grids: Vec::new(),
            surfaces: None,
            scene_id: u64::MAX,
            error: None,
            compile_ms: 0.0,
            structures: 0,
        }
    }

    /// A device of its own (headless rendering).
    pub fn headless() -> Result<Gpu, String> {
        // Vulkan (probing every backend took longer at start), else any;
        // WGPU_DEBUG=1 puts the WGSL source in the shader (a profiler's
        // hot spots by line)
        let find = |backends: wgpu::Backends| {
            let flags = wgpu::InstanceFlags::from_build_config().with_env();
            let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor { backends: wgpu::Backends::from_env().unwrap_or(backends), flags, ..Default::default() });
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() }))
        };
        let adapter = find(wgpu::Backends::PRIMARY).or_else(|_| find(wgpu::Backends::all())).map_err(|e| format!("no GPU adapter: {e}"))?;
        let name = adapter.get_info().name;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("ray"),
            required_limits: limits(&adapter),
            // wgpu's default takes host memory in 128 MB blocks, and pins them
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .map_err(|e| format!("no GPU device: {e}"))?;
        Ok(Gpu::new(device, queue, name))
    }

    /// Uploads `scene` if it changed, and builds the kernels its program
    /// structures and `spec` need. False when the GPU cannot render it (see
    /// `error`), or not yet: its shader is still being built (`compiling`).
    pub fn prepare(&mut self, scene: &Scene, scene_id: u64, spec: Spec) -> bool {
        self.poll();
        self.spec = Some(spec);
        if scene_id == self.scene_id {
            self.kernels(spec);
            // (the bind group comes with the first dispatch)
            return self.kernel(spec).is_some() && self.scene_buf.is_some() && self.error.is_none();
        }
        self.scene_id = scene_id;
        let up = codegen::build(scene, &self.terrains, &self.grids, self.terrain_room, self.surfaces.as_ref());
        let max = self.max_buffer;
        let words = up.surfaces.end();
        if up.terrain.len() * 4 > max || words * 4 > max {
            // (the bigger of the two is the one that does not fit)
            let mb = (up.terrain.len().max(words) * 4) >> 20;
            self.error = Some(format!("scene too large for one GPU buffer ({mb} MB, at most {} MB)", max >> 20));
            // (no kernels are in use, and none is wanted: one still being
            // built for the scene before is kept when it is done, not put
            // to use, which would have the GPU draw this scene from the
            // buffers of that one)
            self.set_aside();
            self.want.clear();
            return false;
        }
        if up.generated != self.want {
            self.want.clone_from(&up.generated);
        }
        if up.generated != self.generated || !self.now.any() {
            // these structures need kernels of their own: the ones built for
            // them before, if they are kept still, else none until one is
            // built (the ones in use are kept under their own text)
            self.set_aside();
            if let Some(i) = self.kept.iter().position(|k| k.0 == up.generated) {
                (self.generated, self.now) = self.kept.remove(i);
                self.structures = structures_in(&self.generated);
            }
            self.error = None;
        }
        self.kernels(spec);
        let storage = wgpu::BufferUsages::STORAGE;
        // the scene buffer: its first part written again; a new buffer, with
        // the surfaces' part too, only when that part is other surfaces,
        // elsewhere, or there is no buffer yet. (Then the bind group stays
        // as well: a new 55 MB buffer for every frame of a drag took the
        // bonsai 17 ms, beside the 23 of building its words.)
        let size = (words * 4) as u64;
        match (&up.surface_words, &self.scene_buf) {
            (None, Some(buf)) if buf.size() == size => {
                self.queue.write_buffer(buf, 0, bytemuck_words(&up.scene));
                // (surfaces that changed in place, the others as they were)
                for (at, words) in &up.surface_patches {
                    self.queue.write_buffer(buf, (up.surfaces.at as u64 + *at as u64) * 4, bytemuck_words(words));
                    self.surface_uploads.1 += 1;
                }
            }
            (part, _) => {
                let buf = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("ray scene"), size, usage: storage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
                self.queue.write_buffer(&buf, 0, bytemuck_words(&up.scene));
                // (its words made again if the buffer was lost with them in it)
                let part = part.clone().unwrap_or_else(|| up.surfaces.rebuild());
                if !part.is_empty() {
                    self.queue.write_buffer(&buf, up.surfaces.at as u64 * 4, bytemuck_words(&part));
                    self.surface_uploads.0 += 1;
                }
                self.scene_buf = Some(buf);
                self.bind = None;
            }
        }
        self.surfaces = Some(up.surfaces);
        match &self.terrain_buf {
            // the buffer stays: a flame's grid that is not in it yet is
            // written at its place
            Some(buf) if up.terrain_same => {
                for &k in &up.grid_writes {
                    let (grid, at) = &up.grids[k];
                    self.queue.write_buffer(buf, *at as u64 * 4, bytemuck_ints(&grid.data));
                    self.terrain_uploads.1 += 1;
                }
            }
            // made anew: its words, and with flames room after them (as far
            // as one buffer may be)
            _ => {
                let room = up.terrain_room.min(max / 4).max(up.terrain.len()).max(4);
                let buf = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("ray terrain"), size: (room * 4) as u64, usage: storage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
                self.queue.write_buffer(&buf, 0, bytemuck_words(&up.terrain));
                self.terrain_buf = Some(buf);
                self.terrain_room = room;
                self.terrain_uploads.0 += 1;
                self.bind = None;
            }
        }
        self.terrains = up.terrains.clone();
        self.grids = up.grids.clone();
        self.layout_info = up.layout;
        self.tables = up.tables.clone();
        self.kernel(spec).is_some() && self.error.is_none()
    }

    /// The kernel that draws `spec`: its own, else the general one.
    fn kernel(&self, spec: Spec) -> Option<&wgpu::ComputePipeline> {
        self.now.of(spec)
    }

    /// The kernels in use are no longer the scene's: they are kept under
    /// their text, for a scene that comes back to these structures (the
    /// KEPT last in use), and none are in use.
    fn set_aside(&mut self) {
        let (text, kernels) = (std::mem::take(&mut self.generated), std::mem::take(&mut self.now));
        if kernels.any() {
            self.keep(text).1 = kernels;
        }
    }

    /// The place among the kept for the kernels of `text` (the last used:
    /// with more than KEPT, the one longest unused goes).
    fn keep(&mut self, text: String) -> &mut (String, Kernels) {
        if let Some(i) = self.kept.iter().position(|k| k.0 == text) {
            let k = self.kept.remove(i);
            self.kept.push(k);
        } else {
            if self.kept.len() >= KEPT {
                self.kept.remove(0);
            }
            self.kept.push((text, Kernels::default()));
        }
        self.kept.last_mut().unwrap()
    }

    /// Builds what `spec` needs and has not got: in the background the
    /// general kernel first (it draws whatever the mode) and the one for
    /// `spec` beside it; headless, the one for `spec` now, or the general one
    /// if that cannot be built.
    fn kernels(&mut self, spec: Spec) {
        if self.error.is_some() {
            return;
        }
        let missing = self.specialize && !self.now.special.contains_key(&spec);
        if self.background {
            if self.now.general.is_none() {
                self.start(None);
            }
            if missing {
                self.start(Some(spec));
            }
            return;
        }
        if missing {
            self.build_now(Some(spec));
        }
        if self.kernel(spec).is_none() {
            self.build_now(None);
        }
    }

    /// Starts building the kernel for `spec` (None: the general one) on a
    /// thread, unless one of its sort is being built for these structures
    /// already, or BUILDS are being built: then the next frame asks again.
    fn start(&mut self, spec: Option<Spec>) {
        // (a build for structures the scene has left cannot be stopped: it
        // runs on, and what it makes is kept for a scene that comes back to
        // them; `poll`)
        let want = &self.want;
        if self.compiling.len() >= BUILDS || self.compiling.iter().any(|c| c.generated == *want && c.spec.is_some() == spec.is_some()) {
            return;
        }
        self.kernel_builds += 1;
        let (device, layout, generated) = (self.device.clone(), self.pipeline_layout.clone(), self.want.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let started = Instant::now();
        let _ = std::thread::Builder::new().name("shader".into()).spawn(move || {
            device.push_error_scope(wgpu::ErrorFilter::Validation);
            let source = codegen::shader(&generated);
            let desc = wgpu::ShaderModuleDescriptor { label: Some("ray"), source: wgpu::ShaderSource::Wgsl(source.into()) };
            // SAFETY: every loop in lib.wgsl ends (CHECKS)
            let module = unsafe { device.create_shader_module_trusted(desc, CHECKS) };
            let constants = spec.map_or(Vec::new(), |s| vec![("SPEC_MODE", s.mode as f64), ("SPEC_FLAGS", s.flags as f64)]);
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("ray"),
                layout: Some(&layout),
                module: &module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions { constants: &constants, ..Default::default() },
                cache: None,
            });
            let r = match pollster::block_on(device.pop_error_scope()) {
                Some(e) => Err(format!("shader: {e}")),
                None => Ok(pipeline),
            };
            let _ = tx.send(r);
        });
        self.compiling.push(Compile { generated: self.want.clone(), spec, started, rx: std::sync::Mutex::new(rx) });
    }

    /// Builds the kernel for `spec` (None: the general one) and waits for it.
    fn build_now(&mut self, spec: Option<Spec>) {
        self.start(spec);
        if let Some(i) = self.compiling.iter().position(|c| c.generated == self.want && c.spec == spec) {
            let c = self.compiling.swap_remove(i);
            let r = c.rx.lock().unwrap().recv().unwrap_or_else(|_| Err("shader build failed".into()));
            self.install(c, r);
        }
    }

    /// Takes the finished background builds: those the scene needs are put
    /// to use, and those of structures it has left are kept under their
    /// text (a kernel that was built; one that failed is tried again, and
    /// says so, when the scene needs it).
    fn poll(&mut self) {
        let mut i = 0;
        while i < self.compiling.len() {
            let r = self.compiling[i].rx.lock().unwrap().try_recv();
            match r {
                Err(std::sync::mpsc::TryRecvError::Empty) => i += 1,
                r => {
                    let c = self.compiling.swap_remove(i);
                    let r = r.unwrap_or_else(|_| Err("shader build failed".into()));
                    if c.generated == self.want {
                        self.install(c, r);
                    } else if let Ok(kernel) = r {
                        self.keep(c.generated).1.put(c.spec, kernel);
                    }
                }
            }
        }
    }

    fn install(&mut self, c: Compile, r: Result<wgpu::ComputePipeline, String>) {
        let ms = c.started.elapsed().as_secs_f32() * 1000.0;
        match (r, c.spec) {
            (Ok(p), spec) => {
                let first = !self.now.any();
                self.now.put(spec, p);
                self.compile_ms = ms;
                self.structures = structures_in(&c.generated);
                self.generated = c.generated;
                self.error = None;
                let which = if spec.is_some() { "the kernel for this mode and lighting" } else { "the general kernel" };
                if self.background && first {
                    eprintln!("ray: GPU shader built in {ms:.0} ms ({} structures, {which}); the GPU joins in", self.structures);
                } else if self.background && spec.is_some() && spec == self.spec {
                    eprintln!("ray: GPU kernel for this mode and lighting built in {ms:.0} ms; it takes over");
                }
            }
            (Err(e), Some(s)) => {
                // (the general kernel draws it)
                eprintln!("ray: GPU kernel for this mode and lighting not built ({e}); the general one draws it");
                self.now.special.insert(s, None);
            }
            (Err(e), None) => {
                self.error = Some(e);
                self.now = Kernels::default();
                self.generated.clear();
            }
        }
    }

    /// Whether the kernel built for the last frame's mode and flags draws it
    /// (else the general one does).
    #[cfg(test)]
    pub fn special_ready(&self) -> bool {
        self.spec.is_some_and(|s| self.now.special.get(&s).is_some_and(Option::is_some))
    }

    /// How many kernels are being built.
    #[cfg(test)]
    pub fn building(&self) -> usize {
        self.compiling.len()
    }

    /// The most bytes one buffer may be: `bytes`, or the device's limit.
    #[cfg(test)]
    pub fn limit_buffers(&mut self, bytes: Option<usize>) {
        self.max_buffer = bytes.unwrap_or(self.device.limits().max_storage_buffer_binding_size as usize);
    }

    /// Whether the GPU is waiting for a shader built in the background: it
    /// has no kernel yet that draws the scene.
    pub fn compiling(&self) -> bool {
        self.spec.is_some_and(|s| self.kernel(s).is_none()) && self.compiling.iter().any(|c| c.generated == self.want)
    }

    /// Makes sure the band and output buffers and readback buffer `slot`
    /// hold `bands` bands of `width` pixels, and (`sums`: the pass has
    /// several samples) the buffer of the samples' sums.
    fn reserve(&mut self, bands: usize, width: u32, slot: usize, sums: bool) {
        let out_bytes = (bands * 16 * width as usize * 8).max(64) as u64;
        // (16 bytes a pixel; without such a pass, something to bind)
        let sum_bytes = if sums { out_bytes * 2 } else { 64 };
        let grow = |b: &Option<wgpu::Buffer>, size: u64| b.as_ref().is_none_or(|b| b.size() < size);
        if grow(&self.bands_buf, (bands * 4).max(16) as u64) {
            self.bands_buf = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ray bands"),
                size: (bands.max(64) * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.bind = None;
        }
        if grow(&self.out_buf, out_bytes) {
            self.out_buf = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ray out"),
                size: out_bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }));
            self.bind = None;
        }
        if grow(&self.sum_buf, sum_bytes) {
            self.sum_buf = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ray sums"),
                size: sum_bytes,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }));
            self.bind = None;
        }
        // (a smaller one stands in until its turn: slots are filled in order)
        while self.staging.len() <= slot || self.staging[slot].size() < out_bytes {
            let b = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ray readback"),
                size: if self.staging.len() <= slot && self.staging.len() < slot { 64 } else { out_bytes },
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            if self.staging.len() <= slot {
                self.staging.push(b);
            } else {
                self.staging[slot] = b;
            }
        }
        if self.bind.is_none() {
            fn entry(binding: u32, b: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
                wgpu::BindGroupEntry { binding, resource: b.as_entire_binding() }
            }
            self.bind = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ray"),
                layout: &self.layout,
                entries: &[
                    entry(0, &self.uniform),
                    entry(1, self.scene_buf.as_ref().unwrap()),
                    entry(2, self.terrain_buf.as_ref().unwrap()),
                    entry(3, self.bands_buf.as_ref().unwrap()),
                    entry(4, self.out_buf.as_ref().unwrap()),
                    entry(5, self.scene_buf.as_ref().unwrap()),
                    entry(6, self.sum_buf.as_ref().unwrap()),
                ],
            }));
        }
    }

    /// Traces `bands` (band indices, 16 rows each) and starts the readback,
    /// into readback buffer `slot` (0 for a frame traced whole; a frame
    /// traced in chunks gives each chunk its own, so that one chunk can be
    /// traced while another waits to be read).
    ///
    /// A pass of several samples is a dispatch a sample, each adding to the
    /// sums the one before left on the GPU (lib.wgsl's A) and the last
    /// writing the output, so there is still one readback. The kernel
    /// looping over the samples instead drew the same picture several times
    /// slower: a showcase sample at 1920 x 1080 took 27 ms in a dispatch of
    /// its own and 119 ms as one of sixteen in a loop
    /// (docs/GPU_PERFORMANCE.md). The dispatches are submitted one by one:
    /// each sees the frame block as written just before it.
    pub fn dispatch(&mut self, params: &FrameParams, bands: &[u32], slot: usize) -> Option<Pending> {
        if self.kernel(params.spec).is_none() || self.scene_buf.is_none() {
            return None;
        }
        let spp = params.spp.max(1);
        self.reserve(bands.len(), params.width, slot, spp > 1);
        let rows = bands.len() as u32 * 16;
        if let Some(scene) = &self.scene_buf {
            for (at, v) in &params.patches {
                self.queue.write_buffer(scene, *at as u64 * 4, bytemuck_words(v));
            }
        }
        self.queue.write_buffer(self.bands_buf.as_ref()?, 0, bytemuck_words(bands));
        let bytes = rows as u64 * params.width as u64 * 8;
        let mut words = params.words.clone();
        let first = *words.get(params.sample_at + 1)?;
        let mut index = None;
        for k in 0..spp {
            words[params.sample_at] = if k > 0 { PART_ADD } else { 0 } | if k + 1 < spp { PART_MORE } else { 0 };
            words[params.sample_at + 1] = first + k;
            self.queue.write_buffer(&self.uniform, 0, bytemuck_words(&words));
            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("ray") });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("ray"), timestamp_writes: None });
                pass.set_pipeline(self.kernel(params.spec)?);
                pass.set_bind_group(0, self.bind.as_ref(), &[]);
                pass.dispatch_workgroups(params.width.div_ceil(8), rows.div_ceil(8), 1);
            }
            if k + 1 == spp {
                enc.copy_buffer_to_buffer(self.out_buf.as_ref()?, 0, self.staging.get(slot)?, 0, bytes);
            }
            index = Some(self.queue.submit([enc.finish()]));
        }
        let index = index?;
        let mapped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = mapped.clone();
        self.staging.get(slot)?.slice(..bytes).map_async(wgpu::MapMode::Read, move |r| {
            flag.store(r.is_ok(), std::sync::atomic::Ordering::Release);
        });
        Some(Pending { index, rows, width: params.width, slot, mapped })
    }

    /// Waits for a submitted frame (blocking); the instant it finished.
    pub fn wait(&self, p: &Pending) -> Instant {
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: Some(p.index.clone()), timeout: None });
        Instant::now()
    }

    /// The finished frame's pixels: (RGB9E5, object) pairs, `rows` x `width`;
    /// None when the GPU failed it.
    pub fn read<R>(&self, p: &Pending, f: impl FnOnce(&[u32]) -> R) -> Option<R> {
        let staging = self.staging.get(p.slot)?;
        if !p.mapped.load(std::sync::atomic::Ordering::Acquire) {
            return None;
        }
        let bytes = p.rows as u64 * p.width as u64 * 8;
        let r = {
            let view = staging.slice(..bytes).get_mapped_range();
            let words: &[u32] = words_of(&view);
            f(words)
        };
        staging.unmap();
        Some(r)
    }
}

fn bytemuck_ints(w: &[i32]) -> &[u8] {
    // SAFETY: i32 has no padding and any alignment of u8 is fine
    unsafe { std::slice::from_raw_parts(w.as_ptr() as *const u8, std::mem::size_of_val(w)) }
}

fn bytemuck_words(w: &[u32]) -> &[u8] {
    // SAFETY: u32 has no padding and any alignment of u8 is fine
    unsafe { std::slice::from_raw_parts(w.as_ptr() as *const u8, std::mem::size_of_val(w)) }
}

fn words_of(b: &[u8]) -> &[u32] {
    assert!((b.as_ptr() as usize).is_multiple_of(4) && b.len().is_multiple_of(4));
    // SAFETY: mapped GPU memory is at least 4-byte aligned (checked) and every bit pattern is a u32
    unsafe { std::slice::from_raw_parts(b.as_ptr() as *const u32, b.len() / 4) }
}

/// RGB9E5 to linear RGB.
#[inline(always)]
pub fn rgb9e5(v: u32) -> [f32; 3] {
    let e = (v >> 27) as i32 - 24;
    let s = f32::from_bits(((e + 127).clamp(1, 254) as u32) << 23);
    [(v & 511) as f32 * s, ((v >> 9) & 511) as f32 * s, ((v >> 18) & 511) as f32 * s]
}
