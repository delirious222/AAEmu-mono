//! The local LLM: a `llama-server.exe` child (the llama.cpp OpenAI-compatible server) that
//! playerbots starts with itself, sized so that it never crowds the GPU memory the owner's own
//! applications — the game client first of all — need, and watched so that a memory squeeze
//! degrades the bots' prompts instead of crashing anything.
//!
//! Why a child process and not an in-process inference crate: the engine builds in seconds from
//! a prebuilt binary (none of CMake, a CUDA toolkit or a long C++ build is needed), a hung or
//! crashed engine cannot take the bots down with it, and the client code is unchanged — the
//! local server speaks the same `/v1/chat/completions` as the remote endpoint. The engine
//! binary is discovered on the machine (the `PATH`, next to the playerbots executable, then the
//! LM Studio runtime backends); `llm.local_server` pins one.
//!
//! The VRAM discipline (`monitor`): before the model loads, the free memory is measured and the
//! context (`local_max_context` at most) and the GPU layer count are sized so that
//! `model + KV cache` fits into `free - local_reserve_mib`. Afterwards the memory is polled
//! every `local_poll_secs`; under pressure the prompt budget drops ([`crate::botctx`]) and,
//! if the squeeze persists, the server restarts on the CPU — the game client always wins.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context as _};
use tokio::process::Command;
use tokio::sync::Mutex;

use crate::config::LlmConfig;

/// The KV cache costs about this much per token for the small models a bot runs (12-ish layers,
/// GQA, f16): used when the GGUF header does not say better.
const KV_BYTES_PER_TOKEN_FALLBACK: u64 = 64 * 1024;
/// Model-load headroom (activations, compute buffers, CUDA/Vulkan runtime) on top of the file
/// size, as a factor.
const LOAD_HEADROOM: f64 = 1.15;
/// Consecutive critical polls before the server is demoted to the CPU.
const CRITICAL_POLLS: u32 = 3;
/// Health-poll interval while the server starts.
const HEALTH_POLL_MS: u64 = 500;

// ---- measuring the machine --------------------------------------------------------------------

/// `(total, used)` GPU memory in MiB, from `nvidia-smi`. `None` without an NVIDIA GPU (or the
/// tool): the caller then sizes for the CPU.
pub fn vram_mib() -> Option<(u32, u32)> {
    let out = std::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=memory.total,memory.used",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next()?;
    let mut parts = line.split(',');
    let total: u32 = parts.next()?.trim().parse().ok()?;
    let used: u32 = parts.next()?.trim().parse().ok()?;
    Some((total, used))
}

/// What the GGUF header says about the model: the numbers the KV-cache estimate needs.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GgufInfo {
    /// Transformer blocks (`*.block_count`).
    pub block_count: u32,
    /// Key/value heads per block (`*.attention.head_count_kv`); falls back to the full head
    /// count when the model has none.
    pub head_count_kv: u32,
    /// Attention heads per block (`*.attention.head_count`).
    pub head_count: u32,
    /// Embedding vector length (`*.embedding_length`).
    pub embedding_length: u32,
}

impl GgufInfo {
    /// The KV cache of one context token, in bytes for **one side** (K or V) at f16:
    /// `layers · kv_heads · head_dim · 2`. `head_dim = embedding_length / heads`. Both sides
    /// cost the same at f16; the quantization factors apply per side (see [`CacheType`]).
    pub fn kv_bytes_per_token_side(&self) -> u64 {
        if self.block_count == 0 || self.head_count == 0 || self.embedding_length == 0 {
            return KV_BYTES_PER_TOKEN_FALLBACK / 2;
        }
        let kv_heads = u64::from(if self.head_count_kv == 0 {
            self.head_count
        } else {
            self.head_count_kv
        });
        let head_dim = u64::from(self.embedding_length) / u64::from(self.head_count);
        u64::from(self.block_count) * kv_heads * head_dim * 2
    }

    /// The KV cache of one context token, both sides, in the given cache types.
    pub fn kv_bytes_per_token(&self, k: CacheType, v: CacheType) -> u64 {
        let side = self.kv_bytes_per_token_side();
        (side as f64 * k.factor()) as u64 + (side as f64 * v.factor()) as u64
    }
}

/// The quantization of one side of the KV cache. A quantized cache trades a little quality for
/// memory: q8_0 costs about half of f16, q4_0 about a quarter, so the same VRAM buys twice or
/// four times the context.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CacheType {
    /// 16-bit float, the llama.cpp default, the best quality.
    F16,
    /// 8-bit quantized (about 0.53× the f16 memory): the default here.
    #[default]
    Q8_0,
    /// 4-bit quantized (about 0.28× f16): the last rung before the context shrinks.
    Q4_0,
}

impl CacheType {
    /// The name llama.cpp's `--cache-type-k`/`--cache-type-v` expect.
    pub fn name(self) -> &'static str {
        match self {
            CacheType::F16 => "f16",
            CacheType::Q8_0 => "q8_0",
            CacheType::Q4_0 => "q4_0",
        }
    }

    /// The memory of one cached element, as a factor of f16 (2 bytes): the block scales
    /// (34 bytes per 32 elements for q8_0, 18 for q4_0).
    pub fn factor(self) -> f64 {
        match self {
            CacheType::F16 => 1.0,
            CacheType::Q8_0 => 34.0 / 32.0 / 2.0,
            CacheType::Q4_0 => 18.0 / 32.0 / 2.0,
        }
    }

    /// The next rung down the degradation ladder, if any.
    pub fn lower(self) -> Option<CacheType> {
        match self {
            CacheType::F16 => Some(CacheType::Q8_0),
            CacheType::Q8_0 => Some(CacheType::Q4_0),
            CacheType::Q4_0 => None,
        }
    }

    /// Parses a config value (`f16`, `q8_0`, `q4_0`; case-insensitive). Anything else is the
    /// default (`q8_0`), so a typo degrades gracefully instead of refusing to start.
    pub fn parse(text: &str) -> CacheType {
        match text.trim().to_ascii_lowercase().as_str() {
            "f16" | "fp16" => CacheType::F16,
            "q4_0" | "q4" => CacheType::Q4_0,
            _ => CacheType::Q8_0,
        }
    }
}

/// Reads the GGUF header (version 2 or 3): the key/value metadata comes before the tensor data,
/// so the few numbers the sizing needs are at the front of the file.
pub fn gguf_info(path: &Path) -> anyhow::Result<GgufInfo> {
    let mut file = std::fs::File::open(path)
        .with_context(|| format!("opening the GGUF model {}", path.display()))?;
    let mut u32buf = [0u8; 4];
    let mut u64buf = [0u8; 8];
    file.read_exact(&mut u32buf)?;
    if &u32buf != b"GGUF" {
        return Err(anyhow!("{} is not a GGUF file", path.display()));
    }
    file.read_exact(&mut u32buf)?;
    let version = u32::from_le_bytes(u32buf);
    if !(2..=3).contains(&version) {
        return Err(anyhow!("unsupported GGUF version {version}"));
    }
    let mut info = GgufInfo::default();
    file.read_exact(&mut u64buf)?; // tensor count
    file.read_exact(&mut u64buf)?;
    let kv_count = u64::from_le_bytes(u64buf);
    for _ in 0..kv_count {
        let key = read_gguf_string(&mut file)?;
        file.read_exact(&mut u32buf)?;
        let vtype = u32::from_le_bytes(u32buf);
        let short = key.rsplit('.').next().unwrap_or(&key);
        // (only the plain per-model numbers are interesting; everything else is skipped)
        let read_u32 = matches!(
            (vtype, short),
            (4, "block_count")
                | (5, "block_count")
                | (4, "head_count")
                | (5, "head_count")
                | (4, "head_count_kv")
                | (5, "head_count_kv")
                | (4, "embedding_length")
                | (5, "embedding_length")
        );
        match vtype {
            4 | 5 => {
                file.read_exact(&mut u32buf)?;
                if read_u32 {
                    let v = u32::from_le_bytes(u32buf);
                    match short {
                        "block_count" => info.block_count = v,
                        "head_count" => info.head_count = v,
                        "head_count_kv" => info.head_count_kv = v,
                        _ => info.embedding_length = v,
                    }
                }
            }
            0 | 1 | 7 => {
                let mut one = [0u8; 1];
                file.read_exact(&mut one)?;
            }
            2 | 3 => {
                let mut two = [0u8; 2];
                file.read_exact(&mut two)?;
            }
            6 | 10 | 11 | 12 => {
                file.read_exact(&mut u64buf)?;
            }
            8 => {
                read_gguf_string(&mut file)?;
            }
            9 => {
                // an array: element type, count, then the elements (same types as here)
                file.read_exact(&mut u32buf)?;
                let elem = u32::from_le_bytes(u32buf);
                file.read_exact(&mut u64buf)?;
                let n = u64::from_le_bytes(u64buf);
                skip_gguf_elems(&mut file, elem, n)?;
            }
            other => return Err(anyhow!("unknown GGUF value type {other} for key {key}")),
        }
        // all four numbers found: the tensors may stay unread
        if info.block_count > 0
            && info.head_count > 0
            && info.embedding_length > 0
            && info.head_count_kv > 0
        {
            return Ok(info);
        }
    }
    Ok(info)
}

/// A GGUF string: a `u64` length then the bytes.
fn read_gguf_string(file: &mut impl Read) -> anyhow::Result<String> {
    let mut u64buf = [0u8; 8];
    file.read_exact(&mut u64buf)?;
    let len = u64::from_le_bytes(u64buf) as usize;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Skips `n` array elements of type `elem` without materialising them.
fn skip_gguf_elems(file: &mut impl Read, elem: u32, n: u64) -> anyhow::Result<()> {
    let mut u32buf = [0u8; 4];
    let mut u64buf = [0u8; 8];
    for _ in 0..n {
        match elem {
            0 | 1 | 7 => {
                let mut one = [0u8; 1];
                file.read_exact(&mut one)?;
            }
            2 | 3 => {
                let mut two = [0u8; 2];
                file.read_exact(&mut two)?;
            }
            4..=6 => {
                file.read_exact(&mut u32buf)?;
            }
            10..=12 => {
                file.read_exact(&mut u64buf)?;
            }
            8 => {
                read_gguf_string(file)?;
            }
            9 => return Err(anyhow!("nested GGUF arrays are not supported")),
            other => return Err(anyhow!("unknown GGUF element type {other}")),
        }
    }
    Ok(())
}

// ---- sizing -----------------------------------------------------------------------------------

/// The result of sizing the local server for the machine: the GPU layers to offload and the
/// context to run with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sizing {
    /// Layers on the GPU (`u32::MAX` = all); `0` = CPU only.
    pub gpu_layers: u32,
    /// The context (KV cache included), in tokens.
    pub context: u32,
}

/// Sizes the server. `layers` above 0 pins the GPU layer count; otherwise all layers go on the
/// GPU while `model + KV + headroom` fits into `free - reserve`, a fraction goes when it does
/// not, and none when there is no usable VRAM at all. The context is `max_context` unless the
/// KV cache of that many tokens would not fit into what is left; then it shrinks (never below
/// 512, the smallest a chat request of ours needs).
pub fn sizing(
    model_bytes: u64,
    kv_per_token: u64,
    layers_total: u32,
    free_mib: Option<u32>,
    reserve_mib: u32,
    max_context: u32,
    layers: u32,
) -> Sizing {
    let context_cap = max_context.max(512);
    let Some(free_mib) = free_mib else {
        // no GPU (or no nvidia-smi): CPU it is, with the configured context
        return Sizing {
            gpu_layers: 0,
            context: context_cap,
        };
    };
    let usable = free_mib.saturating_sub(reserve_mib) as u64 * 1024 * 1024;
    if layers > 0 {
        // pinned: the context still respects the reserve as well as it can
        return Sizing {
            gpu_layers: layers.min(layers_total),
            context: context_cap,
        };
    }
    let need_all = (model_bytes as f64 * LOAD_HEADROOM) as u64;
    let gpu_layers = if usable >= need_all {
        u32::MAX
    } else if usable > 256 * 1024 * 1024 {
        // a fraction of the layers: about what the memory covers, one layer of headroom down
        let frac = usable as f64 / need_all as f64;
        ((layers_total as f64 * frac).floor() as u32)
            .saturating_sub(1)
            .min(layers_total)
    } else {
        0
    };
    // the KV cache lives where the compute happens: on the GPU when layers are there
    let kv_budget = if gpu_layers == 0 {
        u64::MAX
    } else if gpu_layers >= layers_total {
        usable.saturating_sub(need_all)
    } else {
        // partial offload: size the KV for what the GPU share holds
        let share = gpu_layers as f64 / layers_total.max(1) as f64;
        let gpu_part = (need_all as f64 * share) as u64;
        let left_on_gpu = usable.saturating_sub(gpu_part) as f64;
        (left_on_gpu / share) as u64
    };
    let by_vram = (kv_budget / kv_per_token.max(1)) as u32;
    Sizing {
        gpu_layers,
        context: context_cap.min(by_vram.max(512)),
    }
}

// ---- finding the engine -----------------------------------------------------------------------

/// The candidate `llama-server.exe` paths, best first: the config's, the `PATH`, next to this
/// executable, the working directory, then the LM Studio runtime backends (newest version
/// first, CUDA, Vulkan and CPU alike — the machine decides what runs, see [`server_runs`]).
pub fn server_candidates(cfg: &LlmConfig) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let pinned = cfg.local_server.trim();
    if !pinned.is_empty() {
        out.push(PathBuf::from(pinned));
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            out.push(dir.join("llama-server.exe"));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.join("llama-server.exe"));
        }
    }
    out.push(PathBuf::from("llama-server.exe"));
    out.extend(lmstudio_candidates());
    out
}

/// The llama.cpp server binaries of the installed LM Studio runtimes, newest version first.
fn lmstudio_candidates() -> Vec<PathBuf> {
    let Some(home) = dirs_home() else {
        return Vec::new();
    };
    let backends = home.join(".lmstudio").join("extensions").join("backends");
    let Ok(entries) = std::fs::read_dir(&backends) else {
        return Vec::new();
    };
    let mut dirs: Vec<(String, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("llama.cpp-win-x86_64-"))
        })
        .filter_map(|p| {
            let name = p.file_name()?.to_str()?.to_string();
            Some((name, p))
        })
        .collect();
    // newest version first: the folder names sort by their version when reversed
    dirs.sort_by(|a, b| b.0.cmp(&a.0));
    dirs.into_iter()
        .map(|(_, p)| p.join("llama-server.exe"))
        .collect()
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// Whether the binary answers `--version` (the LM Studio wrappers of the newest runtimes only
/// run inside their host and are skipped this way).
async fn server_runs(exe: &Path) -> bool {
    no_window(Command::new(exe).arg("--version"))
        .output()
        .await
        .is_ok_and(|o| o.status.success())
}

/// Finds a working `llama-server.exe`, trying the candidates in order. Errors with every tried
/// path when none answers.
pub async fn find_server(cfg: &LlmConfig) -> anyhow::Result<PathBuf> {
    let mut tried = Vec::new();
    for exe in server_candidates(cfg) {
        if !exe.is_file() {
            continue;
        }
        if server_runs(&exe).await {
            return Ok(exe);
        }
        tried.push(exe.display().to_string());
    }
    if tried.is_empty() {
        return Err(anyhow!(
            "no llama-server.exe found: set llm.local_server to its path (llama.cpp release zip), or install it"
        ));
    }
    Err(anyhow!(
        "no working llama-server.exe among: {}",
        tried.join(", ")
    ))
}

/// Marks the child processes as not creating a console window (Windows).
#[cfg(windows)]
fn no_window(cmd: &mut Command) -> &mut Command {
    cmd.creation_flags(0x0800_0000) // CREATE_NO_WINDOW
}

/// Marks the child processes as not creating a console window (no-op elsewhere).
#[cfg(not(windows))]
fn no_window(cmd: &mut Command) -> &mut Command {
    cmd
}

// ---- the server -------------------------------------------------------------------------------

/// A running local server and everything the monitor needs to re-size it.
pub struct LocalHandle {
    server: Arc<Mutex<Option<Server>>>,
    /// The server binary in use.
    pub exe: PathBuf,
    /// The model file.
    pub gguf: PathBuf,
    /// The port it answers on (kept across a CPU demotion: the client URL stays valid).
    pub port: u16,
    /// The sizing the server started with.
    pub sizing: Sizing,
    /// The KV cache of one context token for **one side** at f16, in bytes (from the GGUF
    /// header); the current cache types decide the total.
    pub kv_side_f16: u64,
    /// The KV cache quantization in use (the monitor degrades it under pressure).
    pub cache: (CacheType, CacheType),
}

impl LocalHandle {
    /// The KV cache of one context token, both sides, at the current cache types.
    pub fn kv_per_token(&self) -> u64 {
        (self.kv_side_f16 as f64 * self.cache.0.factor()) as u64
            + (self.kv_side_f16 as f64 * self.cache.1.factor()) as u64
    }
}

struct Server {
    child: tokio::process::Child,
}

impl Server {
    /// Whether the process is still running (`false`: it exited on its own).
    fn alive(&mut self) -> bool {
        self.child.try_wait().map_or(true, |state| state.is_none())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // best effort: the child is ours, kill it whatever the runtime state
        let _ = self.child.start_kill();
    }
}

impl LocalHandle {
    /// The base URL the client talks to.
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    /// Whether a server is up right now.
    pub async fn up(&self) -> bool {
        self.server.lock().await.is_some()
    }

    /// Stops the server (idempotent).
    pub async fn stop(&self) {
        *self.server.lock().await = None;
    }

    /// Whether the server process is still running.
    async fn process_alive(&self) -> bool {
        let mut guard = self.server.lock().await;
        guard.as_mut().is_some_and(|s| s.alive())
    }
}

/// Starts the local server for `cfg` and waits until it is healthy. `None` when no local model
/// is configured. Errors are for the caller to log: the bots run on without the LLM.
pub async fn ensure(cfg: &LlmConfig) -> anyhow::Result<Option<LocalHandle>> {
    if !cfg.is_local() {
        return Ok(None);
    }
    let gguf = PathBuf::from(cfg.local_gguf.trim());
    let model_bytes = std::fs::metadata(&gguf)
        .with_context(|| format!("reading the model file {}", gguf.display()))?
        .len();
    let info = gguf_info(&gguf).unwrap_or_default();
    let cache = (
        CacheType::parse(&cfg.local_cache_k),
        CacheType::parse(&cfg.local_cache_v),
    );
    let kv_side_f16 = info.kv_bytes_per_token_side();
    let layers_total = info.block_count.max(1);
    let free = vram_mib().map(|(total, used)| total.saturating_sub(used));
    let s = sizing(
        model_bytes,
        info.kv_bytes_per_token(cache.0, cache.1),
        layers_total,
        free,
        cfg.local_reserve_mib,
        cfg.local_max_context,
        cfg.local_gpu_layers,
    );
    let exe = find_server(cfg).await?;
    let port = pick_port(cfg.local_port);
    let server = spawn_server(&exe, &gguf, port, &s, cfg.local_threads, cache).await?;
    wait_healthy(port, cfg.local_start_timeout_secs.max(5) as u64).await?;
    tracing::info!(
        exe = %exe.display(),
        model = %gguf.display(),
        port,
        gpu_layers = if s.gpu_layers == u32::MAX { layers_total } else { s.gpu_layers },
        context = s.context,
        cache = format!("{}/{}", cache.0.name(), cache.1.name()),
        free_mib = free.unwrap_or(0),
        "local LLM server up"
    );
    Ok(Some(LocalHandle {
        server: Arc::new(Mutex::new(Some(server))),
        exe,
        gguf,
        port,
        sizing: s,
        kv_side_f16,
        cache,
    }))
}

/// A free TCP port: the configured one, or whatever the OS gives.
fn pick_port(want: u16) -> u16 {
    if want != 0 {
        return want;
    }
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|l| l.local_addr().map(|a| a.port()))
        .unwrap_or(8791)
}

/// Spawns the server process (it logs to its own stdout, which the runtime inherits).
async fn spawn_server(
    exe: &Path,
    gguf: &Path,
    port: u16,
    s: &Sizing,
    threads: u32,
    cache: (CacheType, CacheType),
) -> anyhow::Result<Server> {
    let ngl = if s.gpu_layers == u32::MAX {
        999
    } else {
        s.gpu_layers
    };
    let mut cmd = Command::new(exe);
    cmd.arg("-m")
        .arg(gguf)
        .arg("--host")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(port.to_string())
        .arg("-c")
        .arg(s.context.to_string())
        .arg("-ngl")
        .arg(ngl.to_string())
        .stdin(Stdio::null());
    no_window(&mut cmd);
    if threads > 0 {
        cmd.arg("--threads").arg(threads.to_string());
    }
    cmd.arg("--cache-type-k").arg(cache.0.name());
    cmd.arg("--cache-type-v").arg(cache.1.name());
    let child = cmd
        .spawn()
        .with_context(|| format!("starting {}", exe.display()))?;
    Ok(Server { child })
}

/// How long a single health request may take. Without it a server that bound the port but does
/// not accept connections yet would block the check forever (the TCP connect succeeds in the
/// listen backlog, the answer never comes): the start timeout would never fire and the hung
/// server would sit there with the model in VRAM for good.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);

/// The HTTP client of the health checks: short timeout, no redirects, nothing else.
fn health_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(HEALTH_TIMEOUT)
        .build()
        .expect("a plain reqwest client")
}

/// Waits until `GET /health` says `ok`.
pub async fn wait_healthy(port: u16, timeout_secs: u64) -> anyhow::Result<()> {
    let client = health_client();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if healthy(&client, port).await {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(anyhow!(
                "the local LLM server did not come up on port {port} within {timeout_secs}s"
            ));
        }
        tokio::time::sleep(Duration::from_millis(HEALTH_POLL_MS)).await;
    }
}

async fn healthy(client: &reqwest::Client, port: u16) -> bool {
    let url = format!("http://127.0.0.1:{port}/health");
    match client.get(&url).send().await {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

/// (re)starts the server of `handle` with the given sizing; the port never changes.
async fn restart(
    handle: &mut LocalHandle,
    s: Sizing,
    threads: u32,
    cache: (CacheType, CacheType),
) -> anyhow::Result<()> {
    let mut guard = handle.server.lock().await;
    *guard = None; // stops the old one, if any
    let server = spawn_server(&handle.exe, &handle.gguf, handle.port, &s, threads, cache).await?;
    handle.cache = cache;
    drop(guard);
    wait_healthy(handle.port, 60).await?;
    *handle.server.lock().await = Some(server);
    Ok(())
}

/// The VRAM watchdog: polls the free memory and keeps the bots inside it. The prompt budget
/// follows the pressure (`rich` → `tight` → `minimal`); if the memory stays critical the server
/// restarts on the CPU (the model runs there slowly, but it runs). Stopped by dropping
/// `handle`'s second reference or the `cancel` token.
/// Health checks without an answer after which a silent server counts as hung and is restarted.
/// Two checks: one lost answer can be a slow machine, two in a row never recover on their own.
const HUNG_POLLS: u32 = 2;

pub async fn monitor(
    mut handle: Arc<LocalHandle>,
    cfg: LlmConfig,
    cancel: tokio_util::sync::CancellationToken,
) {
    let poll_secs = cfg.local_poll_secs.max(1) as u64;
    let client = health_client();
    let mut critical: u32 = 0;
    let mut cpu = false;
    let mut shrunk = false;
    let mut down: u32 = 0;
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(poll_secs)) => {}
        }
        // The health watch: a server that stopped answering (hung, crashed, killed by something
        // else) never recovers on its own, and the client cannot tell a hang from silence — the
        // bots just fall back to their canned lines. Kill it and start it again, demoting to the
        // CPU when the same sizing will not come up. The INFO lines tell the owner where the LLM
        // stands (see `main`: they reach the console and the log file).
        let up = handle.process_alive().await && healthy(&client, handle.port).await;
        if up {
            if down > 0 {
                tracing::info!("the local LLM answers again");
                down = 0;
            }
        } else {
            down += 1;
            if down == 1 {
                tracing::info!(
                    port = handle.port,
                    "the local LLM is not answering; the bots use their canned lines meanwhile"
                );
            } else if down >= HUNG_POLLS {
                down = 0;
                let (sizing, cache) = (handle.sizing, handle.cache);
                let handle = Arc::get_mut(&mut handle)
                    .expect("the monitor owns the only reference to the local server handle");
                tracing::warn!(
                    port = handle.port,
                    "the local LLM has been silent for {HUNG_POLLS} checks; restarting it"
                );
                if restart(&mut *handle, sizing, cfg.local_threads, cache)
                    .await
                    .is_ok()
                {
                    tracing::info!("the local LLM is ready again");
                } else {
                    // the same sizing did not come up: once on the CPU before giving up
                    let s = Sizing {
                        gpu_layers: 0,
                        context: (sizing.context / 2).max(512),
                    };
                    if restart(&mut *handle, s, cfg.local_threads, cache)
                        .await
                        .is_ok()
                    {
                        cpu = true;
                        tracing::info!("the local LLM is ready again, on the CPU");
                    } else {
                        tracing::warn!("the local LLM could not be restarted; the bots run without it until a later check succeeds");
                    }
                }
            }
        }
        let Some((total, used)) = vram_mib() else {
            // no GPU to watch (or the tool vanished): a rich budget on the CPU server
            crate::botctx::set_prompt_budget(crate::botctx::BUDGET_TIGHT);
            continue;
        };
        let free = total.saturating_sub(used);
        let reserve = cfg.local_reserve_mib;
        let need = {
            let model_mib = std::fs::metadata(&handle.gguf)
                .map(|m| (m.len() / 1024 / 1024) as u32)
                .unwrap_or(0);
            (model_mib as f64 * LOAD_HEADROOM) as u32
                + ((handle.sizing.context as u64 * handle.kv_per_token()) / 1024 / 1024) as u32
        };
        let budget = if free.saturating_sub(reserve) >= need {
            critical = 0;
            crate::botctx::BUDGET_RICH
        } else if free.saturating_sub(reserve / 2) >= need {
            critical = 0;
            crate::botctx::BUDGET_TIGHT
        } else {
            critical += 1;
            crate::botctx::BUDGET_MINIMAL
        };
        crate::botctx::set_prompt_budget(budget);
        if critical < CRITICAL_POLLS {
            continue;
        }
        critical = 0;
        // The owner's applications need the memory back. The ladder gives up quality before
        // capability: first the KV cache quantizes down (q8_0 → q4_0), then the context halves,
        // and only then the model finishes on the CPU.
        let handle = Arc::get_mut(&mut handle)
            .expect("the monitor owns the only reference to the local server handle");
        if !cpu {
            let lower = || (handle.cache.0.lower(), handle.cache.1.lower());
            let (k, v) = lower();
            if k.is_some() || v.is_some() {
                let next = (k.unwrap_or(handle.cache.0), v.unwrap_or(handle.cache.1));
                tracing::warn!(
                    free_mib = free,
                    need_mib = need,
                    "GPU memory stayed tight; the KV cache quantizes to {}/{} before anything else gives",
                    next.0.name(),
                    next.1.name()
                );
                let sizing = handle.sizing;
                if restart(&mut *handle, sizing, cfg.local_threads, next)
                    .await
                    .is_err()
                {
                    tracing::warn!("the restart with the quantized cache failed; the bots fall back to their canned lines until the memory frees up");
                }
            } else if !shrunk && handle.sizing.context > 1024 {
                let s = Sizing {
                    gpu_layers: handle.sizing.gpu_layers,
                    context: (handle.sizing.context / 2).max(512),
                };
                tracing::warn!(
                    free_mib = free,
                    need_mib = need,
                    "the KV cache cannot quantize further; the context halves to {}",
                    s.context
                );
                let cache = handle.cache;
                if restart(&mut *handle, s, cfg.local_threads, cache)
                    .await
                    .is_ok()
                {
                    shrunk = true;
                }
            } else {
                let s = Sizing {
                    gpu_layers: 0,
                    context: (handle.sizing.context / 2).max(512),
                };
                tracing::warn!(
                    free_mib = free,
                    need_mib = need,
                    reserve_mib = reserve,
                    "no GPU memory to yield any more; the local LLM moves to the CPU"
                );
                let cache = handle.cache;
                if restart(&mut *handle, s, cfg.local_threads, cache)
                    .await
                    .is_ok()
                {
                    cpu = true;
                } else {
                    tracing::warn!("the CPU restart failed too; the bots fall back to their canned lines until the memory frees up");
                }
            }
        } else if free.saturating_sub(reserve) >= need + need / 2 {
            // plenty of room again: back onto the GPU at the original sizing
            tracing::info!(
                free_mib = free,
                "the GPU has room again; the local LLM moves back"
            );
            let (sizing, cache) = (handle.sizing, handle.cache);
            if restart(&mut *handle, sizing, cfg.local_threads, cache)
                .await
                .is_ok()
            {
                cpu = false;
                shrunk = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kv_per_token_follows_the_header_and_the_cache_types() {
        assert_eq!(
            GgufInfo::default().kv_bytes_per_token(CacheType::F16, CacheType::F16),
            KV_BYTES_PER_TOKEN_FALLBACK
        );
        // a 3B-ish model: 26 blocks, 8 kv heads of 128 → one f16 side is 26·8·128·2 = 53 248 B
        let g = GgufInfo {
            block_count: 26,
            head_count_kv: 8,
            head_count: 32,
            embedding_length: 4096,
        };
        let side = g.kv_bytes_per_token_side();
        assert_eq!(side, 26 * 8 * 128 * 2);
        // f16 both sides: two of those; a quantized cache is per side, so both q8_0 sides cost
        // about one f16 side more (0.53+0.53 ≈ 1.06) and both q4_0 sides cost about half
        assert_eq!(
            g.kv_bytes_per_token(CacheType::F16, CacheType::F16),
            2 * side
        );
        let q8 = g.kv_bytes_per_token(CacheType::Q8_0, CacheType::Q8_0);
        assert!(q8 > side && q8 < side * 3 / 2, "{q8} vs side {side}");
        let q4 = g.kv_bytes_per_token(CacheType::Q4_0, CacheType::Q4_0);
        assert!(q4 > side / 2 && q4 < side, "{q4} vs side {side}");
        // the sides quantize independently: an f16 side plus a q4_0 side
        assert_eq!(
            g.kv_bytes_per_token(CacheType::F16, CacheType::Q4_0),
            side + (side as f64 * 18.0 / 32.0 / 2.0) as u64
        );
        // a model without GQA (kv heads 0): the full head count
        let g = GgufInfo {
            block_count: 1,
            head_count_kv: 0,
            head_count: 4,
            embedding_length: 512,
        };
        assert_eq!(
            g.kv_bytes_per_token(CacheType::F16, CacheType::F16),
            2 * 4 * 128 * 2
        );
    }

    #[test]
    fn the_cache_ladder_descends_and_parses() {
        assert_eq!(
            CacheType::default(),
            CacheType::Q8_0,
            "the owner wants q8_0"
        );
        assert_eq!(CacheType::F16.lower(), Some(CacheType::Q8_0));
        assert_eq!(CacheType::Q8_0.lower(), Some(CacheType::Q4_0));
        assert_eq!(CacheType::Q4_0.lower(), None);
        assert_eq!(CacheType::parse("f16"), CacheType::F16);
        assert_eq!(CacheType::parse("fp16"), CacheType::F16);
        assert_eq!(CacheType::parse(" Q8_0 "), CacheType::Q8_0);
        assert_eq!(CacheType::parse("q4_0"), CacheType::Q4_0);
        assert_eq!(CacheType::parse("nonsense"), CacheType::Q8_0);
        assert_eq!(CacheType::F16.name(), "f16");
    }

    #[test]
    fn sizing_puts_a_small_model_whole_on_the_gpu() {
        // 2 GiB model, 14 GiB free, 4 GiB reserve → all layers, full context
        let s = sizing(
            2 * 1024 * 1024 * 1024,
            100_000,
            26,
            Some(14 * 1024),
            4096,
            4096,
            0,
        );
        assert_eq!(s.gpu_layers, u32::MAX);
        assert_eq!(s.context, 4096);
    }

    #[test]
    fn sizing_shrinks_the_context_before_starving_the_reserve() {
        // free for the model but not for a 4096-token KV of ~100 KiB/token (~400 MiB): the
        // context comes down, the layers stay
        let s = sizing(
            2 * 1024 * 1024 * 1024,
            102_400,
            26,
            Some(7 * 1024),
            4096,
            8192,
            0,
        );
        assert_eq!(s.gpu_layers, u32::MAX);
        assert!(s.context < 8192, "{}", s.context);
        assert!(s.context >= 512);
        // the KV of that context fits into what is left
        assert!(
            s.context as u64 * 102_400
                <= (3 * 1024u64) * 1024 * 1024 - (2.0f64 * 1024.0 * 1024.0 * 1024.0 * 1.15) as u64
        );
    }

    #[test]
    fn sizing_goes_partial_then_cpu_when_the_memory_runs_out() {
        // a quarter of the model's need: a fraction of the layers
        let s = sizing(
            8 * 1024 * 1024 * 1024,
            100_000,
            40,
            Some(3 * 1024),
            0,
            4096,
            0,
        );
        assert!(s.gpu_layers > 0 && s.gpu_layers < 40, "{}", s.gpu_layers);
        // nothing usable: CPU only
        let s = sizing(
            8 * 1024 * 1024 * 1024,
            100_000,
            40,
            Some(200),
            4096,
            4096,
            0,
        );
        assert_eq!(s.gpu_layers, 0);
        assert_eq!(s.context, 4096, "the CPU context keeps the configured cap");
    }

    #[test]
    fn sizing_without_a_gpu_measure_runs_on_the_cpu() {
        let s = sizing(1024, 100_000, 26, None, 4096, 2048, 0);
        assert_eq!(s.gpu_layers, 0);
        assert_eq!(s.context, 2048);
    }

    #[test]
    fn a_pinned_layer_count_is_respected_and_clamped() {
        let s = sizing(1024, 100_000, 26, Some(14 * 1024), 4096, 4096, 99);
        assert_eq!(s.gpu_layers, 26);
        let s = sizing(1024, 100_000, 26, Some(14 * 1024), 4096, 4096, 3);
        assert_eq!(s.gpu_layers, 3);
    }

    #[test]
    fn the_candidates_start_with_the_pinned_server() {
        let cfg = LlmConfig {
            local_server: "C:/tools/llama-server.exe".into(),
            ..LlmConfig::default()
        };
        let all = server_candidates(&cfg);
        assert_eq!(all[0], PathBuf::from("C:/tools/llama-server.exe"));
        let all = server_candidates(&LlmConfig::default());
        assert!(all.iter().any(|p| p.ends_with("llama-server.exe")));
    }

    #[test]
    fn pick_port_honours_a_configured_one() {
        assert_eq!(pick_port(1234), 1234);
        let auto = pick_port(0);
        assert!(auto > 0);
    }
}
