//! JavaScript challenges in YouTube stream URLs: the `n` parameter and the
//! `signatureCipher` of the TV client's formats are scrambled by YouTube's player
//! script, and a URL left unsolved is answered with 403. They are solved with
//! yt-dlp's challenge solver scripts (github.com/yt-dlp/ejs, public domain).
//! The scripts run the whole player script, so a JavaScript engine is needed:
//! Deno or Node.js when one is on the machine (a V8 start solves a new player
//! in half a second), otherwise the QuickJS engine built into the app (about
//! two seconds, once per player version; the results are cached).
use super::http;
use anyhow::{Context, Result, anyhow};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const EJS_TAG: &str = "0.9.0";
const EJS_RELEASE: &str = "https://github.com/yt-dlp/ejs/releases/download/0.9.0";
const EJS_API_LATEST: &str = "https://api.github.com/repos/yt-dlp/ejs/releases/latest";
const EJS_DL_PREFIX: &str = "https://github.com/yt-dlp/ejs/releases/download/";
const LIB_SCRIPT: &str = "yt.solver.lib.min.js";
const LIB_SHA256: &str = "e6fe4b2737342acc9d89fa5f92d396327f70e4eb440502559dd10698db4eeb92";
const CORE_SCRIPT: &str = "yt.solver.core.min.js";
const CORE_SHA256: &str = "0d53402acfb7633a0cef0f7721a4c6afcaf535e69b9929b3735cd91d86b4d304";
const BUNDLED_LIB: &str = include_str!("../../third_party/ejs/yt.solver.lib.min.js");
const BUNDLED_CORE: &str = include_str!("../../third_party/ejs/yt.solver.core.min.js");
/// A solve takes an external runtime about a second; a wedged one is killed after this.
const RUN_TIMEOUT: Duration = Duration::from_secs(90);

static AUTO_UPDATED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static LAST_UPDATE_ATTEMPT: Mutex<Option<Instant>> = Mutex::new(None);

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct SolverManifest {
    tag: String,
    lib_sha256: String,
    core_sha256: String,
}

fn ejs_dir() -> PathBuf {
    crate::store::data_dir().join("ejs")
}

fn read_manifest() -> Option<SolverManifest> {
    let raw = std::fs::read_to_string(ejs_dir().join("manifest.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Currently active solver version tag (updated manifest if present, else pinned `EJS_TAG`).
pub fn solver_version() -> String {
    read_manifest()
        .map(|m| m.tag)
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| EJS_TAG.to_string())
}

/// YouTube's current TV player script.
pub struct Player {
    pub id: String,
    pub js: String,
    /// `signatureTimestamp`: player requests without it get "The page needs to be reloaded".
    pub sts: Option<u64>,
}

static PLAYER: Mutex<Option<(Arc<Player>, Instant)>> = Mutex::new(None);

/// The current player script, cached for an hour.
pub fn player() -> Result<Arc<Player>> {
    if let Some((p, t)) = PLAYER.lock().clone()
        && t.elapsed() < Duration::from_secs(3600) {
            return Ok(p);
        }
    let api = http::get_text("https://www.youtube.com/iframe_api")?;
    let id = player_id(&api).ok_or_else(|| anyhow!("no player id in iframe_api"))?;
    let known = PLAYER.lock().clone().map(|(p, _)| p).filter(|p| p.id == id);
    let player = match known {
        Some(p) => p,
        None => {
            let js = http::get_text(&format!("https://www.youtube.com/s/player/{id}/tv-player-ias.vflset/tv-player-ias.js"))?;
            let sts = signature_timestamp(&js);
            Arc::new(Player { id, js, sts })
        }
    };
    *PLAYER.lock() = Some((player.clone(), Instant::now()));
    Ok(player)
}

/// `.../s/player/<id>/...` from the iframe API script (slashes are escaped there).
fn player_id(api: &str) -> Option<String> {
    let i = api.find("player\\/").map(|i| i + 8).or_else(|| api.find("player/").map(|i| i + 7))?;
    let id: String = api[i..].chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    (id.len() == 8).then_some(id)
}

fn signature_timestamp(js: &str) -> Option<u64> {
    let i = js.find("signatureTimestamp")? + "signatureTimestamp".len();
    let rest = js[i..].trim_start_matches([':', '=']);
    rest.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Deno,
    Node,
    /// QuickJS linked into the app, through `rquickjs`
    Embedded,
}

#[derive(Clone, Debug)]
pub struct Runtime {
    kind: Kind,
    path: PathBuf,
    version: (u64, u64, u64),
}

impl Runtime {
    pub fn describe(&self) -> String {
        let (a, b, c) = self.version;
        match self.kind {
            Kind::Deno => format!("Deno {a}.{b}.{c}"),
            Kind::Node => format!("Node.js {a}.{b}.{c}"),
            Kind::Embedded => "built-in QuickJS".into(),
        }
    }

    fn embedded() -> Runtime {
        Runtime { kind: Kind::Embedded, path: PathBuf::new(), version: (0, 0, 0) }
    }
}

/// yt-dlp only enables Deno by itself, and without a JavaScript runtime the
/// signed-in requests come back with no formats (#260): point it at the
/// runtime the app found.
pub fn ytdlp_runtime_args() -> Vec<std::ffi::OsString> {
    let r = runtime();
    let name = match r.kind {
        Kind::Deno => "deno",
        Kind::Node => "node",
        Kind::Embedded => return Vec::new(),
    };
    let mut spec = std::ffi::OsString::from(format!("{name}:"));
    spec.push(&r.path);
    vec!["--js-runtimes".into(), spec]
}

static RUNTIME: Mutex<Option<(Option<Runtime>, Instant)>> = Mutex::new(None);

/// The JavaScript runtime to solve with: Deno or Node.js from this machine when
/// one is found, else the built-in engine. A miss is rechecked after a minute
/// so installing one takes effect without a restart.
pub fn runtime() -> Runtime {
    if let Some((r, t)) = RUNTIME.lock().clone()
        && (r.is_some() || t.elapsed() < Duration::from_secs(60)) {
            return r.unwrap_or_else(Runtime::embedded);
        }
    let found = find_runtime();
    *RUNTIME.lock() = Some((found.clone(), Instant::now()));
    found.unwrap_or_else(Runtime::embedded)
}

/// Directories the runtimes are usually installed to, for when the app was
/// started with a minimal PATH (Finder, a desktop launcher).
fn extra_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let home = dirs::home_dir();
    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(p) = std::env::var_os(var) {
                dirs.push(PathBuf::from(p).join("nodejs"));
            }
        }
        if let Some(h) = &home {
            dirs.push(h.join(".deno").join("bin"));
            dirs.push(h.join("AppData").join("Local").join("Programs").join("nodejs"));
            dirs.push(h.join("scoop").join("shims"));
        }
    } else {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/snap/bin"].map(PathBuf::from));
        if let Some(h) = &home {
            dirs.push(h.join(".deno").join("bin"));
            dirs.push(h.join(".volta").join("bin"));
            dirs.push(h.join(".local").join("bin"));
            // nvm keeps one directory per Node version
            if let Ok(rd) = std::fs::read_dir(h.join(".nvm").join("versions").join("node")) {
                let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path().join("bin")).collect();
                v.sort();
                v.reverse();
                dirs.extend(v);
            }
        }
    }
    dirs
}

fn find_runtime() -> Option<Runtime> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| {
            std::env::split_paths(&p)
                .filter(|d| !d.as_os_str().is_empty() && d.is_absolute())
                .collect()
        })
        .unwrap_or_default();
    dirs.extend(extra_dirs().into_iter().filter(|d| d.is_absolute()));
    let mut best: Option<Runtime> = None;
    // Internal `jsc::run()` only executes Deno (zero-permission sandbox) or built-in QuickJS;
    // Node.js is detected solely for `yt-dlp --js-runtimes`, which supports Node.js >= 18.0.0.
    for (kind, exe, min) in [(Kind::Deno, "deno", (2, 3, 0)), (Kind::Node, "node", (18, 0, 0))] {
        for dir in &dirs {
            let mut path = dir.join(exe);
            if cfg!(windows) {
                path.set_extension("exe");
            }
            if !path.is_file() {
                continue;
            }
            let Some(version) = probe_version(&path) else { continue };
            if version < min {
                continue;
            }
            let r = Runtime { kind, path, version };
            // Deno is preferred: it needs no permission flags and starts faster
            if best.as_ref().is_none_or(|b| b.kind == Kind::Node && kind == Kind::Deno) {
                best = Some(r);
            }
            break;
        }
    }
    best
}

fn probe_version(path: &std::path::Path) -> Option<(u64, u64, u64)> {
    let mut cmd = Command::new(path);
    cmd.arg("--version");
    crate::api::streams::hide_window(&mut cmd);
    let out = crate::api::http::output_with_timeout(&mut cmd, Duration::from_secs(5)).ok()?;
    parse_version(&String::from_utf8_lossy(&out.stdout))
}

/// The first `a.b.c` in text such as `deno 2.9.8 (stable, ...)` or `v24.20.0`.
fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    text.split(|c: char| c.is_whitespace() || c == 'v' || c == '(' || c == ')').find_map(|tok| {
        let mut it = tok.split('.').map(|p| p.parse::<u64>().ok());
        match (it.next(), it.next(), it.next()) {
            (Some(Some(a)), Some(Some(b)), Some(Some(c))) => Some((a, b, c)),
            _ => None,
        }
    })
}

/// The solver's lib and core scripts.
type Scripts = Arc<(String, String)>;

static SCRIPTS: Mutex<Option<(Scripts, Instant)>> = Mutex::new(None);

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn read_verified_script(dir: &std::path::Path, name: &str, expected_sha: &str) -> Option<String> {
    let path = dir.join(name);
    let bytes = std::fs::read(&path).ok()?;
    if sha256_hex(&bytes) == expected_sha {
        String::from_utf8(bytes).ok()
    } else {
        let _ = std::fs::remove_file(&path);
        None
    }
}

/// Downloads the latest `yt-dlp/ejs` release from GitHub, verifies both asset URLs
/// and SHA-256 digests reported by GitHub API, saves them with a local manifest,
/// and refreshes the in-memory solver cache. Called either manually from Settings
/// or automatically once per session when the pinned solver fails to solve a challenge.
pub fn update_solver() -> Result<String> {
    let rel = http::get_json(EJS_API_LATEST).context("checking latest yt-dlp/ejs release")?;
    let tag = rel
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("missing tag_name in yt-dlp/ejs release"))?
        .to_string();
    let assets = rel
        .get("assets")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("missing assets in yt-dlp/ejs release"))?;

    let fetch_asset = |name: &str| -> Result<(String, String)> {
        let asset = assets
            .iter()
            .find(|a| a.get("name").and_then(Value::as_str) == Some(name))
            .ok_or_else(|| anyhow!("{name} not found in yt-dlp/ejs {tag}"))?;
        let url = asset
            .get("browser_download_url")
            .and_then(Value::as_str)
            .filter(|u| u.starts_with(EJS_DL_PREFIX))
            .ok_or_else(|| anyhow!("unexpected download URL for {name}"))?;
        let expected_sha = asset
            .get("digest")
            .and_then(Value::as_str)
            .and_then(|d| d.strip_prefix("sha256:"))
            .map(str::to_ascii_lowercase)
            .filter(|s| s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()))
            .ok_or_else(|| anyhow!("GitHub gave no SHA-256 digest for {name}"))?;
        let bytes = http::get_bytes(url, &[]).with_context(|| format!("downloading {name}"))?;
        let actual_sha = sha256_hex(&bytes);
        if actual_sha != expected_sha {
            return Err(anyhow!(
                "SHA-256 mismatch for {name}: expected {expected_sha}, got {actual_sha}"
            ));
        }
        let code = String::from_utf8(bytes).with_context(|| format!("{name} is not valid UTF-8"))?;
        Ok((code, actual_sha))
    };

    let (lib_code, lib_sha) = fetch_asset(LIB_SCRIPT)?;
    let (core_code, core_sha) = fetch_asset(CORE_SCRIPT)?;

    let dir = ejs_dir();
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(LIB_SCRIPT), lib_code.as_bytes())?;
    std::fs::write(dir.join(CORE_SCRIPT), core_code.as_bytes())?;
    let manifest = SolverManifest {
        tag: tag.clone(),
        lib_sha256: lib_sha,
        core_sha256: core_sha,
    };
    std::fs::write(dir.join("manifest.json"), serde_json::to_string_pretty(&manifest)?)?;

    let s = Arc::new((lib_code, core_code));
    *SCRIPTS.lock() = Some((s, Instant::now()));
    solved_cache().lock().clear();
    Ok(tag)
}

/// The solver lib and core scripts: prefers a verified user/fallback-updated copy
/// (if its SHA-256 matches `manifest.json`), otherwise uses the pinned release with
/// hardcoded SHA-256 hashes. Never performs silent periodic background downloads.
fn scripts() -> Result<Scripts> {
    if let Some((s, _)) = SCRIPTS.lock().clone() {
        return Ok(s);
    }
    let dir = ejs_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Some(m) = read_manifest()
        && let (Some(lib), Some(core)) = (
            read_verified_script(&dir, LIB_SCRIPT, &m.lib_sha256),
            read_verified_script(&dir, CORE_SCRIPT, &m.core_sha256),
        )
    {
        let s = Arc::new((lib, core));
        *SCRIPTS.lock() = Some((s.clone(), Instant::now()));
        return Ok(s);
    }
    let load_pinned = |name: &str, expected_sha: &str, bundled: &str| -> Result<String> {
        if sha256_hex(bundled.as_bytes()) == expected_sha {
            return Ok(bundled.to_string());
        }
        if let Some(cached) = read_verified_script(&dir, name, expected_sha) {
            return Ok(cached);
        }
        let bytes = http::get_bytes(&format!("{EJS_RELEASE}/{name}"), &[])
            .with_context(|| format!("downloading {name}"))?;
        let actual_sha = sha256_hex(&bytes);
        if actual_sha != expected_sha {
            return Err(anyhow!(
                "SHA-256 mismatch for {name}: expected {expected_sha}, got {actual_sha}"
            ));
        }
        let code = String::from_utf8(bytes).with_context(|| format!("{name} is not valid UTF-8"))?;
        let _ = std::fs::write(dir.join(name), code.as_bytes());
        Ok(code)
    };
    let s = Arc::new((
        load_pinned(LIB_SCRIPT, LIB_SHA256, BUNDLED_LIB)?,
        load_pinned(CORE_SCRIPT, CORE_SHA256, BUNDLED_CORE)?,
    ));
    *SCRIPTS.lock() = Some((s.clone(), Instant::now()));
    Ok(s)
}

#[derive(Default, Debug)]
pub struct Solved {
    pub n: HashMap<String, String>,
    pub sig: HashMap<String, String>,
}

/// Solved challenges by (player id, is signature, challenge).
type SolvedCache = Mutex<HashMap<(String, bool, String), String>>;

fn solved_cache() -> &'static SolvedCache {
    static C: OnceLock<SolvedCache> = OnceLock::new();
    C.get_or_init(Default::default)
}

type SolveMaps = Vec<(bool, HashMap<String, String>)>;

/// Builds the sandboxed JS runner script compatible with both older `yt-dlp/ejs`
/// releases (global `meriyah`/`astring` + bare `jsc(...)`) and `ejs >= 0.9.0`
/// (`lib.lib` + `require("meriyah"|"astring")` + `jsc.default(...)`).
fn build_solver_program(scripts: &Scripts, data: &Value) -> Result<String> {
    Ok(format!(
        "if (typeof globalThis.structuredClone === 'undefined') {{\n\
             globalThis.structuredClone = function _sc(v, seen) {{\n\
                 if (v === null || typeof v !== 'object') return v;\n\
                 if (v instanceof Date) return new Date(v.getTime());\n\
                 if (v instanceof RegExp) return new RegExp(v.source, v.flags);\n\
                 if (ArrayBuffer.isView(v)) return new v.constructor(v.buffer.slice(v.byteOffset, v.byteOffset + v.byteLength));\n\
                 if (v instanceof ArrayBuffer) return v.slice(0);\n\
                 seen = seen || new WeakMap();\n\
                 if (seen.has(v)) return seen.get(v);\n\
                 if (Array.isArray(v)) {{ const a = []; seen.set(v, a); for (let i = 0; i < v.length; i++) a[i] = _sc(v[i], seen); return a; }}\n\
                 if (v instanceof Map) {{ const m = new Map(); seen.set(v, m); v.forEach((val, k) => m.set(_sc(k, seen), _sc(val, seen))); return m; }}\n\
                 if (v instanceof Set) {{ const s = new Set(); seen.set(v, s); v.forEach((val) => s.add(_sc(val, seen))); return s; }}\n\
                 const o = {{}}; seen.set(v, o);\n\
                 for (const k of Object.keys(v)) o[k] = _sc(v[k], seen);\n\
                 return o;\n\
             }};\n\
         }}\n\
         {}\n\
         const _ejsLibs = (lib && lib.lib) || lib || {{}};\n\
         Object.assign(globalThis, _ejsLibs);\n\
         globalThis.require = (name) => {{\n\
             if (Object.prototype.hasOwnProperty.call(_ejsLibs, name)) return _ejsLibs[name];\n\
             throw new Error('Dynamic require of \"' + name + '\" is not supported');\n\
         }};\n\
         {}\n\
         const _jsc = typeof jsc === 'function' ? jsc : jsc.default;\n\
         console.log(JSON.stringify(_jsc({})));\n",
        scripts.0,
        scripts.1,
        serde_json::to_string(data)?
    ))
}

fn run_solve_attempt(
    rt: &Runtime,
    scripts: &Scripts,
    player: &Player,
    requests: &[Value],
) -> Result<(SolveMaps, Option<String>)> {
    let data = json!({ "type": "player", "player": player.js, "requests": requests, "output_preprocessed": false });
    let program = build_solver_program(scripts, &data)?;
    let stdout = match run(rt, program.clone()) {
        Ok(out) => out,
        Err(deno_err) if rt.kind == Kind::Deno => {
            if crate::perf::on() {
                eprintln!("[jsc] {} failed ({deno_err}); falling back to built-in QuickJS", rt.describe());
            }
            run_embedded(program).map_err(|qjs_err| anyhow!("{deno_err}; QuickJS fallback: {qjs_err}"))?
        }
        Err(err) => return Err(err),
    };
    let v: Value = serde_json::from_str(stdout.trim()).context("solver output is not JSON")?;
    if v.get("type").and_then(Value::as_str) == Some("error") {
        return Err(anyhow!("solver: {}", v.get("error").and_then(Value::as_str).unwrap_or("unknown error")));
    }
    let responses = v.get("responses").and_then(Value::as_array).ok_or_else(|| anyhow!("solver: no responses"))?;
    let mut parsed = Vec::new();
    let mut solved_any = false;
    let mut first_failure: Option<String> = if responses.len() < requests.len() {
        Some(format!("solver returned fewer responses ({}) than requests ({})", responses.len(), requests.len()))
    } else {
        None
    };
    for (req, resp) in requests.iter().zip(responses) {
        let is_sig = req["type"] == "sig";
        let kind = if is_sig { "sig" } else { "n" };
        if resp.get("type").and_then(Value::as_str) == Some("error") {
            let msg = resp.get("error").and_then(Value::as_str).unwrap_or("unknown error");
            if crate::perf::on() {
                eprintln!("[jsc] {kind} challenge failed: {msg}");
            }
            first_failure.get_or_insert_with(|| format!("{kind} challenge failed: {msg}"));
            continue;
        }
        let mut map = HashMap::new();
        for (challenge, solved) in resp.get("data").and_then(Value::as_object).into_iter().flatten() {
            if let Some(solved) = solved.as_str() {
                map.insert(challenge.clone(), solved.to_string());
                solved_any = true;
            }
        }
        if let Some(expected) = req.get("challenges").and_then(Value::as_array)
            && expected.iter().filter_map(Value::as_str).any(|c| !map.contains_key(c))
        {
            first_failure.get_or_insert_with(|| format!("{kind} challenge partially unsolved"));
        }
        parsed.push((is_sig, map));
    }
    if !solved_any {
        return Err(anyhow!("solver: {}", first_failure.unwrap_or_else(|| "no solved challenges".into())));
    }
    Ok((parsed, first_failure))
}

/// Solves `n` and signature challenges against the given player. Results are
/// cached per player, so a video whose challenges were seen before costs no
/// process start. Uses the pinned solver by default and only fetches a newer
/// verified release if solving fails (once per session).
pub fn solve(player: &Player, n: &[String], sig: &[String]) -> Result<Solved> {
    let mut out = Solved::default();
    let (mut todo_n, mut todo_sig) = (Vec::new(), Vec::new());
    {
        let cache = solved_cache().lock();
        for c in n {
            match cache.get(&(player.id.clone(), false, c.clone())) {
                Some(v) => {
                    out.n.insert(c.clone(), v.clone());
                }
                None => todo_n.push(c.clone()),
            }
        }
        for c in sig {
            match cache.get(&(player.id.clone(), true, c.clone())) {
                Some(v) => {
                    out.sig.insert(c.clone(), v.clone());
                }
                None => todo_sig.push(c.clone()),
            }
        }
    }
    todo_n.sort_unstable();
    todo_n.dedup();
    todo_sig.sort_unstable();
    todo_sig.dedup();
    if todo_n.is_empty() && todo_sig.is_empty() {
        return Ok(out);
    }
    let rt = runtime();
    let scripts = scripts()?;
    let mut requests = Vec::new();
    if !todo_n.is_empty() {
        requests.push(json!({ "type": "n", "challenges": todo_n }));
    }
    if !todo_sig.is_empty() {
        requests.push(json!({ "type": "sig", "challenges": todo_sig }));
    }
    let t = Instant::now();
    let try_refresh_solver = || -> Option<Scripts> {
        let can_try = !AUTO_UPDATED.load(std::sync::atomic::Ordering::SeqCst) && {
            let mut last = LAST_UPDATE_ATTEMPT.lock();
            if last.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
                false
            } else {
                *last = Some(Instant::now());
                true
            }
        };
        if can_try && update_solver().is_ok() {
            AUTO_UPDATED.store(true, std::sync::atomic::Ordering::SeqCst);
            self::scripts().ok()
        } else {
            None
        }
    };
    let parsed = match run_solve_attempt(&rt, &scripts, player, &requests) {
        Ok((res, None)) => res,
        Ok((partial, Some(_warn))) => {
            // Partial solve (e.g. `sig` solved while `n` failed): try updating the solver once,
            // but fall back to `partial` if update is unavailable so playback can still proceed.
            if let Some(fresh) = try_refresh_solver()
                && let Ok((better, None)) = run_solve_attempt(&rt, &fresh, player, &requests)
            {
                better
            } else {
                partial
            }
        }
        Err(first_err) => {
            if let Some(fresh) = try_refresh_solver() {
                run_solve_attempt(&rt, &fresh, player, &requests)?.0
            } else {
                return Err(first_err);
            }
        }
    };
    let mut cache = solved_cache().lock();
    for (is_sig, map) in parsed {
        for (challenge, solved) in map {
            cache.insert((player.id.clone(), is_sig, challenge.clone()), solved.clone());
            if is_sig { &mut out.sig } else { &mut out.n }.insert(challenge, solved);
        }
    }
    if crate::perf::on() {
        let engine = if rt.kind == Kind::Deno { rt.describe() } else { "QuickJS (built-in)".into() };
        eprintln!("[jsc] {engine} solved {} n + {} sig challenges in {:?}", todo_n.len(), todo_sig.len(), t.elapsed());
    }
    Ok(out)
}

/// Runs the program in a strictly sandboxed runtime (Deno with zero permissions,
/// or the built-in QuickJS engine with only `console.log`), never in Node.js.
fn run(rt: &Runtime, program: String) -> Result<String> {
    if rt.kind != Kind::Deno {
        return run_embedded(program);
    }
    let mut cmd = Command::new(&rt.path);
    cmd.args([
        "run",
        "--ext=js",
        "--no-code-cache",
        "--no-prompt",
        "--no-remote",
        "--no-lock",
        "--node-modules-dir=none",
        "--no-config",
        "-",
    ]);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    crate::api::streams::hide_window(&mut cmd);
    let mut child = cmd.spawn().with_context(|| format!("starting {}", rt.describe()))?;
    let mut stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
    let writer = std::thread::spawn(move || {
        use std::io::Write;
        let _ = stdin.write_all(program.as_bytes());
    });
    let (mut stdout, mut stderr) = (child.stdout.take(), child.stderr.take());
    let out_reader = std::thread::spawn(move || read_all(stdout.as_mut()));
    let err_reader = std::thread::spawn(move || read_all(stderr.as_mut()));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > RUN_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(anyhow!("{} did not finish in {:?}", rt.describe(), RUN_TIMEOUT));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = writer.join();
    let stdout = out_reader.join().unwrap_or_default();
    if !status.success() {
        let err = err_reader.join().unwrap_or_default();
        let line = err.lines().find(|l| l.contains("rror")).or_else(|| err.lines().next()).unwrap_or("").trim();
        return Err(anyhow!("{} failed: {line}", rt.describe()));
    }
    Ok(stdout)
}

fn read_all(pipe: Option<&mut impl std::io::Read>) -> String {
    let mut buf = Vec::new();
    if let Some(p) = pipe {
        let _ = p.read_to_end(&mut buf);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Runs the program in the built-in QuickJS engine. The player script recurses
/// deeply, so it gets its own thread with a large stack; `console.log` is the
/// one browser API the solver's output needs.
fn run_embedded(program: String) -> Result<String> {
    use rquickjs::{Context, Function, Object, Runtime};
    let worker = std::thread::Builder::new().name("quickjs".into()).stack_size(64 << 20).spawn(move || -> Result<String> {
        let rt = Runtime::new().context("QuickJS runtime")?;
        rt.set_max_stack_size(48 << 20);
        let started = Instant::now();
        rt.set_interrupt_handler(Some(Box::new(move || started.elapsed() > RUN_TIMEOUT)));
        let ctx = Context::full(&rt).context("QuickJS context")?;
        ctx.with(|ctx| {
            let logged = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
            let console = Object::new(ctx.clone())?;
            let sink = logged.clone();
            console.set(
                "log",
                Function::new(ctx.clone(), move |line: String| {
                    let mut s = sink.borrow_mut();
                    s.push_str(&line);
                    s.push('\n');
                })?,
            )?;
            ctx.globals().set("console", console)?;
            if let Err(e) = ctx.eval::<(), _>(program.as_bytes()) {
                let detail = match ctx.catch().into_exception() {
                    Some(exc) => exc.message().unwrap_or_default(),
                    None => String::new(),
                };
                return Err(anyhow!("QuickJS failed: {e} {detail}"));
            }
            Ok(logged.take())
        })
    })?;
    worker.join().map_err(|_| anyhow!("QuickJS thread panicked"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_player_id_and_sts() {
        let api = r"var scriptUrl = 'https:\/\/www.youtube.com\/s\/player\/b485e332\/www-widgetapi.vflset\/www-widgetapi.js';";
        assert_eq!(player_id(api).as_deref(), Some("b485e332"));
        assert_eq!(player_id("https://www.youtube.com/s/player/0123abcd/base.js").as_deref(), Some("0123abcd"));
        assert_eq!(player_id("nothing here"), None);
        assert_eq!(signature_timestamp("a={signatureTimestamp:20779,b:1}"), Some(20779));
        assert_eq!(signature_timestamp("signatureTimestamp=20780&x"), Some(20780));
        assert_eq!(signature_timestamp("no sts"), None);
    }

    #[test]
    fn parses_runtime_versions() {
        assert_eq!(parse_version("deno 2.9.8 (stable, release, aarch64-apple-darwin)\nv8 14.0\n"), Some((2, 9, 8)));
        assert_eq!(parse_version("v24.20.0\n"), Some((24, 20, 0)));
        assert_eq!(parse_version("garbage"), None);
    }

    #[test]
    fn embedded_engine_runs_a_program() {
        let out = run_embedded("var a = [3, 1, 2]; a.sort(); console.log(JSON.stringify({ a: a, s: 'x'.padStart(3, 'y') }));".into()).unwrap();
        assert_eq!(out.trim(), r#"{"a":[1,2,3],"s":"yyx"}"#);
        let err = run_embedded("null.x".into()).unwrap_err().to_string();
        assert!(err.contains("QuickJS failed"), "{err}");
    }

    #[test]
    fn ejs_0_9_bootstrap_provides_require_and_default_export() {
        // Mirrors yt-dlp/ejs 0.9.0's exact module layout: `lib = { lib: { meriyah, astring } }`
        // and `jsc = { default: fn }` where core calls `require("meriyah")` and `require("astring")`.
        let fake_lib = r#"var lib = { __esModule: true, lib: { meriyah: { parse: (s) => ({ parsed: s }) }, astring: { generate: (ast) => "gen:" + ast.parsed } } };"#;
        let fake_core = r#"var jsc = (() => {
            var y = (m) => require(m);
            var b = y("meriyah");
            var g = y("astring");
            return { __esModule: true, default: (input) => ({ type: "result", out: g.generate(b.parse(input.msg)) }) };
        })();"#;
        let scripts: Scripts = Arc::new((fake_lib.into(), fake_core.into()));
        let program = build_solver_program(&scripts, &json!({ "msg": "ok" })).unwrap();
        let out = run_embedded(program).unwrap();
        let v: Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(v["type"], "result");
        assert_eq!(v["out"], "gen:ok");
    }

    #[test]
    #[ignore = "needs network"]
    fn solves_live_challenges() {
        let p = player().unwrap();
        println!("player {} sts {:?} runtime {}", p.id, p.sts, runtime().describe());
        let s = solve(&p, &["Ah-_xXRqTGCumKp9a".into()], &[]).unwrap();
        println!("{s:?}");
        assert_eq!(s.n.len(), 1);
    }

    /// The built-in engine against the live player, whatever else is installed.
    #[test]
    #[ignore = "needs network; takes a couple of seconds"]
    fn embedded_engine_solves_live_challenges() {
        let p = player().unwrap();
        let scripts = scripts().unwrap();
        let data = json!({ "type": "player", "player": p.js, "requests": [{ "type": "n", "challenges": ["Ah-_xXRqTGCumKp9a"] }], "output_preprocessed": false });
        let program = build_solver_program(&scripts, &data).unwrap();
        let t = Instant::now();
        let out = run_embedded(program).unwrap();
        println!("{out} in {:?}", t.elapsed());
        let v: Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(v["responses"][0]["type"], "result");
    }
}
