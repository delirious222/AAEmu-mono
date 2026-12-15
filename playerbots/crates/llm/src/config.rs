//! Configuration of the optional LLM add-on (the `[llm]` table of `playerbots.toml`).

use serde::{Deserialize, Serialize};

/// Settings for the OpenAI-compatible chat endpoint.
///
/// The API key is **never** part of the config: it is read from the environment variable named by
/// [`api_key_env`](Self::api_key_env), so the config file can be shared and committed.
#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(default)]
pub struct LlmConfig {
    /// Master switch. When `false` the add-on does not exist: `Llm::from_config` returns `None`.
    pub enabled: bool,
    /// Base URL of the endpoint; requests go to `{base_url}/chat/completions`.
    pub base_url: String,
    /// Model name sent in every request.
    pub model: String,
    /// Name of the environment variable that holds the API key.
    pub api_key_env: String,
    /// Per-request timeout in seconds (connect + response), minimum 1.
    pub timeout_secs: u64,
    /// Maximum number of requests in flight at once, minimum 1.
    pub max_concurrent: usize,
    /// Requests allowed per rolling minute; `0` disables the limit.
    pub max_requests_per_minute: u32,
    /// Prompt + completion tokens allowed per UTC day; `0` disables the budget.
    pub daily_token_budget: u64,
    /// Sampling temperature for chat replies (JSON-mode requests are capped at 0.5).
    pub temperature: f32,
    /// Default reply length cap in tokens when a request does not set its own.
    pub max_reply_tokens: u32,
    /// Let the model occasionally choose a bot's next goal (the "director"). Needs `enabled`; off
    /// by default. The playerbots runtime reads it, the client itself does not.
    pub director: bool,
    /// Average seconds between two director requests of one bot (each bot jitters around it).
    pub director_interval_secs: u64,
    /// Steps the model may plan ahead in one director answer (1..=5; the brain starts the next
    /// one when the running goal ends, re-checking that it is still allowed).
    pub director_plan_steps: u8,
    /// Ask the director sooner than the interval when something happened: a level-up, a death, a
    /// failed goal, a zone the bot has never been in, a plan that runs out.
    pub director_triggers: bool,
    /// The shortest time between two director requests of one bot, in seconds (also for the
    /// triggers; at least 30).
    pub director_min_gap_secs: u64,
    /// Let the director's answer carry a short note the bot keeps in its journal (shown to the
    /// model again as the bot's own memories, quoted as data).
    pub director_notes: bool,
    pub director_needs: bool,
    /// Path of a local GGUF model (`llama.cpp` file). When set, `playerbots` starts (or finds) a
    /// local `llama-server.exe` with this model at startup and every request goes to it; the
    /// remote endpoint (`base_url`, `api_key_env`) is then ignored — local wins over remote.
    pub local_gguf: String,
    /// Path of the `llama-server.exe` to run. Empty: auto-discover (the `PATH`, next to the
    /// playerbots executable, then the LM Studio runtime backends, newest first, and the first
    /// one that answers `--version` wins).
    pub local_server: String,
    /// Port of the local server; `0` picks a free one.
    pub local_port: u16,
    /// GPU layers to offload; `0` = size automatically from the free VRAM (all layers when they
    /// fit, a fraction when they do not, `0` — CPU only — when there is no usable VRAM at all).
    pub local_gpu_layers: u32,
    /// Upper bound of the model context (KV cache included). The effective context is never
    /// above it and may be lower, sized from the free VRAM.
    pub local_max_context: u32,
    /// Quantization of the KV cache, key side: `f16`, `q8_0` or `q4_0`. A quantized cache costs
    /// about half (q8_0) or a quarter (q4_0) of the f16 memory, so the same VRAM buys twice or
    /// four times the context. Default `q8_0`; under pressure the ladder degrades it before
    /// the context shrinks.
    pub local_cache_k: String,
    /// Quantization of the KV cache, value side (same values and default as `local_cache_k`).
    pub local_cache_v: String,
    /// VRAM the bots must never touch, in MiB: the owner's game client and everything else on
    /// the GPU come first. The context (and, under pressure, the GPU offload itself) yields
    /// before this reserve is eaten into.
    pub local_reserve_mib: u32,
    /// Seconds between two VRAM checks; `0` = no monitoring (not recommended with a GPU).
    pub local_poll_secs: u32,
    /// How long to wait for the local server to answer `/health` (a first Vulkan run compiles
    /// its shaders, which can take half a minute or more).
    pub local_start_timeout_secs: u32,
    /// CPU threads for the local server; `0` = let llama.cpp decide.
    pub local_threads: u32,
    /// Build every request from the bot's own data (traits, journal, current state), with a
    /// token budget that follows the VRAM pressure and the bot's activity. `false`: the plain
    /// persona prompt as before.
    pub bot_context: bool,
}

impl LlmConfig {
    /// Steps per director plan, clamped to 1..=5.
    pub fn plan_steps(&self) -> usize {
        usize::from(self.director_plan_steps.clamp(1, 5))
    }

    /// Whether a local GGUF model is configured (local mode: the remote endpoint is ignored).
    pub fn is_local(&self) -> bool {
        !self.local_gguf.trim().is_empty()
    }

    /// The shortest gap between two director requests of one bot, in milliseconds (at least
    /// 30 s).
    pub fn min_gap_ms(&self) -> u64 {
        self.director_min_gap_secs.max(30).saturating_mul(1000)
    }
}

impl std::fmt::Debug for LlmConfig {
    // Hand-written: a base URL may carry a user name, a password or a key; only its host is shown.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlmConfig")
            .field("enabled", &self.enabled)
            .field("base_url_host", &crate::client::url_host(&self.base_url))
            .field("model", &self.model)
            .field("api_key_env", &self.api_key_env)
            .field("timeout_secs", &self.timeout_secs)
            .field("max_concurrent", &self.max_concurrent)
            .field("max_requests_per_minute", &self.max_requests_per_minute)
            .field("daily_token_budget", &self.daily_token_budget)
            .field("temperature", &self.temperature)
            .field("max_reply_tokens", &self.max_reply_tokens)
            .field("director", &self.director)
            .field("director_interval_secs", &self.director_interval_secs)
            .field("director_plan_steps", &self.director_plan_steps)
            .field("director_triggers", &self.director_triggers)
            .field("director_min_gap_secs", &self.director_min_gap_secs)
            .field("director_notes", &self.director_notes)
            .field("director_needs", &self.director_needs)
            .field("local_gguf", &self.local_gguf)
            .field("local_server", &self.local_server)
            .field("local_port", &self.local_port)
            .field("local_gpu_layers", &self.local_gpu_layers)
            .field("local_max_context", &self.local_max_context)
            .field("local_cache_k", &self.local_cache_k)
            .field("local_cache_v", &self.local_cache_v)
            .field("local_reserve_mib", &self.local_reserve_mib)
            .field("local_poll_secs", &self.local_poll_secs)
            .field("bot_context", &self.bot_context)
            .finish()
    }
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: "https://api.deepseek.com".to_string(),
            model: "deepseek-chat".to_string(),
            api_key_env: "DEEPSEEK_API_KEY".to_string(),
            timeout_secs: 20,
            max_concurrent: 2,
            max_requests_per_minute: 30,
            daily_token_budget: 200_000,
            temperature: 0.8,
            max_reply_tokens: 80,
            director: false,
            director_interval_secs: 600,
            director_plan_steps: 3,
            director_triggers: true,
            director_min_gap_secs: 120,
            director_notes: true,
            director_needs: true,
            local_gguf: String::new(),
            local_server: String::new(),
            local_port: 0,
            local_gpu_layers: 0,
            local_max_context: 4096,
            local_cache_k: "q8_0".to_string(),
            local_cache_v: "q8_0".to_string(),
            local_reserve_mib: 4096,
            local_poll_secs: 20,
            local_start_timeout_secs: 120,
            local_threads: 0,
            bot_context: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_shows_the_host_of_the_url_and_nothing_secret() {
        let cfg = LlmConfig {
            base_url: "https://user:p4ss@api.example.com/v1/sk-secret-key".into(),
            ..LlmConfig::default()
        };
        let shown = format!("{cfg:?}");
        assert!(shown.contains("api.example.com"), "{shown}");
        for secret in ["p4ss", "user", "sk-secret-key", "/v1"] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
    }

    #[test]
    fn empty_table_gives_defaults_and_disabled() {
        let cfg: LlmConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg, LlmConfig::default());
        assert!(!cfg.enabled);
        assert_eq!(cfg.base_url, "https://api.deepseek.com");
        assert_eq!(cfg.model, "deepseek-chat");
        assert_eq!(cfg.api_key_env, "DEEPSEEK_API_KEY");
        assert_eq!(cfg.timeout_secs, 20);
        assert_eq!(cfg.max_concurrent, 2);
        assert_eq!(cfg.max_requests_per_minute, 30);
        assert_eq!(cfg.daily_token_budget, 200_000);
        assert_eq!(cfg.max_reply_tokens, 80);
        assert!(!cfg.director);
        assert_eq!(cfg.director_interval_secs, 600);
        assert_eq!(cfg.director_plan_steps, 3);
        assert!(cfg.director_triggers && cfg.director_notes);
        assert_eq!(cfg.director_min_gap_secs, 120);
    }

    #[test]
    fn the_plan_length_and_the_gap_are_clamped_where_they_are_used() {
        let cfg = |steps: u8, gap: u64| LlmConfig {
            director_plan_steps: steps,
            director_min_gap_secs: gap,
            ..LlmConfig::default()
        };
        assert_eq!(cfg(0, 0).plan_steps(), 1);
        assert_eq!(cfg(3, 0).plan_steps(), 3);
        assert_eq!(cfg(200, 0).plan_steps(), 5);
        assert_eq!(cfg(1, 0).min_gap_ms(), 30_000);
        assert_eq!(cfg(1, 120).min_gap_ms(), 120_000);
        let parsed: LlmConfig = serde_json::from_str(
            r#"{"director_plan_steps": 2, "director_triggers": false, "director_min_gap_secs": 300, "director_notes": false}"#,
        )
        .unwrap();
        assert_eq!(parsed.plan_steps(), 2);
        assert!(!parsed.director_triggers && !parsed.director_notes);
        assert_eq!(parsed.min_gap_ms(), 300_000);
    }

    #[test]
    fn director_keys_are_optional_and_parse() {
        let cfg: LlmConfig =
            serde_json::from_str(r#"{"director": true, "director_interval_secs": 90}"#).unwrap();
        assert!(cfg.director);
        assert_eq!(cfg.director_interval_secs, 90);
        assert!(!cfg.enabled);
    }

    #[test]
    fn partial_table_overrides_only_given_fields() {
        let cfg: LlmConfig =
            serde_json::from_str(r#"{"enabled": true, "model": "other", "max_concurrent": 5}"#)
                .unwrap();
        assert!(cfg.enabled);
        assert_eq!(cfg.model, "other");
        assert_eq!(cfg.max_concurrent, 5);
        assert_eq!(cfg.timeout_secs, 20);
    }

    #[test]
    fn the_local_keys_default_off_and_parse() {
        let cfg: LlmConfig = serde_json::from_str("{}").unwrap();
        assert!(!cfg.is_local());
        assert_eq!(cfg.local_gguf, "");
        assert_eq!(cfg.local_server, "");
        assert_eq!(cfg.local_port, 0);
        assert_eq!(cfg.local_gpu_layers, 0, "0 = size from the free VRAM");
        assert_eq!(cfg.local_max_context, 4096);
        assert_eq!(cfg.local_reserve_mib, 4096);
        assert_eq!(cfg.local_poll_secs, 20);
        assert_eq!(cfg.local_start_timeout_secs, 120);
        assert_eq!(cfg.local_threads, 0);
        assert!(cfg.bot_context);
        let cfg: LlmConfig = serde_json::from_str(
            r#"{"local_gguf": "C:/m.gguf", "local_gpu_layers": 12, "bot_context": false}"#,
        )
        .unwrap();
        assert!(cfg.is_local());
        assert_eq!(cfg.local_gpu_layers, 12);
        assert!(!cfg.bot_context);
        // whitespace-only counts as off
        let cfg: LlmConfig = serde_json::from_str(r#"{"local_gguf": " "}"#).unwrap();
        assert!(!cfg.is_local());
    }
}
