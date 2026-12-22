# bajang-core contract (Slice 1)

Port of the bàjāng-replay domain logic (`/home/siseng/Documents/01_my_gigs/bajang-replay`,
read-only reference) into `crates/bajang-core`. Parity targets are the JS modules
`src/validation.js`, `src/studies.js`, `src/empirical-ib.js`, `src/storage.js` and the
assertions in `tests/domain.test.mjs`.

## 1. R-value validation (`validation.rs`)

Constants (mirror `validation.js`):

- `MIN_PRACTICE_R = -10.0`, `MAX_PRACTICE_R = 20.0`, `MAX_NOTE_LENGTH = 240` chars.

`format_r(num) -> String` mirrors `formatR`:

1. Round to 2 decimals with JS `Math.round` semantics (halves toward +∞): `floor(x*100 + 0.5) / 100`.
2. Normalize `-0` to `0`.
3. Integers render with one decimal (`1` → `"1.0"`); non-integers use the shortest
   round-tripping decimal (`1.5` → `"1.5"`).
4. Prefix `+` when positive. Suffix `R`. Examples: `1.5` → `"+1.5R"`, `0` → `"0.0R"`,
   `-0.5` → `"-0.5R"`, `-1` → `"-1.0R"`.

`parse_r_input(raw) -> Result<ParsedR, String>` mirrors `parseRInput`, in order:

1. Trim. Empty → error "Enter a manual practice result in R, such as +1.0R or -0.5R."
2. Strip one trailing `r`/`R` (JS regex `\s*[rR]$`; input is already trimmed).
   Empty after strip → "Use a plain number in planned risk units, like +1.2R, 0.0R, or -1.0R."
3. Any remaining internal whitespace → "Remove spaces inside the number or after the sign
   (for example, +1.5R instead of 1 5R)."
4. Must match `^[+-]?(\d+(\.\d+)?|\.\d+)$` (digits with optional single dot, optional sign,
   or leading-dot decimal). Otherwise the "Use a plain number…" error.
5. Parse as finite f64 (non-finite → "Enter a finite number in planned risk units (R).").
6. Round to 2 decimals, normalize `-0` → `0`.
7. Outside `[-10, 20]` → "Keep practice R between -10.0R and +20.0R."
8. Ok `{ value, display: format_r(value) }`.

Accepted examples (parity with JS tests): `"+1.5R"`, `" +1.5 R "`, `" 1.5R "`, `"-0.5r"`,
`"-0.5 r"`, `"0"`, `"-0.0R"` (→ value 0, display `"0.0R"`).
Rejected: `""`, `"   "`, `"R"`, `"abc"`, `"+1.2.3R"`, `"NaN"`, `"Infinity"`, `"-10.1R"`,
`"+20.5R"`, `"1 5R"`, `"+1 2"`, `"+ 1.5"`, `"- 0.5R"`, `"1. 5R"`, `"1\t5R"`.

`validate_practice_draft(r_input, adherence, note)`:

- `r_input` via `parse_r_input`.
- `adherence` must be exactly `"yes"` or `"no"`.
- `note` trimmed; longer than 240 chars → error.
- On success: `{ r_value, r_display, followed_rule: adherence == "yes", note: trimmed }`.
- On failure: per-field error messages (rInput / adherence / note).

`compute_journal_stats(entries)` mirrors `computeJournalStats`:

- `total`, `followed` (followed_rule == true), `broke = total - followed`.
- `adherence_pct = round(followed / total * 100)`, JS rounding; `0` when total is 0.
- `net_r = round(sum(r_value) * 100) / 100`; `net_r_display = format_r(net_r)`.

## 2. Study summary math (`studies.rs`)

`make_study_key(market, setup, session, window)` → `"{market}::{setup}::{session}::{window}"`.

Session outcome enum: `single_up`, `single_down`, `double_break`, `no_break`, `excluded`
(serde snake_case).

`measure_ib12(bars, price_digits)` mirrors `empirical-ib.js` `measureIb12`. Bars are
`(high, low)` pairs in integer source price units (e.g. thousandths); first 12 bars form
the IB, later bars are the evaluation window:

- `ib_high` = max IB high, `ib_low` = min IB low (integer units, then divided by `10^digits`).
- `broke_up = post_high > ib_high`, `broke_down = post_low < ib_low` (strict).
- Outcome index: `Number(broke_up) + 2 * Number(broke_down)` →
  `[no_break, single_up, single_down, double_break]`.
- `reached_half_ib_ext = 2 * max(post_high - ib_high, ib_low - post_low) >= ib_width`,
  computed in integer units so equality at a half tick is exact; inclusive (`>=`).
- Returned prices divided by `10^price_digits`.

`compute_study_summary(study)` mirrors `studies.js` (pure aggregation from session rows):

- `calendar_count` = all rows; `excluded_count` = rows with outcome `excluded`;
  `eligible_count` = the rest (the denominator).
- `single_up_count` / `single_down_count` / `double_break_count` / `no_break_count` counted
  over eligible rows; `numerator = single_up + single_down`.
- `pct(n, d) = round(n / d * 100)` with JS rounding; `0` when `d == 0`.
- `half_ib_ext_count` = eligible rows with `reached_half_ib_ext == true`.
- Invariant: `numerator + double_break_count + no_break_count == eligible_count`.

Studies embedded as fixtures (parity with `AVAILABLE_STUDIES`):

1. **June illustrative** (`XAUUSD::ib-12-5m::london-open::2026-06`): 22 hand-checkable rows,
   2 excluded (2026-06-11 missing IB bars, 2026-06-24 halted before cutoff). Expected:
   eligible 20, single-up 7 (35%), single-down 6 (30%), numerator 13 → **65%**,
   double break 5 (25%), no break 2 (10%), half-IB extension 14 (70%).
2. **August empirical London** (`XAUUSD::ib-12-5m::london-open::2026-08`): 21 weekday rows
   (03 Aug – 31 Aug 2026), 1 excluded (2026-08-18, source-rejected). Measured session rows
   are embedded (the 95 KB raw M5 bar file is not); first row 2026-08-03:
   ib 4065.095/4051.915, post 4064.415/4018.915, single_down. Expected: eligible 20,
   up 5 (25%), down 3 (15%), numerator 8 → **40%**, double 12 (60%), no break 0,
   half-ext 20 (100%).
3. **August empirical New York** (`XAUUSD::ib-12-5m::ny-open::2026-08`): same 21 dates,
   1 excluded (2026-08-18). First row 2026-08-03: ib 4053.715/4035.165, post 4058.015/4018.915,
   double_break. Expected: eligible 20, up 7 (35%), down 2 (10%), numerator 9 → **45%**,
   double 9 (45%), no break 2 (10%), half-ext 16 (80%).

`resolve_study(market, setup, session, window)`: strict exact-key registry lookup over the
three studies; **never** substitutes another study. Unavailable results carry only the key
and a reason containing "never substitutes"; they carry no study or summary payload.

## 3. Local JSON journal storage (`storage.rs`)

File-backed port of `storage.js` (localStorage). Contract from the "Lost Entry & Storage
Failure" regression guard:

- Payload file JSON: `{ "version": 1, "updatedAt": <rfc3339 utc>, "entries": [...] }`,
  `SCHEMA_VERSION = 1`, storage key `bajang.replay.journal.v1` (used as the file name stem).
- `JournalEntry` (camelCase serde): `id`, `studyKey`, `studyLabel`, `rValue` (finite f64),
  `rDisplay`, `followedRule`, `note`, `createdAt` — all required; strings non-empty except
  `note`; `rValue` must be finite.
- `save`: write payload, then **read the file back and compare byte-for-byte**; mismatch →
  `STORAGE_VERIFY_FAILED` ("not confirmed saved"). IO/quota failures map to
  `STORAGE_QUOTA_EXCEEDED` / `STORAGE_WRITE_FAILED`; never report ok on failure.
- `load`: missing/empty file → ok with empty entries. Invalid JSON, wrong `version`, or any
  entry failing validation → `STORAGE_CORRUPT` **without wiping the file** (raw bytes stay
  on disk; caller decides to reset).
- `merge_journal_entry(existing, new)`: prepend `new`, drop any older entry with the same
  `id` (dedupe-by-id, newest first).
- `clear`: remove the file and verify it is gone; failure → `STORAGE_CLEAR_FAILED`.
- Error codes are stable strings: `STORAGE_UNAVAILABLE`, `STORAGE_READ_FAILED`,
  `STORAGE_WRITE_FAILED`, `STORAGE_QUOTA_EXCEEDED`, `STORAGE_BLOCKED`,
  `STORAGE_VERIFY_FAILED`, `STORAGE_CORRUPT`, `STORAGE_CLEAR_FAILED`.

Storage backends are injectable (trait) so the JS test matrix ports directly: real
file backend for disk round-trips, plus test backends for quota-exceeded, blocked, and
silent-drop (write accepted, read-back empty) behaviors.

## 4. Parity gaps (accepted for Slice 1)

- `weekday` strings and UI label/provenance metadata (selection labels, event/extension
  rule prose, `STUDY_OPTIONS`) stay in the UI layer; core keeps only what summary math and
  tests consume.
- Theme preference (`loadThemePreference`/`saveThemePreference`) is UI concern, not ported.
- `STORAGE_BLOCKED` (browser SecurityError) has no direct file equivalent; the error code
  exists and is exercised via an injected backend.
- JS note length counts UTF-16 code units; Rust counts `chars`. Divergence only for
  astral-plane characters.
- August raw M5 bars (95 KB) are not embedded; measured session rows (what
  `computeStudySummary` consumes) are embedded and match the source exactly.