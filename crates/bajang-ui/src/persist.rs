//! Durable chart state with guarded reads and atomic replacement.
use crate::drawings::{Drawing, DrawingStore};
use crate::indicator_ui::{IndicatorInstance, IndicatorListState};
use crate::news_view::NewsPrefs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartPersistState {
    pub drawings: DrawingStore,
    pub indicators: IndicatorListState,
    #[serde(default = "default_true")]
    pub show_volume: bool,
    #[serde(default)]
    pub show_session_demarcators: bool,
    #[serde(default)]
    pub templates: Vec<ChartTemplate>,
    #[serde(default)]
    pub news_prefs: NewsPrefs,
    #[serde(default)]
    pub custom_yahoo_symbols: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ChartTemplate {
    pub name: String,
    pub indicators: Vec<IndicatorInstance>,
    pub show_volume: bool,
    pub show_session_demarcators: bool,
    pub ib_bars: usize,
}

fn default_true() -> bool {
    true
}
impl Default for ChartPersistState {
    fn default() -> Self {
        Self {
            drawings: DrawingStore::default(),
            indicators: IndicatorListState::default(),
            show_volume: true,
            show_session_demarcators: false,
            templates: Vec::new(),
            news_prefs: NewsPrefs::default(),
            custom_yahoo_symbols: Vec::new(),
        }
    }
}

impl ChartTemplate {
    pub fn apply_to(&self, indicators: &mut IndicatorListState) -> usize {
        indicators.replace_with_fresh_ids(&self.indicators);
        crate::overlays::clamp_ib_bars(self.ib_bars)
    }
}

#[derive(Debug)]
pub struct PersistError(pub String);
impl std::fmt::Display for PersistError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PersistError {}

pub fn chart_state_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join(".local/share/bajang/chart_state.json"))
}

pub fn load(path: &Path) -> Result<ChartPersistState, PersistError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ChartPersistState::default());
        }
        Err(e) => return Err(PersistError(format!("cannot read chart state: {e}"))),
    };
    let mut state: ChartPersistState = serde_json::from_slice(&bytes)
        .map_err(|e| PersistError(format!("invalid chart state JSON: {e}")))?;
    state.drawings.migrate_legacy_keys();
    for drawing_state in state.drawings.by_key.values_mut() {
        drawing_state.pending = None;
    }
    state.indicators.reset_ephemeral_and_ids();
    Ok(state)
}

pub fn load_guarded(path: &Path) -> (ChartPersistState, bool, Option<String>) {
    match load(path) {
        Ok(state) => (state, true, None),
        Err(err) => (ChartPersistState::default(), false, Some(err.to_string())),
    }
}

fn finite(state: &ChartPersistState) -> bool {
    state
        .drawings
        .by_key
        .values()
        .flat_map(|s| &s.items)
        .all(|d| match d {
            Drawing::Box { p1, p2 } | Drawing::Trendline { p1, p2 } => {
                p1.price.is_finite() && p2.price.is_finite()
            }
            Drawing::HLine { price, .. } => price.is_finite(),
            Drawing::VLine { .. } => true,
        })
}

pub fn save(path: &Path, state: &ChartPersistState) -> Result<(), PersistError> {
    if !finite(state) {
        return Err(PersistError(
            "chart state contains a non-finite price".into(),
        ));
    }
    let payload = serde_json::to_vec_pretty(state)
        .map_err(|e| PersistError(format!("cannot encode chart state: {e}")))?;
    let parent = path
        .parent()
        .ok_or_else(|| PersistError("chart state path has no parent".into()))?;
    fs::create_dir_all(parent)
        .map_err(|e| PersistError(format!("cannot create chart state directory: {e}")))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = parent.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(&payload)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        Ok::<(), std::io::Error>(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|e| PersistError(format!("cannot save chart state: {e}")))
}

pub fn save_if_ready(
    path: &Path,
    state: &ChartPersistState,
    ready: bool,
) -> Result<(), PersistError> {
    if !ready {
        return Err(PersistError(
            "chart state storage is disabled after a guarded load failure".into(),
        ));
    }
    save(path, state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawings::{DrawingPoint, DrawingTool};
    use crate::indicator_ui::MaKind;
    use std::time::{SystemTime, UNIX_EPOCH};
    fn dir() -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("bajang-chart-state-{}-{n}", std::process::id()));
        fs::create_dir_all(&p).unwrap();
        p
    }
    #[test]
    fn missing_file_is_empty() {
        let p = dir().join("chart_state.json");
        let (state, ready, notice) = load_guarded(&p);
        assert!(ready);
        assert!(notice.is_none());
        assert!(state.drawings.by_key.is_empty());
    }
    #[test]
    fn older_json_uses_display_defaults() {
        let p = dir().join("chart_state.json");
        fs::write(
            &p,
            br#"{"drawings":{"by_key":{}},"indicators":{"items":[]}}"#,
        )
        .unwrap();
        let loaded = load(&p).unwrap();
        assert!(loaded.show_volume);
        assert!(!loaded.show_session_demarcators);
        assert!(loaded.templates.is_empty());
        assert!(loaded.custom_yahoo_symbols.is_empty());
    }
    #[test]
    fn custom_yahoo_symbols_round_trip() {
        let p = dir().join("chart_state.json");
        let state = ChartPersistState {
            custom_yahoo_symbols: vec!["ES=F".into(), "BTC-USD".into(), "^GSPC".into()],
            ..Default::default()
        };
        save(&p, &state).unwrap();
        let loaded = load(&p).unwrap();
        assert_eq!(loaded.custom_yahoo_symbols, state.custom_yahoo_symbols);
    }
    #[test]
    fn templates_round_trip() {
        let p = dir().join("chart_state.json");
        let mut state = ChartPersistState::default();
        let mut list = IndicatorListState::default();
        list.add_ma();
        state.templates.push(ChartTemplate {
            name: "Setup 1".into(),
            indicators: list.items,
            show_volume: false,
            show_session_demarcators: true,
            ib_bars: 9,
        });
        save(&p, &state).unwrap();
        assert_eq!(load(&p).unwrap().templates, state.templates);
    }
    #[test]
    fn applying_template_uses_fresh_ids_clears_editing_and_clamps_ib() {
        let mut current = IndicatorListState::default();
        let old_id = current.add_ma();
        current.toggle_editing(old_id);
        let mut source = IndicatorListState::default();
        source.add_vwap();
        let template = ChartTemplate {
            name: "Setup 1".into(),
            indicators: source.items,
            show_volume: true,
            show_session_demarcators: false,
            ib_bars: 99,
        };
        assert_eq!(template.apply_to(&mut current), 25);
        assert!(current.editing_id.is_none());
        assert_ne!(current.items[0].id, old_id);
        assert_eq!(
            current.items[0].kind,
            crate::indicator_ui::IndicatorType::Vwap
        );
        assert_eq!(crate::overlays::clamp_ib_bars(0), 1);
    }
    #[test]
    fn round_trip_and_next_id() {
        let p = dir().join("chart_state.json");
        let mut state = ChartPersistState::default();
        let d = state.drawings.active_mut("GC=F");
        d.start_or_commit_click(
            DrawingTool::VLine,
            DrawingPoint {
                timestamp: 9,
                price: 2.,
            },
        );
        let a = state.indicators.add_ma();
        let b = state.indicators.add_ma();
        state.indicators.set_ma_kind(a, MaKind::Ema);
        state.indicators.step_period(a, 7);
        state.indicators.items[0].visible = false;
        state.indicators.items[1].color_hex = 0x123456;
        save(&p, &state).unwrap();
        let loaded = load(&p).unwrap();
        assert_eq!(
            loaded.drawings.by_key["GC=F"].items,
            state.drawings.by_key["GC=F"].items
        );
        assert_eq!(loaded.indicators.items, state.indicators.items);
        let id = loaded.indicators.items.iter().map(|x| x.id).max().unwrap();
        assert!(loaded.indicators.clone().add_ma() > id);
        let _ = b;
    }
    #[test]
    fn corrupt_file_is_not_overwritten() {
        let p = dir().join("chart_state.json");
        fs::write(&p, b"{bad").unwrap();
        let (_, ready, _) = load_guarded(&p);
        let before = fs::read(&p).unwrap();
        assert!(save_if_ready(&p, &ChartPersistState::default(), ready).is_err());
        assert_eq!(fs::read(&p).unwrap(), before);
    }
    #[test]
    fn load_clears_ephemeral_fields() {
        let p = dir().join("chart_state.json");
        let mut s = ChartPersistState::default();
        let d = s.drawings.active_mut("A");
        d.pending = Some(DrawingPoint {
            timestamp: 1,
            price: 1.,
        });
        s.indicators.add_ma();
        s.indicators.toggle_editing(0);
        save(&p, &s).unwrap();
        let l = load(&p).unwrap();
        assert!(l.drawings.by_key["A"].pending.is_none());
        assert!(l.indicators.editing_id.is_none());
    }
    #[test]
    fn atomic_save_cleans_tmp() {
        let p = dir().join("chart_state.json");
        save(&p, &ChartPersistState::default()).unwrap();
        assert_eq!(fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    }
    #[test]
    fn legacy_timeframe_keyed_drawings_migrate_on_load() {
        let p = dir().join("chart_state.json");
        fs::write(
            &p,
            br#"{"drawings":{"by_key":{"XAUUSD|5m":{"items":[{"HLine":{"price":2500.0}}]},"XAUUSD|1h":{"items":[{"VLine":{"timestamp":3600}}]},"US500|5m":{"items":[{"HLine":{"price":5800.0}}]}}},"indicators":{"items":[]}}"#,
        )
        .unwrap();
        let loaded = load(&p).unwrap();
        assert_eq!(loaded.drawings.active("XAUUSD").items.len(), 2);
        assert_eq!(loaded.drawings.active("US500").items.len(), 1);
        assert!(!loaded.drawings.by_key.contains_key("XAUUSD|5m"));
    }
}
