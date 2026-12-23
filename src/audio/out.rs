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
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

/// How long until a device that would not open is tried again.
const AGAIN: Duration = Duration::from_secs(4);
const RING: usize = 512;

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

/// The thread: a stream for as long as sound is on.
fn keep_playing(told: &Receiver<bool>, ring: &Arc<Ring>) {
    let taken = Arc::new(AtomicBool::new(false));
    let mut on = false;
    let mut stream: Option<(cpal::Stream, Arc<AtomicBool>)> = None;
    let mut said = false;
    loop {
        // (with nothing to look after it only waits to be told)
        let word = if on { told.recv_timeout(AGAIN).map_err(|e| e == std::sync::mpsc::RecvTimeoutError::Disconnected) } else { told.recv().map_err(|_| true) };
        match word {
            Ok(v) => on = v,
            Err(true) => return,
            Err(false) => {}
        }
        if !on || stream.as_ref().is_some_and(|(_, lost)| lost.load(Ordering::Relaxed)) {
            stream = None;
        }
        if on && stream.is_none() {
            let Some(reader) = Reader::take(ring, &taken) else { continue };
            // (what happened while nobody listened is over; the beds come
            // again with the window's next frame)
            while reader.0.pop().is_some() {}
            match open(reader) {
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

/// The default device's stream, playing, and the flag it sets when it is
/// lost.
fn open(reader: Reader) -> Result<(cpal::Stream, Arc<AtomicBool>), String> {
    let device = cpal::default_host().default_output_device().ok_or("there is no output device")?;
    let config = device.default_output_config().map_err(|e| e.to_string())?;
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
            lost.store(true, Ordering::Relaxed);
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
