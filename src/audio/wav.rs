//! Sound into a file: 16-bit stereo WAV, written as it comes.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub struct Wav {
    out: BufWriter<File>,
    pub path: PathBuf,
    bytes: u32,
}

impl Wav {
    pub fn create(path: &Path, rate: u32) -> std::io::Result<Wav> {
        let mut out = BufWriter::new(File::create(path)?);
        out.write_all(b"RIFF\0\0\0\0WAVEfmt ")?;
        out.write_all(&16u32.to_le_bytes())?;
        for v in [1u16, 2] {
            out.write_all(&v.to_le_bytes())?;
        }
        out.write_all(&rate.to_le_bytes())?;
        out.write_all(&(rate * 4).to_le_bytes())?;
        for v in [4u16, 16] {
            out.write_all(&v.to_le_bytes())?;
        }
        out.write_all(b"data\0\0\0\0")?;
        Ok(Wav { out, path: path.to_path_buf(), bytes: 0 })
    }

    /// Samples, left and right in turn, -1..1.
    pub fn write(&mut self, samples: &[f32]) -> std::io::Result<()> {
        for s in samples {
            self.out.write_all(&((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes())?;
        }
        self.bytes = self.bytes.saturating_add(samples.len() as u32 * 2);
        Ok(())
    }

    /// The lengths, known only now, into the header.
    pub fn finish(mut self) -> std::io::Result<PathBuf> {
        self.out.seek(SeekFrom::Start(4))?;
        self.out.write_all(&self.bytes.saturating_add(36).to_le_bytes())?;
        self.out.seek(SeekFrom::Start(40))?;
        self.out.write_all(&self.bytes.to_le_bytes())?;
        self.out.flush()?;
        Ok(self.path)
    }
}
