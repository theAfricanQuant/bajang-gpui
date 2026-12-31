//! Optional transport adapter for the external `bajang-quant` engine.
//!
//! Supports three modes via [`QuantTransport`]:
//! 1. [`QuantTransport::LocalBinary`] — local `bajang-quant` subprocess binary (`BAJANG_QUANT_BIN`,
//!    sibling next to executable, or `PATH`).
//! 2. [`QuantTransport::RemoteHttp`] — hosted HTTP/HTTPS endpoint (`BAJANG_QUANT_URL` + optional
//!    `BAJANG_QUANT_TOKEN`, or `~/.config/bajang/config.json` fields `quant_url` / `quant_token`).
//! 3. [`QuantTransport::Unavailable`] — free standalone mode when neither is configured.
//!
//! `bajang-gpui` remains 100% open source and compiles cleanly without `bajang-quant`
//! installed. When unavailable, [`QuantSidecar::is_available`] returns `false` and RPC
//! methods return [`SidecarError::NotInstalled`].

use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::Deserialize;

use crate::quant_contract::{EngineRequest, EngineResponse, StrategyDescriptor, SCHEMA_VERSION};

/// Environment variable overriding local sidecar binary discovery.
pub const BIN_ENV_VAR: &str = "BAJANG_QUANT_BIN";

/// Environment variable specifying a remote quant API base URL (HTTPS, or localhost HTTP for dev).
pub const URL_ENV_VAR: &str = "BAJANG_QUANT_URL";

/// Environment variable specifying an optional Bearer license token for the remote quant API.
pub const TOKEN_ENV_VAR: &str = "BAJANG_QUANT_TOKEN";

/// Default timeout for remote `POST /v1/run` requests.
pub const DEFAULT_RUN_TIMEOUT_MS: u64 = 120_000;

/// Default timeout for remote `GET /v1/strategies` requests.
pub const DEFAULT_LIST_TIMEOUT_MS: u64 = 30_000;

/// Executable base name looked up next to the current binary and in `PATH`.
#[cfg(windows)]
const BIN_NAME: &str = "bajang-quant.exe";
#[cfg(not(windows))]
const BIN_NAME: &str = "bajang-quant";

/// Optional fields read from `~/.config/bajang/config.json`.
#[derive(Debug, Default, Deserialize)]
struct QuantFileConfig {
    quant_url: Option<String>,
    quant_token: Option<String>,
}

fn default_config_path() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".config").join("bajang").join("config.json"))
}

fn load_file_config(config_path: Option<&Path>) -> QuantFileConfig {
    config_path
        .filter(|p| p.is_file())
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|raw| serde_json::from_str::<QuantFileConfig>(&raw).ok())
        .unwrap_or_default()
}

/// Active transport selected for the quant engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuantTransport {
    /// Local `bajang-quant` subprocess binary.
    LocalBinary(PathBuf),
    /// Remote HTTP/HTTPS quant engine endpoint.
    RemoteHttp {
        base_url: String,
        token: Option<String>,
    },
    /// No local binary or valid remote endpoint configured.
    Unavailable,
}

/// Errors returned by [`QuantSidecar`] and remote HTTP helpers.
#[derive(Debug)]
pub enum SidecarError {
    /// No `bajang-quant` binary or remote endpoint is configured.
    NotInstalled,
    /// Remote URL is malformed or uses insecure HTTP on a non-local host.
    InvalidUrl(String),
    /// Remote HTTP endpoint returned a non-2xx status code.
    HttpStatus { status: u16, message: String },
    /// Remote HTTP transport error (connection, TLS, timeout).
    Http(String),
    /// Failed to spawn process or read/write stdio pipes.
    Io(std::io::Error),
    /// The sidecar exited with a non-zero status code.
    ProcessFailed {
        command: String,
        code: Option<i32>,
        stderr: String,
    },
    /// Failed to serialize a request or deserialize a response payload.
    Json(serde_json::Error),
    /// Response `schema_version` does not match [`SCHEMA_VERSION`].
    SchemaMismatch { expected: String, found: String },
}

impl fmt::Display for SidecarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled => write!(
                f,
                "bajang-quant engine is not configured (set {URL_ENV_VAR} or {BIN_ENV_VAR})"
            ),
            Self::InvalidUrl(msg) => write!(f, "{msg}"),
            Self::HttpStatus { message, .. } => write!(f, "{message}"),
            Self::Http(msg) => write!(f, "remote quant request failed: {msg}"),
            Self::Io(err) => write!(f, "sidecar I/O error: {err}"),
            Self::ProcessFailed {
                command,
                code,
                stderr,
            } => {
                let status = code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".to_string());
                let detail = stderr.trim();
                if detail.is_empty() {
                    write!(f, "sidecar command '{command}' failed with exit {status}")
                } else {
                    write!(
                        f,
                        "sidecar command '{command}' failed with exit {status}: {detail}"
                    )
                }
            }
            Self::Json(err) => write!(f, "sidecar JSON error: {err}"),
            Self::SchemaMismatch { expected, found } => write!(
                f,
                "sidecar schema_version mismatch: expected '{expected}', found '{found}'"
            ),
        }
    }
}

impl std::error::Error for SidecarError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Json(err) => Some(err),
            Self::NotInstalled
            | Self::InvalidUrl(_)
            | Self::HttpStatus { .. }
            | Self::Http(_)
            | Self::ProcessFailed { .. }
            | Self::SchemaMismatch { .. } => None,
        }
    }
}

impl From<std::io::Error> for SidecarError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for SidecarError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

/// Normalize and validate a remote quant API base URL.
///
/// Accepts `https://...` and local loopback `http://127.0.0.1...` / `http://localhost...`
/// (for offline testing and local dev). Rejects insecure remote `http://` URLs.
/// Trailing slashes are stripped so callers can safely append `/v1/run` or `/v1/strategies`.
pub fn normalize_remote_url(raw: &str) -> Result<String, SidecarError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(SidecarError::InvalidUrl(
            "Quant API URL must not be empty.".to_string(),
        ));
    }

    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("https://") {
        let host = rest.split('/').next().unwrap_or_default();
        if host.is_empty() {
            return Err(SidecarError::InvalidUrl(format!(
                "Invalid quant API URL (missing host): {trimmed}"
            )));
        }
        return Ok(trimmed.to_string());
    }

    if let Some(rest) = lower.strip_prefix("http://") {
        let authority = rest.split('/').next().unwrap_or_default();
        let host = authority.split(':').next().unwrap_or_default();
        if host == "127.0.0.1" || host == "localhost" {
            return Ok(trimmed.to_string());
        }
        return Err(SidecarError::InvalidUrl(format!(
            "Insecure remote HTTP URL rejected: {trimmed}. Use https:// (or http://localhost / http://127.0.0.1 for local testing)."
        )));
    }

    Err(SidecarError::InvalidUrl(format!(
        "Unsupported quant API URL scheme: {trimmed}. Use https://."
    )))
}

fn map_http_status_message(status: u16) -> String {
    match status {
        401 | 403 => "Invalid or expired Pro license token.".to_string(),
        402 => "Pro subscription required.".to_string(),
        code => format!("Remote quant engine returned HTTP {code}."),
    }
}

fn build_http_agent(timeout_ms: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(timeout_ms.max(1))))
        .build()
        .new_agent()
}

fn normalize_token(token: Option<&str>) -> Option<&str> {
    token.map(str::trim).filter(|t| !t.is_empty())
}

/// Execute an [`EngineRequest`] against a remote quant HTTP endpoint
/// (`POST <trimmed_base_url>/v1/run`) and validate the returned `schema_version`.
pub fn run_remote_json(
    base_url: &str,
    token: Option<&str>,
    req: &EngineRequest,
    timeout_ms: u64,
) -> Result<EngineResponse, SidecarError> {
    let normalized = normalize_remote_url(base_url)?;
    let url = format!("{normalized}/v1/run");
    let payload = serde_json::to_vec(req)?;
    let agent = build_http_agent(timeout_ms);

    let mut request = agent
        .post(&url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json");
    if let Some(tok) = normalize_token(token) {
        request = request.header("Authorization", &format!("Bearer {tok}"));
    }

    let response = request.send(&payload[..]).map_err(|err| match err {
        ureq::Error::StatusCode(code) => SidecarError::HttpStatus {
            status: code,
            message: map_http_status_message(code),
        },
        other => SidecarError::Http(other.to_string()),
    })?;

    let body = response
        .into_body()
        .read_to_string()
        .map_err(|err| SidecarError::Http(err.to_string()))?;

    let decoded: EngineResponse = serde_json::from_str(&body)?;
    validate_schema_version(&decoded.schema_version)?;
    Ok(decoded)
}

/// Query available strategies from a remote quant HTTP endpoint
/// (`GET <trimmed_base_url>/v1/strategies`).
pub fn list_remote_strategies(
    base_url: &str,
    token: Option<&str>,
    timeout_ms: u64,
) -> Result<Vec<StrategyDescriptor>, SidecarError> {
    let normalized = normalize_remote_url(base_url)?;
    let url = format!("{normalized}/v1/strategies");
    let agent = build_http_agent(timeout_ms);

    let mut request = agent.get(&url).header("Accept", "application/json");
    if let Some(tok) = normalize_token(token) {
        request = request.header("Authorization", &format!("Bearer {tok}"));
    }

    let response = request.call().map_err(|err| match err {
        ureq::Error::StatusCode(code) => SidecarError::HttpStatus {
            status: code,
            message: map_http_status_message(code),
        },
        other => SidecarError::Http(other.to_string()),
    })?;

    let body = response
        .into_body()
        .read_to_string()
        .map_err(|err| SidecarError::Http(err.to_string()))?;

    let strategies: Vec<StrategyDescriptor> = serde_json::from_str(&body)?;
    Ok(strategies)
}

/// Handle to an optional `bajang-quant` engine (local binary or remote HTTP API).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuantSidecar {
    transport: QuantTransport,
}

impl QuantSidecar {
    /// Discover the quant engine transport in order:
    /// 1. `BAJANG_QUANT_BIN` environment variable (if pointing to an existing file)
    /// 2. `BAJANG_QUANT_URL` environment variable or config `quant_url` (validated HTTPS or localhost HTTP)
    /// 3. Sibling `bajang-quant` next to the current executable, then `PATH` lookup
    /// 4. [`QuantTransport::Unavailable`]
    pub fn discover() -> Self {
        let env_bin = std::env::var_os(BIN_ENV_VAR);
        let env_url = std::env::var(URL_ENV_VAR).ok();
        let env_token = std::env::var(TOKEN_ENV_VAR).ok();
        let config_path = default_config_path();
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let path_env = std::env::var_os("PATH");
        let transport = resolve_transport(
            env_bin.as_deref(),
            env_url.as_deref(),
            env_token.as_deref(),
            config_path.as_deref(),
            exe_dir.as_deref(),
            path_env.as_deref(),
        );
        Self { transport }
    }

    /// Construct a sidecar from an explicit [`QuantTransport`].
    pub fn from_transport(transport: QuantTransport) -> Self {
        Self { transport }
    }

    /// Construct a sidecar pointing at an explicit local binary path.
    pub fn from_path(path: impl Into<PathBuf>) -> Self {
        Self {
            transport: QuantTransport::LocalBinary(path.into()),
        }
    }

    /// Construct an explicitly unavailable sidecar handle.
    pub fn none() -> Self {
        Self {
            transport: QuantTransport::Unavailable,
        }
    }

    /// The resolved [`QuantTransport`].
    pub fn transport(&self) -> &QuantTransport {
        &self.transport
    }

    /// Resolved path to the local binary, if using [`QuantTransport::LocalBinary`].
    pub fn binary_path(&self) -> Option<&Path> {
        match &self.transport {
            QuantTransport::LocalBinary(path) => Some(path.as_path()),
            QuantTransport::RemoteHttp { .. } | QuantTransport::Unavailable => None,
        }
    }

    /// Returns `true` if a local binary exists on disk or a remote endpoint is configured.
    pub fn is_available(&self) -> bool {
        match &self.transport {
            QuantTransport::LocalBinary(path) => path.is_file(),
            QuantTransport::RemoteHttp { .. } => true,
            QuantTransport::Unavailable => false,
        }
    }

    /// Query available strategies from the configured transport.
    pub fn list_strategies(&self) -> Result<Vec<StrategyDescriptor>, SidecarError> {
        match &self.transport {
            QuantTransport::LocalBinary(path) => {
                if !path.is_file() {
                    return Err(SidecarError::NotInstalled);
                }
                let output = Command::new(path)
                    .arg("list-strategies")
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .output()?;

                if !output.status.success() {
                    return Err(SidecarError::ProcessFailed {
                        command: "list-strategies".to_string(),
                        code: output.status.code(),
                        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                    });
                }

                let strategies: Vec<StrategyDescriptor> = serde_json::from_slice(&output.stdout)?;
                Ok(strategies)
            }
            QuantTransport::RemoteHttp { base_url, token } => {
                list_remote_strategies(base_url, token.as_deref(), DEFAULT_LIST_TIMEOUT_MS)
            }
            QuantTransport::Unavailable => Err(SidecarError::NotInstalled),
        }
    }

    /// Execute an [`EngineRequest`] via the configured transport and validate
    /// the returned `schema_version`.
    pub fn run_json(&self, req: &EngineRequest) -> Result<EngineResponse, SidecarError> {
        match &self.transport {
            QuantTransport::LocalBinary(path) => {
                if !path.is_file() {
                    return Err(SidecarError::NotInstalled);
                }
                let payload = serde_json::to_vec(req)?;

                let mut child = Command::new(path)
                    .args(["run-json", "--request", "-"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()?;

                if let Some(mut stdin) = child.stdin.take() {
                    stdin.write_all(&payload)?;
                }

                let output = child.wait_with_output()?;
                if !output.status.success() {
                    return Err(SidecarError::ProcessFailed {
                        command: "run-json".to_string(),
                        code: output.status.code(),
                        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                    });
                }

                let response: EngineResponse = serde_json::from_slice(&output.stdout)?;
                validate_schema_version(&response.schema_version)?;
                Ok(response)
            }
            QuantTransport::RemoteHttp { base_url, token } => {
                run_remote_json(base_url, token.as_deref(), req, DEFAULT_RUN_TIMEOUT_MS)
            }
            QuantTransport::Unavailable => Err(SidecarError::NotInstalled),
        }
    }
}

/// Validate that a sidecar response `schema_version` matches [`SCHEMA_VERSION`].
pub fn validate_schema_version(found: &str) -> Result<(), SidecarError> {
    if found == SCHEMA_VERSION {
        Ok(())
    } else {
        Err(SidecarError::SchemaMismatch {
            expected: SCHEMA_VERSION.to_string(),
            found: found.to_string(),
        })
    }
}

fn resolve_transport(
    env_bin: Option<&OsStr>,
    env_url: Option<&str>,
    env_token: Option<&str>,
    config_path: Option<&Path>,
    exe_dir: Option<&Path>,
    path_env: Option<&OsStr>,
) -> QuantTransport {
    // 1. Explicit BAJANG_QUANT_BIN wins.
    if let Some(raw) = env_bin {
        if !raw.is_empty() {
            let candidate = PathBuf::from(raw);
            if candidate.is_file() {
                return QuantTransport::LocalBinary(candidate);
            }
        }
    }

    // 2. Remote HTTP endpoint (env var, falling back to ~/.config/bajang/config.json).
    let file_cfg = load_file_config(config_path);
    let raw_url = env_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            file_cfg
                .quant_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    if let Some(url) = raw_url {
        if let Ok(base_url) = normalize_remote_url(url) {
            let token = env_token
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| {
                    file_cfg
                        .quant_token
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                });
            return QuantTransport::RemoteHttp { base_url, token };
        }
    }

    // 3. Default local binary discovery (sibling next to executable, then PATH).
    if let Some(path) = resolve_binary(None, exe_dir, path_env) {
        return QuantTransport::LocalBinary(path);
    }

    // 4. Free standalone mode.
    QuantTransport::Unavailable
}

fn resolve_binary(
    env_bin: Option<&OsStr>,
    exe_dir: Option<&Path>,
    path_env: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(raw) = env_bin {
        if !raw.is_empty() {
            let candidate = PathBuf::from(raw);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    if let Some(dir) = exe_dir {
        let sibling = dir.join(BIN_NAME);
        if sibling.is_file() {
            return Some(sibling);
        }
    }

    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            let candidate = dir.join(BIN_NAME);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quant_contract::{CostParams, DateRange};
    use chrono::{TimeZone, Utc};
    use std::collections::BTreeMap;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "bajang_sidecar_{prefix}_{}_{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_mock_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, body).expect("write mock script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&path).expect("metadata").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).expect("chmod +x");
        }
        path
    }

    fn sample_request() -> EngineRequest {
        EngineRequest {
            tickers: vec!["XAUUSD".to_string()],
            strategy_ids: vec!["ib_demo".to_string()],
            date_range: Some(DateRange {
                start: Some(Utc.with_ymd_and_hms(2025, 1, 1, 0, 0, 0).unwrap()),
                end: Some(Utc.with_ymd_and_hms(2025, 1, 31, 0, 0, 0).unwrap()),
            }),
            session: "utc_daily".to_string(),
            params: BTreeMap::new(),
            ambiguity_policy: "ohlc".to_string(),
            costs: CostParams::default(),
            initial_cash: 100_000.0,
        }
    }

    #[test]
    fn missing_binary_returns_not_installed_without_panic() {
        let sidecar = QuantSidecar::none();
        assert!(!sidecar.is_available());
        assert!(matches!(
            sidecar.list_strategies(),
            Err(SidecarError::NotInstalled)
        ));
        assert!(matches!(
            sidecar.run_json(&sample_request()),
            Err(SidecarError::NotInstalled)
        ));

        let missing = QuantSidecar::from_path("/nonexistent/path/to/bajang-quant");
        assert!(!missing.is_available());
        assert!(matches!(
            missing.list_strategies(),
            Err(SidecarError::NotInstalled)
        ));
    }

    #[test]
    fn resolve_binary_prefers_env_then_sibling_then_path() {
        let env_dir = TempDir::new("env");
        let sib_dir = TempDir::new("sib");
        let path_dir = TempDir::new("path");

        let env_bin = write_mock_script(env_dir.path(), "custom-quant", "#!/bin/sh\n");
        let sib_bin = write_mock_script(sib_dir.path(), BIN_NAME, "#!/bin/sh\n");
        let path_bin = write_mock_script(path_dir.path(), BIN_NAME, "#!/bin/sh\n");

        // Env wins over sibling and PATH.
        assert_eq!(
            resolve_binary(
                Some(env_bin.as_os_str()),
                Some(sib_dir.path()),
                Some(path_dir.path().as_os_str())
            ),
            Some(env_bin.clone())
        );

        // Sibling wins over PATH when env is absent or points to a missing file.
        let missing_env = OsStr::new("/does/not/exist/bajang-quant");
        assert_eq!(
            resolve_binary(
                Some(missing_env),
                Some(sib_dir.path()),
                Some(path_dir.path().as_os_str())
            ),
            Some(sib_bin)
        );

        // PATH fallback when env and sibling are absent.
        assert_eq!(
            resolve_binary(None, None, Some(path_dir.path().as_os_str())),
            Some(path_bin)
        );

        // None when nothing exists.
        assert_eq!(resolve_binary(None, None, None), None);
    }

    #[test]
    fn schema_version_validation_rejects_mismatch() {
        assert!(validate_schema_version(SCHEMA_VERSION).is_ok());

        for bad in ["0.1.0", "0.3.0", "1.0.0", ""] {
            let err = validate_schema_version(bad).expect_err("must reject mismatch");
            assert!(matches!(
                err,
                SidecarError::SchemaMismatch { ref expected, ref found }
                    if expected == SCHEMA_VERSION && found == bad
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn mock_sidecar_list_strategies_and_run_json_end_to_end() {
        let dir = TempDir::new("mock");
        let script = r#"#!/bin/sh
case "$1" in
  list-strategies)
    cat <<'EOF'
[{"id":"ib_demo","name":"IB Demo","description":"Bullish IB and Bearish IB demo","category":"intraday","params_schema":{"type":"object"},"overlay_kinds":["segments","bands"]}]
EOF
    ;;
  run-json)
    if [ "$2" != "--request" ] || [ "$3" != "-" ] || [ "$#" -ne 3 ]; then
      echo "error: run-json requires --request <path|->" >&2
      exit 2
    fi
    req=$(cat)
    case "$req" in
      *'"XAUUSD"'*) ;;
      *) echo "missing ticker in stdin" >&2; exit 2 ;;
    esac
    cat <<'EOF'
{"schema_version":"0.2.0","results":[{"ticker":"XAUUSD","strategy_id":"ib_demo","summary":{"net_pnl":512.0},"robustness":{"score":0.9},"verdict":"pass","trades":[],"equity":[],"chart_payload":{"segments":[{"t0":"2025-01-02T14:30:00Z","t1":"2025-01-02T16:00:00Z","price":2650.5,"label":"IBH","role":"ibh"}],"bands":[{"t0":"2025-01-02T14:30:00Z","t1":"2025-01-02T16:00:00Z","y_low":2640.0,"y_high":2650.5,"label":"Bullish IB","role":"bullish_ib"}],"markers":[{"ts_utc":"2025-01-02T14:35:00Z","price":2651.0,"side":"long","label":"Entry"}],"series":[{"name":"mid","points":[["2025-01-02T14:30:00Z",2645.25]]}]}}]}
EOF
    ;;
  *)
    echo "unknown command: $1" >&2
    exit 1
    ;;
esac
"#;
        let bin = write_mock_script(dir.path(), BIN_NAME, script);
        let sidecar = QuantSidecar::from_path(bin);
        assert!(sidecar.is_available());

        let strategies = sidecar.list_strategies().expect("list_strategies");
        assert_eq!(strategies.len(), 1);
        assert_eq!(strategies[0].id, "ib_demo");
        assert_eq!(strategies[0].overlay_kinds, vec!["segments", "bands"]);

        let response = sidecar.run_json(&sample_request()).expect("run_json");
        assert_eq!(response.schema_version, SCHEMA_VERSION);
        assert_eq!(response.results.len(), 1);
        let result = &response.results[0];
        assert_eq!(result.ticker, "XAUUSD");
        assert_eq!(result.verdict, "pass");
        assert_eq!(result.chart_payload.segments.len(), 1);
        assert_eq!(result.chart_payload.segments[0].role, "ibh");
        assert_eq!(result.chart_payload.bands.len(), 1);
        assert_eq!(result.chart_payload.bands[0].label, "Bullish IB");
        assert_eq!(result.chart_payload.bands[0].role, "bullish_ib");
        assert_eq!(result.chart_payload.markers.len(), 1);
        assert_eq!(result.chart_payload.series.len(), 1);
        assert_eq!(result.chart_payload.series[0].points[0].1, 2645.25);
    }

    #[cfg(unix)]
    #[test]
    fn mock_sidecar_rejects_mismatched_schema_version() {
        let dir = TempDir::new("mismatch");
        let script = r#"#!/bin/sh
cat <<'EOF'
{"schema_version":"9.9.9","results":[]}
EOF
"#;
        let bin = write_mock_script(dir.path(), BIN_NAME, script);
        let sidecar = QuantSidecar::from_path(bin);

        let err = sidecar
            .run_json(&sample_request())
            .expect_err("schema mismatch must fail");
        assert!(matches!(
            err,
            SidecarError::SchemaMismatch { ref expected, ref found }
                if expected == SCHEMA_VERSION && found == "9.9.9"
        ));
    }

    #[test]
    fn normalize_remote_url_validates_scheme_host_and_trailing_slash() {
        assert_eq!(
            normalize_remote_url("https://api.example.com").unwrap(),
            "https://api.example.com"
        );
        assert_eq!(
            normalize_remote_url("  https://api.example.com/quant///  ").unwrap(),
            "https://api.example.com/quant"
        );
        assert_eq!(
            normalize_remote_url("http://127.0.0.1:8080/").unwrap(),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            normalize_remote_url("http://localhost:3000///").unwrap(),
            "http://localhost:3000"
        );
        assert_eq!(
            normalize_remote_url("http://localhost").unwrap(),
            "http://localhost"
        );

        for bad in [
            "",
            "   ",
            "https://",
            "http://example.com",
            "http://example.com:8080",
            "http://127.0.0.1.evil.com",
            "http://localhost.evil.com",
            "ftp://api.example.com",
            "api.example.com",
        ] {
            let err = normalize_remote_url(bad).expect_err(&format!("must reject {bad:?}"));
            assert!(
                matches!(err, SidecarError::InvalidUrl(_)),
                "unexpected error for {bad:?}: {err}"
            );
        }
    }

    #[test]
    fn resolve_transport_priority_and_config_fallback() {
        let env_dir = TempDir::new("t_env");
        let sib_dir = TempDir::new("t_sib");
        let path_dir = TempDir::new("t_path");
        let cfg_dir = TempDir::new("t_cfg");

        let env_bin = write_mock_script(env_dir.path(), "custom-quant", "#!/bin/sh\n");
        let sib_bin = write_mock_script(sib_dir.path(), BIN_NAME, "#!/bin/sh\n");
        let _path_bin = write_mock_script(path_dir.path(), BIN_NAME, "#!/bin/sh\n");

        let cfg_path = cfg_dir.path().join("config.json");
        fs::write(
            &cfg_path,
            r#"{"quant_url":"https://cfg.example.com/","quant_token":"cfg-tok"}"#,
        )
        .unwrap();

        // 1. BAJANG_QUANT_BIN wins over BAJANG_QUANT_URL, config, sibling, and PATH.
        assert_eq!(
            resolve_transport(
                Some(env_bin.as_os_str()),
                Some("https://env.example.com/"),
                Some("env-tok"),
                Some(&cfg_path),
                Some(sib_dir.path()),
                Some(path_dir.path().as_os_str()),
            ),
            QuantTransport::LocalBinary(env_bin)
        );

        // 2. BAJANG_QUANT_URL wins over config, sibling, and PATH.
        assert_eq!(
            resolve_transport(
                None,
                Some("https://env.example.com///"),
                Some("env-tok"),
                Some(&cfg_path),
                Some(sib_dir.path()),
                Some(path_dir.path().as_os_str()),
            ),
            QuantTransport::RemoteHttp {
                base_url: "https://env.example.com".to_string(),
                token: Some("env-tok".to_string()),
            }
        );

        // 3. Config quant_url / quant_token used when env vars are absent.
        assert_eq!(
            resolve_transport(
                None,
                None,
                None,
                Some(&cfg_path),
                Some(sib_dir.path()),
                Some(path_dir.path().as_os_str()),
            ),
            QuantTransport::RemoteHttp {
                base_url: "https://cfg.example.com".to_string(),
                token: Some("cfg-tok".to_string()),
            }
        );

        // 4. Insecure remote HTTP URL is rejected, falling back to sibling local binary.
        assert_eq!(
            resolve_transport(
                None,
                Some("http://insecure.example.com"),
                Some("tok"),
                None,
                Some(sib_dir.path()),
                Some(path_dir.path().as_os_str()),
            ),
            QuantTransport::LocalBinary(sib_bin)
        );

        // 5. Unavailable when nothing valid is configured.
        assert_eq!(
            resolve_transport(None, Some("http://insecure.example.com"), None, None, None, None),
            QuantTransport::Unavailable
        );
    }

    fn spawn_mock_http_server(
        status_line: &'static str,
        body: &'static str,
    ) -> (String, std::thread::JoinHandle<String>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let base_url = format!("http://{addr}/");

        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("read timeout");

            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let header_end = loop {
                let n = stream.read(&mut chunk).expect("read request");
                if n == 0 {
                    break None;
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(pos + 4);
                }
            };

            if let Some(end) = header_end {
                let headers = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                let content_len = headers
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                while buf.len() < end + content_len {
                    let n = stream.read(&mut chunk).expect("read body");
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
            }

            let resp = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).expect("write response");
            let _ = stream.flush();
            String::from_utf8_lossy(&buf).into_owned()
        });

        (base_url, handle)
    }

    #[test]
    fn remote_http_run_json_and_list_strategies_round_trip() {
        let run_body = r#"{"schema_version":"0.2.0","results":[{"ticker":"XAUUSD","strategy_id":"ib_demo","summary":{"net_pnl":512.0},"robustness":{"score":0.9},"verdict":"pass","trades":[],"equity":[],"chart_payload":{"segments":[],"bands":[],"markers":[],"series":[]}}]}"#;
        let (base_url, handle) = spawn_mock_http_server("200 OK", run_body);

        let sidecar = QuantSidecar::from_transport(QuantTransport::RemoteHttp {
            base_url,
            token: Some("pro-license-123".to_string()),
        });
        assert!(sidecar.is_available());
        assert!(sidecar.binary_path().is_none());

        let resp = sidecar.run_json(&sample_request()).expect("remote run_json");
        assert_eq!(resp.schema_version, SCHEMA_VERSION);
        assert_eq!(resp.results.len(), 1);
        assert_eq!(resp.results[0].ticker, "XAUUSD");
        assert_eq!(resp.results[0].verdict, "pass");

        let raw_req = handle.join().expect("server thread");
        let lower_req = raw_req.to_ascii_lowercase();
        assert!(raw_req.starts_with("POST /v1/run HTTP/1.1\r\n"));
        assert!(lower_req.contains("authorization: bearer pro-license-123"));
        assert!(lower_req.contains("content-type: application/json"));
        assert!(raw_req.contains("\"XAUUSD\""));

        let list_body = r#"[{"id":"ib_demo","name":"IB Demo","description":"Demo","category":"intraday","params_schema":{},"overlay_kinds":["bands"]}]"#;
        let (list_url, list_handle) = spawn_mock_http_server("200 OK", list_body);
        let list = list_remote_strategies(&list_url, Some("tok-abc"), 5_000)
            .expect("list_remote_strategies");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "ib_demo");

        let raw_list_req = list_handle.join().expect("list server thread");
        assert!(raw_list_req.starts_with("GET /v1/strategies HTTP/1.1\r\n"));
        assert!(raw_list_req
            .to_ascii_lowercase()
            .contains("authorization: bearer tok-abc"));
    }

    #[test]
    fn remote_http_maps_auth_and_billing_errors_cleanly() {
        for (status_line, expected_code, expected_msg) in [
            ("401 Unauthorized", 401, "Invalid or expired Pro license token."),
            ("403 Forbidden", 403, "Invalid or expired Pro license token."),
            ("402 Payment Required", 402, "Pro subscription required."),
        ] {
            let (base_url, handle) = spawn_mock_http_server(status_line, r#"{"error":"denied"}"#);
            let err = run_remote_json(&base_url, Some("bad-tok"), &sample_request(), 5_000)
                .expect_err("must map HTTP status error");
            let _ = handle.join();
            assert!(
                matches!(err, SidecarError::HttpStatus { status, ref message } if status == expected_code && message == expected_msg),
                "unexpected error for {status_line}: {err:?}"
            );
            assert_eq!(err.to_string(), expected_msg);
        }
    }

    #[test]
    fn remote_http_rejects_schema_mismatch() {
        let (base_url, handle) =
            spawn_mock_http_server("200 OK", r#"{"schema_version":"9.9.9","results":[]}"#);
        let err = run_remote_json(&base_url, None, &sample_request(), 5_000)
            .expect_err("must reject schema mismatch");
        let _ = handle.join();
        assert!(matches!(
            err,
            SidecarError::SchemaMismatch { ref expected, ref found }
                if expected == SCHEMA_VERSION && found == "9.9.9"
        ));
    }
}
