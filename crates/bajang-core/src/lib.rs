/// Add two market prices, the smallest unit of bajang-core logic.
pub fn add_prices(a: f64, b: f64) -> f64 {
    a + b
}

/// The app's display name, shared by core and UI.
pub fn app_name() -> &'static str {
    "Bajang"
}

#[cfg(test)]
mod tests {
    use super::add_prices;

    #[test]
    fn adds_prices() {
        assert_eq!(add_prices(2.5, 3.25), 5.75);
    }
}