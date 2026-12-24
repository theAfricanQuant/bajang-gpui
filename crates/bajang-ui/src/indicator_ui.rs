//! Indicator instance state and editing helpers.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MaKind {
    Sma,
    Ema,
}
impl MaKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sma => "SMA",
            Self::Ema => "EMA",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IndicatorType {
    Ma { kind: MaKind, period: usize },
    Vwap,
    Atr { period: usize },
    Rsi { period: usize },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndicatorInstance {
    pub id: u64,
    pub kind: IndicatorType,
    pub visible: bool,
    pub color_hex: u32,
}
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct IndicatorListState {
    pub items: Vec<IndicatorInstance>,
    #[serde(skip)]
    pub editing_id: Option<u64>,
    #[serde(skip)]
    next_id: u64,
}
const COLORS: [u32; 6] = [0xfbbf24, 0x38bdf8, 0xa78bfa, 0x34d399, 0xfb7185, 0xf59e0b];
impl IndicatorListState {
    pub fn reset_ephemeral_and_ids(&mut self) {
        self.editing_id = None;
        self.next_id = self
            .items
            .iter()
            .map(|item| item.id)
            .max()
            .map_or(0, |id| id.saturating_add(1));
    }
    fn add(&mut self, kind: IndicatorType) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let color_hex = COLORS[id as usize % COLORS.len()];
        self.items.push(IndicatorInstance {
            id,
            kind,
            visible: true,
            color_hex,
        });
        id
    }
    pub fn add_ma(&mut self) -> u64 {
        let period = [20, 50, 200]
            .into_iter()
            .find(|p| {
                !self
                    .items
                    .iter()
                    .any(|i| matches!(i.kind,IndicatorType::Ma{period,..} if period==*p))
            })
            .unwrap_or(20);
        self.add(IndicatorType::Ma {
            kind: MaKind::Sma,
            period,
        })
    }
    pub fn add_vwap(&mut self) -> u64 {
        self.add(IndicatorType::Vwap)
    }
    pub fn add_atr(&mut self) -> u64 {
        self.add(IndicatorType::Atr { period: 14 })
    }
    pub fn add_rsi(&mut self) -> u64 {
        self.add(IndicatorType::Rsi { period: 14 })
    }
    pub fn toggle_visible(&mut self, id: u64) {
        if let Some(i) = self.items.iter_mut().find(|i| i.id == id) {
            i.visible = !i.visible;
        }
    }
    pub fn toggle_editing(&mut self, id: u64) {
        self.editing_id = if self.editing_id == Some(id) {
            None
        } else {
            Some(id)
        };
    }
    pub fn remove(&mut self, id: u64) {
        self.items.retain(|i| i.id != id);
        if self.editing_id == Some(id) {
            self.editing_id = None;
        }
    }
    pub fn clear_all(&mut self) {
        self.items.clear();
        self.editing_id = None;
    }
    /// Replace the current setup while assigning ids that have never been used
    /// by this list, so callbacks and editing state cannot target stale items.
    pub fn replace_with_fresh_ids(&mut self, items: &[IndicatorInstance]) {
        self.clear_all();
        for item in items {
            let id = self.add(item.kind);
            if let Some(inserted) = self.items.last_mut() {
                inserted.id = id;
                inserted.visible = item.visible;
                inserted.color_hex = item.color_hex;
            }
        }
    }
    pub fn set_ma_kind(&mut self, id: u64, kind: MaKind) {
        if let Some(i) = self.items.iter_mut().find(|i| i.id == id) {
            if let IndicatorType::Ma { period, .. } = i.kind {
                i.kind = IndicatorType::Ma { kind, period };
            }
        }
    }
    pub fn step_period(&mut self, id: u64, delta: isize) {
        if let Some(i) = self.items.iter_mut().find(|i| i.id == id) {
            let step = |p: usize, max| (p as isize + delta).clamp(1, max) as usize;
            i.kind = match i.kind {
                IndicatorType::Ma { kind, period } => IndicatorType::Ma {
                    kind,
                    period: step(period, 200),
                },
                IndicatorType::Atr { period } => IndicatorType::Atr {
                    period: step(period, 100),
                },
                IndicatorType::Rsi { period } => IndicatorType::Rsi {
                    period: step(period, 100),
                },
                v => v,
            };
        }
    }
    pub fn reset_period(&mut self, id: u64) {
        if let Some(i) = self.items.iter_mut().find(|i| i.id == id) {
            i.kind = match i.kind {
                IndicatorType::Ma { kind, .. } => IndicatorType::Ma { kind, period: 20 },
                IndicatorType::Atr { .. } => IndicatorType::Atr { period: 14 },
                IndicatorType::Rsi { .. } => IndicatorType::Rsi { period: 14 },
                v => v,
            };
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_empty() {
        assert!(IndicatorListState::default().items.is_empty());
    }
    #[test]
    fn adds_distinct_mas() {
        let mut s = IndicatorListState::default();
        for _ in 0..3 {
            s.add_ma();
        }
        assert_eq!(
            s.items
                .iter()
                .map(|x| x.id)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            3
        );
        assert_eq!(
            s.items
                .iter()
                .map(|x| x.color_hex)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            3
        );
        assert_eq!(
            s.items.iter().map(|x| x.kind).collect::<Vec<_>>(),
            vec![
                IndicatorType::Ma {
                    kind: MaKind::Sma,
                    period: 20
                },
                IndicatorType::Ma {
                    kind: MaKind::Sma,
                    period: 50
                },
                IndicatorType::Ma {
                    kind: MaKind::Sma,
                    period: 200
                }
            ]
        );
    }
    #[test]
    fn state_helpers() {
        let mut s = IndicatorListState::default();
        let a = s.add_ma();
        s.toggle_visible(a);
        assert!(!s.items[0].visible);
        s.toggle_editing(a);
        assert_eq!(s.editing_id, Some(a));
        s.remove(a);
        assert!(s.editing_id.is_none());
        s.add_atr();
        s.clear_all();
        assert!(s.items.is_empty());
    }
    #[test]
    fn edits_clamp_and_reset() {
        let mut s = IndicatorListState::default();
        let a = s.add_ma();
        s.set_ma_kind(a, MaKind::Ema);
        s.step_period(a, -99);
        assert_eq!(
            s.items[0].kind,
            IndicatorType::Ma {
                kind: MaKind::Ema,
                period: 1
            }
        );
        s.step_period(a, 999);
        assert_eq!(
            s.items[0].kind,
            IndicatorType::Ma {
                kind: MaKind::Ema,
                period: 200
            }
        );
        s.reset_period(a);
        assert_eq!(
            s.items[0].kind,
            IndicatorType::Ma {
                kind: MaKind::Ema,
                period: 20
            }
        );
        let b = s.add_atr();
        s.step_period(b, -99);
        assert_eq!(s.items[1].kind, IndicatorType::Atr { period: 1 });
        s.step_period(b, 999);
        assert_eq!(s.items[1].kind, IndicatorType::Atr { period: 100 });
        s.reset_period(b);
        assert_eq!(s.items[1].kind, IndicatorType::Atr { period: 14 });
        let c = s.add_rsi();
        s.step_period(c, 999);
        assert_eq!(s.items[2].kind, IndicatorType::Rsi { period: 100 });
        s.reset_period(c);
        assert_eq!(s.items[2].kind, IndicatorType::Rsi { period: 14 });
    }
}
