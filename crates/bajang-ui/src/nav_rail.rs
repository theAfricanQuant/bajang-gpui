//! Compact app navigation and market briefing helpers.
use bajang_data::fortress::{discover_fortress_assets, DiscoveredFortressAsset};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AppView {
    #[default]
    Home,
    Chart,
    News,
}

#[cfg(test)]
pub fn market_count() -> usize {
    discover_fortress_assets(None).len()
}

pub fn safe_asset(index: usize) -> Option<DiscoveredFortressAsset> {
    discover_fortress_assets(None).into_iter().nth(index)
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
        assert_eq!(market_count(), discover_fortress_assets(None).len());
    }
    #[test]
    fn safe_asset_handles_out_of_range() {
        assert!(safe_asset(usize::MAX).is_none());
    }
}
