//! Optional subprocess adapter for the external `bajang-quant` CLI binary.
//!
//! `bajang-gpui` remains 100% open source and compiles cleanly without
//! `bajang-quant` installed. When the binary is absent, [`QuantSidecar::is_available`]
//! returns `false` and RPC methods return [`SidecarError::NotInstalled`].

use std::ffi::OsStr;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::quant_contract::{EngineRequest, EngineResponse, StrategyDescriptor, SCHEMA_VERSION};

/// Environment variable overriding sidecar binary discovery.
pub const BIN_ENV_VAR: &str = "BAJANG_QUANT_BIN";

/// Executable base name looked up next to the current binary and in `PATH`.
#[cfg(windows)]
const BIN_NAME: &str = "bajang-quant.exe";
#[cfg(not(windows))]
const BIN_NAME: &str = "bajang-quant";

/// Errors returned by [`QuantSidecar`] operations.
#[derive(Debug)]
pub enum SidecarError {
    /// No `bajang-quant` binary was found or configured path does not exist.
    NotInstalled,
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
                "bajang-quant sidecar binary is not installed (set {BIN_ENV_VAR} or place {BIN_NAME} on PATH)"
            ),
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
            Self::NotInstalled | Self::ProcessFailed { .. } | Self::SchemaMismatch { .. } => None,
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

/// Handle to an optional `bajang-quant` sidecar binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuantSidecar {
    binary: Option<PathBuf>,
}

impl QuantSidecar {
    /// Discover the sidecar binary in order:
    /// 1. `BAJANG_QUANT_BIN` environment variable
    /// 2. Sibling `bajang-quant` next to the current executable
    /// 3. `PATH` lookup for `bajang-quant`
    pub fn discover() -> Self {
        let env_bin = std::env::var_os(BIN_ENV_VAR);
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let path_env = std::env::var_os("PATH");
        let binary = resolve_binary(env_bin.as_deref(), exe_dir.as_deref(), path_env.as_deref());
        Self { binary }
    }

    /// Construct a sidecar pointing at an explicit binary path.
    pub fn from_path(path: impl Into<PathBuf>) -> Self {
        Self {
            binary: Some(path.into()),
        }
    }

    /// Construct an explicitly unavailable sidecar handle.
    pub fn none() -> Self {
        Self { binary: None }
    }

    /// Resolved path to the binary, if any.
    pub fn binary_path(&self) -> Option<&Path> {
        self.binary.as_deref()
    }

    /// Returns `true` if a binary path was resolved and points to an existing file.
    pub fn is_available(&self) -> bool {
        self.binary.as_deref().is_some_and(Path::is_file)
    }

    /// Query available strategies from the sidecar (`bajang-quant list-strategies`).
    pub fn list_strategies(&self) -> Result<Vec<StrategyDescriptor>, SidecarError> {
        let bin = self.require_binary()?;
        let output = Command::new(bin)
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

    /// Execute an [`EngineRequest`] via `bajang-quant run-json --request -` and validate
    /// the returned `schema_version`.
    pub fn run_json(&self, req: &EngineRequest) -> Result<EngineResponse, SidecarError> {
        let bin = self.require_binary()?;
        let payload = serde_json::to_vec(req)?;

        let mut child = Command::new(bin)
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

    fn require_binary(&self) -> Result<&Path, SidecarError> {
        match self.binary.as_deref() {
            Some(path) if path.is_file() => Ok(path),
            _ => Err(SidecarError::NotInstalled),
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
}
