//! Free in-player music recognition using a pure-Rust Shazam v2 audio fingerprint
//! generator (exact SongRec algorithm) + FFmpeg 6-second audio capture via Stream Tube's local proxy.
use crate::api::http;
use crate::api::types::{MusicTrack, StreamInfo};
use anyhow::{Result, anyhow, bail};
use base64::Engine;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::process::{Command, Stdio};

const SAMPLE_RATE: u32 = 16_000;
const CAPTURE_SECS: u32 = 12;
const LIVE_CAPTURE_SECS: u32 = 8;
const FFT_SIZE: usize = 2048;
const HOP_SIZE: usize = 128;
const RING_FRAMES: usize = 256;

/// Recognizes the song playing at `time_secs` in `streams` by capturing up to 12s of audio
/// with FFmpeg (through the app's local proxy so YouTube never returns 403), generating
/// a Shazam v2 acoustic fingerprint in pure Rust, and querying Shazam's public endpoint.
///
/// Uses a multi-window strategy for higher accuracy:
/// 1. Full captured window (up to 12s — matches SongRec's optimal window length)
/// 2. If no match and >= 9s captured, retries on the second half (last 6s) and first half
///    (first 6s) to handle song transitions, intros, or speech before/after the music.
pub fn recognize_from_stream(streams: &StreamInfo, time_secs: f64) -> Result<Option<MusicTrack>> {
    let ffmpeg = crate::downloads::ffmpeg_path()
        .ok_or_else(|| anyhow!("FFmpeg is required for music recognition. Install it in Settings → Downloads."))?;
    let candidates = candidate_audio_urls(streams);
    if candidates.is_empty() {
        bail!("No audio stream available to listen to");
    }
    let capture_secs = if streams.is_live { LIVE_CAPTURE_SECS } else { CAPTURE_SECS };
    let mut pcm = Vec::new();
    let mut last_err: Option<anyhow::Error> = None;
    for url in candidates {
        match capture_pcm_16k(&ffmpeg, &url, time_secs, streams.is_live, capture_secs) {
            Ok(samples) if samples.len() >= (SAMPLE_RATE as usize * 2) => {
                pcm = samples;
                break;
            }
            Ok(_) => {
                last_err = Some(anyhow!("Captured audio sample was too short"));
            }
            Err(e) => {
                last_err = Some(e);
            }
        }
    }
    if pcm.len() < (SAMPLE_RATE as usize * 2) {
        return Err(last_err.unwrap_or_else(|| anyhow!("Captured audio sample was too short")));
    }

    // 1. Try the full window (up to 12s) first — best accuracy in a single Shazam request.
    if let Some(track) = recognize_window(&pcm)? {
        return Ok(Some(track));
    }

    // 2. If the full window missed (e.g. song transition, remix cut, or quiet intro),
    // try narrower 6s slices from the later half and earlier half of the same capture.
    let six_secs = (SAMPLE_RATE as usize) * 6;
    if pcm.len() >= (SAMPLE_RATE as usize) * 9 {
        let tail = &pcm[pcm.len() - six_secs..];
        if let Some(track) = recognize_window(tail)? {
            return Ok(Some(track));
        }
        let head = &pcm[..six_secs];
        if let Some(track) = recognize_window(head)? {
            return Ok(Some(track));
        }
    }

    Ok(None)
}

fn recognize_window(pcm: &[i16]) -> Result<Option<MusicTrack>> {
    let (sig_uri, band_counts) = generate_shazam_signature(pcm)?;
    let peak_count: usize = band_counts.iter().sum();
    if peak_count < 8 {
        return Ok(None);
    }
    let sample_ms = ((pcm.len() as u64) * 1000) / (SAMPLE_RATE as u64);
    query_shazam(&sig_uri, sample_ms)
}

/// Returns fallback audio URLs wrapped in Stream Tube's local proxy so if one
/// googlevideo stream drops or returns 0 bytes (e.g. expired/throttled URL), FFmpeg
/// automatically retries with an alternate audio/muxed/HLS stream.
fn candidate_audio_urls(streams: &StreamInfo) -> Vec<String> {
    let mut urls = Vec::new();
    let mut push = |u: String| {
        if !urls.contains(&u) {
            urls.push(u);
        }
    };
    let proxy_url = |raw: &str, len: Option<u64>, mime: &str| -> Option<String> {
        let local = crate::player::proxy::local_url(raw, len, mime);
        if local.starts_with("http://127.0.0.1:") {
            return Some(local);
        }
        if crate::api::http::is_safe_remote_url(raw, false) {
            let pass = crate::player::proxy::local_pass(raw);
            if pass.starts_with("http://127.0.0.1:") {
                return Some(pass);
            }
        }
        None
    };
    if !streams.is_live && !streams.hls_only {
        // Prefer ~128–160 kbps audio streams (clean high frequencies for Shazam's 3.5–5.5 kHz band,
        // still only ~200 KB for 12s) over heavily compressed 48 kbps streams.
        let mut audio: Vec<_> = streams.audio.iter().collect();
        audio.sort_by_key(|f| f.bitrate.abs_diff(130_000));
        for f in audio.into_iter().take(2) {
            if let Some(u) = proxy_url(&f.url, f.content_length, &f.mime) {
                push(u);
            }
        }
        if let Some(f) = streams.muxed.iter().min_by_key(|f| f.bitrate)
            && let Some(u) = proxy_url(&f.url, f.content_length, &f.mime)
        {
            push(u);
        }
    }
    if let Some(u) = streams.hls_url.as_deref() {
        let hls = crate::player::proxy::local_hls(u, 144, None);
        if hls.starts_with("http://127.0.0.1:") {
            push(hls);
        }
    }
    drop(push);
    if urls.is_empty()
        && let Some(f) = streams.audio.iter().min_by_key(|f| f.bitrate.abs_diff(130_000))
        && let Some(u) = proxy_url(&f.url, f.content_length, &f.mime)
    {
        urls.push(u);
    }
    urls
}

/// Captures `capture_secs` seconds of 16 kHz mono 16-bit signed LE PCM via FFmpeg.
/// Runs with 1 thread, low process priority, and a hard wall-clock timeout so it
/// never starves mpv video decoding or hangs on a stalled stream.
fn capture_pcm_16k(ffmpeg: &str, url: &str, time_secs: f64, is_live: bool, capture_secs: u32) -> Result<Vec<i16>> {
    if !url.starts_with("http://127.0.0.1:") {
        anyhow::bail!("refused non-proxied audio URL");
    }
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-threads",
        "1",
        "-rw_timeout",
        "6000000",
        "-reconnect",
        "1",
        "-reconnect_streamed",
        "1",
        "-reconnect_delay_max",
        "2",
    ]);
    if !is_live && time_secs > 2.0 {
        let start = (time_secs - 2.0).max(0.0);
        cmd.args(["-ss", &format!("{start:.2}")]);
    }
    cmd.args([
        "-protocol_whitelist",
        "http,tcp",
        "-i",
        url,
        "-t",
        &capture_secs.to_string(),
        "-vn",
        "-sn",
        "-dn",
        "-ac",
        "1",
        "-ar",
        &SAMPLE_RATE.to_string(),
        "-f",
        "s16le",
        "pipe:1",
    ]);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    let mut child = cmd.spawn().map_err(|e| anyhow!("Failed to run FFmpeg: {e}"))?;
    let mut stdout = child.stdout.take().ok_or_else(|| anyhow!("FFmpeg stdout unavailable"))?;
    let mut stderr = child.stderr.take().ok_or_else(|| anyhow!("FFmpeg stderr unavailable"))?;

    let max_bytes = (SAMPLE_RATE as usize) * (capture_secs as usize) * 2;
    let out_reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = Vec::with_capacity(max_bytes);
        let _ = stdout.by_ref().take(max_bytes as u64).read_to_end(&mut buf);
        buf
    });
    let err_reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        buf
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(if is_live { 14 } else { 12 });
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(_) => break None,
        }
    };

    let bytes = out_reader.join().unwrap_or_default();
    let err_bytes = err_reader.join().unwrap_or_default();
    let succeeded = status.is_some_and(|s| s.success());
    if !succeeded && bytes.len() < (SAMPLE_RATE as usize * 2) {
        let err = String::from_utf8_lossy(&err_bytes);
        let msg = err.lines().next().unwrap_or("FFmpeg timed out or failed to read audio");
        bail!("{msg}");
    }
    let mut samples = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        samples.push(i16::from_le_bytes([chunk[0], chunk[1]]));
    }
    Ok(samples)
}

// ───────────────────────── Pure-Rust Shazam v2 Fingerprint (SongRec) ─────────────────────────

#[derive(Clone, Copy)]
struct FrequencyPeak {
    fft_pass_number: u32,
    peak_magnitude: u16,
    corrected_peak_frequency_bin: u16,
}

fn hann_window() -> [f32; FFT_SIZE] {
    let mut w = [0.0f32; FFT_SIZE];
    let denom = (FFT_SIZE + 1) as f64;
    for (i, slot) in w.iter_mut().enumerate() {
        let phase = 2.0 * std::f64::consts::PI * ((i + 1) as f64) / denom;
        *slot = (0.5 * (1.0 - phase.cos())) as f32;
    }
    w
}

/// In-place iterative radix-2 Cooley-Tukey FFT (`FFT_SIZE` = 2048).
fn fft_2048(re: &mut [f32; FFT_SIZE], im: &mut [f32; FFT_SIZE]) {
    let n = FFT_SIZE;
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle = -2.0 * std::f64::consts::PI / (len as f64);
        let wlen_re = angle.cos() as f32;
        let wlen_im = angle.sin() as f32;
        let mut i = 0;
        while i < n {
            let mut w_re = 1.0f32;
            let mut w_im = 0.0f32;
            for k in 0..half {
                let u_re = re[i + k];
                let u_im = im[i + k];
                let v_re = re[i + k + half] * w_re - im[i + k + half] * w_im;
                let v_im = re[i + k + half] * w_im + im[i + k + half] * w_re;
                re[i + k] = u_re + v_re;
                im[i + k] = u_im + v_im;
                re[i + k + half] = u_re - v_re;
                im[i + k + half] = u_im - v_im;
                let next_re = w_re * wlen_re - w_im * wlen_im;
                w_im = w_re * wlen_im + w_im * wlen_re;
                w_re = next_re;
            }
            i += len;
        }
        len <<= 1;
    }
}

fn generate_shazam_signature(samples: &[i16]) -> Result<(String, [usize; 4])> {
    let window = hann_window();
    let mut ring_samples = [0i16; FFT_SIZE];
    let mut sample_pos: usize = 0;

    let mut fft_outputs: Vec<[f32; 1025]> = vec![[0.0; 1025]; RING_FRAMES];
    let mut spread_outputs: Vec<[f32; 1025]> = vec![[0.0; 1025]; RING_FRAMES];
    let mut num_ffts: usize = 0;

    let mut bands: BTreeMap<u32, Vec<FrequencyPeak>> = BTreeMap::new();
    let mut re = [0.0f32; FFT_SIZE];
    let mut im = [0.0f32; FFT_SIZE];

    let max_samples = samples.len().min((SAMPLE_RATE as usize) * 12);
    let mut offset = 0usize;
    while offset + HOP_SIZE <= max_samples {
        for &s in &samples[offset..offset + HOP_SIZE] {
            ring_samples[sample_pos] = s;
            sample_pos = (sample_pos + 1) % FFT_SIZE;
        }
        offset += HOP_SIZE;

        // 1. Windowed FFT
        for i in 0..FFT_SIZE {
            let idx = (sample_pos + i) % FFT_SIZE;
            re[i] = (ring_samples[idx] as f32) * window[i];
            im[i] = 0.0;
        }
        fft_2048(&mut re, &mut im);

        let cur_idx = num_ffts % RING_FRAMES;
        let out_bins = &mut fft_outputs[cur_idx];
        let scale = 1.0f32 / ((1u32 << 17) as f32);
        for bin in 0..1025 {
            let power = (re[bin] * re[bin] + im[bin] * im[bin]) * scale;
            out_bins[bin] = power.max(1e-10);
        }

        // 2. Frequency spreading (SongRec: max of [bin, bin+1, bin+2] for bin in 0..1023)
        let mut spread_cur = fft_outputs[cur_idx];
        for bin in 0..1023 {
            spread_cur[bin] = spread_cur[bin]
                .max(spread_cur[bin + 1])
                .max(spread_cur[bin + 2]);
        }
        spread_outputs[cur_idx] = spread_cur;

        // `pos` matches SongRec's `RingBuffer.position` AFTER `append()` (= num_ffts + 1).
        let pos = num_ffts + 1;

        // Time spreading into previous frames: SongRec uses [-2, -4, -7] relative to `pos`
        // (= num_ffts - 1, num_ffts - 3, num_ffts - 6).
        for &rel in &[-2isize, -4, -7] {
            let prev_idx = ((pos as isize + rel).rem_euclid(RING_FRAMES as isize)) as usize;
            let prev = &mut spread_outputs[prev_idx];
            for bin in 0..1025 {
                if spread_cur[bin] > prev[bin] {
                    prev[bin] = spread_cur[bin];
                }
            }
        }

        // 3. Peak recognition (46 frames behind `pos` — exact SongRec offsets)
        if pos >= 46 {
            let fft_46 = &fft_outputs[(pos + RING_FRAMES - 46) % RING_FRAMES];
            let spread_49 = &spread_outputs[(pos + RING_FRAMES - 49) % RING_FRAMES];

            for bin in 10..1015 {
                let val = fft_46[bin];
                if val < (1.0 / 64.0) || val < spread_49[bin - 1] {
                    continue;
                }
                let mut max_neighbor = 0.0f32;
                for &delta in &[-10isize, -7, -4, -3, 1, 2, 5, 8] {
                    let b = (bin as isize + delta) as usize;
                    max_neighbor = max_neighbor.max(spread_49[b]);
                }
                if val <= max_neighbor {
                    continue;
                }
                // Temporal neighbor check across spread_outputs (frame offsets relative to `pos`)
                let mut max_time = max_neighbor;
                for &frame_off in &[-53isize, -45, 165, 172, 179, 186, 193, 200, 214, 221, 228, 235, 242, 249] {
                    let f_idx = ((pos as isize + frame_off).rem_euclid(RING_FRAMES as isize)) as usize;
                    max_time = max_time.max(spread_outputs[f_idx][bin - 1]);
                }
                if val <= max_time {
                    continue;
                }

                let peak_mag = val.ln().max(1.0 / 64.0) * 1477.3 + 6144.0;
                let peak_mag_before = fft_46[bin - 1].ln().max(1.0 / 64.0) * 1477.3 + 6144.0;
                let peak_mag_after = fft_46[bin + 1].ln().max(1.0 / 64.0) * 1477.3 + 6144.0;

                let variation_1 = peak_mag * 2.0 - peak_mag_before - peak_mag_after;
                if variation_1 <= 0.0 {
                    continue;
                }
                let variation_2 = (peak_mag_after - peak_mag_before) * 32.0 / variation_1;
                let corrected_bin = ((bin as i32) * 64 + (variation_2 as i32)).clamp(0, 65535) as u16;
                let freq_hz = (corrected_bin as f32) * (SAMPLE_RATE as f32) / (2.0 * 1024.0 * 64.0);
                // Exact Shazam v2 frequency band TLV tags: 0x60030040 + band_index
                let band_id = match freq_hz as i32 {
                    250..=519 => 0x6003_0040,
                    520..=1449 => 0x6003_0041,
                    1450..=3499 => 0x6003_0042,
                    3500..=5500 => 0x6003_0043,
                    _ => continue,
                };
                let pass_num = (pos - 46) as u32;
                bands.entry(band_id).or_default().push(FrequencyPeak {
                    fft_pass_number: pass_num,
                    peak_magnitude: peak_mag.clamp(0.0, 65535.0) as u16,
                    corrected_peak_frequency_bin: corrected_bin,
                });
            }
        }

        num_ffts += 1;
    }

    let band_counts = [
        bands.get(&0x6003_0040).map_or(0, Vec::len),
        bands.get(&0x6003_0041).map_or(0, Vec::len),
        bands.get(&0x6003_0042).map_or(0, Vec::len),
        bands.get(&0x6003_0043).map_or(0, Vec::len),
    ];
    let uri = encode_signature_uri(max_samples as u32, &bands)?;
    Ok((uri, band_counts))
}

fn encode_signature_uri(num_samples: u32, bands: &BTreeMap<u32, Vec<FrequencyPeak>>) -> Result<String> {
    let mut contents = Vec::new();
    for (&band_id, peaks) in bands {
        if peaks.is_empty() {
            continue;
        }
        let mut band_buf = Vec::new();
        let mut last_pass = 0u32;
        for p in peaks {
            if p.fft_pass_number.saturating_sub(last_pass) >= 255 {
                band_buf.push(0xff);
                band_buf.extend_from_slice(&p.fft_pass_number.to_le_bytes());
                last_pass = p.fft_pass_number;
            }
            band_buf.push((p.fft_pass_number.saturating_sub(last_pass)) as u8);
            band_buf.extend_from_slice(&p.peak_magnitude.to_le_bytes());
            band_buf.extend_from_slice(&p.corrected_peak_frequency_bin.to_le_bytes());
            last_pass = p.fft_pass_number;
        }
        contents.extend_from_slice(&band_id.to_le_bytes());
        contents.extend_from_slice(&(band_buf.len() as u32).to_le_bytes());
        contents.extend_from_slice(&band_buf);
        while !contents.len().is_multiple_of(4) {
            contents.push(0);
        }
    }

    let size_minus_header = (contents.len() + 8) as u32;
    let mut payload = Vec::with_capacity(48 + 8 + contents.len());
    // 48-byte Shazam header
    payload.extend_from_slice(&0xcafe_2580u32.to_le_bytes()); // magic1
    payload.extend_from_slice(&0u32.to_le_bytes()); // crc32 placeholder
    payload.extend_from_slice(&size_minus_header.to_le_bytes());
    payload.extend_from_slice(&0x9411_9c00u32.to_le_bytes()); // magic2
    payload.extend_from_slice(&[0u8; 12]); // void
    let shifted_sr: u32 = 3 << 27; // 16 kHz = id 3
    payload.extend_from_slice(&shifted_sr.to_le_bytes());
    payload.extend_from_slice(&[0u8; 8]); // void
    let samples_field = (num_samples as f64 + (SAMPLE_RATE as f64) * 0.24) as u32;
    payload.extend_from_slice(&samples_field.to_le_bytes());
    let fixed_val: u32 = (15 << 19) + 0x40000;
    payload.extend_from_slice(&fixed_val.to_le_bytes());

    // TLV envelope 0x40000000: Shazam repeats `size_minus_header` (= contents.len() + 8) here!
    payload.extend_from_slice(&0x4000_0000u32.to_le_bytes());
    payload.extend_from_slice(&size_minus_header.to_le_bytes());
    payload.extend_from_slice(&contents);

    let crc = crc32_ieee(&payload[8..]);
    payload[4..8].copy_from_slice(&crc.to_le_bytes());

    let b64 = base64::engine::general_purpose::STANDARD.encode(&payload);
    Ok(format!("data:audio/vnd.shazam.sig;base64,{b64}"))
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn random_uuid_v4() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn query_shazam(sig_uri: &str, sample_ms: u64) -> Result<Option<MusicTrack>> {
    let uuid1 = random_uuid_v4();
    let uuid2 = random_uuid_v4().to_ascii_lowercase();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let url = format!(
        "https://amp.shazam.com/discovery/v5/en/US/android/-/tag/{uuid1}/{uuid2}?sync=true&webv3=true&sampling=true&connected=&shazamapiversion=v3&sharehub=true&video=v3"
    );
    let body = json!({
        "geolocation": {
            "altitude": 300,
            "latitude": 45,
            "longitude": 2
        },
        "signature": {
            "samplems": sample_ms,
            "timestamp": now_ms,
            "uri": sig_uri
        },
        "timestamp": now_ms,
        "timezone": "Europe/Paris"
    });
    let headers = [
        ("User-Agent", "Dalvik/2.1.0 (Linux; U; Android 10; Pixel 4 Build/QQ3A.200805.001)"),
        ("Content-Language", "en_US"),
    ];
    let (_status, resp) = http::post_json_status(&url, &body, &headers)?;
    Ok(parse_shazam_response(&resp))
}

fn parse_shazam_response(resp: &Value) -> Option<MusicTrack> {
    let track = resp.get("track")?;
    let title = track.get("title").and_then(Value::as_str)?.trim().to_string();
    if title.is_empty() {
        return None;
    }
    let artist = track.get("subtitle").and_then(Value::as_str).unwrap_or_default().trim().to_string();
    let thumbnail = track
        .pointer("/images/coverart")
        .or_else(|| track.pointer("/images/background"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let album = track
        .get("sections")
        .and_then(Value::as_array)
        .and_then(|secs| {
            secs.iter().find_map(|sec| {
                sec.get("metadata").and_then(Value::as_array)?.iter().find_map(|m| {
                    let k = m.get("title").and_then(Value::as_str)?;
                    k.eq_ignore_ascii_case("Album")
                        .then(|| m.get("text").and_then(Value::as_str).map(str::to_string))
                        .flatten()
                })
            })
        });
    Some(MusicTrack {
        title,
        artist,
        album,
        thumbnail,
        video_id: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_standard_vector() {
        assert_eq!(crc32_ieee(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn parses_shazam_track_response() {
        let resp = json!({
            "track": {
                "title": "Never Gonna Give You Up",
                "subtitle": "Rick Astley",
                "images": { "coverart": "https://example.com/cover.jpg" },
                "sections": [{
                    "type": "SONG",
                    "metadata": [
                        { "title": "Album", "text": "Whenever You Need Somebody" }
                    ]
                }]
            }
        });
        let track = parse_shazam_response(&resp).unwrap();
        assert_eq!(track.title, "Never Gonna Give You Up");
        assert_eq!(track.artist, "Rick Astley");
        assert_eq!(track.album.as_deref(), Some("Whenever You Need Somebody"));
        assert_eq!(track.thumbnail.as_deref(), Some("https://example.com/cover.jpg"));
    }

    #[test]
    fn generates_valid_shazam_uri_header() {
        let samples: Vec<i16> = (0..(SAMPLE_RATE * 3))
            .map(|i| {
                let t = (i as f64) / (SAMPLE_RATE as f64);
                ((2.0 * std::f64::consts::PI * 440.0 * t).sin() * 20000.0) as i16
            })
            .collect();
        let (uri, _peaks) = generate_shazam_signature(&samples).unwrap();
        assert!(uri.starts_with("data:audio/vnd.shazam.sig;base64,"));
        let raw = base64::engine::general_purpose::STANDARD
            .decode(uri.trim_start_matches("data:audio/vnd.shazam.sig;base64,"))
            .unwrap();
        assert!(raw.len() >= 56);
        assert_eq!(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]), 0xcafe_2580);
        let stored_crc = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
        assert_eq!(stored_crc, crc32_ieee(&raw[8..]));
    }
}
