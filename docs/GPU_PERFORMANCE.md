# GPU performance: what to try, in order

A plan, from reading `src/gpu/` and the numbers in the README. Steps 1 and 2 are built and measured ([below](#measured)), and so are steps 5 and 6, which came later from timing a video's frames; steps 3 and 4 are not yet: the profile needs Nsight Graphics, which the machine they were measured on does not have. Each step says how to tell whether it worked, and the later steps depend on what the earlier ones show.

In short: two cheap changes first (wgpu's runtime checks off, per-mode kernels built in the background), then a profile, and only then a wavefront renderer, split at bounces, if the profile says the time goes where a wavefront design helps. The ray-tracing hardware and CUDA are left out, for the reasons at the end.

## Where the GPU loses time

The GPU renderer is one compute kernel with one thread a pixel (`main` in `src/gpu/lib.wgsl`, which calls `render_sample` for each sample). A GPU runs threads in groups of 32 that step through the same instructions together, so three things slow a kernel like this down, and they call for different fixes:

- **The spread of step counts.** One ray in a group marches 20 steps and its neighbour 300, and the whole group waits for the slowest. This is most of the cost of a scene with one large fractal. Sorting rays by what they hit does nothing for it; the fix is to march in chunks and refill the lanes of rays that have finished. The search-steps view (`--mode steps`, key 6) shows it already: a wide spread within an 8 x 8 tile is the cost.
- **Different code paths.** Rays in a group run different shapes' distance functions, different materials or different branches of the integrator, and the group runs each path in turn. This is most of the cost after the first bounce in path-traced mode, in glass and chrome, and in `fractal-catalog`. A wavefront design fixes this.
- **Registers.** One large kernel reserves registers for its most demanding path, so fewer groups fit on the GPU at once and it hides memory latency less well. The README has measured this: building the kernel per mode and lighting flags was 12-15% faster.

## 1. wgpu's runtime checks off (done: the loop counters)

`src/gpu/mod.rs` builds the shader with `create_shader_module`, which in wgpu 27 means `ShaderRuntimeChecks::checked()`:

- **Bounds checks:** where the platform can't bound buffer access itself, wgpu adds a clamp to every buffer access, and the shader reads the scene buffer constantly.
- **Loop bounding:** wgpu adds a counter and a compare to every loop, so that a loop that never ends can't hang the driver. The renderer is mostly loops.

`unsafe { device.create_shader_module_trusted(desc, wgpu::ShaderRuntimeChecks::unchecked()) }` turns both off. It is safe here only if every loop in the shader has a hard bound and no index can run past its buffer, including for a bad scene file; check both before keeping it. On Vulkan the driver may already bound buffer access itself (robust buffer access), in which case wgpu adds no clamps of its own and the gain is mostly the loop counters. It may be small; it is a one-line A/B.

How to tell: `--bench --device gpu` on `showcase`, `fractals`, `stress-1600` and `nurbs` before and after (medians), and `tools/parity.sh` unchanged.

**Done.** The loop counters are off (`CHECKS` in `src/gpu/mod.rs`); the bounds checks stay. On the RTX 5080 the driver bounds buffer reads itself (Vulkan's robust buffer access 2), so wgpu adds no clamps to them anyway, and turning off the ones it still adds (to indexes into local arrays) measured no faster; on a platform that does not bound buffer reads, wgpu's clamps keep doing it. Every `for` loop in `lib.wgsl` counts up to a bound, and the five BVH walks, which end because a walk over a tree pops each node once at most, also stop after `MAX_VISITS` nodes, so every loop has a hard bound. The counters cost most where loops nest deepest: `nurbs-booleans`, whose NURBS leaves run a Newton solve inside every distance evaluation, takes a third to a half less time without them, and the path-traced `showcase` a fifth less. `nurbs` is about 9% slower in Direct mode.

## 2. Per-mode kernels, built in the background (done)

The 12-15% per-mode kernels were left out because a new combination took a 6-second build. The viewer already has the pattern to avoid that: at startup the CPU draws while the GPU's shader builds. Do the same here: keep the general kernel drawing, build the variant for the current mode and lighting flags on a thread, and swap when it is ready. The driver's cache (`~/.cache/nvidia`) makes a combination it has seen cost milliseconds.

How to tell: the same benches, and no frame held up while a variant builds.

**Done.** The kernel reads its mode and lighting flags through two pipeline-overridable constants, `SPEC_MODE` and `SPEC_FLAGS` (`lib.wgsl`). Left at their defaults, the general kernel reads them from the frame; set, the driver drops the code they turn off. The viewer builds the general kernel and the one for the current mode and flags at the same time, each on its own thread. It draws with whichever is ready first and switches to the one for the mode when it arrives; its stderr says which was built when. A new mode or flag is drawn by the general kernel at once while its own kernel builds, and the kernels built stay until the scene's structures change. A headless render builds only the kernel for its mode. `RAY_GENERAL_KERNEL=1` keeps the general kernel, to compare the two. The two draw the same picture: `tools/parity.sh` matched main's images exactly in 22 of 23 scenes with either kernel, and the 23rd to within a millionth on average.

With the kernels, several scenes draw 5-55% faster, the others about as before, and `nurbs` about 10% slower, in both modes. Building it with the mode alone or the flags alone did not help path tracing. Why is open; the profile in step 3 would show whether the driver needs more registers for it once the mode is known.

### Measured

2026-11-06, RTX 5080, 1280 x 720, `--bench --device gpu`: the GPU's time per frame, the median of three runs of 25 frames, with main and the two kernels interleaved. Other programs used 5-20% of the GPU, and runs of one build differ by up to about 10%, so differences that small are noise.

| scene | mode | main | loop counters off, general kernel | and per-mode kernels |
| --- | --- | --- | --- | --- |
| `showcase` | Direct | 16.6 ms | 15.4 ms (-7%) | 11.4 ms (-31%) |
| `showcase` | path traced | 33.5 ms | 26.8 ms (-20%) | 16.1 ms (-52%) |
| `stress-1600` | Direct | 11.8 ms | 11.6 ms | 8.7 ms (-26%) |
| `stress-1600` | path traced | 5.6 ms | 5.5 ms | 5.3 ms (-5%) |
| `fractals` | Direct | 33.1 ms | 33.5 ms | 30.2 ms (-9%) |
| `fractals` | path traced | 31.3 ms | 31.3 ms | 31.0 ms |
| `glass` | Direct | 38.8 ms | 36.1 ms | 40.5 ms (+4%) |
| `glass` | path traced | 27.8 ms | 27.6 ms | 28.4 ms (+2%) |
| `bonsai` | Direct | 69.6 ms | 71.8 ms | 67.6 ms (-3%) |
| `bonsai` | path traced | 64.4 ms | 60.7 ms (-6%) | 57.3 ms (-11%) |
| `nurbs` | Direct | 21.4 ms | 23.3 ms (+9%) | 23.6 ms (+10%) |
| `nurbs` | path traced | 32.6 ms | 32.1 ms | 36.4 ms (+12%) |
| `nurbs-booleans`* | Direct | 1,662 ms | 926 ms (-44%) | 900 ms (-46%) |
| `nurbs-booleans`* | path traced | 2,911 ms | 1,942 ms (-33%) | 1,316 ms (-55%) |

\* From an earlier run of two repeats, in which this branch's general kernel with wgpu's checks all on stood in for main.

## 3. Profile before restructuring anything

- **Nsight Graphics, GPU Trace** works on Vulkan compute (no CUDA needed). It shows how full the GPU is (occupancy) and how many threads of each group are doing useful work (warp issue efficiency, active threads per warp).
- **The search-steps view** for the spread of step counts.

Then:

| what the profile shows | what to do |
| --- | --- |
| low occupancy, registers the limit | step 2 helps; smaller kernels (wavefront) help more |
| a wide spread of step counts, few active threads in fractal scenes | march in chunks and refill finished lanes; wavefront doesn't help |
| few active threads in path-traced, glass and many-material scenes | wavefront (step 4) |
| none of these | leave the kernel as it is |

## 4. Wavefront, split at bounces (if step 3 says so)

The reference is Laine, Karras and Aila, "Megakernels Considered Harmful: Wavefront Path Tracing on GPUs" (HPG 2013). Its gains are largest for path tracing with many materials, and small for simple scenes.

A small version, rather than one kernel per material:

- One kernel finds each ray's first hit and writes the ray's state (origin, direction, throughput, random state, pixel, bounce, medium) to a storage buffer.
- One sorts and compacts by what the ray hit: the object id (the kernel already writes it out) and the material class. Finished rays drop out.
- One shades and makes the next ray (and the shadow rays), and the loop goes round again for each bounce, with `dispatch_workgroups_indirect` sized by atomic counters, so no read-back between bounces.
- The present kernel stays as the reference, for `tools/parity.sh` and as a fallback.

What it costs:

- **The port no longer has the CPU renderer's shape.** Today `lib.wgsl` is the CPU renderer ported per pixel, which is what keeps the two in agreement. A wavefront GPU renderer is structured differently, so every new feature is a different port, and the parity tests have to cover the new pipeline. That cost is paid on every feature, not once.
- **Memory traffic:** each ray's state is written and read at every stage (tens of bytes a ray each time).
- **More dispatches a frame:** the GPU's fixed cost per frame grows, which matters most on small frames.

Where it would pay: at 2560 x 1440 the GPU alone takes 45 ms and GPU + CPU 43 ms, so a faster GPU speeds up nearly the whole frame. At 640 x 360 the fixed cost of submitting and copying back leaves little to win.

It is also the answer to the bonsai's pass time, a part of which does not shrink with the picture. From its own camera, a frame's trace on each device (medians of ten, headless):

| size | GPU alone | CPU alone | both |
| --- | --- | --- | --- |
| 120 x 68 | 11.3 ms | 2.0 ms | 6.7 ms |
| 240 x 135 | 14.9 ms | 4.8 ms | 8.0 ms |
| 480 x 270 | 19.1 ms | 17.2 ms | 17.4 ms |
| 960 x 540 | 38 ms | 62 ms | 27.5 ms |
| 1920 x 1080 | 119 ms | 211 ms | 94 ms |
| 3840 x 2160 | 471 ms | 715 ms | 257 ms |

The CPU's time follows the pixels all the way down. The GPU's does not: 8000 pixels take it 11 ms where two million take 119. A dispatch is over when its slowest pixel is, and one ray through the glass tree, a dozen refractions each a search of 348 surfaces, is ten milliseconds of one GPU thread's time however few other rays there are. So a moving view of the bonsai cannot be drawn in less than that with the GPU in it, and below about 0.1 megapixel the CPU alone would be quicker; the sizes a moving view of it is drawn at are above that (0.2 megapixel in a 4K-sized window: both devices 11 ms, the CPU alone about 27). Splitting at bounces is what would take the floor away: each bounce's dispatch then lasts as long as its slowest single segment.

## 5. A sample a dispatch (done)

Found by timing passes of more than one sample a pixel (a video frame, a full-quality screenshot, `--spp`): the kernel looped over a pass's samples for each pixel, and the samples after the first cost far more than the first. On the GPU alone, showcase at 1920 x 1080, a pass took:

| samples a pass | looping in the kernel | a dispatch a sample |
| --- | --- | --- |
| 1 | 34 ms | 34 ms |
| 2 | 84-92 ms | 64-65 ms |
| 3 | 155-176 ms | 98 ms |
| 4 | 265-302 ms | 130-133 ms |
| 8 | 749 ms | 264 ms |
| 16 | 1909 ms | 506 ms |

The CPU scales evenly (126 ms for one sample, 2164 ms for sixteen), and so does the GPU with one sample a pass, whatever the samples before it: sixteen passes of one took a quarter of the time of one pass of sixteen. The same held at 480 x 270 (where a dispatch is over in milliseconds) and at 3840 x 2160, so it is not how long a dispatch runs but the loop itself. The likely reason is the one under [Where the GPU loses time](#where-the-gpu-loses-time): threads of a group that finish a sample early go on to the next while their neighbours are still in the last, and from then on the group's threads are at different places in a very large loop body, so few of them run together. It was not profiled (step 3 is still to do); the measurement was enough to act on.

So the kernel now draws one sample for each dispatch (`main` in `lib.wgsl`), and `Gpu::dispatch` sends a pass of several samples as that many dispatches. The sum so far stays on the GPU between them, in a buffer of 16 bytes a pixel that exists only once such a pass is drawn (`A` in `lib.wgsl`: the sum as bits, and the object the first sample saw); the last dispatch packs the sum as before, so there is still one read-back a pass. The sum is added up in the same order, so the picture is the same to the bit: every shipped scene, direct, path traced and with depth of field, two passes of five samples on the GPU, 75 images, compared byte for byte with the looping kernel's.

With both devices (medians of eight frames, so the share between them had not settled; other programs were busy):

| 1920 x 1080 | 4 samples a pass | 16 samples a pass |
| --- | --- | --- |
| showcase | 260 → 207 ms | 1483 → 790 ms |
| fractals | 429 → 265 ms | 2243 → 1035 ms |
| bonsai | 552 → 499 ms | 2906 → 2031 ms |
| glass | 462 → 279 ms | 2621 → 1103 ms |

What it does not change: a pass of one sample, which is what a moving view and (by default) a still one draw; and a video's frames at 1920 x 1080, where the render keeps to its share of the time by drawing passes of about 150 ms, one or two samples each in these scenes (fractals 1.61 → 1.60 s a frame of 16 samples, glass 1.30 → 1.24 s; showcase, whose passes are of two samples, 1.30 → 1.11 s).

## 6. The bands dealt out as the pass goes (done)

Not the GPU's speed but how the frame is shared with the CPU. `RAY_PASS_LOG=1` on a video's frames showed the device that finished first waiting for the other a third of every pass in showcase, and a tenth in glass and fractals. The GPU's share was fixed before each pass, as a comb of bands spread over the picture, and steered from one pass to the next. In showcase the rows differ twentyfold in cost (the middle of the picture against sky and floor), so which bands the CPU's comb fell on decided its time: with the GPU at 88% of the rows the CPU took 18 ms a sample, at 87% 80 ms, at 85% 20 ms. The steering answered each swing with another.

Now (`Pool` in `src/render/mod.rs`):

- The bands are in one order for every pass (counting with the bits reversed: any run of it is spread over the picture). The GPU takes a run from the front, the CPU single bands from the back. A share that moves by a band moves one band, not the whole comb.
- The GPU takes its planned share in one chunk, since a chunk cannot be taken back and one more costs about 1.5 ms. If it is done while bands are left, it takes as many more as end the pass soonest (`more_for_gpu`): few passes need it once the share has settled (island: 50 of 280).
- The CPU takes its costliest known bands first. A band with a few slow tiles, taken last, kept the whole pass waiting for them (island's horizon: 9.5 against 14 ms); taken first they are traced beside the rest. Its threads take jobs from the band in hand a few at a time, sized by what the band cost last time.
- The GPU is handed each chunk's bands in picture order: in the dealing order it took a fifth longer over the same bands.

| both devices, 1920 x 1080, a sample a pass | before | after |
| --- | --- | --- |
| showcase | 35.8 ms | 23.7 ms |
| bonsai | 105.1 | 93.2 |
| materials | 30.2 | 28.8 |
| fractals | 66.9 | 65.2 |
| glass | 56.1 | 56.1 |
| landscape | 7.1 | 7.2 |
| island | 12.1 | 12.3 |

Medians of four runs of 32 frames each, the two builds interleaved; the machine was busy with other work throughout (other programs on the CPU, the desktop's compositor on the GPU), which is also why either device's time for the same rows varies by a third from pass to pass. The CPU alone: showcase 136 → 112 ms, island, landscape and glass within 2%. A video's frames at 16 samples: showcase 0.81 → 0.57 s, fractals 1.35 → 1.30, bonsai 2.19 → 2.09, glass the same. A moving view at 3800 x 2000 holds the same rate at the same resolution as before. At 3840 x 2160: showcase 131.9 → 94.9 ms, fractals and island the same, glass 175 → 179; and with the GPU's part in chunks (a still view's pass while someone is at the controls), showcase 140.8 → 106.2 ms at that size and 37.6 → 23.3 at 1920 x 1080, fractals and island within 2%.

The GPU's first chunk is taken from the pool before its thread starts: the thread starts a moment after the CPU's, which would otherwise help themselves to its share meanwhile (all of a small frame's bands).

What is left: the band is the unit, and for the CPU one band can be 6% of a pass (island), so the two cannot end closer together than that; and nothing says which bands the GPU is slow at, since its time comes back as one number a chunk.

Measured and ruled out, so that it need not be tried again:

- **Waiting for the GPU by polling instead of sleeping.** A dispatch of showcase at 96 x 64 takes 1.4 ms and one at 640 x 360 4.8 ms, far more than their pixels' share of a 1920 x 1080 frame's 26 ms. It is not the wake-up: looking again and again (`PollType::Poll` in a loop) instead of waiting to be told gave 1.35 against 1.40 ms and 4.77 against 4.82. Submitting takes 0.04 to 0.13 ms. A small frame's time is its slowest pixels': the dispatch ends when they do, however few the rest are (the same reason chunks cost, above).
- **A still view's images to the window no more often than a display shows them.** Light scenes' passes take 5 ms, and each was an image and a frame of the window; held to one every 16 ms, a still view gathered its 1024 samples in 5.7 s instead of 5.7 to 6.1 s. (A steady recording's frames are another matter: the window redrawing at its frame rate between them cost 13-21%, and no longer does.)
- **A moving view without the per-object profiling.** Timing every object's work with the cycle counter slows the CPU's tracing by a tenth or more, so a moving view might skip it and take it up again when still. In a 3214 x 1958 view with a key held (showcase, night-city, island; two runs each way) nothing changed: the same moving sizes and pass times within their noise, the CPU taking a few more rows of each pass (the GPU 69 to 77% of them against 73 to 80%). The GPU draws three quarters of a moving frame, and the split gives the CPU what it can do in the GPU's time either way.
- **A sharper upscale of the moving view.** The moving view is drawn at a fraction of the resolution and stretched over the view by the window's GPU, bilinearly. Stretched bicubically or with a Lanczos kernel instead (tried on a frame of showcase at 0.32 of a 3214 x 1958 view, against that view drawn whole), it is no nearer the whole picture (mean difference 5.94 of 255 bilinear, 5.96 bicubic, 5.98 Lanczos), and the jagged edges of a one-sample-a-pixel frame show the more for being sharper. Not worth a draw of its own in the window.
- **The GPU given the bands that cost the CPU most.** If the two differed in what they are slow at, each should take what it is relatively quick at, and the CPU's cost is known by band. A Mandelbulb looked like such a difference: taken out of showcase's opening view, the CPU alone is two thirds quicker (58 → 19 ms at 1054 x 858) and the GPU alone a little over a third (15 → 9). Dealt so (the bands in order of the CPU's cost, the GPU's share from the dear end), eight scenes at 1920 x 1080 took what they take now, within 6% either way: showcase 22.5 and 23.9 ms as dealt now, 22.4 and 22.9 so; fractals 57.3 and 58.6 against 61.3 and 61.4; island 11.8 and 11.9 against 11.1 and 11.1; materials 24.3 and 24.7 against 23.1 and 23.4; bonsai, glass, stress-1600 and cornell the same. The GPU then draws a third of the rows in the time it now draws 87% of them: its cost by band goes with the CPU's, and which of them takes which bands hardly matters.
- **The Mandelbulb's power without its angles.** The bulb is two thirds of the CPU's time in showcase's opening view, and each of its iterations takes two arctangents, a power and four sines and cosines. For a whole power they can be left out: the cosine and sine of n times an angle are the n-th power of cos + i sin, and those of the bulb's two angles are the point's coordinates over its radii. Written so on the CPU, it was no quicker: showcase on the CPU alone 58.6 → 64.1 ms at 1054 x 858, fractals 174 either way. The arctangents and sines here are short polynomials, a handful of fused multiplies each and independent of one another, while the powers by squaring are a chain as long as what they replace. The time is in how many times the bulb is asked, not in what an answer costs.
- **Less memory for the rows on their way back from the GPU.** In a 4K-sized window (the Cornell box: still, moved, still) the viewer is 698 MB resident with both devices and 515 MB with the CPU alone; of the difference, the driver's mapping is 127 to 134 MB against 57. That is the read-back buffers: a pass's rows come back at 8 bytes a pixel, 50 MB for a frame traced whole and as much again for the buffers of a pass traced in chunks (one each, since a buffer is mapped whole or not at all and chunks come back while others are still out), and they stay mapped while they exist. The rows are merged into the frame straight from the mapped buffer: there is no copy to save. Letting one set go while the other is in use would save up to 50 MB of 700, and cost a 50 MB allocation every time a still view goes from watched (chunks) to unwatched (whole), two seconds after the last input. Not worth a hitch there.
- **The post pass writing the window's byte order.** The picture handed to the window is the frame's pixels turned to the window's bytes on every core, into a buffer of its own (the frame keeps its pixels for the next pass). Turning them costs what copying them does: 0.47 ms at 6.3 megapixels either way, 0.04 ms at a moving view's 1.2 (the best of 30 each). Only handing the buffer over instead of copying it would save anything, and at the sizes a moving view is drawn at that is four hundredths of a millisecond.
- **A turning view's dropped pictures.** Going once around in a 4K-sized view (8 s; island, night-city, fractals3, showcase) the view holds 57 to 58.6 pictures a second of 60, at 6 to 10 sizes: the cost of a pixel changes all the way round and the size follows it. Of the island's 444 moving passes about 30 take more than the 14.2 ms allowed: 13 by under a millisecond and a half, 5 the first at a size, 8 within three passes of a change of size (among them a pass of 78 ms on the GPU), 5 others. Two causes were tried and are not it. The moving frame's memory, given room for twice its size so that a step up writes only the new pages: the same 57 to 58 pictures a second, the first pass at a size as late as before. And the window's texture, made anew for every new picture size: one texture kept at the largest size with the picture written into its corner changed nothing either (island 58.3 and 56.9 against 58.1 and 57.9; night-city 56.7 and 56.9 against 57.2 and 56.9; fractals3 58.4 and 57.7 against 57.8 and 58.4). Stepping down before a pass is late, by its trend, would give up pixels all the way round for the one picture in forty; stepping down on the window's missed beats was tried before and gained nothing.
- **A denoiser for a moving path-traced view.** A path-traced view moves in direct light (Render > *While moving > direct light*): a sample a pixel of path tracing is speckle. Whether filtering that sample would be the better picture was tried offline on headless renders at 640 x 360 (cornell, materials, showcase): one path-traced sample with four bounces, passed through an edge-avoiding wavelet filter (five levels), once guided by the first hit's albedo and normal with the albedo divided out, once unguided; each compared with the converged picture and with the direct-light frame. By root mean square error against the converged picture (of 255) direct light is the furthest (17.1, 18.5, 19.4), the raw sample 13.7 to 18.4, the guided filter no better than the raw sample (13.6, 18.3, 17.7) and the unguided one the nearest (11.2, 14.4, 13.8). The pictures say the opposite, on all three scenes: unguided, the Cornell box is a glowing fog with no edges left, and showcase and materials are a smear; guided, walls, floors and matt things are there, smooth and rightly lit, but mirrors and glass are grey clay (a reflection is not on the first hit's normal or albedo), the shadows are gone and the lamps are smeared. Direct light keeps every edge, reflection, refraction and shadow and lacks only the bounced light, and that is the better picture of something moving. Only this simple filter of a single frame was tried: it is turned down by eye, against its error counts, and a denoiser of the kind used in practice was not tried. One that keeps what direct light keeps wants each pixel's variance, mirrored and refracted paths filtered apart, samples gathered over frames, and the guides read back from the GPU beside the colour (twice the bytes a pixel, on both devices); or Intel's Open Image Denoise on the host. For a still view's first second that may be worth it; that is another feature. (It was built since, for still pictures: section 9. It still needs two samples to begin with, and nothing here says that it would do for a moving view.)
- **Smoother edges in a moving view's frame, stretched (tried offline, dropped).** A frame of 672 x 456 stretched over a 1234 x 838 view has stair steps along its edges. Tried in a program of its own, on three frames each of a turning showcase and island, against the still view at 24 samples; times on two cores of a busy machine. Each run of an edge's steps blended along the line it stands for (as morphological antialiasing does), at the frame's own size and in place of the edge smoothing: 2.3 ms in showcase and 0.8 to 1.7 in island, not made fast, where only enlarging the frame on the CPU takes 0.8 (at 3134 x 1918: 4.0). In showcase it looks better, edges and fine pattern both, but the holes of the sponge come out round; island hardly changes. In numbers (root mean square error, of 255) today's smoothing and it: thin edges 23.9 and 24.7 in showcase, 25.2 and 28.3 in island; fine texture 36.1 and 31.8, 35.5 and 41.7; from frame to frame 13.5 and 13.7, 8.0 and 8.4. (The error favours a blur, which today's smoothing is.) A directional enlargement (FSR 1's, as published) was worse than the plain stretch in all of them: it takes the steps for the edge. Not better in both scenes, and over what it might cost.
- **A sharp picture of what stands still in a scene that moves by itself (tried offline, promising, not built).** Such a scene is drawn whole at the size its frame rate allows (showcase in a 4K-sized view: 1393 x 854 of 3214 x 1958), soft, though little of it moves: of two seconds of its frames with the fountain running, 96% of the pixels never change by more than 8 of 255 (night 92%, bonsai 79%, island 69%: its sea is most of the picture). Simulated on those frames: a full-size picture of the still scene, with the coarse live frame shown only in the cells that differ from the still scene's coarse picture. The coarse frame then shows in 0.3% of the view, and the still part is as sharp as a still view's first sample: side by side with what is shown today the difference is plain. It was not built, by choice and not for a measured obstacle: no prototype was made. What one has to settle first: about one frame in nine (6 of 53) is another picture of the still part. 2.65% of its pixels differ from the usual picture by more than 8 of 255 (the glints of a fractal, the far floor, outlines, the edges of shadows), which taken at once is 1.5% of the view's cells switching between sharp and coarse in a picture, a sparkle over the far ground. Those frames are alike among themselves, and each was one sample of the same size and mode, with the GPU's share of the rows where the other frames have it (67 to 85%): neither rows changing device nor a sample added, as first supposed here, and the cause was not found. Being one other picture and not noise, it is something the scene or the renderer does on those frames, and once found it may leave nothing to detect. Without that, asking for a difference in two pictures running takes the sparkle away (0.002% of cells) but cuts the drops: one that moves a cell a frame is never confirmed where it is. Second, the renderer has no such pass: a full-size picture of the scene as it is now, gathered a few bands a frame beside the coarse one, kept by cell with the coarse picture it was gathered under, with the floor's spare time paying for it instead of for more pixels. A large change, to be made with someone watching it move.
- **Smaller units of work for the CPU everywhere.** Its threads take a tile's jobs at a time from a cheap band and single jobs only from a costly one; single jobs from every band cost a scene of cheap rows a fifth more (landscape, CPU alone: 35.8 → 43.0 ms), in the lock.

## 7. A moving view gathered over its frames (done, off by default)

Off by default (`motion_gather`; Render > *While moving > gather frames*). It costs 2 to 5 ms of the CPU a frame, and with 6 busy cores that lost pictures until it was made to step aside (below); since then it keeps the rate there mostly by not gathering. Whether it stays, and is worth it, with 22 threads of its own is not known: they were only imitated on 6 cores (`RAY_GATHER_THREADS=22` gives the pixels, not the threads). One run on a quiet machine with all its cores would tell.

`src/render/temporal.rs`: temporal upsampling, on the CPU, between the trace and the post pass. It takes the place of the "sharp picture of what stands still" above, without a second full-size pass: the coarse frames themselves, each drawn a different part of a pixel aside, add up to the sharp one.

- **What the GPU hands back stays 8 bytes a pixel.** The word that held the object's number holds the number (16 bits) and the logarithm of the ray's distance (16 bits, to 0.07%); `Frame.phase` in lib.wgsl turns that on, and seeds the random numbers. With it 0 the kernel draws what it did.
- **Change is found by comparing like with like.** 16 offsets come round, the random numbers with them, so while the camera stands a pixel is the same as 16 frames ago unless something changed. The pictures of the still part that differ now and then ("one frame in nine", above) then only hold the pixels they differ in to the frame's own range for a round: they lose a little sharpness, and do not switch between sharp and coarse.
- **Hits at the gathered picture's pixels.** A march stops within a pixel's footprint of a surface; at a large pixel's every object was fatter, with a sawtooth for an outline. Stopping at the small pixel's footprint costs the GPU's trace a sixth more to twice as much, about half as much again in the middle, in eight runs of showcase (1.7 → 3.4 ms, 2.2 → 2.9 and so on at 256 x 144 or less, on a machine in use; island's were too uneven to tell), and takes showcase's error, standing still, from 14.6 to 8.1 (with 16 offsets for 8).
- **What a turn uncovers.** Nothing: a camera that only turns sees what it saw, so only the picture's edge begins anew. A camera that moves looks its pixels up in the last frame's objects, in the nine pixels about the place and with that frame's own offset taken off. One looked up alone took what lies just inside an outline for new (3,400 pixels of a turning showcase at 640 x 360 where 2,200 are, those at the picture's edge) and showed one large sample of it: ragged outlines with dark specks. The error went from 9.75 to 8.99 turning and from 9.56 to 8.95 sliding. Also tried: a sample beyond all eight around it brought to the nearest of them. A few specks fewer, and the error a little up (9.08, 9.08): not kept.
- **No blocks in a far pattern.** The history of what moves is held to the range of the frame's nine pixels about the place. Where a pattern's period meets the pixels' (the showcase's floor, far off) all nine fall on one colour, on the other the next frame, and the averaged floor was full of solid blocks that came and went. So where the nine are of one object, and were in the last frame, and it did not move, a moving camera's history may go as far as the mean of the eight samples three away: what such a floor averages to. Beside another object, or where one was, the nine hold as before, and a still camera's view is as it was. `gathered_flicker` measures it: the 4 x 4 blocks that jump by more than 12 of 255 against the still view from one frame to the next, at 1024 x 576 from frames of 0.35 of its width, before and after, and in brackets a frame alone of 0.55: showcase turning 1138 → 1040 (3291), turned to the bare floor 475 → 250 (1381), sliding 283 → 239 (1110); the error 7.95 → 7.82, 5.29 → 4.97 and 7.68 → 7.46. `a_pattern_makes_no_blocks` holds it. Also tried: no range at all there, and the least and most of the eight. Both numbers were a little better still, but the shadow of a sphere that moved while the camera turned left a smear (an 8 x 8 block 20 to 22 of 255 further from the still view; with the mean 7).
- **What moves takes nothing along.** A pixel beside a moving object has its history from where that object was (an edge goes with what is in front), and the pixels between the samples go with it for many frames before one falls on them: each drop of the showcase's fountain carried a blocky patch of what it had passed, the camera still or turning, the worse the smaller the frame. So the rim of what moved, or is new in the scene, is begun anew every frame and shows the frame stretched, as a frame alone does; what is inside it gathers. `gathered_flicker` with 24 small spheres falling, the error before and after, and in brackets a frame alone: showcase 8.33 → 7.91 (11.60), turning 8.70 → 8.24 (11.36), island 6.39 → 6.19 (7.78), turning 6.13 → 5.88 (7.16). `what_moves_has_no_halo` holds it.
- **When the frame's size changes** (the frame rate asks for it, every few dozen frames in a scene that moves by itself) the history stays. For a round there is nothing to compare with, so a pixel counts as changed when it is outside its place's nine pixels in the history.
- **Cost.** Gathering and post together at 640 x 360, the best of 40 frames on two cores at the lowest priority of a busy machine: 2.7 to 4.6 ms in showcase, the camera turning or sliding, and 3.3 to 6.3 in island. That is 23 to 55 ns of one core a pixel, so by arithmetic 2 to 5 ms at the most pixels it gathers (2.1 megapixels) on 22 idle threads. In the viewer on two threads (showcase in a 914 x 658 view) it was 15 ms a pass where the post pass alone took 4, and the view fell from 56 pictures a second to 27; so `temporal::Room` begins at 0.1 megapixels a thread, about 5 ms, and at nothing under four threads; and where the passes then take longer than 7 ms for a while it gathers fewer pixels, or none, and tries again later (after some 600 frames, twice as many each time it was no use). The pass's time includes it, so the moving resolution makes room for it by itself: gathered frames are smaller than one shown alone.
- **Where a frame alone would show as much, it is.** That room can cost more than gathering gives. In a 4K window (22 threads' worth of pixels, a turning showcase) the frame fell from 1.27 megapixels to 0.40, gathered into 0.67: as many pictures a second, and a blurrier one. Against the still view, a picture gathered from frames of 0.35 of its width is as good as one frame alone of 0.75 to 0.8 of its width (640 x 360, turning or sliding; in a view twice as wide 0.75 in island, 0.9 or more in showcase); from frames of 0.65, 0.9 or more. So `Room::drawn` works out from the trace's and the pass's time how large a frame alone would be, and unless the gathered picture has 1.7 times its pixels the next 120 frames are drawn alone; gathering begins again where it has 2.2 times the frame's.
- **Where pictures are missed, it gathers less.** The averages hid it: gathering 1.02 megapixels on 6 busy cores, the passes of a 1080p showcase with a still camera were in time on average (12 ms of 16.7), but 4 to 13 in 100 of them were not, where 1 to 3 in 100 of a frame alone are, and each is a picture missed: 46 to 55 a second for 58. Two runs of eight stood at 30: gathering had taken the frame under a third of the resolution, where a scene that moves by itself is given half the pictures (`motion::Paced`). Over the eight runs, 78% of the rate. Three runs a case, twice, had shown 96%. Now a gathered frame does not start that floor (its picture is not coarse), and once 3 frames of a count of 60 take longer than the time from one picture to the next, half the pixels are gathered, or none, and more are tried again later (the first 30 at a size are not counted: a scene's first frames are late whatever is drawn, and took the size down within 3 to 8 frames) (`Room::drawn`; `gathering_misses_no_pictures` holds it).
- **Pacing.** 6 cores (of 24 threads; other work on the rest), RTX 5080, a 60 Hz window, 300 frames a run, alternating rounds, each binary under a fixed name and its shaders in the driver's cache. Pictures a second; the longest wait between two, the median of the runs, ms; the moving frame, megapixels. "Room of 22": `RAY_GATHER_THREADS=22` on the same 6 cores. The 1080p rows are of the first build that counts missed pictures (e88e138): 3 rounds, 8 for the still camera (3 for its 6 threads' room). The 4K rows are of builds before it, which gather as much or more: showcase 3 rounds, island 4. (A run at 4K after it was thrown out: the machine was at a load of 15 to 36, and the build before gathering at half its rate.)

| | before gathering | gathering off | on (6 threads' room) | on (room of 22) | gathered, room of 22 |
|---|---|---|---|---|---|
| 4K showcase, still camera | 24.5, 71, 0.97 | 22.7, 69, 1.02 | 24.1, 69, 1.02 | 25.3, 68, 0.96 | 0% |
| 4K showcase, turning | 56.1, 56, 0.98 | 55.3, 61, 0.76 | 56.5, 37, 0.92 | 57.1, 40, 0.42 | 21% into 0.57 |
| 4K island, turning | 56.9, 41, 1.38 | 56.9, 48, 1.95 | 57.2, 48, 1.58 | 57.5, 35, 1.81 | 1% |
| 1080p showcase, still camera | 57.8, 38, 0.31 | 58.1, 36, 0.30 | 56.1, 34, 0.23 | 58.1, 35, 0.28 | 18%, most into 0.53 |
| 1080p showcase, turning | 57.6, 37, 0.88 | 57.0, 50, 0.85 | 57.6, 37, 0.70 | 57.6, 35, 0.83 | 1% |
| 1080p island, turning | 58.3, 36, 0.98 | 58.6, 39, 1.02 | 58.5, 36, 1.01 | 58.0, 35, 0.96 | 0% |

  At least 97% of the rate of the build before it, with waits no longer, but for the 4K island with 6 threads' room (48 ms for 41, as with gathering off). It holds the rate by giving way: in the eight runs of the still camera with a room of 22, none of those 300 frames was gathered into the whole 1.02 megapixels, one run gathered all of them into half of it, and the others few or none. (In part because the count began with the scene's first frames, since put right. The build with that has not been paced: all its runs met a load of 17 to 41, the build before gathering fell to half its rate in some of them, and two of the gathering build's in rounds where that one held stood near 30 a second. It gathers longer than the build measured here, so look for 30 a second when it is.) Where the devices are quick for the view a frame alone is large, and is shown alone.
- **Measuring it: the driver's cache first.** The driver keeps built shaders by the program's name or path. A new build, or an old one copied under another name, draws on the CPU alone until its kernel is built (10 s to 50 s on two cores) and paces at half the rate. Run it until the log says "GPU shader built", and leave out runs whose GPU share is 0. `RAY_PASS_LOG=1` says what a pass was gathered into.

`gathered_quality` (`cargo test --release gathered_quality -- --ignored --nocapture`) measures the error against the still view and writes the pictures side by side (`RAY_GATHER_SHARE`: the frames' width as a share of the picture's; `RAY_GATHER_LONE`: that of the frame alone; `RAY_GATHER_VIEW`: how many times wider the view is than the gathered picture).

## 8. Patterns filtered, and work whose result was thrown away (done; no gain shown for the second)

Patterns are filtered by the pixel's footprint (README, Materials), and two pieces of work are left out where nothing came of them: the whole sky (clouds, stars, Milky Way) for a ray that leaves through the water, which takes the water's own colour, and the finer noises of the foam and of the ground far off, where they fade to a weight of 0. Leaving those out changes no byte of the picture on the processor (eight views, two from under water).

Measured on a machine whose GPU other programs held near 100%, so absolute times mean little: 1280 x 720, 12 frames a run, the programs in a random order each round, ratios taken within a round, and the first program run twice a round to show what is noise. The median, and in brackets the interval 95% of resampled medians fall in:

| all of it, against 38f4f34 (42 to 45 rounds) | 38f4f34 again | with the filter and without the thrown-away work | 02bb052, before the new sky, clouds, foam and water |
| --- | --- | --- | --- |
| showcase | -2.6% [-5.5, +1.0] | -2.7% [-5.5, +2.5] | -7.5% [-11.3, -3.3] |
| night | -2.7% [-9.2, +4.2] | -8.2% [-12.1, -3.4] | -11.6% [-16.7, -8.4] |
| night-city | 0.0% [-5.2, +3.2] | -2.4% [-7.4, -0.1] | -5.9% [-8.7, +0.9] |
| island | -2.6% [-10.7, +6.2] | -3.5% [-8.5, +4.8] | -3.3% [-7.0, -0.7] |
| clouds | -4.4% [-13.0, -1.4] | -10.0% [-17.1, -7.3] | -15.4% [-21.0, -10.1] |

The same build against itself is off by up to 4.4%. So this shows that the new build is not slower by more than about 5% anywhere, and probably quicker in night and clouds; not that it is level with 02bb052. Why those two would gain was not looked into. In night the filter may be it (its ground is noise, colour and bumps, and the filter works out no octaves a pixel cannot show); the thrown-away work alone gave night nothing, and clouds was not timed that way:

| the thrown-away work alone (27 or 28 rounds) | the same build again | without it |
| --- | --- | --- |
| water | -1.4% [-12.1, +6.6] | +3.7% [-4.9, +9.3] |
| water, from below | -8.4% [-18.7, +12.0] | -2.2% [-12.7, +5.4] |
| island | -6.3% [-12.0, +2.6] | -6.9% [-11.9, -3.7] |
| night | -2.9% [-9.3, +6.1] | +2.3% [-3.6, +5.6] |

In the moving view (`gathered_quality`, 640 x 360 from frames of 256 x 144) the filter brings the picture nearer the still view. The root mean square error against it, of 255, before and after:

| | a frame alone | gathered |
| --- | --- | --- |
| playground, still | 13.41 → 11.01 | 7.89 → 7.16 |
| playground, turning | 13.23 → 11.40 | 8.68 → 7.80 |
| playground, sliding | 13.79 → 11.07 | 9.37 → 8.45 |
| showcase, still | 16.28 → 15.99 | 8.13 → 7.73 |
| showcase, turning | 15.82 → 15.50 | 9.02 → 8.62 |
| showcase, sliding | 16.44 → 16.14 | 9.02 → 8.66 |
| island, all three | within 0.02 | within 0.01 |

The differences between neighbouring pixels fall with it (playground gathered, turning: 0.74 → 0.56 of the still view's). Most of that was specks over the far floor and lines broken into dashes; some of it is real: the bright edges of tiles in the middle distance go too.

On the processor (user time at 640 x 360, seven pairs) all of it together costs a frame from 2.2% less to 2.8% more: playground -2.2%, materials 0.0%, island +0.3%, showcase +0.4%, night-city +1.2%, physics +2.8%; the materials' averages take less than 10 ms, once. The thrown-away work's part in that is within 1% either way. It is kept for being less work for the same picture, not for a measured gain. What the new sky, clouds, foam and water cost is still to be won back, and wants a GPU that nothing else is using to measure it by.

## 9. The grain filtered out of still pictures (done, on by default)

`src/render/denoise.rs`, on the CPU, between the trace and the post pass, for still views, screenshots, the headless render and steady videos (settings `denoise`). An edge-avoiding wavelet of five rounds, led by the variance of each pixel's mean, two pixels being alike when the 5 x 5 pixels around each are. The variance comes from the passes: a plane beside the sums gathers each pass's sum squared, and how far the passes are apart says how far their mean may be off.

It was chosen offline, on sums written out by the headless render at 640 x 360: eight scenes, in direct light and path traced, at 2, 4, 8, 16, 64 and 256 samples, against the same picture at 1024 to 4096 (which holds the few as well, so the unfiltered pictures of 64 and 256 look a little better here than they are). The root mean square error after the tone map, of 255, before and after, and in brackets what is left of the structural error (1 - SSIM; 1 is all of it):

| | 4 samples | 16 | 64 | 256 |
| --- | --- | --- | --- | --- |
| cornell, direct light | 4.5 → 2.7 (0.16) | 2.2 → 1.1 (0.12) | 0.8 → 0.5 (0.19) | 0.3 → 0.3 (0.55) |
| glass, direct light | 6.5 → 5.0 (0.59) | 2.9 → 2.6 (0.57) | 1.3 → 1.2 (0.54) | 0.5 → 0.5 (0.73) |
| materials, direct light | 6.5 → 5.3 (0.64) | 3.6 → 3.2 (0.65) | 2.3 → 2.1 (0.72) | 1.3 → 1.3 (0.90) |
| showcase, direct light | 6.6 → 4.8 (0.68) | 3.5 → 3.0 (0.91) | 2.0 → 1.9 (1.06) | 1.0 → 1.0 (0.99) |
| sunbeams, direct light | 16.2 → 3.9 (0.12) | 8.0 → 2.3 (0.10) | 4.0 → 1.7 (0.14) | 1.9 → 1.3 (0.47) |
| night, direct light | 3.5 → 2.2 (0.52) | 1.8 → 1.4 (0.81) | 0.9 → 0.8 (0.92) | 0.3 → 0.3 (0.96) |
| night-city, direct light | 9.3 → 8.5 (0.92) | 5.6 → 4.9 (0.73) | 3.0 → 2.6 (0.62) | 1.4 → 1.3 (0.76) |
| water, direct light | 4.3 → 3.2 (0.46) | 1.8 → 1.6 (0.55) | 0.7 → 0.7 (0.68) | 0.3 → 0.3 (0.91) |
| cornell, path traced | 13.2 → 4.8 (0.15) | 10.0 → 2.8 (0.12) | 6.3 → 2.0 (0.12) | 3.3 → 2.1 (0.45) |
| glass, path traced | 22.9 → 8.5 (0.22) | 12.1 → 5.6 (0.20) | 6.1 → 3.8 (0.25) | 3.0 → 2.5 (0.55) |
| materials, path traced | 15.6 → 6.9 (0.16) | 8.2 → 4.5 (0.18) | 4.3 → 3.1 (0.25) | 2.2 → 2.0 (0.58) |
| showcase, path traced | 13.1 → 5.8 (0.25) | 7.1 → 4.1 (0.27) | 3.8 → 2.8 (0.36) | 2.0 → 1.8 (0.66) |
| sunbeams, path traced | 22.3 → 5.1 (0.12) | 11.8 → 2.9 (0.08) | 6.0 → 2.2 (0.10) | 3.0 → 2.0 (0.42) |
| night, path traced | 4.4 → 2.2 (0.13) | 2.4 → 1.4 (0.18) | 1.2 → 0.9 (0.32) | 0.6 → 0.5 (0.72) |
| night-city, path traced | 12.0 → 9.3 (0.39) | 7.5 → 5.9 (0.37) | 4.3 → 3.4 (0.35) | 2.4 → 2.1 (0.62) |
| water, path traced | 14.9 → 5.4 (0.23) | 7.9 → 3.5 (0.24) | 4.0 → 2.3 (0.28) | 1.9 → 1.6 (0.63) |

Of the 96 cases the error is lower in all, and the structural one in all but one (showcase in direct light at 64 samples, 1.06 times what it was, of 0.003). The means over them: 0.61 of the error, 0.35 of the structural one.

These are the prototype's numbers. The program's own pictures (640 x 360, the same scenes and modes at 4 and 16 samples, against 1024, with its bloom and edge smoothing) agree: both errors are lower in all 32, 0.55 and 0.32 of what they were in the mean, at the least 0.94 and 0.93.

**What it costs.** 1920 x 1080, cores 22 and 23 (two of the 285K's efficiency cores) at the lowest priority of a machine at a load of 19 to 23: 180 ms on one thread, 105 on two (`denoise_speed`, medians of its runs); with the post pass, which has to be run again for it, 116 to 136 ms on two threads over the sixteen cases below. On all cores it was not measured: that wants one run of `denoise_speed` on a quiet machine. Arithmetic from those two figures gives 8 ms on 24 threads if it goes on scaling evenly and 36 if what two threads lost is work that cannot be shared, but the filter is mostly memory traffic, which neither figure bounds. While it is on, a frame has nine planes more (33 MB each at 3840 x 2160, 300 MB together), and each thread the rows it works on (some 8 MB there). With 24 threads the filter was measured at 450 MB, beside the 33 of the squares' plane. Both are given back at 1024 samples and with the setting turned off; not when the view moves at its own full size, which waited 14 to 21 ms for it.

What the passes pay for the plane of squares: probably 3 to 6% of a still view's, which is not shown to be nothing. Against r2-merge's f49e1b8 on the GPU alone, five rounds by turns at a load of 29 to 36, the median of the rounds: cornell at 3840 x 2160 +5.9%, and at 1280 x 720 showcase -5.7%, night +0.4%, island +6.5%, clouds +3.4%. The rounds differ by more than that among themselves (cornell's frames took from 27 to 45 ms). With the setting off: +1.6, -8.6, -2.6, 0.0 and -0.9%; a moving view gathers no squares either, but was not timed itself. The CPU's passes and both devices' together were not timed.

What someone at the controls pays: a filter in hand is given up when the view starts to move. sunbeams on two threads, still for 0.4 to 1 s between the moves, r2-merge's build and this one by turns, 126 and 112 starts: the first moving image came after 33 ms in the median of both, 95% within 38 ms and 37 (the middle one of the runs), and the worst after 169 and 109. So nothing is seen of it, with two threads; with more it was not measured. (Before the filter was asked to stop ahead of the post pass too, kept its memory and was no longer timed by the ones given up, it was 39 and 51, 121 and 209.) Told to stop, it does within 1 ms at 1920 x 1080 and 3 at 3840 x 2160, unless the post pass after it has begun: 5 to 8 ms and 18 to 28, one time in 11 to 20.

**Against the same time in samples.** How many samples the unfiltered picture needs for the error the filter gets from 4, 16 and 64, and what one takes at 1920 x 1080 on the GPU (an RTX 5080 which others were using too, so on its own it is quicker):

| | a sample, ms | 4 samples | 16 | 64 |
| --- | --- | --- | --- | --- |
| cornell, direct light | 9 | 10 | 42 | 125 |
| glass, direct light | 104 | 6 | 19 | 72 |
| materials, direct light | 57 | 6 | 23 | 78 |
| showcase, direct light | 40 | 8 | 22 | 70 |
| sunbeams, direct light | 49 | 66 | 171 | 310 |
| night, direct light | 36 | 11 | 24 | 68 |
| night-city, direct light | 38 | 5 | 22 | 84 |
| water, direct light | 19 | 6 | 19 | 69 |
| cornell, path traced | 12 | 118 | 361 | 703 |
| glass, path traced | 80 | 33 | 77 | 160 |
| materials, path traced | 59 | 24 | 57 | 132 |
| showcase, path traced | 54 | 25 | 55 | 119 |
| sunbeams, path traced | 79 | 88 | 264 | 489 |
| night, path traced | 81 | 20 | 48 | 105 |
| night-city, path traced | 54 | 8 | 29 | 110 |
| water, path traced | 19 | 35 | 82 | 171 |

Even with two threads for the filter, 42 of the 48 come out ahead of the samples its time would have bought. The others are direct light: cornell, materials, night-city and water at 4 samples, water at 16 and 64.

What was found on the way:

- **The first hit's albedo, normal and distance do not help.** Asked as well, followed through mirrors and glass or not, the error left was 0.493 against 0.485 without them (24 cases: cornell, sunbeams, materials, showcase). Where the noise hides an edge they save it, and where it does not they stop the averaging at textures that the light does not share. With the albedo divided out first: 0.506, and worse in haze, where the albedo is not what is seen. So nothing more is asked of the GPU: it still hands back 8 bytes a pixel.
- **What a texture does inside a pixel looks like noise.** Four samples of a fine pattern differ, and the first filter smoothed it: materials and showcase in direct light came out worse than unfiltered. Comparing 5 x 5 pixels rather than 3 x 3 and a shorter reach put that right.
- **A glint is no reason for a blur around it.** One bright sample is spread by each round into a grid of dots. A pixel far less sure of itself than the one it would be averaged into, or far brighter, counts for less.
- **The number of passes matters little.** The variance from four passes of four samples does as well as from sixteen of one, so a video's frame of 16 samples is drawn in passes of two. From a single pass nothing can be told, and it is not filtered.
- **Light is lost where few samples have it.** That a pixel far brighter counts for less keeps the glints from spreading, and takes some of their light: the light of the whole picture (linear, 400 x 224) that is left at 2, 4, 8 and 16 samples is 0.91, 0.92, 0.95 and 0.98 in night-city path traced, 0.97, 0.98, 0.99 and 0.99 in cornell, 0.98 to 1.00 in night and glass, 0.99 to 1.00 in direct light. At 64 it is back within a few thousandths. Handing it back (each pixel times what the 33 x 33 pixels around, averaged twice, had before over what they have after) brings the sum to 0.99 and more, and cornell nearer the settled picture (17 x 17 pixels' mean off by 1.5 instead of 2.2 of 255 at 4 samples), but puts blotches about night-city's lamps, where the most is lost (3.2 instead of 2.0, and from 4 samples to 8 they change twice as much). Dropped.
- **Dropped:** a non-local-means filter of 7 x 7 pixels alone (Rousselle and others 2013), shrinking the change by what the noise accounts for, a pilot pass, four or six rounds, the variance smoothed more or not at all, bright pixels cut to the brightest around.

What is lost: detail that is fainter than the noise. Path traced at 16 samples, showcase's sponge loses its smallest holes and the tent its weave until more samples come, and wide plain walls show a faint mottling where the grain was (cornell, most at 4 samples).

In a video the pictures must not boil. Six neighbouring frames of a slow glide at 640 x 360, 16 samples in eight passes, how much a frame's error changes to the next one's (of 255), before and after, a pixel and in the mean over 5 x 5 and 17 x 17 of them:

| | a pixel | 5 x 5 | 17 x 17 |
| --- | --- | --- | --- |
| sunbeams, direct light | 2.90 → 1.67 | 0.57 → 0.50 | 0.18 → 0.17 |
| cornell, path traced | 5.23 → 1.97 | 1.07 → 0.84 | 0.32 → 0.33 |
| showcase, path traced | 4.89 → 3.11 | 0.98 → 0.92 | 0.29 → 0.31 |
| showcase, direct light | 3.11 → 2.56 | 0.63 → 0.67 | 0.19 → 0.23 |
| night, direct light | 0.99 → 0.92 | 0.20 → 0.20 | 0.06 → 0.07 |

So the grain goes and the slow blotches under it stay as they were, or a few hundredths more: nothing is gathered from frame to frame, which is what would take them away.

A still view is filtered now and then while its samples come. From one filtered picture to the next (2, 4, 8, 16, 32 and 64 samples, and one sample after each of 4 to 32; six scenes, 400 x 224) a pixel changes less than the unfiltered one in all 54 cases: 0.26 to 0.97 of what that does. The mean over 17 x 17 does in 48 of them; the others are night-city path traced (1.50 against 1.17 of 255 from 2 samples to 4, 0.63 against 0.48 from 4 to 5) and four that differ by 0.02 or less.

`cargo test --release denoise_speed -- --ignored --nocapture` times it.

## The ray-tracing hardware and CUDA

Neither is planned. What each would give, and the route that doesn't need CUDA:

| what | with CUDA | without |
| --- | --- | --- |
| profiling: why threads stall, cost per line | Nsight Compute | Nsight Graphics on Vulkan covers most of it |
| reordering rays by what they hit, in hardware (most of wavefront's gain without restructuring) | OptiX's `optixReorder` | `VK_NV_ray_tracing_invocation_reorder`, through `ash`, in a Vulkan ray-tracing pipeline (not a compute shader); NVIDIA only either way |
| RT cores for the walk over objects' bounding boxes | OptiX, with custom intersection programs | `VK_KHR_ray_query` with AABB geometry and the hit tested in the shader, through `ash`. wgpu 27's ray query takes triangle geometry only (`BlasGeometries::TriangleGeometries`) |
| a denoiser for path-traced mode, better than section 9's | OptiX's | Intel Open Image Denoise, on any vendor; it takes images in host memory, and the GPU's samples already come back to the CPU |

The RT cores do two tests in hardware: a ray against a box and a ray against a triangle. Here that would only help the walk over objects' bounding boxes, which the README's numbers suggest matters when there are many objects (the GPU's share of the rows falls from about 90% to 35% as they grow). For fractals it does nothing: the march is the cost, and no fixed-function unit does a march, or the NURBS surfaces' Newton solves.

CUDA on its own, the same renderer written in CUDA instead of WGSL, would run on the same hardware through the same NVIDIA compiler backend, so it would be about as fast. It would also make the GPU renderer NVIDIA only (today it runs on AMD and Intel through Vulkan or GL), give `codegen.rs` a second language to write, and keep the multi-second builds (NVRTC compiles a large kernel slowly too).
