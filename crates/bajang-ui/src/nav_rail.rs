//! Compact app navigation and market briefing helpers.
use bajang_data::fortress::{FortressAsset, FORTRESS_ASSETS};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AppView {
    #[default]
    Home,
    Chart,
    Stats,
}

#[cfg(test)]
pub fn market_count() -> usize {
    FORTRESS_ASSETS.len()
}

pub fn safe_asset(index: usize) -> Option<FortressAsset> {
    FORTRESS_ASSETS.get(index).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_view_is_home() {
        assert_eq!(AppView::default(), AppView::Home);
    }
    #[test]
    fn count_matches_fortress_assets() {
        assert_eq!(market_count(), FORTRESS_ASSETS.len());
    }
    #[test]
    fn safe_asset_handles_out_of_range() {
        assert!(safe_asset(usize::MAX).is_none());
    }
}
