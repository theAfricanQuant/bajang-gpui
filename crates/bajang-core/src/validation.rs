//! Pure R-value validation, draft validation, and journal stats.
//! Parity target: bajang-replay `src/validation.js`.

pub const MIN_PRACTICE_R: f64 = -10.0;
pub const MAX_PRACTICE_R: f64 = 20.0;
pub const MAX_NOTE_LENGTH: usize = 240;

/// A successfully parsed R input: normalized value plus display string.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedR {
    pub value: f64,
    pub display: String,
}

/// A validated practice draft ready to become a journal entry.
#[derive(Debug, Clone, PartialEq)]
pub struct PracticeDraft {
    pub r_value: f64,
    pub r_display: String,
    pub followed_rule: bool,
    pub note: String,
}

/// Per-field validation errors for `validate_practice_draft`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DraftErrors {
    pub r_input: Option<String>,
    pub adherence: Option<String>,
    pub note: Option<String>,
}

impl DraftErrors {
    fn is_empty(&self) -> bool {
        self.r_input.is_none() && self.adherence.is_none() && self.note.is_none()
    }
}

/// Aggregate stats over saved journal entries (parity: `computeJournalStats`).
#[derive(Debug, Clone, PartialEq)]
pub struct JournalStats {
    pub total: usize,
    pub followed: usize,
    pub broke: usize,
    pub adherence_pct: i64,
    pub net_r: f64,
    pub net_r_display: String,
}

/// Format an R number like JS `formatR`: round to 2 decimals (JS Math.round
/// semantics), normalize -0, integers get one decimal, "+" prefix when positive.
pub fn format_r(num: f64) -> String {
    let rounded = js_round(num * 100.0) / 100.0;
    // Normalize -0 so it renders as "0.0R".
    let normalized = if rounded == 0.0 { 0.0 } else { rounded };
    let body = if normalized.fract() == 0.0 {
        format!("{:.1}", normalized)
    } else {
        format!("{}", normalized)
    };
    let prefix = if normalized > 0.0 { "+" } else { "" };
    format!("{prefix}{body}R")
}

/// Parse a manual practice R input like JS `parseRInput`.
/// Ok carries the normalized value and display; Err carries the user-facing message.
const PLAIN_NUMBER_ERROR: &str = "Use a plain number in planned risk units, like +1.2R, 0.0R, or -1.0R.";

pub fn parse_r_input(raw: &str) -> Result<ParsedR, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a manual practice result in R, such as +1.0R or -0.5R.".into());
    }
    // Strip one trailing r/R along with any whitespace before it (JS `\s*[rR]$`).
    let no_trailing_ws = trimmed.trim_end();
    let stripped = if no_trailing_ws.ends_with('r') || no_trailing_ws.ends_with('R') {
        // JS `\s*[rR]$` removes the r/R together with whitespace before it.
        no_trailing_ws[..no_trailing_ws.len() - 1].trim_end()
    } else {
        no_trailing_ws
    };
    if stripped.is_empty() {
        return Err(PLAIN_NUMBER_ERROR.into());
    }
    if stripped.chars().any(char::is_whitespace) {
        return Err("Remove spaces inside the number or after the sign (for example, +1.5R instead of 1 5R).".into());
    }
    if !valid_number_shape(stripped) {
        return Err(PLAIN_NUMBER_ERROR.into());
    }
    let parsed: f64 = stripped.parse().map_err(|_| PLAIN_NUMBER_ERROR)?;
    if !parsed.is_finite() {
        return Err("Enter a finite number in planned risk units (R).".into());
    }
    let rounded = js_round(parsed * 100.0) / 100.0;
    let normalized = if rounded == 0.0 { 0.0 } else { rounded };
    if normalized < MIN_PRACTICE_R || normalized > MAX_PRACTICE_R {
        return Err("Keep practice R between -10.0R and +20.0R.".into());
    }
    Ok(ParsedR {
        value: normalized,
        display: format_r(normalized),
    })
}

/// Mirrors `^[+-]?(\d+(\.\d+)?|\.\d+)$`.
fn valid_number_shape(s: &str) -> bool {
    let mut chars = s.chars().peekable();
    if matches!(chars.peek(), Some('+') | Some('-')) {
        chars.next();
    }
    let mut digits_before = 0;
    let mut digits_after = 0;
    let mut seen_dot = false;
    for c in chars {
        if c.is_ascii_digit() {
            if seen_dot {
                digits_after += 1;
            } else {
                digits_before += 1;
            }
        } else if c == '.' {
            if seen_dot {
                return false;
            }
            seen_dot = true;
        } else {
            return false;
        }
    }
    if digits_before + digits_after == 0 {
        return false;
    }
    // A dot must be followed by at least one digit (\d+(\.\d+)? or \.\d+).
    if seen_dot && digits_after == 0 {
        return false;
    }
    true
}

/// Validate a full practice draft (R input + adherence + optional note).
pub fn validate_practice_draft(r_input: &str, adherence: &str, note: &str) -> Result<PracticeDraft, DraftErrors> {
    let mut errors = DraftErrors::default();
    let parsed = match parse_r_input(r_input) {
        Ok(parsed) => Some(parsed),
        Err(err) => {
            errors.r_input = Some(err);
            None
        }
    };
    if adherence != "yes" && adherence != "no" {
        errors.adherence = Some("Select whether you followed or broke your practice rule.".into());
    }
    let trimmed_note = note.trim().to_string();
    if trimmed_note.chars().count() > MAX_NOTE_LENGTH {
        errors.note = Some(format!("Keep optional notes at {MAX_NOTE_LENGTH} characters or fewer."));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let parsed = parsed.expect("r_input validated above");
    Ok(PracticeDraft {
        r_value: parsed.value,
        r_display: parsed.display,
        followed_rule: adherence == "yes",
        note: trimmed_note,
    })
}

/// Compute journal stats from stored entries.
pub fn compute_journal_stats(entries: &[crate::storage::JournalEntry]) -> JournalStats {
    let total = entries.len();
    let followed = entries.iter().filter(|entry| entry.followed_rule).count();
    let net = entries.iter().fold(0.0, |acc, entry| acc + entry.r_value);
    let net_r = js_round(net * 100.0) / 100.0;
    JournalStats {
        total,
        followed,
        broke: total - followed,
        adherence_pct: crate::studies::pct(followed, total),
        net_r,
        net_r_display: format_r(net_r),
    }
}

/// JS `Math.round`: nearest integer, halves toward +∞.
pub(crate) fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::JournalEntry;

    fn entry(id: &str, r: f64, followed: bool) -> JournalEntry {
        JournalEntry {
            id: id.into(),
            study_key: "XAUUSD::ib-12-5m::london-open::2026-06".into(),
            study_label: "XAUUSD · Initial Balance (12-bar, 5m)".into(),
            r_value: r,
            r_display: format_r(r),
            followed_rule: followed,
            note: String::new(),
            created_at: "2026-06-15T09:45:00.000Z".into(),
        }
    }

    #[test]
    fn parse_r_accepts_clean_values() {
        let cases = [
            ("+1.5R", 1.5, "+1.5R"),
            (" +1.5 R ", 1.5, "+1.5R"),
            (" 1.5R ", 1.5, "+1.5R"),
            ("-0.5r", -0.5, "-0.5R"),
            ("-0.5 r", -0.5, "-0.5R"),
            ("0", 0.0, "0.0R"),
            ("-0.0R", 0.0, "0.0R"),
        ];
        for (raw, value, display) in cases {
            let parsed = parse_r_input(raw).unwrap_or_else(|e| panic!("expected ok for {raw:?}: {e}"));
            assert_eq!(parsed.value, value, "value for {raw:?}");
            assert_eq!(parsed.display, display, "display for {raw:?}");
        }
    }

    #[test]
    fn parse_r_rejects_malformed_and_out_of_range() {
        for bad in [
            "", "   ", "R", "abc", "+1.2.3R", "NaN", "Infinity", "-10.1R", "+20.5R", "1 5R", "+1 2", "+ 1.5", "- 0.5R", "1. 5R", "1\t5R",
        ] {
            let res = parse_r_input(bad);
            assert!(res.is_err(), "expected invalid R for {bad:?}");
            assert!(!res.unwrap_err().is_empty());
        }
    }

    #[test]
    fn parse_r_internal_space_error_matches_js() {
        for internal_space in ["1 5R", "+1 2", "+ 1.5"] {
            let err = parse_r_input(internal_space).unwrap_err();
            assert!(
                err.to_lowercase().contains("spaces inside the number or after the sign"),
                "unexpected message for {internal_space:?}: {err}"
            );
        }
    }

    #[test]
    fn parse_r_out_of_range_error_matches_js() {
        let err = parse_r_input("-10.1R").unwrap_err();
        assert!(err.contains("-10.0R") && err.contains("+20.0R"), "unexpected range message: {err}");
    }

    #[test]
    fn format_r_parity_with_js() {
        assert_eq!(format_r(1.5), "+1.5R");
        assert_eq!(format_r(0.0), "0.0R");
        assert_eq!(format_r(-0.0), "0.0R");
        assert_eq!(format_r(-0.5), "-0.5R");
        assert_eq!(format_r(1.0), "+1.0R");
        assert_eq!(format_r(-1.0), "-1.0R");
        assert_eq!(format_r(1.25), "+1.25R");
        assert_eq!(format_r(-10.0), "-10.0R");
        assert_eq!(format_r(20.0), "+20.0R");
    }

    #[test]
    fn draft_validation_matches_js() {
        let bad_adherence = validate_practice_draft("+1.0R", "maybe", "");
        assert!(bad_adherence.is_err());
        assert_eq!(
            bad_adherence.unwrap_err().adherence.as_deref(),
            Some("Select whether you followed or broke your practice rule.")
        );

        let long_note = validate_practice_draft("+1.0R", "yes", &"x".repeat(241));
        assert!(long_note.is_err());
        assert_eq!(
            long_note.unwrap_err().note.as_deref(),
            Some("Keep optional notes at 240 characters or fewer.")
        );

        let good = validate_practice_draft("+1.25R", "no", "  Entered one bar early.  ").unwrap();
        assert_eq!(
            good,
            PracticeDraft {
                r_value: 1.25,
                r_display: "+1.25R".into(),
                followed_rule: false,
                note: "Entered one bar early.".into(),
            }
        );

        let bad_r = validate_practice_draft("abc", "yes", "");
        assert!(bad_r.is_err());
        assert!(bad_r.unwrap_err().r_input.is_some());
    }

    #[test]
    fn journal_stats_matches_js() {
        let entries = [entry("entry-1", 1.5, true), entry("entry-2", -0.5, false)];
        let stats = compute_journal_stats(&entries);
        assert_eq!(stats.total, 2);
        assert_eq!(stats.followed, 1);
        assert_eq!(stats.broke, 1);
        assert_eq!(stats.adherence_pct, 50);
        assert_eq!(stats.net_r, 1.0);
        assert_eq!(stats.net_r_display, "+1.0R");

        let empty = compute_journal_stats(&[]);
        assert_eq!(empty.total, 0);
        assert_eq!(empty.adherence_pct, 0);
        assert_eq!(empty.net_r_display, "0.0R");
    }
}