//! Playing it: a thread that opens the default output device and keeps the
//! stream, whose callback renders the synthesizer straight into the
//! device's buffer. Commands reach the callback through a ring of fixed
//! size without a lock; where it is full they are dropped. No device, or
//! one that goes away, is silence: the thread looks again every few
//! seconds, and nothing else waits for it.

use super::synth::{Beds, Cmd, Synth};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::cell::UnsafeCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

/// How long until a device that would not open is tried again.
/// (Twice as long each time after, up to `SELDOM`: ALSA prints lines of its
/// own at every try.)
const AGAIN: Duration = Duration::from_secs(4);
const SELDOM: Duration = Duration::from_secs(60);
/// Switched off, the sound fades this long before the device is let go.
const FADE: Duration = Duration::from_millis(200);
const RING: usize = 512;
/// The samples a second asked for (the synthesizer sounds the same at any,
/// and costs as much more as there are more of them).
const RATE: u32 = 48_000;

/// Commands from the window's thread to the sound callback: one writes, one
/// reads.
struct Ring {
    slots: [UnsafeCell<Cmd>; RING],
    /// read up to, written up to (counted on for ever)
    read: AtomicUsize,
    written: AtomicUsize,
}

// SAFETY: a slot is written only while it is outside read..written and read
// only while it is inside it; there is one writer (Player, not Sync) and one
// reader at a time (Reader, handed from one stream to the next).
unsafe impl Sync for Ring {}

impl Ring {
    fn new() -> Ring {
        Ring { slots: std::array::from_fn(|_| UnsafeCell::new(Cmd::Beds(Beds::default()))), read: AtomicUsize::new(0), written: AtomicUsize::new(0) }
    }

    /// Whether there was room.
    fn push(&self, c: Cmd) -> bool {
        let w = self.written.load(Ordering::Relaxed);
        if w.wrapping_sub(self.read.load(Ordering::Acquire)) >= RING {
            return false;
        }
        // SAFETY: see above (the reader does not touch it until `written` says so)
        unsafe { *self.slots[w % RING].get() = c };
        self.written.store(w.wrapping_add(1), Ordering::Release);
        true
    }

    fn pop(&self) -> Option<Cmd> {
        let r = self.read.load(Ordering::Relaxed);
        if r == self.written.load(Ordering::Acquire) {
            return None;
        }
        // SAFETY: see above
        let c = unsafe { *self.slots[r % RING].get() };
        self.read.store(r.wrapping_add(1), Ordering::Release);
        Some(c)
    }
}

/// The reading end: there is one, and the thread takes it back from a
/// stream that is gone (dropped with it) before it makes another.
struct Reader(Arc<Ring>, Arc<AtomicBool>);

impl Reader {
    fn take(ring: &Arc<Ring>, taken: &Arc<AtomicBool>) -> Option<Reader> {
        (!taken.swap(true, Ordering::AcqRel)).then(|| Reader(ring.clone(), taken.clone()))
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.1.store(false, Ordering::Release);
    }
}

/// The window's end of it.
pub struct Player {
    ring: Arc<Ring>,
    /// tells the thread to open the device (true) or let it go; dropped, the
    /// thread ends
    on: Sender<bool>,
    is_on: bool,
}

impl Player {
    /// A player, its device not opened until `set_on` (None: no thread to
    /// be had).
    pub fn new() -> Option<Player> {
        let ring = Arc::new(Ring::new());
        let (on, told) = channel();
        let r = ring.clone();
        std::thread::Builder::new().name("sound".into()).spawn(move || keep_playing(&told, &r)).ok()?;
        Some(Player { ring, on, is_on: false })
    }

    pub fn set_on(&mut self, on: bool) {
        if on != self.is_on {
            self.is_on = on;
            if !on {
                // (what is left to hear while it is let go: a fall to nothing)
                self.ring.push(Cmd::Beds(Beds::default()));
            }
            let _ = self.on.send(on);
        }
    }

    pub fn play(&mut self, c: Cmd) {
        if self.is_on {
            // (dropped where the ring is full: no device is reading it)
            self.ring.push(c);
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.set_on(false);
    }
}

/// The thread: a stream for as long as sound is on.
fn keep_playing(told: &Receiver<bool>, ring: &Arc<Ring>) {
    let taken = Arc::new(AtomicBool::new(false));
    let mut on = false;
    let mut stream: Option<(cpal::Stream, Arc<AtomicBool>)> = None;
    let mut said = false;
    let mut again = AGAIN;
    loop {
        // (with nothing to look after it only waits to be told)
        let word = match (on, &stream) {
            (true, None) => told.recv_timeout(again),
            (true, Some(_)) => told.recv_timeout(AGAIN),
            // switched off: quiet by the time it is let go, unless it is
            // switched on again meanwhile
            (false, Some(_)) => told.recv_timeout(FADE),
            (false, None) => told.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match word {
            Ok(v) => {
                on = v;
                again = AGAIN;
                if !on {
                    continue;
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                if stream.is_some() {
                    std::thread::sleep(FADE);
                }
                return;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if !on || stream.as_ref().is_some_and(|(_, lost)| lost.load(Ordering::Relaxed)) {
            let_go(stream.take());
        }
        if on && stream.is_none() {
            let Some(reader) = Reader::take(ring, &taken) else { continue };
            // (what happened while nobody listened is over; the beds come
            // again with the window's next frame)
            while reader.0.pop().is_some() {}
            let opened = open(reader);
            again = if opened.is_ok() { AGAIN } else { (again * 2).min(SELDOM) };
            match opened {
                Ok(s) => stream = Some(s),
                Err(e) if !said => {
                    said = true;
                    eprintln!("ray: no sound: {e}");
                }
                Err(_) => {}
            }
        }
    }
}

/// Lets a stream go. That waits for its thread, which may hang in a driver
/// whose device is gone (`lost`): then on a thread nobody waits for, whether
/// sound is still wanted or was switched off before the loss was noticed
/// (this thread hung with it, and there was no sound again until the next
/// start).
fn let_go<S: Send + 'static>(stream: Option<(S, Arc<AtomicBool>)>) {
    let Some((stream, lost)) = stream else { return };
    if lost.load(Ordering::Relaxed) {
        let _ = std::thread::Builder::new().name("sound-gone".into()).spawn(move || drop(stream));
        std::thread::sleep(FADE);
    }
}

/// The device's own choice of rate, channels and samples, at `RATE` where it
/// takes that (cpal's choice on ALSA is 44.1 kHz, else the highest there is,
/// 192 kHz and four times the work, whatever the rest of the desktop plays
/// at); or where those are samples of a kind not written here, the likest
/// that are.
fn config_of(device: &cpal::Device) -> Result<cpal::SupportedStreamConfig, String> {
    let own = device.default_output_config().map_err(|e| e.to_string())?;
    let all = device.supported_output_configs().map(Iterator::collect::<Vec<_>>);
    likest(own, all.map_err(|e| e.to_string()))
}

fn likest(own: cpal::SupportedStreamConfig, all: Result<Vec<cpal::SupportedStreamConfigRange>, String>) -> Result<cpal::SupportedStreamConfig, String> {
    use cpal::SampleFormat::{F32, I16, I32, U8, U16};
    let known = [F32, I32, I16, U16, U8];
    if known.contains(&own.sample_format()) {
        let same = |c: &cpal::SupportedStreamConfigRange| c.channels() == own.channels() && c.sample_format() == own.sample_format();
        let at_rate = all.ok().and_then(|all| all.into_iter().filter(same).find_map(|c| c.try_with_sample_rate(RATE)));
        return Ok(at_rate.unwrap_or(own));
    }
    let all: Vec<_> = all?.into_iter().filter(|c| known.contains(&c.sample_format())).collect();
    let nearest = all.into_iter().min_by_key(|c| (c.channels().abs_diff(own.channels()), known.iter().position(|k| *k == c.sample_format())));
    let c = nearest.ok_or_else(|| format!("the device wants {} samples", own.sample_format()))?;
    let rate = RATE.clamp(c.min_sample_rate(), c.max_sample_rate());
    Ok(c.with_sample_rate(rate))
}

/// The default device's stream, playing, and the flag it sets when it is
/// lost.
fn open(reader: Reader) -> Result<(cpal::Stream, Arc<AtomicBool>), String> {
    let device = cpal::default_host().default_output_device().ok_or("there is no output device")?;
    let config = config_of(&device)?;
    let format = config.sample_format();
    let config: cpal::StreamConfig = config.into();
    let lost = Arc::new(AtomicBool::new(false));
    let l = lost.clone();
    let stream = match format {
        cpal::SampleFormat::F32 => stream::<f32>(&device, &config, reader, l),
        cpal::SampleFormat::I16 => stream::<i16>(&device, &config, reader, l),
        cpal::SampleFormat::I32 => stream::<i32>(&device, &config, reader, l),
        cpal::SampleFormat::U8 => stream::<u8>(&device, &config, reader, l),
        cpal::SampleFormat::U16 => stream::<u16>(&device, &config, reader, l),
        f => return Err(format!("the device wants {f} samples")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, lost))
}

fn stream<T: cpal::SizedSample + cpal::FromSample<f32>>(device: &cpal::Device, config: &cpal::StreamConfig, reader: Reader, lost: Arc<AtomicBool>) -> Result<cpal::Stream, String> {
    let channels = config.channels.max(1) as usize;
    let mut synth = Synth::new(config.sample_rate);
    let fill = move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
        while let Some(c) = reader.0.pop() {
            synth.command(c);
        }
        let mut buf = [0.0f32; 512];
        for part in data.chunks_mut(256 * channels) {
            let n = part.len() / channels;
            synth.render(&mut buf[..n * 2]);
            for (frame, s) in part.chunks_mut(channels).zip(buf.chunks_exact(2)) {
                match frame {
                    [one] => *one = T::from_sample((s[0] + s[1]) * 0.5),
                    [l, r, rest @ ..] => {
                        *l = T::from_sample(s[0]);
                        *r = T::from_sample(s[1]);
                        rest.fill(T::EQUILIBRIUM);
                    }
                    [] => {}
                }
            }
        }
    };
    // (an underrun is over by itself; any other error, and the stream is
    // made anew)
    let failed = move |e: cpal::StreamError| {
        if !matches!(e, cpal::StreamError::BufferUnderrun) {
            // (a device gone fails again at once, for as long as the stream
            // is there: without the pause, a processor's whole time)
            if lost.swap(true, Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    device.build_output_stream(config, fill, failed, None).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::synth::{Place, Sound};

    /// The ring hands on what it is given, in order, from one thread to
    /// another, and takes no more than it holds.
    #[test]
    fn the_ring_keeps_order() {
        let ring = Arc::new(Ring::new());
        let cmd = |k: usize| Cmd::Play(Sound::Stroke { force: 0.0 }, Place::default(), k as f32);
        let mut held = 0;
        while ring.push(cmd(held)) {
            held += 1;
        }
        assert_eq!(held, RING);
        while ring.pop().is_some() {}
        let r = ring.clone();
        let reader = std::thread::spawn(move || {
            for k in 0..20_000 {
                loop {
                    match r.pop() {
                        Some(Cmd::Play(_, _, d)) => {
                            assert_eq!(d, k as f32);
                            break;
                        }
                        Some(_) => panic!("not what was sent"),
                        None => std::thread::yield_now(),
                    }
                }
            }
        });
        for k in 0..20_000 {
            while !ring.push(cmd(k)) {
                std::thread::yield_now();
            }
        }
        reader.join().unwrap();
    }

    /// The device is asked for 48 kHz where it takes that, else for what it
    /// chose itself; and for samples of a kind that is written here.
    #[test]
    fn asks_for_the_usual_rate() {
        use cpal::{SampleFormat, SupportedBufferSize, SupportedStreamConfig, SupportedStreamConfigRange};
        let range = |channels, min, max, f| SupportedStreamConfigRange::new(channels, min, max, SupportedBufferSize::Unknown, f);
        let own = |rate, f| SupportedStreamConfig::new(2, rate, SupportedBufferSize::Unknown, f);
        let of = |own, all: &[SupportedStreamConfigRange]| {
            let c = likest(own, Ok(all.to_vec())).unwrap();
            (c.sample_rate(), c.channels(), c.sample_format())
        };
        let wide = [range(6, 8000, 384_000, SampleFormat::F32), range(2, 8000, 384_000, SampleFormat::F32)];
        assert_eq!(of(own(44_100, SampleFormat::F32), &wide), (48_000, 2, SampleFormat::F32));
        let fine = [range(2, 96_000, 192_000, SampleFormat::I32)];
        assert_eq!(of(own(192_000, SampleFormat::I32), &fine), (192_000, 2, SampleFormat::I32));
        assert_eq!(of(own(44_100, SampleFormat::F32), &[range(2, 44_100, 44_100, SampleFormat::F32)]), (44_100, 2, SampleFormat::F32));
        assert_eq!(of(own(44_100, SampleFormat::F64), &[range(2, 8000, 96_000, SampleFormat::I16), range(1, 8000, 96_000, SampleFormat::F32)]), (48_000, 2, SampleFormat::I16));
        assert!(likest(own(44_100, SampleFormat::F32), Err("it does not say".into())).is_ok_and(|c| c.sample_rate() == 44_100));
    }

    /// A stream whose device is gone is let go without waiting for it, on
    /// or off; one whose device is there is gone when that is done.
    #[test]
    fn a_lost_device_is_not_waited_for() {
        struct Hangs(std::sync::mpsc::Receiver<()>, Arc<AtomicBool>);
        impl Drop for Hangs {
            fn drop(&mut self) {
                let _ = self.0.recv_timeout(Duration::from_secs(20));
                self.1.store(true, Ordering::Release);
            }
        }
        let stream = |lost: bool| {
            let (end, ended) = (channel(), Arc::new(AtomicBool::new(false)));
            ((Hangs(end.1, ended.clone()), Arc::new(AtomicBool::new(lost))), end.0, ended)
        };
        let (gone, end, ended) = stream(true);
        let t = std::time::Instant::now();
        let_go(Some(gone));
        assert!(t.elapsed() < Duration::from_secs(5) && !ended.load(Ordering::Acquire), "it was waited for");
        end.send(()).unwrap();
        let (there, end, ended) = stream(false);
        end.send(()).unwrap();
        let_go(Some(there));
        assert!(ended.load(Ordering::Acquire));
    }

    /// There is one reading end at a time.
    #[test]
    fn one_reader() {
        let (ring, taken) = (Arc::new(Ring::new()), Arc::new(AtomicBool::new(false)));
        let a = Reader::take(&ring, &taken);
        assert!(a.is_some() && Reader::take(&ring, &taken).is_none());
        drop(a);
        assert!(Reader::take(&ring, &taken).is_some());
    }
}
