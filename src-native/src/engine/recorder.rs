//! Studio Lossless Recorder (FLAC & WAV — Zero-Drop Real-Time Ring + Background Writer).
//!
//! Architecture:
//! - Audio thread interacts ONLY with `RecorderTap` (wait-free `rtrb::Producer<(f32, f32)>`
//!   + atomics): zero locks, zero disk I/O, zero allocations on the DSP callback thread.
//! - Dedicated background writer thread (`hkm-rec-writer`) drains the 6-second lock-free
//!   ring into either:
//!     * Pure-Rust streaming **FLAC** (`flac_codec::encode::FlacSampleWriter`, 24-bit or 16-bit
//!       with TPDF dither — bit-exact lossless, typically 45–55% smaller than WAV), or
//!     * Broadcast **RIFF/WAVE** (`Wav24Bit`, `Wav32Float`, `Wav16Bit`), patching header chunk
//!       sizes every ~2 seconds for crash safety and finalizing on stop or Drop.

use super::dsp::TpdfDither;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordFormat {
    #[default]
    Wav24Bit,
    Wav32Float,
    Wav16Bit,
    Flac24Bit,
    Flac16Bit,
}

impl RecordFormat {
    pub fn label(self) -> &'static str {
        match self {
            RecordFormat::Wav24Bit => "24-bit PCM WAV",
            RecordFormat::Wav32Float => "32-bit Float WAV",
            RecordFormat::Wav16Bit => "16-bit CD WAV",
            RecordFormat::Flac24Bit => "24-bit Lossless FLAC (~50% lighter)",
            RecordFormat::Flac16Bit => "16-bit Lossless FLAC (~50% lighter)",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            RecordFormat::Flac24Bit | RecordFormat::Flac16Bit => "flac",
            RecordFormat::Wav24Bit | RecordFormat::Wav32Float | RecordFormat::Wav16Bit => "wav",
        }
    }

    pub fn is_flac(self) -> bool {
        matches!(self, RecordFormat::Flac24Bit | RecordFormat::Flac16Bit)
    }

    pub fn format_tag(self) -> u16 {
        match self {
            RecordFormat::Wav32Float => 3, // IEEE_FLOAT
            RecordFormat::Wav24Bit | RecordFormat::Wav16Bit => 1, // PCM
            RecordFormat::Flac24Bit | RecordFormat::Flac16Bit => 0,
        }
    }

    pub fn bits_per_sample(self) -> u16 {
        match self {
            RecordFormat::Wav24Bit | RecordFormat::Flac24Bit => 24,
            RecordFormat::Wav32Float => 32,
            RecordFormat::Wav16Bit | RecordFormat::Flac16Bit => 16,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordSource {
    #[default]
    MasterMix,
    StreamBus,
    PreDspRaw,
}

impl RecordSource {
    pub fn label(self) -> &'static str {
        match self {
            RecordSource::MasterMix => "Master Mix (Post-DSP)",
            RecordSource::StreamBus => "Broadcast Stream Bus",
            RecordSource::PreDspRaw => "Pre-DSP Raw Bus",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RecorderStatus {
    pub active: bool,
    pub paused: bool,
    pub file_path: String,
    pub format: RecordFormat,
    pub source: RecordSource,
    pub sample_rate: u32,
    pub elapsed_sec: f64,
    pub bytes_written: u64,
    pub dropped_frames: u64,
    pub peak_db: f32,
    pub last_error: Option<String>,
}

struct SharedRecState {
    paused: AtomicBool,
    stop: AtomicBool,
    frames_written: AtomicU64,
    bytes_written: AtomicU64,
    dropped_frames: AtomicU64,
    peak_db_bits: AtomicU32,
    last_error: Mutex<Option<String>>,
}

impl SharedRecState {
    fn new() -> Self {
        Self {
            paused: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            frames_written: AtomicU64::new(0),
            bytes_written: AtomicU64::new(44),
            dropped_frames: AtomicU64::new(0),
            peak_db_bits: AtomicU32::new((-96.0_f32).to_bits()),
            last_error: Mutex::new(None),
        }
    }
}

/// Real-time audio-thread producer handle. Zero locks, zero allocations, wait-free.
pub struct RecorderTap {
    pub source: RecordSource,
    prod: rtrb::Producer<(f32, f32)>,
    shared: Arc<SharedRecState>,
}

impl RecorderTap {
    /// Push a block of stereo samples into the lock-free recording ring buffer.
    #[inline]
    pub fn push_block(&mut self, block: &[(f32, f32)]) {
        if block.is_empty() || self.shared.stop.load(Ordering::Acquire) {
            return;
        }
        if self.shared.paused.load(Ordering::Acquire) {
            return;
        }
        let mut peak = 0.0_f32;
        let mut dropped = 0u64;
        for &(l, r) in block {
            let sl = if l.is_finite() { l } else { 0.0 };
            let sr = if r.is_finite() { r } else { 0.0 };
            peak = peak.max(sl.abs()).max(sr.abs());
            if self.prod.push((sl, sr)).is_err() {
                dropped += 1;
            }
        }
        if dropped > 0 {
            self.shared.dropped_frames.fetch_add(dropped, Ordering::Relaxed);
        }
        let pk_db = if peak > 1e-6 {
            (20.0 * peak.log10()).clamp(-96.0, 6.0)
        } else {
            -96.0
        };
        let prev_bits = self.shared.peak_db_bits.load(Ordering::Relaxed);
        let smoothed = (f32::from_bits(prev_bits) * 0.72).max(pk_db);
        self.shared
            .peak_db_bits
            .store(smoothed.to_bits(), Ordering::Relaxed);
    }
}

pub struct AudioRecorder {
    file_path: PathBuf,
    format: RecordFormat,
    source: RecordSource,
    sample_rate: u32,
    shared: Arc<SharedRecState>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl AudioRecorder {
    pub fn default_recordings_dir() -> PathBuf {
        let base = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let music = base.join("Music");
        if music.exists() {
            music.join("HKM Recordings")
        } else {
            base.join("Documents").join("HKM Recordings")
        }
    }

    pub fn start(
        dir: &Path,
        format: RecordFormat,
        source: RecordSource,
        sample_rate: u32,
    ) -> Result<(Self, RecorderTap), String> {
        let sr = sample_rate.clamp(8_000, 384_000);
        let target_dir = if dir.as_os_str().is_empty() {
            Self::default_recordings_dir()
        } else {
            dir.to_path_buf()
        };
        std::fs::create_dir_all(&target_dir)
            .map_err(|e| format!("Cannot create recording folder '{}': {e}", target_dir.display()))?;

        let base_name = timestamped_wav_stem();
        let ext = format.extension();
        let mut file_path = target_dir.join(format!("{base_name}.{ext}"));
        for suffix in 1..100u32 {
            if !file_path.exists() {
                break;
            }
            file_path = target_dir.join(format!("{base_name}_{suffix}.{ext}"));
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&file_path)
            .map_err(|e| format!("Cannot create recording file '{}': {e}", file_path.display()))?;
        let mut writer = BufWriter::with_capacity(64 * 1024, file);

        let ring_frames = (sr as usize * 6).max(288_000);
        let (prod, mut cons) = rtrb::RingBuffer::<(f32, f32)>::new(ring_frames);
        let shared = Arc::new(SharedRecState::new());
        let shared_w = shared.clone();
        let path_w = file_path.clone();

        let join = if format.is_flac() {
            shared.bytes_written.store(0, Ordering::Relaxed);
            let cw = CountingWriter::new(writer, shared.clone());
            let opts = flac_codec::encode::Options::fast().seektable_seconds(10);
            let mut flac = flac_codec::encode::FlacSampleWriter::new(
                cw,
                opts,
                sr,
                u32::from(format.bits_per_sample()),
                2,
                None,
            )
            .map_err(|e| format!("Failed initializing FLAC encoder: {e}"))?;

            std::thread::Builder::new()
                .name("hkm-rec-writer".into())
                .stack_size(2 * 1024 * 1024)
                .spawn(move || {
                    let mut dither = TpdfDither::new(true);
                    let mut pcm_i32: Vec<i32> = Vec::with_capacity(8192);
                    let mut frames_total: u64 = 0;
                    let bits = format.bits_per_sample();

                    loop {
                        let stopping = shared_w.stop.load(Ordering::Acquire);
                        let avail = cons.slots();
                        if avail == 0 {
                            if stopping {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(10));
                            continue;
                        }

                        let batch = avail.min(4096);
                        pcm_i32.clear();
                        for _ in 0..batch {
                            let Ok((l, r)) = cons.pop() else {
                                break;
                            };
                            for v in [l, r] {
                                let sample = if bits == 24 {
                                    let q = dither.quantize(v, 24);
                                    ((q as f64) * 8_388_607.0).round() as i32
                                } else {
                                    let q = dither.quantize(v, 16);
                                    ((q as f64) * 32_767.0).round() as i32
                                };
                                let clamped = if bits == 24 {
                                    sample.clamp(-8_388_608, 8_388_607)
                                } else {
                                    sample.clamp(-32_768, 32_767)
                                };
                                pcm_i32.push(clamped);
                            }
                            frames_total += 1;
                        }

                        if !pcm_i32.is_empty() {
                            if let Err(e) = flac.write(&pcm_i32) {
                                if let Ok(mut g) = shared_w.last_error.lock() {
                                    *g = Some(format!("FLAC encode failed: {e}"));
                                }
                                break;
                            }
                            shared_w.frames_written.store(frames_total, Ordering::Relaxed);
                        }
                    }

                    if let Err(e) = flac.finalize() {
                        if let Ok(mut g) = shared_w.last_error.lock() {
                            *g = Some(format!("FLAC finalize failed: {e}"));
                        }
                    }
                })
                .map_err(|e| format!("Failed spawning FLAC writer thread: {e}"))?
        } else {
            write_wav_header(&mut writer, sr, format, 0)
                .map_err(|e| format!("Failed writing WAV header: {e}"))?;
            writer
                .flush()
                .map_err(|e| format!("Failed flushing initial WAV header: {e}"))?;

            std::thread::Builder::new()
                .name("hkm-rec-writer".into())
                .stack_size(2 * 1024 * 1024)
                .spawn(move || {
                    let mut dither = TpdfDither::new(true);
                    let mut raw_buf: Vec<u8> = Vec::with_capacity(16_384);
                    let mut data_bytes: u64 = 0;
                    let mut frames_total: u64 = 0;
                    let mut last_header_flush = Instant::now();

                    loop {
                        let stopping = shared_w.stop.load(Ordering::Acquire);
                        let avail = cons.slots();
                        if avail == 0 {
                            if stopping {
                                break;
                            }
                            if last_header_flush.elapsed() >= Duration::from_secs(2) {
                                if let Err(e) =
                                    flush_and_patch_header(&mut writer, &path_w, sr, format, data_bytes)
                                {
                                    if let Ok(mut g) = shared_w.last_error.lock() {
                                        *g = Some(e);
                                    }
                                }
                                last_header_flush = Instant::now();
                            }
                            std::thread::sleep(Duration::from_millis(10));
                            continue;
                        }

                        let batch = avail.min(4096);
                        raw_buf.clear();
                        for _ in 0..batch {
                            let Ok((l, r)) = cons.pop() else {
                                break;
                            };
                            match format {
                                RecordFormat::Wav32Float => {
                                    let sl = if l.is_finite() { l.clamp(-1.0, 1.0) } else { 0.0 };
                                    let sr_v = if r.is_finite() { r.clamp(-1.0, 1.0) } else { 0.0 };
                                    raw_buf.extend_from_slice(&sl.to_le_bytes());
                                    raw_buf.extend_from_slice(&sr_v.to_le_bytes());
                                }
                                RecordFormat::Wav24Bit => {
                                    for v in [l, r] {
                                        let q = dither.quantize(v, 24);
                                        let n = ((q as f64) * 8_388_607.0).round() as i32;
                                        let i24 = n.clamp(-8_388_608, 8_388_607);
                                        raw_buf.extend_from_slice(&i24.to_le_bytes()[..3]);
                                    }
                                }
                                RecordFormat::Wav16Bit => {
                                    for v in [l, r] {
                                        let q = dither.quantize(v, 16);
                                        let n = ((q as f64) * 32_767.0).round() as i32;
                                        let i16_v = n.clamp(-32_768, 32_767) as i16;
                                        raw_buf.extend_from_slice(&i16_v.to_le_bytes());
                                    }
                                }
                                RecordFormat::Flac24Bit | RecordFormat::Flac16Bit => {}
                            }
                            frames_total += 1;
                        }
                        if !raw_buf.is_empty() {
                            if let Err(e) = writer.write_all(&raw_buf) {
                                if let Ok(mut g) = shared_w.last_error.lock() {
                                    *g = Some(format!("WAV write failed: {e}"));
                                }
                                break;
                            }
                            data_bytes += raw_buf.len() as u64;
                            shared_w.frames_written.store(frames_total, Ordering::Relaxed);
                            shared_w
                                .bytes_written
                                .store(44 + data_bytes, Ordering::Relaxed);
                        }
                        if last_header_flush.elapsed() >= Duration::from_secs(2) {
                            if let Err(e) =
                                flush_and_patch_header(&mut writer, &path_w, sr, format, data_bytes)
                            {
                                if let Ok(mut g) = shared_w.last_error.lock() {
                                    *g = Some(e);
                                }
                            }
                            last_header_flush = Instant::now();
                        }
                    }

                    // Finalize exact RIFF & data chunk sizes on stop
                    if let Err(e) = flush_and_patch_header(&mut writer, &path_w, sr, format, data_bytes) {
                        if let Ok(mut g) = shared_w.last_error.lock() {
                            *g = Some(e);
                        }
                    }
                })
                .map_err(|e| format!("Failed spawning WAV writer thread: {e}"))?
        };

        let tap = RecorderTap {
            source,
            prod,
            shared: shared.clone(),
        };
        let rec = Self {
            file_path,
            format,
            source,
            sample_rate: sr,
            shared,
            join: Some(join),
        };
        Ok((rec, tap))
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Release);
    }

    pub fn status(&self) -> RecorderStatus {
        let frames = self.shared.frames_written.load(Ordering::Relaxed);
        let sr = self.sample_rate.max(8_000) as f64;
        RecorderStatus {
            active: !self.shared.stop.load(Ordering::Acquire),
            paused: self.shared.paused.load(Ordering::Acquire),
            file_path: self.file_path.display().to_string(),
            format: self.format,
            source: self.source,
            sample_rate: self.sample_rate,
            elapsed_sec: frames as f64 / sr,
            bytes_written: self.shared.bytes_written.load(Ordering::Relaxed),
            dropped_frames: self.shared.dropped_frames.load(Ordering::Relaxed),
            peak_db: f32::from_bits(self.shared.peak_db_bits.load(Ordering::Relaxed)),
            last_error: self
                .shared
                .last_error
                .lock()
                .ok()
                .and_then(|g| g.clone()),
        }
    }

    pub fn stop(mut self) -> RecorderStatus {
        self.stop_inner();
        let mut st = self.status();
        st.active = false;
        st
    }

    fn stop_inner(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for AudioRecorder {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

struct CountingWriter<W> {
    inner: W,
    pos: u64,
    max_len: u64,
    shared: Arc<SharedRecState>,
}

impl<W> CountingWriter<W> {
    fn new(inner: W, shared: Arc<SharedRecState>) -> Self {
        Self {
            inner,
            pos: 0,
            max_len: 0,
            shared,
        }
    }
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.pos = self.pos.saturating_add(n as u64);
        if self.pos > self.max_len {
            self.max_len = self.pos;
            self.shared
                .bytes_written
                .store(self.max_len, Ordering::Relaxed);
        }
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

impl<W: Seek> Seek for CountingWriter<W> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let p = self.inner.seek(pos)?;
        self.pos = p;
        if self.pos > self.max_len {
            self.max_len = self.pos;
            self.shared
                .bytes_written
                .store(self.max_len, Ordering::Relaxed);
        }
        Ok(p)
    }
}

fn write_wav_header(
    w: &mut impl Write,
    sample_rate: u32,
    format: RecordFormat,
    data_bytes: u64,
) -> std::io::Result<()> {
    let channels: u16 = 2;
    let bits = format.bits_per_sample();
    let block_align = channels * (bits / 8);
    let byte_rate = sample_rate * (block_align as u32);
    let data_u32 = data_bytes.min(u32::MAX as u64 - 36) as u32;
    let riff_u32 = 36u32.saturating_add(data_u32);

    w.write_all(b"RIFF")?;
    w.write_all(&riff_u32.to_le_bytes())?;
    w.write_all(b"WAVE")?;
    w.write_all(b"fmt ")?;
    w.write_all(&16u32.to_le_bytes())?; // Subchunk1Size = 16
    w.write_all(&format.format_tag().to_le_bytes())?;
    w.write_all(&channels.to_le_bytes())?;
    w.write_all(&sample_rate.to_le_bytes())?;
    w.write_all(&byte_rate.to_le_bytes())?;
    w.write_all(&block_align.to_le_bytes())?;
    w.write_all(&bits.to_le_bytes())?;
    w.write_all(b"data")?;
    w.write_all(&data_u32.to_le_bytes())?;
    Ok(())
}

fn flush_and_patch_header(
    writer: &mut BufWriter<File>,
    _path: &Path,
    sample_rate: u32,
    format: RecordFormat,
    data_bytes: u64,
) -> Result<(), String> {
    writer
        .flush()
        .map_err(|e| format!("WAV flush error: {e}"))?;
    let f = writer.get_mut();
    let pos = f
        .stream_position()
        .map_err(|e| format!("WAV seek query error: {e}"))?;
    f.seek(SeekFrom::Start(0))
        .map_err(|e| format!("WAV seek start error: {e}"))?;
    write_wav_header(f, sample_rate, format, data_bytes)
        .map_err(|e| format!("WAV header patch error: {e}"))?;
    f.seek(SeekFrom::Start(pos))
        .map_err(|e| format!("WAV seek end error: {e}"))?;
    Ok(())
}

fn timestamped_wav_stem() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("HKM_REC_{year:04}{month:02}{day:02}_{hour:02}{min:02}{sec:02}")
}

/// Howard Hinnant's civil-from-days algorithm (UTC YYYY-MM-DD).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}
