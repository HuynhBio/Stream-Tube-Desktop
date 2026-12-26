//! Download manager (yt-dlp when available, native fallback) and external player launching.
pub(crate) mod transcript;

use crate::api::streams::{self, hide_window};
use crate::i18n::{t as translate, tf};
use crate::api::types::{CaptionTrack, VideoItem};
use crate::store;
use crate::ui::toast;
use gpui_kit::*;
use parking_lot::Mutex;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

#[derive(Clone, Debug, PartialEq)]
pub enum JobStatus {
    Queued,
    Running,
    Done(String),
    Failed(String),
    Cancelled,
}

#[derive(Clone)]
pub struct Job {
    pub id: u64,
    pub video: VideoItem,
    pub format: String,
    pub status: JobStatus,
    pub progress: f32,
    pub detail: String,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Downloads {
    pub jobs: Arc<Mutex<Vec<Job>>>,
    next: u64,
    ticking: bool,
}

impl Global for Downloads {}

pub const TRANSCRIPTS: &[(&str, &str)] = &[("txt", "Transcript (.txt)"), ("srt", "Subtitles (.srt)")];

/// Download formats: (id, label, whether the menu starts a new group with it).
pub const FORMATS: &[(&str, &str, bool)] = &[
    ("1080", "1080p (recommended)", false),
    ("mp4", "MP4 (H.264 + AAC, 1080p)", true),
    ("mp4-720", "MP4 (H.264 + AAC, 720p)", false),
    ("mp4-480", "MP4 (H.264 + AAC, 480p)", false),
    ("mp4-360", "MP4 (H.264 + AAC, 360p)", false),
    ("best", "Best available (up to 4K, large files)", true),
    ("720", "Up to 720p", false),
    ("480", "Up to 480p", false),
    ("audio", "Audio only", true),
];

/// Audio bitrate caps for custom downloads: (max kbps, label). `0` = best available.
pub const AUDIO_QUALITIES: &[(u32, &str)] = &[
    (0, "Best"),
    (160, "High (160 kbps)"),
    (128, "Medium (128 kbps)"),
    (64, "Low (64 kbps)"),
];

struct FormatSpec<'a> {
    base: &'a str,
    audio_kbps: Option<u32>,
    audio_langs: Vec<&'a str>,
}

fn clean_lang_tag(lang: &str) -> String {
    lang.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

fn parse_format_spec(format: &str) -> FormatSpec<'_> {
    let (head, langs_part) = match format.split_once("+lang=") {
        Some((h, l)) => (h, Some(l)),
        None => (format, None),
    };
    let (base, audio_kbps) = match head.split_once('@') {
        Some((b, kbps)) => (b, kbps.parse::<u32>().ok().filter(|&k| k > 0)),
        None => (head, None),
    };
    let audio_langs = langs_part
        .map(|l| l.split(',').map(str::trim).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    FormatSpec { base, audio_kbps, audio_langs }
}

fn is_audio_format(format: &str) -> bool {
    parse_format_spec(format).base == "audio"
}

fn has_multi_audio(format: &str) -> bool {
    let spec = parse_format_spec(format);
    spec.base != "audio" && spec.audio_langs.len() > 1
}

/// Builds a download format identifier combining video quality (or audio-only),
/// an optional audio bitrate cap in kbps (`0` = best available), and optional
/// audio track language codes.
pub fn custom_format_with_langs(video: &str, audio_only: bool, audio_kbps: u32, audio_langs: &[String]) -> String {
    let base = if audio_only { "audio" } else { video };
    let mut out = if audio_kbps == 0 {
        base.to_string()
    } else {
        format!("{base}@{audio_kbps}")
    };
    let langs: Vec<String> = audio_langs
        .iter()
        .map(|l| clean_lang_tag(l))
        .filter(|l| !l.is_empty())
        .collect();
    if !langs.is_empty() {
        out.push_str("+lang=");
        out.push_str(&langs.join(","));
    }
    out
}

/// Human-readable label for a job's `format` identifier on the Downloads page.
pub fn format_display(format: &str) -> String {
    let spec = parse_format_spec(format);
    let main = if !spec.base.is_empty() && spec.base.chars().all(|c| c.is_ascii_digit()) {
        format!("{}p", spec.base)
    } else {
        spec.base.to_string()
    };
    let mut parts = vec![main];
    if let Some(kbps) = spec.audio_kbps {
        parts.push(format!("{kbps} kbps"));
    }
    if !spec.audio_langs.is_empty() {
        parts.push(spec.audio_langs.join(", "));
    }
    parts.join(" · ")
}

/// Where a video stands in the download list: `Some(true)` once a finished
/// download is recorded, `Some(false)` while one is queued or running.
/// Avoids synchronous disk I/O during UI render passes (`PF-03`).
pub fn video_state(id: &str, cx: &App) -> Option<bool> {
    let d = cx.try_global::<Downloads>()?;
    let jobs = d.jobs.lock();
    let mut state = None;
    for j in jobs.iter().filter(|j| j.video.id == id && !TRANSCRIPTS.iter().any(|(f, _)| *f == j.format)) {
        match &j.status {
            JobStatus::Done(_) => return Some(true),
            JobStatus::Queued | JobStatus::Running => state = Some(false),
            _ => {}
        }
    }
    state
}

/// Starts several downloads, asking for the folder at most once.
pub fn start_many(videos: Vec<VideoItem>, cx: &mut App) {
    if videos.is_empty() {
        return;
    }
    if !store::settings_snapshot().download_dir_chosen {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(translate("Save downloads here").into()) });
        cx.spawn(async move |cx| {
            let picked = rx.await.ok().and_then(|r| r.ok()).flatten().and_then(|p| p.into_iter().next());
            cx.update(|cx| match picked {
                Some(dir) => {
                    store::update_settings(|s| {
                        s.download_dir = dir.to_string_lossy().into_owned();
                        s.download_dir_chosen = true;
                    });
                    start_many(videos, cx);
                }
                None => toast(cx, translate("Download cancelled")),
            });
        })
        .detach();
        return;
    }
    let n = videos.len();
    for v in videos {
        start(v, None, cx);
    }
    if n > 1 {
        toast(cx, tf!("Downloading {0} videos", n));
    }
}

pub fn start(video: VideoItem, format: Option<String>, cx: &mut App) {
    start_with_track(video, format, None, cx);
}

/// Starts a video/audio download (with optional one or more audio tracks) and
/// any selected `.srt` subtitle tracks, asking for the download folder at most once.
pub(crate) fn start_with_options(
    video: VideoItem,
    video_format: String,
    audio_only: bool,
    audio_kbps: u32,
    audio_langs: Vec<String>,
    subtitles: Vec<CaptionTrack>,
    cx: &mut App,
) {
    if !store::settings_snapshot().download_dir_chosen {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(translate("Save downloads here").into()),
        });
        cx.spawn(async move |cx| {
            let picked = rx.await.ok().and_then(|r| r.ok()).flatten().and_then(|p| p.into_iter().next());
            cx.update(|cx| match picked {
                Some(dir) => {
                    store::update_settings(|s| {
                        s.download_dir = dir.to_string_lossy().into_owned();
                        s.download_dir_chosen = true;
                    });
                    start_with_options(video, video_format, audio_only, audio_kbps, audio_langs, subtitles, cx);
                }
                None => toast(cx, translate("Download cancelled")),
            });
        })
        .detach();
        return;
    }
    if audio_only && audio_langs.len() > 1 {
        // Save each selected language as its own audio file so they play everywhere without overwriting.
        for lang in audio_langs {
            let fmt = custom_format_with_langs(&video_format, true, audio_kbps, &[lang]);
            start(video.clone(), Some(fmt), cx);
        }
    } else {
        let fmt = custom_format_with_langs(&video_format, audio_only, audio_kbps, &audio_langs);
        start(video.clone(), Some(fmt), cx);
    }
    for track in subtitles {
        start_with_track(video.clone(), Some("srt".into()), Some(track), cx);
    }
}

pub(crate) fn start_with_track(video: VideoItem, format: Option<String>, track: Option<CaptionTrack>, cx: &mut App) {
    // First download: ask where to save (once), like a browser does.
    if !store::settings_snapshot().download_dir_chosen {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(translate("Save downloads here").into()),
        });
        cx.spawn(async move |cx| {
            let picked = rx.await.ok().and_then(|r| r.ok()).flatten().and_then(|p| p.into_iter().next());
            cx.update(|cx| match picked {
                Some(dir) => {
                    store::update_settings(|s| {
                        s.download_dir = dir.to_string_lossy().into_owned();
                        s.download_dir_chosen = true;
                    });
                    start_with_track(video, format, track, cx);
                }
                None => toast(cx, translate("Download cancelled")),
            });
        })
        .detach();
        return;
    }
    let fmt = format.unwrap_or_else(|| store::settings_snapshot().download_format.clone());
    // without yt-dlp only 360p (one combined stream) or audio can be saved
    let transcript = TRANSCRIPTS.iter().any(|(format, _)| *format == fmt);
    if !transcript && !is_audio_format(&fmt) && fmt != "single" && streams::ytdlp_path().is_none() {
        if YTDLP_FETCHING.load(Ordering::SeqCst) {
            PENDING.lock().push((video, Some(fmt)));
            return;
        }
        let v2 = video.clone();
        crate::ui::toast_with_actions(
            cx,
            translate("Higher quality downloads use yt-dlp"),
            vec![
                (
                    tf!("Get yt-dlp ({0})", YTDLP_SIZE).into(),
                    Arc::new(move |_, cx: &mut App| {
                        PENDING.lock().push((video.clone(), Some(fmt.clone())));
                        fetch_ytdlp(cx);
                    }),
                ),
                (translate("Download 360p").into(), Arc::new(move |_, cx: &mut App| start(v2.clone(), Some("single".into()), cx))),
            ],
        );
        return;
    }
    // separate video + audio streams need FFmpeg to be joined into one file
    if !transcript && !is_audio_format(&fmt) && fmt != "single" && streams::ytdlp_path().is_some() && ffmpeg_path().is_none() {
        if FFMPEG_FETCHING.load(Ordering::SeqCst) {
            // queued behind the FFmpeg download
            PENDING.lock().push((video, Some(fmt)));
            return;
        }
        let v2 = video.clone();
        crate::ui::toast_with_actions(
            cx,
            translate("Videos above 360p need FFmpeg to join video and audio"),
            vec![
                (
                    tf!("Get FFmpeg ({0})", FFMPEG_SIZE).into(),
                    Arc::new(move |_, cx: &mut App| {
                        PENDING.lock().push((video.clone(), Some(fmt.clone())));
                        fetch_ffmpeg(cx);
                    }),
                ),
                (translate("Download 360p").into(), Arc::new(move |_, cx: &mut App| start(v2.clone(), Some("single".into()), cx))),
            ],
        );
        return;
    }
    let d = cx.default_global::<Downloads>();
    d.next += 1;
    let job = Job {
        id: d.next,
        video: video.clone(),
        format: fmt,
        status: JobStatus::Queued,
        progress: 0.0,
        detail: String::new(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let jobs = d.jobs.clone();
    jobs.lock().push(job.clone());
    toast(cx, tf!("Downloading “{0}”", video.title));
    let jid = job.id;
    let cancel = job.cancel.clone();
    let jobs2 = jobs.clone();
    let (saved, completion) = futures::channel::oneshot::channel();
    if let Some(track) = &track {
        let name = transcript::display_name(track).to_owned();
        let srt = job.format == "srt";
        cx.spawn(async move |cx| {
            if completion.await.is_ok() {
                cx.update(|cx| toast(cx, if srt { tf!("Subtitles saved · {0}", name) } else { tf!("Transcript saved · {0}", name) }));
            }
        }).detach();
    }
    std::thread::spawn(move || {
        let update = |f: &dyn Fn(&mut Job)| {
            if let Some(j) = jobs2.lock().iter_mut().find(|j| j.id == jid) {
                f(j);
            }
        };
        // at most 3 downloads at a time; the rest wait their turn
        loop {
            if cancel.load(Ordering::SeqCst) {
                update(&|j| j.status = JobStatus::Cancelled);
                return;
            }
            let running = jobs2.lock().iter().filter(|j| j.status == JobStatus::Running).count();
            if running < 3 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        update(&|j| j.status = JobStatus::Running);
        let res = run_job(&job, track.as_ref(), &cancel, &|p, detail| {
            update(&|j| {
                j.progress = p;
                j.detail = detail.to_string();
            })
        })
        .map(|path| resolve_output(&path, &job.video.id).unwrap_or(path));
        match res {
            Ok(path) => {
                update(&|j| {
                    j.status = JobStatus::Done(path.clone());
                    j.progress = 1.0;
                });
                let _ = saved.send(());
            }
            Err(e) if cancel.load(Ordering::SeqCst) => {
                let _ = e;
                update(&|j| j.status = JobStatus::Cancelled)
            }
            Err(e) => update(&|j| j.status = JobStatus::Failed(e.to_string())),
        }
    });
    ensure_ticking(cx);
}

fn ensure_ticking(cx: &mut App) {
    if cx.default_global::<Downloads>().ticking {
        return;
    }
    cx.default_global::<Downloads>().ticking = true;
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
            let active = cx
                .update(|cx| {
                    cx.refresh_windows();
                    let d = cx.default_global::<Downloads>();
                    let active = d.jobs.lock().iter().any(|j| matches!(j.status, JobStatus::Queued | JobStatus::Running));
                    if !active {
                        d.ticking = false;
                    }
                    if !active {
                        save_history(cx);
                    }
                    active
                });
            if !active {
                break;
            }
        }
    })
    .detach();
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) || c.is_control() { '_' } else { c })
        .collect::<String>()
        .trim()
        .chars()
        .take(150)
        .collect()
}

/// The user's file name template filled in for a video, or None for the default name.
fn custom_name(video: &crate::api::types::VideoItem, template: &str) -> Option<String> {
    if template.trim().is_empty() {
        return None;
    }
    let name = template
        .replace("{title}", &video.title)
        .replace("{channel}", &video.channel_name)
        .replace("{id}", &video.id);
    let name = sanitize(&name).trim_end_matches('.').trim().to_string();
    (!name.is_empty()).then_some(name)
}

fn audio_lang_selector(lang: &str, audio_kbps: Option<u32>, mp4: bool) -> String {
    let l = clean_lang_tag(lang);
    if mp4 {
        match audio_kbps {
            Some(k) => format!(
                "(ba[abr<={k}][acodec^=mp4a][ext=m4a][language={l}]/ba[abr<={k}][acodec^=mp4a][ext=m4a][language^={l}-]/ba[acodec^=mp4a][ext=m4a][language={l}]/ba[acodec^=mp4a][ext=m4a][language^={l}-]/ba[language={l}]/ba[language^={l}-])"
            ),
            None => format!(
                "(ba[acodec^=mp4a][ext=m4a][language={l}]/ba[acodec^=mp4a][ext=m4a][language^={l}-]/ba[language={l}]/ba[language^={l}-])"
            ),
        }
    } else {
        match audio_kbps {
            Some(k) => format!("(ba[abr<={k}][language={l}]/ba[abr<={k}][language^={l}-]/ba[language={l}]/ba[language^={l}-])"),
            None => format!("(ba[language={l}]/ba[language^={l}-])"),
        }
    }
}

/// yt-dlp's format selector for a download format.
fn ytdlp_format(format: &str) -> String {
    let spec = parse_format_spec(format);
    let fallback = match spec.base {
        "audio" => match spec.audio_kbps {
            Some(k) => format!("bestaudio[abr<={k}][ext=m4a]/bestaudio[abr<={k}]/bestaudio[ext=m4a]/bestaudio"),
            None => "bestaudio[ext=m4a]/bestaudio".to_string(),
        },
        // one file with video and audio (no FFmpeg needed)
        "single" => return "b".to_string(),
        // H.264 + AAC in an MP4 file, which TVs and older players can open (#301).
        // Both fallbacks keep the promise: the first prefers the right codecs in
        // an MP4 container, the second takes a muxed MP4 instead of VP9/AV1.
        "mp4" => mp4_format(1080, spec.audio_kbps),
        // the smaller MP4 choices, "mp4-720" and so on (#434)
        f if f.starts_with("mp4-") => mp4_format(f[4..].parse().unwrap_or(1080), spec.audio_kbps),
        "best" => match spec.audio_kbps {
            Some(k) => format!("bv*+ba[abr<={k}]/bv*+ba/b"),
            None => "bv*+ba/b".to_string(),
        },
        h => match spec.audio_kbps {
            Some(k) => format!("bv*[height<={h}]+ba[abr<={k}]/bv*[height<={h}]+ba/b[height<={h}]/b"),
            None => format!("bv*[height<={h}]+ba/b[height<={h}]/b"),
        },
    };
    if spec.audio_langs.is_empty() {
        return fallback;
    }
    if spec.base == "audio" {
        let l = clean_lang_tag(spec.audio_langs[0]);
        return match spec.audio_kbps {
            Some(k) => format!(
                "bestaudio[abr<={k}][ext=m4a][language={l}]/bestaudio[abr<={k}][ext=m4a][language^={l}-]/bestaudio[abr<={k}][language={l}]/bestaudio[abr<={k}][language^={l}-]/bestaudio[ext=m4a][language={l}]/bestaudio[language={l}]/{fallback}"
            ),
            None => format!(
                "bestaudio[ext=m4a][language={l}]/bestaudio[ext=m4a][language^={l}-]/bestaudio[language={l}]/bestaudio[language^={l}-]/{fallback}"
            ),
        };
    }
    let is_mp4 = spec.base == "mp4" || spec.base.starts_with("mp4-");
    let video_part = match spec.base {
        "best" => "bv*".to_string(),
        "mp4" => "bv*[height<=1080][vcodec^=avc1][ext=mp4]".to_string(),
        f if f.starts_with("mp4-") => {
            let h: u16 = f[4..].parse().unwrap_or(1080);
            format!("bv*[height<={h}][vcodec^=avc1][ext=mp4]")
        }
        h => format!("bv*[height<={h}]"),
    };
    let audio_chain = spec
        .audio_langs
        .iter()
        .map(|l| audio_lang_selector(l, spec.audio_kbps, is_mp4))
        .collect::<Vec<_>>()
        .join("+");
    format!("{video_part}+{audio_chain}/{fallback}")
}

/// The MP4 format selector capped at `height` (and optional audio bitrate cap), see [`ytdlp_format`].
fn mp4_format(height: u16, audio_kbps: Option<u32>) -> String {
    match audio_kbps {
        Some(k) => format!(
            "bv*[height<={height}][vcodec^=avc1][ext=mp4]+ba[abr<={k}][acodec^=mp4a][ext=m4a]/bv*[height<={height}][vcodec^=avc1][ext=mp4]+ba[acodec^=mp4a][ext=m4a]/b[height<={height}][ext=mp4]"
        ),
        None => format!("bv*[height<={height}][vcodec^=avc1][ext=mp4]+ba[acodec^=mp4a][ext=m4a]/b[height<={height}][ext=mp4]"),
    }
}

/// Downloads a video into `dir` using the given quality format (`"360"`, `"720"`, `"1080"`,
/// `"best"`, etc.). Shared by the dedicated Offline library (`crate::offline`) so it reuses
/// yt-dlp + iOS/Android + native fallback without coupling to the user's Downloads list.
pub(crate) fn download_media_to_dir(
    video: &VideoItem,
    format: &str,
    dir: &std::path::Path,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32, &str),
) -> anyhow::Result<String> {
    let s = store::settings_snapshot();
    std::fs::create_dir_all(dir)?;
    let job = Job {
        id: 0,
        video: video.clone(),
        format: format.to_string(),
        status: JobStatus::Running,
        progress: 0.0,
        detail: String::new(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let url = format!("https://www.youtube.com/watch?v={}", video.id);
    let path = if let Some(bin) = streams::ytdlp_path() {
        let fmt = ytdlp_format(format);
        let res = ytdlp_download(&bin, dir, &url, &fmt, &job, &s, None, None, cancel, progress);
        match res {
            Err(e) if (streams::needs_sign_in(&e.to_string()) || e.to_string().contains("bot check")) && !cancel.load(Ordering::SeqCst) => {
                match crate::api::web::write_cookies_file() {
                    Some(cookies) => {
                        progress(0.0, translate("Retrying…"));
                        let res = ytdlp_download(&bin, dir, &url, &fmt, &job, &s, None, Some(&cookies), cancel, progress);
                        let _ = std::fs::remove_file(&cookies);
                        res
                    }
                    None => Err(e),
                }
            }
            other => other,
        }?
    } else {
        native_download(&job, dir, None, cancel, progress)?
    };
    Ok(resolve_output(&path, &video.id).unwrap_or(path))
}

fn run_job(job: &Job, track: Option<&CaptionTrack>, cancel: &AtomicBool, progress: &dyn Fn(f32, &str)) -> anyhow::Result<String> {
    let s = store::settings_snapshot();
    // yt-dlp reads % in the output name as a template
    let spec = parse_format_spec(&job.format);
    let audio_lang_suffix = (spec.base == "audio" && spec.audio_langs.len() == 1).then(|| clean_lang_tag(spec.audio_langs[0]));
    let custom = custom_name(&job.video, &s.download_name).map(|n| match &audio_lang_suffix {
        Some(l) => format!("{n} [{l}]"),
        None => n,
    });
    let ytdlp_name = match (&custom, &audio_lang_suffix) {
        (Some(n), _) => Some(n.replace('%', "%%")),
        (None, Some(l)) => Some(format!("{} [{}] [{l}]", sanitize(&job.video.title).trim_end_matches('.').replace('%', "%%"), job.video.id)),
        (None, None) => None,
    };
    let dir = std::path::PathBuf::from(if s.download_dir.is_empty() { ".".into() } else { s.download_dir.clone() });
    std::fs::create_dir_all(&dir)?;
    if TRANSCRIPTS.iter().any(|(format, _)| *format == job.format) {
        return transcript::export(job, &dir, track, cancel);
    }
    let url = format!("https://www.youtube.com/watch?v={}", job.video.id);
    if let Some(bin) = streams::ytdlp_path() {
        let fmt = ytdlp_format(&job.format);
        let res = ytdlp_download(&bin, &dir, &url, &fmt, job, &s, ytdlp_name.as_deref(), None, cancel, progress);
        return match res {
            // YouTube wants a signed-in viewer: retry with the browser sign-in's
            // cookies, the way playback does (#260)
            Err(e) if (streams::needs_sign_in(&e.to_string()) || e.to_string().contains("bot check")) && !cancel.load(Ordering::SeqCst) => match crate::api::web::write_cookies_file() {
                Some(cookies) => {
                    progress(0.0, translate("Retrying…"));
                    let res = ytdlp_download(&bin, &dir, &url, &fmt, job, &s, ytdlp_name.as_deref(), Some(&cookies), cancel, progress);
                    let _ = std::fs::remove_file(&cookies);
                    res
                }
                None => Err(e),
            },
            other => other,
        };
    }
    native_download(job, &dir, custom.as_deref(), cancel, progress)
}

/// One download through yt-dlp, with the fallbacks for refused stream URLs and
/// videos made for kids.
#[allow(clippy::too_many_arguments)]
fn ytdlp_download(bin: &str, dir: &std::path::Path, url: &str, fmt: &str, job: &Job, s: &store::Settings, ytdlp_name: Option<&str>, cookies: Option<&std::path::Path>, cancel: &AtomicBool, progress: &dyn Fn(f32, &str)) -> anyhow::Result<String> {
        // The MP4 options ("mp4", "mp4-720"…) promise a plain MP4 even when yt-dlp has to merge.
        let merge_mp4 = job.format.starts_with("mp4");
        let base_extra: &[&str] = if has_multi_audio(&job.format) { &["--audio-multistreams"] } else { &[] };
        let res = match ytdlp_run(bin, dir, url, fmt, s, base_extra, merge_mp4, ytdlp_name, cookies, cancel, progress) {
            Err(e) if e.to_string().contains("403") && !cancel.load(Ordering::SeqCst) => {
                // a stream URL was refused: retry preferring the HLS formats, which don't need a PO token
                progress(0.0, translate("Retrying…"));
                let hls = format!("{}/{}", fmt.replace("bv*", "bv*[protocol^=m3u8]"), fmt);
                ytdlp_run(bin, dir, url, &hls, s, base_extra, merge_mp4, ytdlp_name, cookies, cancel, progress)
            }
            other => other,
        };
        match res {
            Err(e) if retry_with_ios(&e.to_string()) && !cancel.load(Ordering::SeqCst) => {
                // videos made for kids are refused to yt-dlp's default clients;
                // the iOS client still serves them (its HLS formats need no PO token)
                progress(0.0, translate("Retrying…"));
                let mut ios_extra = base_extra.to_vec();
                ios_extra.extend(["--extractor-args", YTDLP_IOS]);
                match ytdlp_run(bin, dir, url, fmt, s, &ios_extra, merge_mp4, ytdlp_name, cookies, cancel, progress) {
                    Err(e2) if e2.to_string() == "cancelled" => Err(e2),
                    Err(_) if !cancel.load(Ordering::SeqCst) => {
                        // yt-dlp found no formats either: download the HLS manifest the
                        // app itself plays these videos from
                        match streams::ios_hls_manifest(&job.video.id) {
                            Ok(manifest) => {
                                let fmt = if job.format == "single" { "bv*+ba/b".to_string() } else { fmt.to_string() };
                                let name = ytdlp_name.map(str::to_string).unwrap_or_else(|| format!("{} [{}]", sanitize(&job.video.title).trim_end_matches('.').replace('%', "%%"), job.video.id));
                                ytdlp_run(bin, dir, &manifest, &fmt, s, base_extra, merge_mp4, Some(&name), cookies, cancel, progress)
                                    .map_err(|e3| if e3.to_string() == "cancelled" { e3 } else { e })
                            }
                            Err(_) => Err(e),
                        }
                    }
                    other => other,
                }
            }
            other => other,
        }
}

/// yt-dlp extractor arguments for the iOS client, including the formats yt-dlp
/// would otherwise hold back for lack of a PO token.
// the Android client is the one still served videos made for kids (360p), see streams::android
pub const YTDLP_IOS: &str = "youtube:player_client=ios,android;formats=missing_pot";

/// Whether a failed yt-dlp run is worth retrying through the iOS client.
pub fn retry_with_ios(err: &str) -> bool {
    let e = err.to_lowercase();
    !e.contains("cancelled") && (e.contains("not available") || e.contains("unavailable") || e.contains("requested format") || e.contains("reloaded"))
}

/// `name`: the file name without extension, when the URL isn't a YouTube page
/// (yt-dlp would otherwise name the file after the manifest).
#[allow(clippy::too_many_arguments)]
fn ytdlp_run(bin: &str, dir: &std::path::Path, url: &str, fmt: &str, s: &store::Settings, extra: &[&str], merge_mp4: bool, name: Option<&str>, cookies: Option<&std::path::Path>, cancel: &AtomicBool, progress: &dyn Fn(f32, &str)) -> anyhow::Result<String> {
    {
        let mut cmd = Command::new(bin);
        cmd.args(extra);
        if merge_mp4 {
            cmd.args(["--merge-output-format", "mp4"]);
        }
        if let Some(c) = cookies {
            cmd.arg("--cookies").arg(c);
        }
        cmd.args(crate::api::jsc::ytdlp_runtime_args());
        // yt-dlp writes in the console code page otherwise, and its error text was lost (#260)
        cmd.env("PYTHONIOENCODING", "utf-8");
        if let Some(p) = crate::store::proxy_setting() {
            cmd.arg("--proxy").arg(p);
        }
        if let Some(ff) = ffmpeg_path().filter(|f| f != "ffmpeg") {
            cmd.arg("--ffmpeg-location").arg(ff);
        }
        // "Use IPv4 only", or the other family after a bot check passed by switching
        if let Some(flag) = crate::api::http::ytdlp_family_arg() {
            cmd.arg(flag);
        }
        // --print makes yt-dlp quiet, so progress is asked for explicitly in a fixed format.
        // Fragments and chunks download in parallel, which is much faster than one stream.
        cmd.args(["--newline", "--no-warnings", "--no-playlist", "--progress", "--progress-delta", "0.4"])
            .args(["--progress-template", "download:[dl] %(progress._percent_str)s|%(progress._speed_str)s|%(progress._eta_str)s"])
            .args(["-N", "8", "--http-chunk-size", "10M", "-f", fmt, "-o"])
            .arg(match name {
                Some(n) => dir.join(format!("{n}.%(ext)s")),
                None => dir.join("%(title).150B [%(id)s].%(ext)s"),
            })
            .args(["--print", "after_move:filepath"])
            .arg(url)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if s.sponsorblock && ffmpeg_path().is_some() {
            cmd.args(["--sponsorblock-mark", "all"]);
        }
        hide_window(&mut cmd);
        let before_files: std::collections::HashSet<std::ffi::OsString> = std::fs::read_dir(dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .collect();
        let mut child = cmd.spawn()?;
        let pid = child.id();
        progress(0.0, translate("Getting video info…"));
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let done = AtomicBool::new(false);
        let mut final_path = String::new();
        let mut err = String::new();
        std::thread::scope(|scope| {
            // Drain stderr on its own thread so a chatty yt-dlp can't block on a full pipe.
            let err_handle = scope.spawn(move || {
                let mut b = Vec::new();
                let _ = std::io::Read::read_to_end(&mut BufReader::new(stderr), &mut b);
                String::from_utf8_lossy(&b).into_owned()
            });
            // Watch the cancel flag independently of stdout so cancellation kills the entire
            // process tree immediately (including PyInstaller's inner yt-dlp.exe & ffmpeg.exe
            // on Windows) even while blocked in metadata fetch or muxing (#635).
            let done_ref = &done;
            scope.spawn(move || {
                while !done_ref.load(Ordering::SeqCst) {
                    if cancel.load(Ordering::SeqCst) {
                        kill_process_tree(pid);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(80));
                }
            });
            // video and audio arrive one after the other: weight them 90 / 10
            let (mut phase, mut last_pct) = (0u32, 0.0f32);
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if cancel.load(Ordering::SeqCst) {
                    continue;
                }
                if let Some(rest) = line.strip_prefix("[dl]") {
                    let mut parts = rest.trim().split('|');
                    let pct = parts.next().and_then(|p| p.trim().trim_end_matches('%').parse::<f32>().ok()).unwrap_or(0.0);
                    let speed = parts.next().unwrap_or("").trim();
                    let eta = parts.next().unwrap_or("").trim();
                    if pct + 20.0 < last_pct {
                        phase += 1;
                    }
                    last_pct = pct;
                    let overall = if phase == 0 { pct / 100.0 * 0.9 } else { 0.9 + pct / 100.0 * 0.1 };
                    let what = if phase == 0 { "" } else { translate("Audio, ") };
                    let detail = if pct >= 100.0 {
                        translate("Finishing…").to_string()
                    } else {
                        tf!("{0}{1}%, {2}, {3} left", what, format_args!("{:.0}", pct), speed, eta)
                    };
                    progress(overall.min(0.99), &detail);
                } else if !line.starts_with('[') && !line.trim().is_empty() {
                    final_path = line.trim().to_string();
                }
            }
            done.store(true, Ordering::SeqCst);
            err = err_handle.join().unwrap_or_default();
        });
        let status = child.wait()?;
        if cancel.load(Ordering::SeqCst) {
            cleanup_ytdlp_partials(dir, &before_files, &final_path);
            anyhow::bail!("cancelled");
        }
        if !status.success() {
            let last = err.lines().rev().find(|l| l.contains("ERROR")).or(err.lines().last()).unwrap_or("yt-dlp failed").to_string();
            if last.contains("confirm you") && last.contains("bot") {
                anyhow::bail!("YouTube asked for a bot check. Turn on \"Use IPv4 only\" in Settings → Network, or update yt-dlp.");
            }
            anyhow::bail!("{}", last.trim_start_matches("ERROR: ").trim());
        }
        Ok(if final_path.is_empty() { dir.to_string_lossy().into_owned() } else { final_path })
    }
}

/// Terminates a spawned tool and its child processes (e.g. PyInstaller's inner yt-dlp.exe
/// and ffmpeg.exe on Windows, or child processes on Unix).
fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/F", "/T", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_window(&mut cmd);
        let _ = cmd.status();
    }
    #[cfg(unix)]
    {
        let pid_str = pid.to_string();
        let _ = Command::new("pkill")
            .args(["-KILL", "-P", &pid_str])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = Command::new("kill")
            .args(["-KILL", &pid_str])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Removes partial/temporary files created by a cancelled yt-dlp run (`.part`, `.ytdl`,
/// `.part-Frag*`, `.temp.*`, intermediate stream files).
fn cleanup_ytdlp_partials(dir: &std::path::Path, before_files: &std::collections::HashSet<std::ffi::OsString>, final_path: &str) {
    let is_partial = |name: &str| {
        let low = name.to_ascii_lowercase();
        low.ends_with(".part")
            || low.ends_with(".ytdl")
            || low.ends_with(".tmp")
            || low.contains(".part-frag")
            || low.contains(".temp.")
            || low.contains(".f") && (low.ends_with(".mp4") || low.ends_with(".webm") || low.ends_with(".m4a") || low.ends_with(".mkv"))
    };
    for attempt in 0..4 {
        let mut remaining = false;
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let fname = e.file_name();
                if before_files.contains(&fname) {
                    continue;
                }
                let s = fname.to_string_lossy();
                let path = e.path();
                if is_partial(&s) || (!final_path.is_empty() && path == std::path::Path::new(final_path)) {
                    if std::fs::remove_file(&path).is_err() && path.exists() {
                        remaining = true;
                    }
                }
            }
        }
        if !remaining || attempt == 3 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
}

/// Without yt-dlp: progressive (muxed) stream or audio-only stream.
fn native_download(job: &Job, dir: &std::path::Path, name: Option<&str>, cancel: &AtomicBool, progress: &dyn Fn(f32, &str)) -> anyhow::Result<String> {
    let info = streams::get_streams(&job.video.id)?;
    let spec = parse_format_spec(&job.format);
    let wanted_lang = spec.audio_langs.first().copied();
    let (fmt, ext) = if spec.base == "audio" {
        let cap_bps = spec.audio_kbps.map(|k| k as u64 * 1000);
        let lang_matches = |a: &&crate::api::types::StreamFormat, lang: &str| {
            a.audio_lang_code.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(lang) || c.to_ascii_lowercase().starts_with(&format!("{}-", lang.to_ascii_lowercase())))
        };
        let pick = |prefer_mp4: bool, filter_lang: bool| {
            let iter = info.audio.iter().filter(|a| {
                (!prefer_mp4 || a.mime.contains("mp4"))
                    && (!filter_lang || wanted_lang.is_none_or(|l| lang_matches(a, l)))
            });
            match cap_bps {
                Some(cap) => iter
                    .clone()
                    .filter(|a| a.bitrate > 0 && a.bitrate <= cap)
                    .max_by_key(|a| a.bitrate)
                    .or_else(|| iter.min_by_key(|a| a.bitrate)),
                None => iter.max_by_key(|a| a.bitrate),
            }
        };
        let a = pick(true, true)
            .or_else(|| pick(false, true))
            .or_else(|| pick(true, false))
            .or_else(|| pick(false, false))
            .or(info.audio.first())
            .ok_or_else(|| anyhow::anyhow!("no audio stream"))?;
        (a.clone(), if a.mime.contains("mp4") { "m4a" } else { "webm" })
    } else {
        let m = info.muxed.iter().max_by_key(|m| m.height).ok_or_else(|| anyhow::anyhow!("no combined stream (install yt-dlp for high quality downloads)"))?;
        (m.clone(), "mp4")
    };
    let stem = name.map(str::to_string).unwrap_or_else(|| match (spec.base == "audio", wanted_lang) {
        (true, Some(l)) => format!("{} [{}] [{l}]", sanitize(&info.title), job.video.id),
        _ => format!("{} [{}]", sanitize(&info.title), job.video.id),
    });
    let path = dir.join(format!("{stem}.{ext}"));
    let mut f = std::fs::File::create(&path)?;
    let dl_res = crate::api::http::download_to(&fmt.url, &mut f, |done, total| {
        let p = total.map(|t| done as f32 / t as f32).unwrap_or(0.0);
        progress(p, &format!("{:.1} MB", done as f64 / 1e6));
        !cancel.load(Ordering::SeqCst)
    });
    drop(f);
    if dl_res.is_err() || cancel.load(Ordering::SeqCst) {
        let _ = std::fs::remove_file(&path);
    }
    dl_res?;
    Ok(path.to_string_lossy().into_owned())
}

pub fn cancel(id: u64, cx: &mut App) {
    if let Some(j) = cx.default_global::<Downloads>().jobs.lock().iter().find(|j| j.id == id) {
        j.cancel.store(true, Ordering::SeqCst);
    }
}

pub fn open_external(id: &str, cx: &mut App) {
    open_external_at(id, 0.0, cx)
}

pub fn open_external_at(id: &str, time: f64, cx: &mut App) {
    let custom = store::settings_snapshot().external_player.trim().to_string();
    let id = id.to_string();
    toast(cx, translate("Opening in your video player…"));
    cx.spawn(async move |cx| {
        let res = crate::ui::blocking(move || launch_external(&id, time, &custom)).await;
        cx.update(|cx| match res {
            Ok(name) => toast(cx, tf!("Playing in {0}. Keep Stream Tube open while it plays", name)),
            Err(e) => toast(cx, tf!("Couldn't open a video player: {0}", e)),
        });
    })
    .detach();
}

/// An external media player detected on this system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedPlayer {
    pub name: &'static str,
    /// Path to executable, or `"flatpak:<app_id>"` for Flatpak apps on Linux.
    pub command: String,
}

/// Lists all supported external media players currently installed on this system,
/// ordered by preference (VLC / mpv first, deduplicated by player name and path).
pub fn detect_players() -> Vec<DetectedPlayer> {
    let on_path = |exe: &str| -> Option<String> {
        let name = if cfg!(windows) { format!("{exe}.exe") } else { exe.to_string() };
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|d| d.join(&name))
            .find(|p| p.is_file())
            .map(|p| p.to_string_lossy().into_owned())
    };
    let mut found: Vec<DetectedPlayer> = Vec::new();
    let mut push_unique = |name: &'static str, command: String| {
        let dup_name = found.iter().any(|p| p.name == name);
        let dup_cmd = found.iter().any(|p| {
            if cfg!(windows) {
                p.command.eq_ignore_ascii_case(&command)
            } else {
                p.command == command
            }
        });
        if !dup_name && !dup_cmd {
            found.push(DetectedPlayer { name, command });
        }
    };

    #[cfg(windows)]
    {
        let roots: Vec<std::path::PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
            .iter()
            .filter_map(std::env::var_os)
            .map(std::path::PathBuf::from)
            .collect();
        let local = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
        let scoop = std::env::var_os("USERPROFILE")
            .map(|u| std::path::PathBuf::from(u).join("scoop").join("apps"));

        let check_roots = |rel: &[&str]| -> Option<String> {
            for r in &roots {
                let mut p = r.clone();
                for seg in rel {
                    p.push(seg);
                }
                if p.is_file() {
                    return Some(p.to_string_lossy().into_owned());
                }
            }
            None
        };
        let check_base = |base: &Option<std::path::PathBuf>, rel: &[&str]| -> Option<String> {
            let mut p = base.clone()?;
            for seg in rel {
                p.push(seg);
            }
            p.is_file().then(|| p.to_string_lossy().into_owned())
        };

        // VLC
        if let Some(p) = check_roots(&["VideoLAN", "VLC", "vlc.exe"]).or_else(|| on_path("vlc")) {
            push_unique("VLC", p);
        }
        // mpv
        if let Some(p) = check_base(&local, &["Programs", "mpv", "mpv.exe"])
            .or_else(|| check_roots(&["mpv", "mpv.exe"]))
            .or_else(|| check_base(&scoop, &["mpv", "current", "mpv.exe"]))
            .or_else(|| on_path("mpv"))
        {
            push_unique("mpv", p);
        }
        // mpv.net
        if let Some(p) = check_base(&local, &["Programs", "mpv.net", "mpvnet.exe"])
            .or_else(|| check_roots(&["mpv.net", "mpvnet.exe"]))
            .or_else(|| check_base(&scoop, &["mpv.net", "current", "mpvnet.exe"]))
            .or_else(|| on_path("mpvnet"))
        {
            push_unique("mpv.net", p);
        }
        // PotPlayer
        if let Some(p) = check_roots(&["DAUM", "PotPlayer", "PotPlayerMini64.exe"])
            .or_else(|| check_roots(&["DAUM", "PotPlayer", "PotPlayerMini.exe"]))
            .or_else(|| check_roots(&["DAUM", "PotPlayer", "PotPlayer64.exe"]))
            .or_else(|| check_roots(&["DAUM", "PotPlayer", "PotPlayer.exe"]))
            .or_else(|| on_path("PotPlayerMini64"))
            .or_else(|| on_path("PotPlayerMini"))
        {
            push_unique("PotPlayer", p);
        }
        // MPC-HC
        if let Some(p) = check_roots(&["MPC-HC", "mpc-hc64.exe"])
            .or_else(|| check_roots(&["MPC-HC", "mpc-hc.exe"]))
            .or_else(|| check_roots(&["K-Lite Codec Pack", "MPC-HC64", "mpc-hc64.exe"]))
            .or_else(|| check_roots(&["K-Lite Codec Pack", "MPC-HC", "mpc-hc.exe"]))
            .or_else(|| on_path("mpc-hc64"))
            .or_else(|| on_path("mpc-hc"))
        {
            push_unique("MPC-HC", p);
        }
        // MPC-BE
        if let Some(p) = check_roots(&["MPC-BE x64", "mpc-be64.exe"])
            .or_else(|| check_roots(&["MPC-BE", "mpc-be.exe"]))
            .or_else(|| on_path("mpc-be64"))
            .or_else(|| on_path("mpc-be"))
        {
            push_unique("MPC-BE", p);
        }
        // SMPlayer
        if let Some(p) = check_roots(&["SMPlayer", "smplayer.exe"]).or_else(|| on_path("smplayer")) {
            push_unique("SMPlayer", p);
        }
    }

    #[cfg(not(windows))]
    {
        for &(name, bin) in &[
            ("VLC", "vlc"),
            ("mpv", "mpv"),
            ("Celluloid", "celluloid"),
            ("SMPlayer", "smplayer"),
            ("Haruna", "haruna"),
            ("Totem", "totem"),
            ("Dragon Player", "dragon"),
        ] {
            if let Some(p) = on_path(bin) {
                push_unique(name, p);
            }
        }
        // Flatpak players on Linux (pure filesystem check, no subprocess spawned)
        if on_path("flatpak").is_some() {
            let user_fp = std::env::var_os("HOME")
                .map(|h| std::path::PathBuf::from(h).join(".local/share/flatpak/app"));
            let sys_fp = std::path::PathBuf::from("/var/lib/flatpak/app");
            for &(name, app_id) in &[
                ("VLC (Flatpak)", "org.videolan.VLC"),
                ("mpv (Flatpak)", "io.mpv.Mpv"),
                ("Celluloid (Flatpak)", "io.github.celluloid_player.Celluloid"),
                ("SMPlayer (Flatpak)", "info.smplayer.SMPlayer"),
                ("Haruna (Flatpak)", "org.kde.haruna"),
            ] {
                let installed = sys_fp.join(app_id).join("current").exists()
                    || user_fp.as_ref().is_some_and(|u| u.join(app_id).join("current").exists());
                if installed {
                    push_unique(name, format!("flatpak:{app_id}"));
                }
            }
        }
    }

    found
}

/// The external player "Automatic" would use: first detected player on the system.
pub fn detect_player() -> Option<(&'static str, String)> {
    detect_players().into_iter().next().map(|p| (p.name, p.command))
}

/// Sanitizes a video or channel ID for safe use as a filename stem (prevents path traversal).
pub(crate) fn safe_file_id(id: &str) -> String {
    let cleaned: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

/// Formats seconds as `HH:MM:SS` for players like PotPlayer (`/seek=`).
fn format_hms(secs: u64) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
}

/// Extracts the normalized executable stem (ignoring parent directory names).
fn external_player_stem(exe: &str) -> String {
    let trimmed = exe.trim().trim_matches('"');
    if let Some(app_id) = trimmed.strip_prefix("flatpak:") {
        return app_id.rsplit('.').next().unwrap_or(app_id).to_ascii_lowercase();
    }
    std::path::Path::new(trimmed)
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_else(|| trimmed.to_ascii_lowercase())
}

/// Builds the CLI arguments for launching an external media player.
fn build_external_args(
    exe: &str,
    video: &str,
    audio: Option<&str>,
    muxed_fallback: Option<&str>,
    start: Option<u64>,
    title: &str,
) -> Vec<String> {
    let lower = external_player_stem(exe);
    let one = match (audio, muxed_fallback) {
        (Some(_), Some(m)) => m,
        _ => video,
    };
    let mut args = Vec::new();
    if lower.contains("vlc") {
        if let Some(a) = audio {
            args.push(format!("--input-slave={a}"));
        }
        if let Some(t) = start {
            args.push(format!("--start-time={t}"));
        }
        args.push(format!("--meta-title={title}"));
        args.push("--".into());
        args.push(video.into());
    } else if lower.contains("celluloid") {
        if let Some(a) = audio {
            args.push(format!("--mpv-audio-file={a}"));
        }
        if let Some(t) = start {
            args.push(format!("--mpv-start={t}"));
        }
        args.push("--".into());
        args.push(video.into());
    } else if lower.contains("mpv") {
        if let Some(a) = audio {
            args.push(format!("--audio-file={a}"));
        }
        if let Some(t) = start {
            args.push(format!("--start={t}"));
        }
        args.push(format!("--force-media-title={title}"));
        args.push("--".into());
        args.push(video.into());
    } else if lower.contains("mpc-hc") || lower.contains("mpc-be") {
        args.push(video.into());
        if let Some(a) = audio {
            args.push("/dub".into());
            args.push(a.into());
        }
        if let Some(t) = start {
            args.push("/start".into());
            args.push((t * 1000).to_string());
        }
    } else if lower.contains("potplayer") {
        args.push(one.into());
        if let Some(t) = start {
            args.push(format!("/seek={}", format_hms(t)));
        }
    } else if lower.contains("smplayer") {
        if let Some(t) = start {
            args.push("-start".into());
            args.push(t.to_string());
        }
        args.push("-media-title".into());
        args.push(title.into());
        args.push(one.into());
    } else {
        args.push(one.into());
    }
    args
}

/// Resolves the streams and starts a player on them. The streams are served by the
/// app's local proxy (YouTube refuses the open-ended requests media players make),
/// so playback keeps working only while Stream Tube is open.
fn launch_external(id: &str, time: f64, custom: &str) -> anyhow::Result<String> {
    let info = streams::get_streams(id)?;
    let s = store::settings_snapshot();
    // H.264 + AAC plays in every player
    let (v, a) = streams::pick_formats(&info, s.default_quality, "h264", None);
    let local = |f: &crate::api::types::StreamFormat| crate::player::proxy::local_url(&f.url, f.content_length, &f.mime);
    let live = info.is_live || (info.video.is_empty() && info.muxed.is_empty());
    let hls = info.hls_url.as_deref().map(|u| crate::player::proxy::local_hls(u, s.default_quality, None));
    let (video, audio) = if live || info.hls_only {
        (hls.clone().ok_or_else(|| anyhow::anyhow!("no stream for this video"))?, None)
    } else {
        match (v, a) {
            (Some(v), a) => (local(v), a.map(local)),
            (None, Some(a)) => (local(a), None),
            _ => (info.muxed.last().map(local).ok_or_else(|| anyhow::anyhow!("no stream for this video"))?, None),
        }
    };
    // at the very end there's nothing left to play: start from the top
    let start = (time > 1.0 && (info.length_secs == 0 || time + 5.0 < info.length_secs as f64)).then_some(time as u64);
    let title = info.title.clone();

    let (name, exe) = if custom.is_empty() {
        match detect_player() {
            Some((n, p)) => (n.to_string(), p),
            None => return open_with_default(&info, start),
        }
    } else if let Some(app_id) = custom.strip_prefix("flatpak:") {
        let n = app_id.rsplit('.').next().unwrap_or(app_id).to_string();
        (n, custom.to_string())
    } else {
        let n = std::path::Path::new(custom).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| custom.to_string());
        (n, custom.to_string())
    };
    let muxed_fallback = info.muxed.last().map(local);
    if !crate::ui::is_web_url(&video)
        || audio.as_deref().is_some_and(|a| !crate::ui::is_web_url(a))
        || muxed_fallback.as_deref().is_some_and(|m| !crate::ui::is_web_url(m))
    {
        anyhow::bail!("refused non-HTTP stream URL for external player");
    }
    let args = build_external_args(&exe, &video, audio.as_deref(), muxed_fallback.as_deref(), start, &title);
    let mut cmd = if let Some(app_id) = exe.strip_prefix("flatpak:") {
        let mut c = Command::new("flatpak");
        c.arg("run").arg(app_id);
        c
    } else {
        Command::new(&exe)
    };
    cmd.args(args);
    cmd.spawn().map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
    Ok(name)
}

/// No known player installed: a playlist with one stream (video and sound
/// together), opened by whatever the system uses for playlists.
fn open_with_default(info: &crate::api::types::StreamInfo, start: Option<u64>) -> anyhow::Result<String> {
    let s = store::settings_snapshot();
    let url = if info.is_live || info.hls_only {
        info.hls_url.as_deref().map(|u| crate::player::proxy::local_hls(u, s.default_quality, None))
    } else {
        info.muxed.last().map(|m| crate::player::proxy::local_url(&m.url, m.content_length, &m.mime))
    }
    .ok_or_else(|| anyhow::anyhow!("this video has no stream a default player can open. Install VLC or mpv"))?;
    let mut m3u = format!("#EXTM3U\n#EXTINF:{},{}\n", info.length_secs, info.title.replace(['\n', '\r'], " "));
    if let Some(t) = start {
        m3u.push_str(&format!("#EXTVLCOPT:start-time={t}\n"));
    }
    m3u.push_str(&url);
    m3u.push('\n');
    // in the app's own (private) folder: a fixed name in the shared /tmp could be a
    // symlink another user planted
    let path = store::data_dir().join("streamtube-play.m3u");
    std::fs::write(&path, m3u)?;
    open::that(&path)?;
    Ok(translate("your default player").into())
}

/// Removes a finished/failed job from the list (the file stays).
pub fn remove(id: u64, cx: &mut App) {
    cx.default_global::<Downloads>().jobs.lock().retain(|j| j.id != id || matches!(j.status, JobStatus::Running | JobStatus::Queued));
    save_history(cx);
    cx.refresh_windows();
}

/// Clears every finished/failed/cancelled entry.
pub fn clear_history(cx: &mut App) {
    cx.default_global::<Downloads>().jobs.lock().retain(|j| matches!(j.status, JobStatus::Running | JobStatus::Queued));
    save_history(cx);
    cx.refresh_windows();
}

/// Deletes the downloaded file and removes the entry.
pub fn delete_file(id: u64, cx: &mut App) {
    let path = cx.default_global::<Downloads>().jobs.lock().iter().find(|j| j.id == id).and_then(|j| match &j.status {
        JobStatus::Done(p) => Some(p.clone()),
        _ => None,
    });
    if let Some(p) = path {
        match std::fs::remove_file(&p) {
            Ok(()) => toast(cx, translate("Deleted from disk")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                toast(cx, tf!("Could not delete: {0}", e));
                return;
            }
        }
    }
    remove(id, cx);
}

/// The real file for a finished download. yt-dlp reports the merged name even
/// when the merge didn't happen, and older entries may only hold the folder, so
/// fall back to the largest media file in the folder tagged with the video id.
pub fn resolve_output(path: &str, video_id: &str) -> Option<String> {
    let p = std::path::Path::new(path);
    if p.is_file() {
        return Some(path.to_string());
    }
    if matches!(p.extension().and_then(|e| e.to_str()), Some("txt" | "srt")) {
        return None; // A video with the same ID is not a missing transcript.
    }
    let dir = if p.is_dir() { p.to_path_buf() } else { p.parent()?.to_path_buf() };
    let tag = format!("[{video_id}]");
    std::fs::read_dir(&dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.contains(&tag) && !n.ends_with(".txt") && !n.ends_with(".srt") && !n.ends_with(".part") && !n.ends_with(".ytdl") && !n.ends_with(".tmp")
        })
        .filter_map(|e| Some((e.metadata().ok()?.len(), e.path())))
        .max_by_key(|(len, _)| *len)
        .map(|(_, p)| p.to_string_lossy().into_owned())
}

/// Opens a downloaded file with the system's default player.
pub fn open_file(path: &str, cx: &mut App) {
    let Some(path) = std::path::Path::new(path).is_file().then(|| path.to_string()).or_else(|| {
        // find the id from the "[id]" in the file name
        let name = std::path::Path::new(path).file_name()?.to_string_lossy().into_owned();
        let id = name.rsplit_once('[')?.1.split_once(']')?.0.to_string();
        resolve_output(path, &id)
    }) else {
        toast(cx, translate("File not found (moved or deleted)"));
        return;
    };
    // the default app is launched off the UI thread; Explorer is the most
    // reliable way to hand a file to its default app on Windows
    std::thread::spawn(move || {
        #[cfg(windows)]
        {
            let mut c = Command::new("explorer");
            c.arg(&path);
            if c.spawn().is_ok() {
                return;
            }
        }
        let _ = open::that(&path);
    });
}

/// (active jobs, overall progress 0..1 of active jobs)
pub fn summary(cx: &App) -> (usize, f32) {
    let Some(d) = cx.try_global::<Downloads>() else { return (0, 0.0) };
    let jobs = d.jobs.lock();
    let active: Vec<&Job> = jobs.iter().filter(|j| matches!(j.status, JobStatus::Queued | JobStatus::Running)).collect();
    if active.is_empty() {
        return (0, 0.0);
    }
    let p = active.iter().map(|j| j.progress).sum::<f32>() / active.len() as f32;
    (active.len(), p)
}

// ── history: finished downloads survive restarts ──

#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    video: VideoItem,
    format: String,
    path: Option<String>,
    error: Option<String>,
}

const HISTORY_KEY: &str = "download_history";

fn save_history(cx: &mut App) {
    let jobs = cx.default_global::<Downloads>().jobs.lock().clone();
    let saved: Vec<Saved> = jobs
        .iter()
        .filter_map(|j| match &j.status {
            JobStatus::Done(p) => Some(Saved { video: j.video.clone(), format: j.format.clone(), path: Some(p.clone()), error: None }),
            JobStatus::Failed(e) => Some(Saved { video: j.video.clone(), format: j.format.clone(), path: None, error: Some(e.clone()) }),
            _ => None,
        })
        .collect();
    if let Ok(s) = serde_json::to_string(&saved) {
        store::kv_set(HISTORY_KEY, &s);
    }
}

/// Loads the saved download list at startup.
pub fn load_history(cx: &mut App) {
    let Some(raw) = store::kv_get(HISTORY_KEY) else { return };
    let Ok(saved) = serde_json::from_str::<Vec<Saved>>(&raw) else { return };
    let d = cx.default_global::<Downloads>();
    let mut jobs = d.jobs.lock();
    for s in saved {
        d.next += 1;
        jobs.push(Job {
            id: d.next,
            video: s.video,
            format: s.format,
            status: match (s.path, s.error) {
                (Some(p), _) => JobStatus::Done(p),
                (None, e) => JobStatus::Failed(e.unwrap_or_default()),
            },
            progress: 1.0,
            detail: String::new(),
            cancel: Arc::new(AtomicBool::new(false)),
        });
    }
}

// ── FFmpeg (joins separate video and audio streams) ──

static FFMPEG_FETCHING: AtomicBool = AtomicBool::new(false);
static PENDING: Mutex<Vec<(VideoItem, Option<String>)>> = Mutex::new(Vec::new());

/// yt-dlp's FFmpeg builds: (repository, release, file). The Linux one is static,
/// so it runs on any distribution.
const FFMPEG_ASSET: (&str, &str, &str) = (
    "yt-dlp/FFmpeg-Builds",
    "tags/latest",
    if cfg!(windows) { "ffmpeg-master-latest-win64-gpl-shared.zip" } else { "ffmpeg-master-latest-linux64-gpl.tar.xz" },
);

/// Download sizes shown on the buttons that fetch the tools.
pub const FFMPEG_SIZE: &str = if cfg!(windows) { "91 MB" } else { "158 MB" };
pub const YTDLP_SIZE: &str = if cfg!(windows) { "24 MB" } else { "41 MB" };

/// Downloads a file from a GitHub release into `dest`, and keeps it only if it
/// matches the SHA-256 GitHub lists for it. `release` is "latest" or "tags/<tag>".
/// How far the FFmpeg / yt-dlp download has got: idle, a percentage, or unpacking.
static FFMPEG_PCT: AtomicU32 = AtomicU32::new(IDLE);
static YTDLP_PCT: AtomicU32 = AtomicU32::new(IDLE);
const IDLE: u32 = u32::MAX;
const UNPACKING: u32 = 1000;
/// bumped each time a tool download finishes, so pages showing whether it's
/// installed look again without being reopened
static TOOLS_GEN: AtomicU64 = AtomicU64::new(0);

pub enum ToolFetch {
    Downloading(u32),
    Unpacking,
}

fn fetch_state(a: &AtomicU32) -> Option<ToolFetch> {
    match a.load(Ordering::SeqCst) {
        IDLE => None,
        UNPACKING => Some(ToolFetch::Unpacking),
        n => Some(ToolFetch::Downloading(n.min(100))),
    }
}

pub fn ffmpeg_fetch() -> Option<ToolFetch> {
    fetch_state(&FFMPEG_PCT)
}

pub fn ytdlp_fetch() -> Option<ToolFetch> {
    fetch_state(&YTDLP_PCT)
}

pub fn tools_generation() -> u64 {
    TOOLS_GEN.load(Ordering::SeqCst)
}

/// Repaints while a tool downloads, so its progress moves on screen.
fn repaint_while(flag: &'static AtomicBool, cx: &mut App) {
    cx.spawn(async move |cx| {
        while flag.load(Ordering::SeqCst) {
            cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();
}

#[cfg(test)]
fn download_github_asset((repo, release, name): (&str, &str, &str), dest: &std::path::Path) -> anyhow::Result<()> {
    download_github_asset_progress((repo, release, name), dest, None)
}

fn download_github_asset_progress(
    (repo, release, name): (&str, &str, &str),
    dest: &std::path::Path,
    pct: Option<&AtomicU32>,
) -> anyhow::Result<()> {
    let rel = crate::api::http::get_json(&format!("https://api.github.com/repos/{repo}/releases/{release}"))?;
    let asset = rel
        .get("assets")
        .and_then(|a| a.as_array())
        .and_then(|a| a.iter().find(|x| x.get("name").and_then(|n| n.as_str()) == Some(name)))
        .ok_or_else(|| anyhow::anyhow!("{name} is not in the latest release"))?;
    let url = asset.get("browser_download_url").and_then(|u| u.as_str()).filter(|u| u.starts_with(&format!("https://github.com/{repo}/releases/download/")));
    let sha = asset.get("digest").and_then(|d| d.as_str()).and_then(|d| d.strip_prefix("sha256:")).map(str::to_ascii_lowercase);
    let (Some(url), Some(sha)) = (url, sha) else { anyhow::bail!("GitHub gave no checksum for {name}") };
    {
        let mut f = std::fs::File::create(dest)?;
        let size = asset.get("size").and_then(|s| s.as_u64());
        crate::api::http::download_to(url, &mut f, |done, total| {
            if let (Some(p), Some(t)) = (pct, total.or(size).filter(|t| *t > 0)) {
                p.store(((done * 100) / t).min(100) as u32, Ordering::SeqCst);
            }
            true
        })?;
    }
    if file_sha256(dest)? != sha {
        let _ = std::fs::remove_file(dest);
        anyhow::bail!("the downloaded {name} doesn't match its checksum");
    }
    Ok(())
}

/// SHA-256 of a file, as lowercase hex.
fn file_sha256(path: &std::path::Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn ffmpeg_dir() -> std::path::PathBuf {
    if let Some(root) = store::portable_root_dir() {
        return root.join("ffmpeg");
    }
    store::data_dir().join("ffmpeg")
}

fn ytdlp_dir() -> std::path::PathBuf {
    if let Some(root) = store::portable_root_dir() {
        return root.join("yt-dlp");
    }
    store::data_dir()
}

fn ffmpeg_on_system_path() -> bool {
    static FOUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if FOUND.load(Ordering::Relaxed) {
        return true;
    }
    let mut c = Command::new("ffmpeg");
    c.arg("-version");
    hide_window(&mut c);
    let ok = crate::api::http::output_with_timeout(&mut c, std::time::Duration::from_secs(5))
        .map(|o| o.status.success())
        .unwrap_or(false);
    if ok {
        FOUND.store(true, Ordering::Relaxed);
    }
    ok
}

/// FFmpeg resolver:
/// 1. Custom path from Settings (file or directory)
/// 2. Portable mode: executable directory first, then data dir, then system PATH
/// 3. Standard mode: system PATH first, then data dir, then executable directory
pub fn ffmpeg_path() -> Option<String> {
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let custom = store::settings_snapshot().ffmpeg_path.clone();
    let custom = custom.trim();
    if !custom.is_empty() {
        let p = std::path::Path::new(custom);
        let cand = if p.is_dir() { p.join(exe) } else { p.to_path_buf() };
        if cand.is_file() {
            return Some(cand.to_string_lossy().into_owned());
        }
    }
    let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf()));
    let find_in_exe_dir = || -> Option<String> {
        let d = exe_dir.as_ref()?;
        [d.join("ffmpeg").join(exe), d.join(exe)]
            .into_iter()
            .find(|p| p.is_file())
            .map(|p| p.to_string_lossy().into_owned())
    };
    let find_in_data_dir = || -> Option<String> {
        let p = ffmpeg_dir().join(exe);
        p.is_file().then(|| p.to_string_lossy().into_owned())
    };
    if store::is_portable() {
        find_in_exe_dir()
            .or_else(find_in_data_dir)
            .or_else(|| ffmpeg_on_system_path().then(|| "ffmpeg".to_string()))
    } else {
        ffmpeg_on_system_path()
            .then(|| "ffmpeg".to_string())
            .or_else(find_in_data_dir)
            .or_else(find_in_exe_dir)
    }
}

/// Downloads FFmpeg into the data folder, then starts the downloads waiting for it.
pub fn fetch_ffmpeg(cx: &mut App) {
    if FFMPEG_FETCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    FFMPEG_PCT.store(0, Ordering::SeqCst);
    toast(cx, translate("Downloading FFmpeg…"));
    repaint_while(&FFMPEG_FETCHING, cx);
    cx.spawn(async move |cx| {
        let res = crate::ui::blocking(|| -> anyhow::Result<()> {
            struct TempDirGuard(std::path::PathBuf);
            impl Drop for TempDirGuard {
                fn drop(&mut self) {
                    let _ = std::fs::remove_dir_all(&self.0);
                }
            }
            let dir = ffmpeg_dir();
            let tmp = store::data_dir().join("ffmpeg-download");
            let stage = store::data_dir().join("ffmpeg-stage");
            let backup = store::data_dir().join("ffmpeg-backup");
            let _ = std::fs::remove_dir_all(&tmp);
            let _ = std::fs::remove_dir_all(&stage);
            let _ = std::fs::remove_dir_all(&backup);
            std::fs::create_dir_all(&tmp)?;
            let _tmp_guard = TempDirGuard(tmp.clone());
            std::fs::create_dir_all(&stage)?;
            let _stage_guard = TempDirGuard(stage.clone());

            let archive = tmp.join(FFMPEG_ASSET.2);
            download_github_asset_progress(FFMPEG_ASSET, &archive, Some(&FFMPEG_PCT))?;
            FFMPEG_PCT.store(UNPACKING, Ordering::SeqCst);
            // Windows 10+ ships bsdtar, which reads zip files; GNU tar unpacks .tar.xz
            let mut c = Command::new("tar");
            c.arg(if cfg!(windows) { "-xf" } else { "-xJf" }).arg(&archive).arg("-C").arg(&tmp);
            hide_window(&mut c);
            if !crate::api::http::output_with_timeout(&mut c, std::time::Duration::from_secs(120))?.status.success() {
                anyhow::bail!("could not unpack FFmpeg");
            }
            let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
            let bin = std::fs::read_dir(&tmp)?
                .filter_map(Result::ok)
                .map(|e| e.path().join("bin"))
                .find(|p| p.join(exe).is_file())
                .ok_or_else(|| anyhow::anyhow!("{exe} not found in the archive"))?;
            let mut copied = 0usize;
            for e in std::fs::read_dir(&bin)?.filter_map(Result::ok) {
                // Reject symlinks and non-regular files from unpacked archives.
                let Ok(meta) = std::fs::symlink_metadata(e.path()) else { continue };
                if !meta.file_type().is_file() {
                    continue;
                }
                let fname = e.file_name();
                let lower = fname.to_string_lossy().to_ascii_lowercase();
                // Allowlist only ffmpeg/ffprobe binaries (and their DLLs on Windows).
                let allowed = if cfg!(windows) {
                    matches!(lower.as_str(), "ffmpeg.exe" | "ffprobe.exe") || lower.ends_with(".dll")
                } else {
                    matches!(lower.as_str(), "ffmpeg" | "ffprobe")
                };
                if !allowed {
                    continue;
                }
                let to = stage.join(&fname);
                std::fs::copy(e.path(), &to)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o755))?;
                }
                copied += 1;
            }
            if copied == 0 {
                anyhow::bail!("no FFmpeg binaries found in archive");
            }
            // Swap staged binaries into `dir` atomically so an error never destroys a working install.
            let had_old = dir.exists();
            if had_old {
                std::fs::rename(&dir, &backup)?;
            }
            if let Err(err) = std::fs::rename(&stage, &dir) {
                if had_old {
                    let _ = std::fs::rename(&backup, &dir);
                }
                return Err(err.into());
            }
            if had_old {
                let _ = std::fs::remove_dir_all(&backup);
            }
            Ok(())
        })
        .await;
        FFMPEG_FETCHING.store(false, Ordering::SeqCst);
        FFMPEG_PCT.store(IDLE, Ordering::SeqCst);
        TOOLS_GEN.fetch_add(1, Ordering::SeqCst);
        cx.update(|cx| {
            cx.refresh_windows();
            let pending: Vec<_> = std::mem::take(&mut *PENDING.lock());
            match res {
                Ok(()) => {
                    toast(cx, translate("FFmpeg is ready"));
                    for (v, f) in pending {
                        start(v, f, cx);
                    }
                }
                Err(e) => toast(cx, tf!("FFmpeg download failed: {0}", e)),
            }
        });
    })
    .detach();
}

// ── yt-dlp (the standalone build, kept in the data folder) ──

static YTDLP_FETCHING: AtomicBool = AtomicBool::new(false);

const YTDLP_ASSET: (&str, &str, &str) = ("yt-dlp/yt-dlp", "latest", if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp_linux" });

/// Downloads yt-dlp into the data folder, then starts the downloads waiting for it.
pub fn fetch_ytdlp(cx: &mut App) {
    if YTDLP_FETCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    YTDLP_PCT.store(0, Ordering::SeqCst);
    toast(cx, translate("Downloading yt-dlp…"));
    repaint_while(&YTDLP_FETCHING, cx);
    cx.spawn(async move |cx| {
        let res = crate::ui::blocking(|| -> anyhow::Result<()> {
            let name = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };
            let dir = ytdlp_dir();
            std::fs::create_dir_all(&dir)?;
            let dest = dir.join(name);
            let tmp = dir.join(format!("{name}.part"));
            download_github_asset_progress(YTDLP_ASSET, &tmp, Some(&YTDLP_PCT))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
            }
            let _ = std::fs::remove_file(&dest);
            std::fs::rename(&tmp, &dest)?;
            streams::reset_ytdlp_cache();
            if streams::ytdlp_path().is_none() {
                anyhow::bail!("the downloaded yt-dlp does not run");
            }
            Ok(())
        })
        .await;
        YTDLP_FETCHING.store(false, Ordering::SeqCst);
        YTDLP_PCT.store(IDLE, Ordering::SeqCst);
        TOOLS_GEN.fetch_add(1, Ordering::SeqCst);
        cx.update(|cx| {
            cx.refresh_windows();
            let pending: Vec<_> = std::mem::take(&mut *PENDING.lock());
            match res {
                Ok(()) => {
                    toast(cx, translate("yt-dlp is ready"));
                    for (v, f) in pending {
                        start(v, f, cx);
                    }
                }
                Err(e) => toast(cx, tf!("yt-dlp download failed: {0}", e)),
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod fetch_tests {
    /// network: cargo test --release verified_download -- --ignored
    #[::core::prelude::v1::test]
    #[ignore]
    fn verified_download() {
        let p = std::env::temp_dir().join("st-ytdlp-test");
        super::download_github_asset(super::YTDLP_ASSET, &p).unwrap();
        assert!(std::fs::metadata(&p).unwrap().len() > 1_000_000);
        let _ = std::fs::remove_file(&p);
    }
}

#[cfg(test)]
mod kids_download_tests {
    use std::sync::atomic::AtomicBool;
    /// A video made for kids downloads from the iOS HLS manifest when yt-dlp gets no formats.
    /// network + yt-dlp: cargo test kids_download -- --ignored
    #[::core::prelude::v1::test]
    #[ignore]
    fn kids_download() {
        let bin = crate::api::streams::ytdlp_path().expect("yt-dlp");
        let dir = std::env::temp_dir().join("st-kids-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let s = crate::store::settings_snapshot();
        let cancel = AtomicBool::new(false);
        let url = "https://www.youtube.com/watch?v=e_04ZrNroTo";
        let fmt = "bv*[height<=360]+ba/b[height<=360]/b";
        // the retry clients (iOS, and Android, the one still served these since late 2026)
        let path = match super::ytdlp_run(&bin, &dir, url, fmt, &s, &["--extractor-args", super::YTDLP_IOS], false, None, None, &cancel, &|p, d| println!("{p:.2} {d}")) {
            Ok(path) => path,
            Err(e) => {
                println!("yt-dlp iOS/Android: {e}");
                let manifest = crate::api::streams::ios_hls_manifest("e_04ZrNroTo").unwrap();
                let name = format!("{} [e_04ZrNroTo]", super::sanitize("Kids: test / video?").replace('%', "%%"));
                super::ytdlp_run(&bin, &dir, &manifest, fmt, &s, &[], false, Some(&name), None, &cancel, &|p, d| println!("{p:.2} {d}")).unwrap()
            }
        };
        println!("{path}");
        assert!(path.contains("e_04ZrNroTo"));
        assert!(std::fs::metadata(&path).unwrap().len() > 1_000_000);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod format_tests {
    #[test]
    fn the_mp4_choice_prefers_h264_and_aac() {
        let f = super::ytdlp_format("mp4");
        assert!(f.starts_with("bv*[height<=1080][vcodec^=avc1][ext=mp4]+ba[acodec^=mp4a][ext=m4a]"));
        // the muxed fallback is an MP4 too, so the option never returns WebM
        assert!(f.ends_with("/b[height<=1080][ext=mp4]"), "{f}");
    }

    #[test]
    fn the_smaller_mp4_choices_keep_the_codecs_and_the_container() {
        let f = super::ytdlp_format("mp4-720");
        assert!(f.starts_with("bv*[height<=720][vcodec^=avc1][ext=mp4]+ba[acodec^=mp4a][ext=m4a]"), "{f}");
        assert!(f.ends_with("/b[height<=720][ext=mp4]"), "{f}");
    }

    #[test]
    fn every_quality_choice_is_capped_at_the_height_in_its_name() {
        for (id, height) in [("1080", 1080), ("mp4", 1080), ("mp4-720", 720), ("mp4-480", 480), ("mp4-360", 360), ("720", 720), ("480", 480)] {
            let f = super::ytdlp_format(id);
            assert!(f.contains(&format!("height<={height}")), "{id}: {f}");
        }
    }

    #[test]
    fn the_quality_choices_keep_their_selectors() {
        assert_eq!(super::ytdlp_format("best"), "bv*+ba/b");
        assert_eq!(super::ytdlp_format("720"), "bv*[height<=720]+ba/b[height<=720]/b");
        assert_eq!(super::ytdlp_format("audio"), "bestaudio[ext=m4a]/bestaudio");
    }

    #[test]
    fn custom_audio_quality_caps_apply_to_video_and_audio_only() {
        assert_eq!(super::custom_format_with_langs("1080", false, 0, &[]), "1080");
        assert_eq!(super::custom_format_with_langs("1080", false, 128, &[]), "1080@128");
        assert_eq!(super::custom_format_with_langs("1080", true, 0, &[]), "audio");
        assert_eq!(super::custom_format_with_langs("1080", true, 64, &[]), "audio@64");
        assert_eq!(
            super::ytdlp_format("1080@128"),
            "bv*[height<=1080]+ba[abr<=128]/bv*[height<=1080]+ba/b[height<=1080]/b"
        );
        assert_eq!(
            super::ytdlp_format("best@160"),
            "bv*+ba[abr<=160]/bv*+ba/b"
        );
        assert_eq!(
            super::ytdlp_format("audio@64"),
            "bestaudio[abr<=64][ext=m4a]/bestaudio[abr<=64]/bestaudio[ext=m4a]/bestaudio"
        );
        assert!(super::ytdlp_format("mp4-720@128").contains("ba[abr<=128][acodec^=mp4a][ext=m4a]"));
        assert_eq!(super::format_display("1080@128"), "1080p · 128 kbps");
        assert_eq!(super::format_display("audio@64"), "audio · 64 kbps");
        assert_eq!(super::format_display("mp4"), "mp4");
    }

    #[test]
    fn multi_audio_track_selectors_and_display() {
        let langs = vec!["en".to_string(), "vi".to_string()];
        let fmt = super::custom_format_with_langs("1080", false, 128, &langs);
        assert_eq!(fmt, "1080@128+lang=en,vi");
        assert!(super::has_multi_audio(&fmt));
        let sel = super::ytdlp_format(&fmt);
        assert!(sel.contains("bv*[height<=1080]+(ba[abr<=128][language=en]"));
        assert!(sel.contains("+(ba[abr<=128][language=vi]"));
        assert_eq!(super::format_display(&fmt), "1080p · 128 kbps · en, vi");

        let single_audio = super::custom_format_with_langs("1080", true, 0, &["vi".to_string()]);
        assert_eq!(single_audio, "audio+lang=vi");
        assert!(!super::has_multi_audio(&single_audio));
        assert!(super::ytdlp_format(&single_audio).starts_with("bestaudio[ext=m4a][language=vi]"));
    }
}

#[cfg(test)]
mod name_tests {
    use crate::api::types::VideoItem;

    #[test]
    fn fills_in_the_file_name_template() {
        let v = VideoItem { id: "e_04ZrNroTo".into(), title: "A/B: test?".into(), channel_name: "Chan".into(), ..Default::default() };
        assert_eq!(super::custom_name(&v, ""), None);
        assert_eq!(super::custom_name(&v, "  "), None);
        assert_eq!(super::custom_name(&v, "{channel} - {title} ({id})").as_deref(), Some("Chan - A_B_ test_ (e_04ZrNroTo)"));
        assert_eq!(super::custom_name(&v, "{title}...").as_deref(), Some("A_B_ test_"));
    }
}

#[cfg(test)]
mod external_player_tests {
    use super::{build_external_args, format_hms};

    #[test]
    fn formats_potplayer_seek_timestamps() {
        assert_eq!(format_hms(0), "00:00:00");
        assert_eq!(format_hms(65), "00:01:05");
        assert_eq!(format_hms(3723), "01:02:03");
    }

    #[test]
    fn builds_player_specific_cli_arguments() {
        let v = "http://127.0.0.1/v";
        let a = Some("http://127.0.0.1/a");
        let m = Some("http://127.0.0.1/m");

        assert_eq!(
            build_external_args("C:\\Program Files\\MPC-HC\\mpc-hc64.exe", v, a, m, Some(42), "Demo"),
            vec![v, "/dub", "http://127.0.0.1/a", "/start", "42000"]
        );
        assert_eq!(
            build_external_args("C:\\Program Files\\mpv.net\\mpvnet.exe", v, a, m, Some(15), "Demo"),
            vec!["--audio-file=http://127.0.0.1/a", "--start=15", "--force-media-title=Demo", "--", v]
        );
        assert_eq!(
            build_external_args("C:\\Program Files\\DAUM\\PotPlayer\\PotPlayerMini64.exe", v, a, m, Some(90), "Demo"),
            vec!["http://127.0.0.1/m", "/seek=00:01:30"]
        );
        assert_eq!(
            build_external_args("flatpak:org.videolan.VLC", v, a, m, Some(10), "Demo"),
            vec!["--input-slave=http://127.0.0.1/a", "--start-time=10", "--meta-title=Demo", "--", v]
        );
        assert_eq!(
            build_external_args("smplayer", v, a, m, Some(30), "Demo"),
            vec!["-start", "30", "-media-title", "Demo", "http://127.0.0.1/m"]
        );
        // Parent directory containing "mpv" must not misclassify PotPlayer as mpv (LOGIC-04)
        assert_eq!(
            build_external_args("C:\\Users\\mpv_user\\PotPlayerMini64.exe", v, a, m, Some(90), "Demo"),
            vec!["http://127.0.0.1/m", "/seek=00:01:30"]
        );
    }

    #[test]
    fn safe_file_id_strips_path_traversal_and_unsafe_chars() {
        assert_eq!(super::safe_file_id("dQw4w9WgXcQ"), "dQw4w9WgXcQ");
        let sanitized = super::safe_file_id("../../evil\\a:b");
        assert!(!sanitized.contains('/') && !sanitized.contains('\\') && !sanitized.contains(".."));
        assert_eq!(sanitized, "evilab");
        assert_eq!(super::safe_file_id("..."), "unknown");
        assert_eq!(super::safe_file_id(""), "unknown");
    }
}
