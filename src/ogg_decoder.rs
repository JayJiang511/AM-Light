//! Built-in pure-Rust OGG container demuxer & decoder (Vorbis, Opus, FLAC-in-Ogg).
//!
//! Classic Win32 Media Foundation (`MFCreateSourceReaderFromURL`) only discovers `.ogg`
//! containers registered under `HKLM\SOFTWARE\Microsoft\Windows Media Foundation\ByteStreamHandlers\.ogg`.
//! Installing Microsoft Store's MSIX "Web Media Extensions" does NOT register that classic Win32
//! key, causing `MF_E_UNSUPPORTED_BYTESTREAM_TYPE` (`0xC00D36C4`) on Windows 10/11.
//!
//! Decoding OGG/OGA/Opus natively in pure Rust via `symphonia` + `symphonia-opus` eliminates all
//! OS codec / Store / COM registry / Admin elevation requirements while plugging directly into
//! `native_player`'s WASAPI, resampling, SoundCheck, binaural DSP, seek alignment, and visualizer
//! pipeline.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration as StdDuration;

use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymphError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase, Timestamp};
use symphonia_opus::OpusDecoder;

/// Result of a single decode step from [`OggAudioReader::read_interleaved_f32`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OggReadChunk {
    /// Decoded `frames` interleaved `f32` PCM frames (`frames * src_ch` samples in `out`).
    Data {
        frames: usize,
        src_sr: u32,
        src_ch: usize,
        sample_start_sec: f64,
    },
    /// Chained logical OGG bitstream changed audio parameters (`src_sr` or `src_ch`).
    FormatChanged { src_sr: u32, src_ch: usize },
    /// Reached clean end-of-stream.
    EndOfStream,
}

#[inline]
fn starts_with_ignore_ascii_case(s: &str, prefix: &[u8]) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

#[inline]
pub(crate) fn is_http_url(s: &str) -> bool {
    let t = s.trim_start();
    starts_with_ignore_ascii_case(t, b"http://") || starts_with_ignore_ascii_case(t, b"https://")
}

/// Returns `true` when either the resolved stream's `file_ext` or the source path/URL extension
/// identifies an OGG container (`.ogg`, `.oga`, `.opus`, `.ogv`).
pub fn is_ogg_extension_or_ext(source_url_or_path: &str, file_ext: &str) -> bool {
    let ext = file_ext
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "ogg" | "oga" | "opus" | "ogv") {
        return true;
    }
    let trimmed = source_url_or_path.trim();
    // Only strip `?query` / `#fragment` on HTTP URLs; `#` is a valid Windows directory/file character (e.g. `MC#`).
    let clean = if is_http_url(trimmed) {
        trimmed.split(['?', '#']).next().unwrap_or(trimmed)
    } else {
        trimmed
    };
    Path::new(clean)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            e.eq_ignore_ascii_case("ogg")
                || e.eq_ignore_ascii_case("oga")
                || e.eq_ignore_ascii_case("opus")
                || e.eq_ignore_ascii_case("ogv")
        })
}

/// Peeks the first 4 bytes of a local file and returns `true` iff it begins with the `OggS`
/// capture pattern (`[0x4F, 0x67, 0x67, 0x53]`).
pub fn is_ogg_magic_file(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && &magic == b"OggS"
}

fn build_ogg_codec_registry() -> CodecRegistry {
    let mut codecs = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut codecs);
    codecs.register_audio_decoder_at_tier::<OpusDecoder>(Tier::Fallback);
    codecs
}

pub(crate) fn extract_audio_meta(
    track: &symphonia::core::formats::Track,
    params: &AudioCodecParameters,
) -> (u32, usize, Option<u16>, f64) {
    let sr = params.sample_rate.unwrap_or(48_000).max(8_000);
    let ch = params
        .channels
        .as_ref()
        .map(|c| c.count())
        .unwrap_or(2)
        .max(1);
    let bps = params
        .bits_per_sample
        .or(params.bits_per_coded_sample)
        .and_then(|b| (8..=64).contains(&b).then_some(b as u16));

    let dur_sec = if let (Some(tb), Some(dur)) = (track.time_base, track.duration) {
        tb.calc_duration(dur)
            .map(|t| (t.as_nanos() as f64) * 1e-9)
            .unwrap_or(0.0)
    } else if let Some(n_frames) = track.num_frames {
        (n_frames as f64) / (sr as f64)
    } else {
        0.0
    };

    (sr, ch, bps, if dur_sec.is_finite() { dur_sec.max(0.0) } else { 0.0 })
}

/// Scans the tail of a seekable OGG file for the last valid `OggS` page's granule position to
/// estimate total duration when container probing did not populate `track.duration`.
fn estimate_ogg_duration_from_tail<R: Read + Seek>(
    reader: &mut R,
    sample_rate: u32,
    is_opus: bool,
) -> f64 {
    if sample_rate == 0 {
        return 0.0;
    }
    let Ok(len) = reader.seek(SeekFrom::End(0)) else {
        return 0.0;
    };
    let tail_len = len.min(65_536) as usize;
    if tail_len < 27 {
        return 0.0;
    }
    if reader.seek(SeekFrom::End(-(tail_len as i64))).is_err() {
        return 0.0;
    }
    let mut buf = vec![0u8; tail_len];
    if reader.read_exact(&mut buf).is_err() {
        return 0.0;
    }
    let mut max_granule: i64 = -1;
    let mut i = buf.len().saturating_sub(27);
    loop {
        if &buf[i..i + 4] == b"OggS" && buf[i + 4] == 0 {
            let gran = i64::from_le_bytes([
                buf[i + 6],
                buf[i + 7],
                buf[i + 8],
                buf[i + 9],
                buf[i + 10],
                buf[i + 11],
                buf[i + 12],
                buf[i + 13],
            ]);
            if gran > max_granule {
                max_granule = gran;
                break;
            }
        }
        if i == 0 {
            break;
        }
        i -= 1;
    }
    if max_granule <= 0 {
        return 0.0;
    }
    // RFC 7845: Ogg Opus granule positions are ALWAYS expressed at 48,000 Hz regardless of input rate.
    let denom = if is_opus { 48_000.0 } else { sample_rate as f64 };
    (max_granule as f64) / denom
}

/// Lightweight seekable `MediaSource` backed by HTTP/1.1 `Range` requests against AM-Light's local
/// loopback Range proxy (`http://127.0.0.1:<port>/...`), enabling remote WebDAV / Subsonic / NAS
/// `.ogg` / `.oga` / `.opus` streaming without Media Foundation.
pub(crate) struct LoopbackHttpRangeMediaSource {
    host_port: String,
    path_and_query: String,
    pos: u64,
    total_len: Option<u64>,
    buf: Vec<u8>,
    buf_start: u64,
}

impl LoopbackHttpRangeMediaSource {
    const READ_AHEAD_BYTES: u64 = 64 * 1024;
    const IO_TIMEOUT: StdDuration = StdDuration::from_secs(12);

    pub(crate) fn open(url: &str) -> Result<Self, String> {
        let parsed = url::Url::parse(url).map_err(|e| format!("无效的 OGG 流地址: {e}"))?;
        if !matches!(parsed.scheme(), "http") {
            return Err(format!("Loopback OGG 读取仅支持本地 Range 代理 URL: {url}"));
        }
        let host = parsed.host_str().unwrap_or("127.0.0.1");
        let port = parsed.port().unwrap_or(80);
        let host_port = format!("{host}:{port}");
        let mut path_and_query = parsed.path().to_string();
        if let Some(q) = parsed.query() {
            path_and_query.push('?');
            path_and_query.push_str(q);
        }
        let mut src = Self {
            host_port,
            path_and_query,
            pos: 0,
            total_len: None,
            buf: Vec::new(),
            buf_start: 0,
        };
        // Prime initial 64 KiB block + discover `total_len` from Content-Range / Content-Length.
        src.fill_buffer(0)
            .map_err(|e| format!("读取 OGG 代理流失败: {e}"))?;
        Ok(src)
    }

    fn parse_http_headers(raw: &[u8]) -> io::Result<(u16, Option<u64>, Option<u64>)> {
        let text = std::str::from_utf8(raw)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF8 HTTP headers"))?;
        let mut lines = text.split("\r\n");
        let status_line = lines.next().unwrap_or_default();
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid HTTP status"))?;
        let mut content_len: Option<u64> = None;
        let mut total_from_range: Option<u64> = None;
        for line in lines {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse::<u64>().ok();
            } else if k.eq_ignore_ascii_case("content-range") {
                // Format: `bytes start-end/total`
                if let Some((_, tot)) = v.trim().rsplit_once('/') {
                    if let Ok(n) = tot.trim().parse::<u64>() {
                        total_from_range = Some(n);
                    }
                }
            }
        }
        Ok((status, content_len, total_from_range))
    }

    fn fill_buffer(&mut self, start: u64) -> io::Result<()> {
        if let Some(tot) = self.total_len {
            if start >= tot {
                self.buf.clear();
                self.buf_start = start;
                return Ok(());
            }
        }
        let end = match self.total_len {
            Some(tot) => (start + Self::READ_AHEAD_BYTES - 1).min(tot.saturating_sub(1)),
            None => start + Self::READ_AHEAD_BYTES - 1,
        };
        let mut stream = TcpStream::connect(&self.host_port)?;
        let _ = stream.set_read_timeout(Some(Self::IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(Self::IO_TIMEOUT));
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nRange: bytes={}-{}\r\nConnection: close\r\n\r\n",
            self.path_and_query, self.host_port, start, end
        );
        io::Write::write_all(&mut stream, req.as_bytes())?;
        let mut raw = Vec::with_capacity((Self::READ_AHEAD_BYTES as usize) + 512);
        stream.read_to_end(&mut raw)?;

        let hdr_end = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "truncated HTTP headers"))?;
        let (status, content_len, total_from_range) = Self::parse_http_headers(&raw[..hdr_end])?;
        if status == 416 {
            self.buf.clear();
            self.buf_start = start;
            return Ok(());
        }
        if status != 206 && status != 200 {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("OGG HTTP Range proxy returned status {status}"),
            ));
        }
        let body = &raw[hdr_end + 4..];
        if let Some(tot) = total_from_range {
            self.total_len = Some(tot);
        } else if status == 200 {
            self.total_len = Some(content_len.unwrap_or(body.len() as u64));
        }
        if status == 200 && start > 0 {
            // Upstream ignored Range and returned full body from byte 0.
            let s = (start as usize).min(body.len());
            self.buf = body[s..].to_vec();
            self.buf_start = start;
        } else {
            self.buf = body.to_vec();
            self.buf_start = start;
        }
        Ok(())
    }
}

impl Read for LoopbackHttpRangeMediaSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if let Some(tot) = self.total_len {
            if self.pos >= tot {
                return Ok(0);
            }
        }
        let buf_end = self.buf_start + (self.buf.len() as u64);
        if self.pos < self.buf_start || self.pos >= buf_end {
            self.fill_buffer(self.pos)?;
        }
        let buf_end = self.buf_start + (self.buf.len() as u64);
        if self.pos < self.buf_start || self.pos >= buf_end {
            return Ok(0);
        }
        let off = (self.pos - self.buf_start) as usize;
        let avail = self.buf.len() - off;
        let n = avail.min(out.len());
        out[..n].copy_from_slice(&self.buf[off..off + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for LoopbackHttpRangeMediaSource {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let next: i128 = match style {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::Current(delta) => (self.pos as i128) + (delta as i128),
            SeekFrom::End(delta) => {
                let Some(tot) = self.total_len else {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "cannot seek from end without known Content-Length",
                    ));
                };
                (tot as i128) + (delta as i128)
            }
        };
        if next < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative seek position",
            ));
        }
        self.pos = next as u64;
        Ok(self.pos)
    }
}

impl MediaSource for LoopbackHttpRangeMediaSource {
    fn is_seekable(&self) -> bool {
        self.total_len.is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.total_len
    }
}

/// Built-in pure-Rust OGG (Vorbis / Opus / FLAC-in-Ogg) reader feeding interleaved `f32` PCM
/// directly into `native_player`'s WASAPI render pipeline.
pub struct OggAudioReader {
    format: Box<dyn FormatReader>,
    codecs: CodecRegistry,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    start_ts: Timestamp,
    pub src_sr: u32,
    pub src_ch: usize,
    pub native_sr: u32,
    pub native_ch: u16,
    pub native_bps: Option<u16>,
    pub file_dur_sec: f64,
    /// Running frame counter fallback when packets omit timestamps.
    decoded_frames_since_seek: u64,
    last_seek_sec: f64,
}

impl OggAudioReader {
    /// Opens a local `.ogg` / `.oga` / `.opus` file or loopback Range-proxy URL.
    pub fn open(source_url_or_path: &str, file_ext_hint: &str) -> Result<Self, String> {
        let trimmed = source_url_or_path.trim();
        let is_http = is_http_url(trimmed);

        let mut hint = Hint::new();
        let ext = file_ext_hint.trim().trim_start_matches('.');
        if !ext.is_empty() {
            hint.with_extension(ext);
        } else {
            let ext_src = if is_http {
                trimmed.split(['?', '#']).next().unwrap_or(trimmed)
            } else {
                trimmed
            };
            if let Some(path_ext) = Path::new(ext_src).extension().and_then(|e| e.to_str()) {
                hint.with_extension(path_ext);
            }
        }

        if is_http {
            let source = LoopbackHttpRangeMediaSource::open(trimmed)?;
            Self::from_media_source(Box::new(source), &hint, None)
        } else {
            let file = File::open(trimmed)
                .map_err(|e| format!("无法打开 OGG 音频文件 ({trimmed}): {e}"))?;
            Self::from_media_source(Box::new(file), &hint, Some(Path::new(trimmed)))
        }
    }

    /// Opens an OGG stream from any `MediaSource` (used by both file/HTTP paths and unit tests).
    pub fn from_media_source(
        source: Box<dyn MediaSource>,
        hint: &Hint,
        local_path_for_dur: Option<&Path>,
    ) -> Result<Self, String> {
        let codecs = build_ogg_codec_registry();
        let mss = MediaSourceStream::new(source, Default::default());
        let format_opts = FormatOptions::default();
        let format = symphonia::default::get_probe()
            .probe(hint, mss, format_opts, MetadataOptions::default())
            .map_err(|e| format!("内置 OGG 解封装失败: {e}"))?;

        let track = format
            .default_track(TrackType::Audio)
            .or_else(|| {
                format
                    .tracks()
                    .iter()
                    .find(|t| t.codec_params.as_ref().and_then(|p| p.audio()).is_some())
            })
            .ok_or_else(|| "OGG 文件中未找到可播放的音频轨".to_string())?
            .clone();

        let audio_params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or_else(|| "OGG 音频轨缺少编码参数".to_string())?
            .clone();

        let decoder = codecs
            .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
            .map_err(|e| format!("内置 OGG 音频解码器初始化失败: {e}"))?;

        let (src_sr, src_ch, native_bps, mut file_dur_sec) =
            extract_audio_meta(&track, &audio_params);

        if file_dur_sec <= 0.1 {
            if let Some(p) = local_path_for_dur {
                if let Ok(mut f) = File::open(p) {
                    let is_opus = audio_params.codec
                        == symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
                    let est = estimate_ogg_duration_from_tail(&mut f, src_sr, is_opus);
                    if est.is_finite() && est > 0.1 {
                        file_dur_sec = est;
                    }
                }
            }
        }

        Ok(Self {
            format,
            codecs,
            decoder,
            track_id: track.id,
            time_base: track.time_base,
            start_ts: track.start_ts,
            src_sr,
            src_ch,
            native_sr: src_sr,
            native_ch: src_ch.min(u16::MAX as usize) as u16,
            native_bps,
            file_dur_sec,
            decoded_frames_since_seek: 0,
            last_seek_sec: 0.0,
        })
    }

    /// Seeks cleanly to `target_sec` and resets decoder state.
    pub fn seek_to(&mut self, target_sec: f64) -> Result<(), String> {
        let clamped = if target_sec.is_finite() {
            target_sec.max(0.0)
        } else {
            0.0
        };
        let time = Time::try_from_secs_f64(clamped).unwrap_or(Time::ZERO);
        let seek_res = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time,
                    track_id: Some(self.track_id),
                },
            )
            .or_else(|_| {
                self.format.seek(
                    SeekMode::Coarse,
                    SeekTo::Time {
                        time,
                        track_id: Some(self.track_id),
                    },
                )
            });
        match seek_res {
            Ok(seeked) => {
                self.decoder.reset();
                self.decoded_frames_since_seek = 0;
                self.last_seek_sec = self
                    .time_base
                    .and_then(|tb| tb.calc_time(seeked.actual_ts))
                    .map(|t| (t.as_nanos() as f64) * 1e-9)
                    .unwrap_or(clamped)
                    .max(0.0);
                Ok(())
            }
            Err(e) => Err(format!("内置 OGG 定位失败 ({clamped:.2}s): {e}")),
        }
    }

    /// Decodes the next audio packet into `out` as interleaved `f32` PCM samples.
    pub fn read_interleaved_f32(&mut self, out: &mut Vec<f32>) -> Result<OggReadChunk, String> {
        const MAX_CONSECUTIVE_DECODE_ERRORS: usize = 16;
        let mut decode_errors = 0usize;

        loop {
            let packet_opt = match self.format.next_packet() {
                Ok(p) => p,
                Err(SymphError::ResetRequired) => {
                    // Chained OGG logical bitstream: refresh track params & recreate decoder.
                    if let Some(track) = self
                        .format
                        .default_track(TrackType::Audio)
                        .or_else(|| self.format.tracks().iter().find(|t| t.id == self.track_id))
                        .cloned()
                    {
                        if let Some(audio_params) =
                            track.codec_params.as_ref().and_then(|p| p.audio()).cloned()
                        {
                            self.track_id = track.id;
                            self.time_base = track.time_base;
                            self.start_ts = track.start_ts;
                            self.decoder = self
                                .codecs
                                .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
                                .map_err(|e| format!("OGG 链式流解码器切换失败: {e}"))?;
                            let (new_sr, new_ch, new_bps, _) =
                                extract_audio_meta(&track, &audio_params);
                            self.native_bps = new_bps;
                            if new_sr != self.src_sr || new_ch != self.src_ch {
                                self.src_sr = new_sr;
                                self.src_ch = new_ch;
                                return Ok(OggReadChunk::FormatChanged {
                                    src_sr: new_sr,
                                    src_ch: new_ch,
                                });
                            }
                            continue;
                        }
                    }
                    self.decoder.reset();
                    continue;
                }
                Err(SymphError::IoError(ref io_err))
                    if io_err.kind() == io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(OggReadChunk::EndOfStream);
                }
                Err(e) => return Err(format!("读取 OGG 音频包失败: {e}")),
            };

            let Some(packet) = packet_opt else {
                return Ok(OggReadChunk::EndOfStream);
            };
            if packet.track_id != self.track_id {
                continue;
            }

            let decoded = match self.decoder.decode(&packet) {
                Ok(buf) => {
                    decode_errors = 0;
                    buf
                }
                Err(SymphError::DecodeError(msg)) => {
                    decode_errors += 1;
                    if decode_errors >= MAX_CONSECUTIVE_DECODE_ERRORS {
                        return Err(format!("OGG 音频帧持续解码失败: {msg}"));
                    }
                    continue;
                }
                Err(SymphError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(SymphError::IoError(ref io_err))
                    if io_err.kind() == io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(OggReadChunk::EndOfStream);
                }
                Err(e) => return Err(format!("内置 OGG 解码错误: {e}")),
            };

            let frames = decoded.frames();
            if frames == 0 {
                continue;
            }
            let spec = decoded.spec();
            let buf_sr = spec.rate().max(8_000);
            let buf_ch = spec.channels().count().max(1);
            if buf_sr != self.src_sr || buf_ch != self.src_ch {
                self.src_sr = buf_sr;
                self.src_ch = buf_ch;
            }

            let total_samples = frames
                .checked_mul(buf_ch)
                .ok_or_else(|| "OGG 帧样本数溢出".to_string())?;
            if decoded.samples_interleaved() != total_samples {
                continue;
            }
            out.resize(total_samples, 0.0);
            decoded.copy_to_slice_interleaved::<f32, _>(&mut out[..total_samples]);

            let rel_ts = packet.pts.get().saturating_sub(self.start_ts.get());
            let sample_start_sec = if let Some(tb) = self.time_base {
                tb.calc_time(Timestamp::new(rel_ts.max(0)))
                    .map(|t| (t.as_nanos() as f64) * 1e-9)
                    .unwrap_or_else(|| {
                        self.last_seek_sec
                            + (self.decoded_frames_since_seek as f64) / (buf_sr as f64)
                    })
            } else {
                self.last_seek_sec + (self.decoded_frames_since_seek as f64) / (buf_sr as f64)
            };
            self.decoded_frames_since_seek = self
                .decoded_frames_since_seek
                .saturating_add(frames as u64);

            return Ok(OggReadChunk::Data {
                frames,
                src_sr: buf_sr,
                src_ch: buf_ch,
                sample_start_sec,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Standard OGG CRC-32 (polynomial `0x04C11DB7`, MSB-first, no reflection, zero init/xor).
    fn ogg_crc32(data: &[u8]) -> u32 {
        let mut crc: u32 = 0;
        for &b in data {
            crc ^= (b as u32) << 24;
            for _ in 0..8 {
                if (crc & 0x8000_0000) != 0 {
                    crc = (crc << 1) ^ 0x04C1_1DB7;
                } else {
                    crc <<= 1;
                }
            }
        }
        crc
    }

    /// Builds a valid OGG page wrapping one or more logical packets with valid OggS header & CRC32.
    fn build_ogg_page(
        header_type: u8,
        granule_pos: u64,
        serial: u32,
        seq_no: u32,
        packets: &[&[u8]],
    ) -> Vec<u8> {
        let mut seg_table = Vec::new();
        let mut body = Vec::new();
        for pkt in packets {
            let mut rem = pkt.len();
            while rem >= 255 {
                seg_table.push(255u8);
                rem -= 255;
            }
            seg_table.push(rem as u8);
            body.extend_from_slice(pkt);
        }
        let mut page = Vec::with_capacity(27 + seg_table.len() + body.len());
        page.extend_from_slice(b"OggS");
        page.push(0); // capture version
        page.push(header_type);
        page.extend_from_slice(&granule_pos.to_le_bytes());
        page.extend_from_slice(&serial.to_le_bytes());
        page.extend_from_slice(&seq_no.to_le_bytes());
        page.extend_from_slice(&0u32.to_le_bytes()); // CRC placeholder
        page.push(seg_table.len() as u8);
        page.extend_from_slice(&seg_table);
        page.extend_from_slice(&body);
        let crc = ogg_crc32(&page);
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        page
    }

    /// Builds a valid RFC 7845 Ogg Opus stream with `num_frames` 20ms CELT stereo packets (48 kHz).
    fn synthesize_valid_ogg_opus_bytes(num_frames: usize) -> Vec<u8> {
        let serial = 0x1A2B_3C4D;
        let mut out = Vec::new();

        // Page 0 (BOS): OpusHead (stereo, 48 kHz, pre-skip = 312)
        let opus_head: [u8; 19] = [
            b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd', 1, 2, 0x38, 0x01, 0x80, 0xBB, 0x00,
            0x00, 0x00, 0x00, 0,
        ];
        out.extend_from_slice(&build_ogg_page(0x02, 0, serial, 0, &[&opus_head]));

        // Page 1: OpusTags
        let mut opus_tags = Vec::new();
        opus_tags.extend_from_slice(b"OpusTags");
        let vendor = b"AM-Light-Test";
        opus_tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        opus_tags.extend_from_slice(vendor);
        opus_tags.extend_from_slice(&0u32.to_le_bytes()); // 0 user comments
        out.extend_from_slice(&build_ogg_page(0x00, 0, serial, 1, &[&opus_tags]));

        // Audio pages: 20 ms Fullband stereo CELT packets (960 samples @ 48 kHz each)
        // Use a valid CELT stereo packet (`[0xFC, 0xFF, 0xFE]` = 20ms FB stereo).
        let pkt: [u8; 3] = [0xFC, 0xFF, 0xFE];
        for i in 0..num_frames {
            let is_last = i + 1 == num_frames;
            let hdr_ty = if is_last { 0x04 } else { 0x00 };
            let granule = ((i + 1) as u64) * 960;
            out.extend_from_slice(&build_ogg_page(
                hdr_ty,
                granule,
                serial,
                (i + 2) as u32,
                &[&pkt],
            ));
        }
        out
    }

    #[test]
    fn ogg_extension_and_magic_detection_covers_ogg_oga_opus_and_urls() {
        assert!(is_ogg_extension_or_ext(r"E:\Music\track.ogg", ""));
        assert!(is_ogg_extension_or_ext(r"E:\Music\track.OGG", ""));
        assert!(is_ogg_extension_or_ext(r"E:\Music\track.oga", ""));
        assert!(is_ogg_extension_or_ext(r"E:\Music\track.opus", ""));
        assert!(is_ogg_extension_or_ext("http://127.0.0.1:9999/audio.ogg?token=abc", ""));
        assert!(is_ogg_extension_or_ext(r"E:\Music\no_ext", "ogg"));
        assert!(is_ogg_extension_or_ext(r"E:\Music\no_ext", ".opus"));
        assert!(!is_ogg_extension_or_ext(r"E:\Music\song.flac", "flac"));
        assert!(!is_ogg_extension_or_ext(r"E:\Music\song.mp3", "mp3"));

        let tmp = std::env::temp_dir().join(format!(
            "am_light_ogg_magic_test_{}.bin",
            std::process::id()
        ));
        let bytes = synthesize_valid_ogg_opus_bytes(5);
        std::fs::write(&tmp, &bytes).expect("write ogg magic test file");
        assert!(is_ogg_magic_file(&tmp));
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn built_in_ogg_reader_decodes_seeks_and_reaches_eof_on_real_ogg_opus_file() {
        let bytes = synthesize_valid_ogg_opus_bytes(40); // 40 * 20ms = 0.80s @ 48 kHz
        let tmp = std::env::temp_dir().join(format!(
            "am_light_issue9_test_{}.ogg",
            std::process::id()
        ));
        std::fs::write(&tmp, &bytes).expect("write test .ogg file");

        let mut reader = OggAudioReader::open(tmp.to_str().unwrap(), "ogg")
            .expect("built-in OggAudioReader must open .ogg without Windows MF");
        assert_eq!(reader.src_sr, 48_000);
        assert_eq!(reader.src_ch, 2);
        assert!(
            reader.file_dur_sec >= 0.70 && reader.file_dur_sec <= 0.90,
            "expected ~0.80s duration, got {}",
            reader.file_dur_sec
        );

        // Decode through EOF and confirm real interleaved stereo f32 PCM frames are emitted
        let mut buf = Vec::new();
        let mut total_frames = 0usize;
        let mut last_ts = -1.0f64;
        loop {
            match reader
                .read_interleaved_f32(&mut buf)
                .expect("decode ogg opus frame")
            {
                OggReadChunk::Data {
                    frames,
                    src_sr,
                    src_ch,
                    sample_start_sec,
                } => {
                    assert_eq!(src_sr, 48_000);
                    assert_eq!(src_ch, 2);
                    assert_eq!(buf.len(), frames * 2);
                    assert!(sample_start_sec >= last_ts - 0.001);
                    last_ts = sample_start_sec;
                    total_frames += frames;
                }
                OggReadChunk::FormatChanged { .. } => {}
                OggReadChunk::EndOfStream => break,
            }
        }
        assert!(
            total_frames >= 35_000,
            "expected ~38088 decoded frames (40*960 - 312 pre-skip), got {total_frames}"
        );

        // Seek back to 0.40s and verify resumed playback emits aligned timestamps and finishes cleanly
        reader.seek_to(0.40).expect("seek inside .ogg must succeed");
        let mut post_seek_frames = 0usize;
        let mut first_post_seek_ts = None;
        loop {
            match reader
                .read_interleaved_f32(&mut buf)
                .expect("decode after seek")
            {
                OggReadChunk::Data {
                    frames,
                    sample_start_sec,
                    ..
                } => {
                    if first_post_seek_ts.is_none() {
                        first_post_seek_ts = Some(sample_start_sec);
                    }
                    post_seek_frames += frames;
                }
                OggReadChunk::FormatChanged { .. } => {}
                OggReadChunk::EndOfStream => break,
            }
        }
        assert!(post_seek_frames > 10_000 && post_seek_frames < total_frames);
        let first_ts = first_post_seek_ts.expect("at least one frame after seek");
        assert!(
            first_ts >= 0.25 && first_ts <= 0.50,
            "expected post-seek timestamp near 0.40s, got {first_ts:.3}s"
        );

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn loopback_http_range_source_streams_and_seeks_ogg_container() {
        use std::io::Write;
        use std::net::TcpListener;

        let data = std::sync::Arc::new(synthesize_valid_ogg_opus_bytes(25));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback test server");
        let port = listener.local_addr().unwrap().port();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_srv = stop.clone();
        let data_srv = data.clone();
        let srv = std::thread::spawn(move || {
            let _ = listener.set_nonblocking(true);
            while !stop_srv.load(std::sync::atomic::Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        let _ = sock.set_nonblocking(false);
                        let mut req_buf = [0u8; 2048];
                        let n = sock.read(&mut req_buf).unwrap_or(0);
                        let req_str = String::from_utf8_lossy(&req_buf[..n]);
                        let total = data_srv.len();
                        let mut start = 0usize;
                        let mut end = total.saturating_sub(1);
                        for line in req_str.lines() {
                            if let Some(rest) = line
                                .strip_prefix("Range: bytes=")
                                .or_else(|| line.strip_prefix("range: bytes="))
                            {
                                if let Some((a, b)) = rest.trim().split_once('-') {
                                    start = a.parse().unwrap_or(0);
                                    end = b.parse().unwrap_or(total - 1).min(total - 1);
                                }
                            }
                        }
                        if start >= total {
                            let _ = write!(sock, "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n");
                            continue;
                        }
                        let slice = &data_srv[start..=end];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Type: audio/ogg\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            slice.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes());
                        let _ = sock.write_all(slice);
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(StdDuration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let url = format!("http://127.0.0.1:{port}/stream.ogg");
        let mut reader =
            OggAudioReader::open(&url, "ogg").expect("open OGG over loopback Range proxy");
        assert_eq!(reader.src_sr, 48_000);
        assert_eq!(reader.src_ch, 2);

        let mut buf = Vec::new();
        let mut got_frames = 0usize;
        while let Ok(chunk) = reader.read_interleaved_f32(&mut buf) {
            match chunk {
                OggReadChunk::Data { frames, .. } => got_frames += frames,
                OggReadChunk::FormatChanged { .. } => {}
                OggReadChunk::EndOfStream => break,
            }
        }
        assert!(got_frames >= 20_000, "got only {got_frames} frames over HTTP range");

        reader.seek_to(0.20).expect("HTTP range OGG seek");
        let chunk = reader.read_interleaved_f32(&mut buf).expect("decode after HTTP seek");
        assert!(matches!(chunk, OggReadChunk::Data { frames, .. } if frames > 0));

        stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = srv.join();
    }

    #[test]
    fn symphonia_memory_cursor_smoke_handles_invalid_ogg_cleanly() {
        let mut hint = Hint::new();
        hint.with_extension("ogg");
        let err = OggAudioReader::from_media_source(
            Box::new(Cursor::new(b"NOT_AN_OGG_FILE_PAYLOAD".to_vec())),
            &hint,
            None,
        )
        .err()
        .expect("corrupt data must return clean Err");
        assert!(err.contains("OGG"));
    }

    #[test]
    fn multibyte_cjk_and_hash_windows_paths_never_panic_on_open_or_ext_check() {
        // Exact failing shape from crash_latest.log: byte index 7 falls inside '全' (bytes 5..8),
        // and directory `MC#` contains a literal `#`.
        let cjk_hash_path = r"E:\E_全部媒体\OLD_G\G\MC#\osu!\Songs\100\audio.ogg";
        assert!(is_ogg_extension_or_ext(cjk_hash_path, ""));
        assert!(is_ogg_extension_or_ext(r"全媒体.ogg", ""));
        assert!(is_ogg_extension_or_ext(r"E:\音乐#1\歌曲.opus", ""));
        assert!(!is_http_url(cjk_hash_path));
        assert!(!is_http_url("全媒体音乐"));
        assert!(is_http_url("HTTP://127.0.0.1:8080/a.ogg?k=1#frag"));
        assert!(is_http_url("  https://example.com/a.opus"));

        // Opening a non-existent CJK path crossing byte boundary 7/8 must return Err, never panic.
        let open_err = OggAudioReader::open(cjk_hash_path, "")
            .err()
            .expect("non-existent path must return clean Err");
        assert!(open_err.contains("无法打开 OGG 音频文件"));

        // Opening and decoding a REAL file under a directory containing CJK + `#` must succeed.
        let dir = std::env::temp_dir().join(format!("E_全部媒体_MC#_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create CJK + # temp dir");
        let file_path = dir.join("测试音轨.ogg");
        let bytes = synthesize_valid_ogg_opus_bytes(12);
        std::fs::write(&file_path, &bytes).expect("write CJK .ogg file");

        let mut reader = OggAudioReader::open(file_path.to_str().unwrap(), "")
            .expect("must open real .ogg inside CJK + # path");
        let mut pcm = Vec::new();
        let chunk = reader
            .read_interleaved_f32(&mut pcm)
            .expect("must decode real .ogg inside CJK + # path");
        assert!(matches!(chunk, OggReadChunk::Data { frames, .. } if frames > 0));

        let _ = std::fs::remove_file(&file_path);
        let _ = std::fs::remove_dir(&dir);
    }
}
