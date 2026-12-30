//! bajang-core: domain logic ported from bajang-replay (see SPEC.md).

pub mod extra_stats;
pub mod gap_fill;
pub mod indicators;
pub mod levels;
pub mod macdv;
pub mod patterns;
pub mod power_hour;
pub mod profile;
pub mod quant_contract;
pub mod quant_sidecar;
pub mod sessions;
pub mod storage;
pub mod stretch;
pub mod studies;
pub mod validation;
pub mod vwap;

pub fn app_name() -> &'static str {
    "Bajang"
}

pub fn add_prices(a: f64, b: f64) -> f64 {
    a + b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_prices() {
        assert_eq!(add_prices(1.5, 2.25), 3.75);
    }

    #[test]
    fn app_name_is_bajang() {
        assert_eq!(app_name(), "Bajang");
    }
}

pub mod ib_stats;
