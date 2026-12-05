//! REW (Room EQ Wizard) filter-settings text import.
//!
//! Imports the standard REW "Filter Settings" text export (the `Filter N:`
//! block produced by *File -> Export -> Filter settings as text*) directly
//! into a zone's 20-band parametric EQ. This closes the room-tuning
//! ecosystem gap: PA engineers tune in REW, then load the curve here
//! instead of re-entering 20 bands by hand.
//!
//! Format handled (verified against REW V5 exports, both locale styles):
//!
//! ```text
//! Filter Settings
//!   Filter  1: ON  PK  Fc     31,50 Hz  Gain   4,50 dB  Q   1,410
//!   Filter  2: ON  LS  Fc    120,00 Hz  Gain   2,00 dB  Q   0,700
//!   Filter  3: OFF None
//! ```
//!
//! - Decimal separator may be `,` (most REW locales) or `.` — both parse.
//! - `PK`/`LS`/`HS`/`LP`/`HP`/`NO` map to the engine's Peaking/Lowshelf/
//!   Highshelf/Lowpass/Highpass/Notch SVF sections; `None` lines are skipped.
//! - OFF filters are consumed but land as disabled bands.
//! - Only the first 20 enabled bands are applied (one zone EQ = 20 slots);
//!   the report says if anything was dropped so nothing disappears silently.

use crate::engine::params::{EqBand, EqFilterType, SpeakerZone};

/// Result of applying a REW import to a zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RewImportReport {
    /// Total `Filter N:` lines found in the text.
    pub lines_found: usize,
    /// Filters that were ON.
    pub filters_on: usize,
    /// Bands actually written into the zone EQ (<= 20).
    pub applied: usize,
    /// ON filters that could not fit in the 20 slots.
    pub dropped: usize,
}

/// Parse one numeric token, accepting both `,` and `.` decimal separators
/// (REW exports locale-formatted numbers) and ignoring leading `+`.
fn parse_rew_num(token: &str) -> Option<f64> {
    let t = token.trim().replace(',', ".");
    if t.is_empty() {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Map a REW filter mnemonic to an engine EQ band type.
fn map_rew_type(kind: &str) -> Option<EqFilterType> {
    // REW shelves can export with slope suffixes ("LS 6dB", "HS 12dB");
    // the engine's shelves are the standard 12 dB/oct pair.
    let base = kind.split_whitespace().next().unwrap_or("");
    match base {
        "PK" => Some(EqFilterType::Peaking),
        "LS" => Some(EqFilterType::Lowshelf),
        "HS" => Some(EqFilterType::Highshelf),
        "LP" => Some(EqFilterType::Lowpass),
        "HP" => Some(EqFilterType::Highpass),
        "NO" => Some(EqFilterType::Notch),
        _ => None,
    }
}

/// Extract `<key> <value>` pairs from the tail of a filter line, e.g.
/// `Fc 31,50 Hz Gain 4,50 dB Q 1,410` -> { "Fc": 31.5, "Gain": 4.5, "Q": 1.41 }.
fn extract_fields(rest: &str) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let mut tokens = rest.split_whitespace().peekable();
    while let Some(tok) = tokens.next() {
        // A key token is followed by a numeric token; the unit token after
        // it (Hz/dB/Q-less) is skipped by the numeric consumer below.
        let Some(num) = tokens.peek().and_then(|n| parse_rew_num(n)) else {
            continue;
        };
        let key = tok.to_ascii_uppercase();
        // Only accept known keys, so stray words never parse as numbers.
        if matches!(key.as_str(), "FC" | "GAIN" | "Q") {
            out.push((key, num));
            let _ = tokens.next(); // consume the number we peeked
            // Skip an optional unit token (Hz / dB / sec / s).
            if tokens
                .peek()
                .is_some_and(|u| matches!(u.to_ascii_uppercase().as_str(), "HZ" | "DB" | "SEC" | "S"))
            {
                let _ = tokens.next();
            }
        }
    }
    out
}

/// Parse a REW "Filter Settings" text export into engine EQ bands.
///
/// Returns one entry per `Filter N:` line (enabled = ON and a known type);
/// returns `Err` with a human-readable message when the text contains no
/// filter lines at all.
pub fn parse_rew_bands(text: &str) -> Result<Vec<EqBand>, String> {
    let mut bands = Vec::new();
    let mut lines_found = 0usize;
    for line in text.lines() {
        let l = line.trim();
        let Some(rest) = l.strip_prefix("Filter") else {
            continue;
        };
        let rest = rest.trim_start();
        // "Filter 12: ON PK Fc ..."
        let Some((_, rest)) = rest.split_once(':') else {
            continue;
        };
        let rest = rest.trim();
        let mut parts = rest.splitn(2, char::is_whitespace);
        let state = parts.next().unwrap_or("").to_ascii_uppercase();
        let tail = parts.next().unwrap_or("").trim();
        if state != "ON" && state != "OFF" {
            return Err(format!("unrecognized filter state in line: {l:?}"));
        }
        lines_found += 1;

        let mut kind_tok = tail.split_whitespace().next().unwrap_or("").to_string();
        // Handle "LS 6dB" style slope suffixes: consume the slope token too.
        if let Some(next) = tail.split_whitespace().nth(1) {
            let n = next.to_ascii_uppercase();
            if n.ends_with("DB") && n.trim_end_matches("DB").chars().all(|c| c.is_ascii_digit()) {
                kind_tok.push(' ');
                kind_tok.push_str(next);
            }
        }
        let Some(kind) = map_rew_type(&kind_tok) else {
            // "None" (no filter) or unknown appliance-specific type: skip line.
            continue;
        };
        let fields = extract_fields(tail);
        let get = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| *v);
        let Some(fc) = get("FC") else {
            return Err(format!("filter line without Fc: {l:?}"));
        };
        if !(5.0..=20_000.0).contains(&fc) {
            return Err(format!("Fc {fc} Hz out of the supported 5 Hz..20 kHz range"));
        }
        let gain = get("GAIN").unwrap_or(0.0).clamp(-30.0, 30.0);
        let q = get("Q").unwrap_or(0.707).clamp(0.05, 40.0);
        bands.push(EqBand {
            enabled: state == "ON",
            type_: kind,
            frequency: fc,
            gain_db: gain,
            q,
        });
    }
    if lines_found == 0 {
        return Err(
            "no REW filter lines found — expected lines like `Filter 1: ON PK Fc 31,50 Hz Gain 4,50 dB Q 1,410`"
                .to_string(),
        );
    }
    Ok(bands)
}

/// Apply a REW "Filter Settings" text export to a zone's EQ, replacing the
/// 20-band set. Enables the zone EQ. Returns a report of what happened
/// (including how many ON filters were dropped because the 20 slots filled).
pub fn apply_rew_to_zone_eq(
    text: &str,
    zone: &mut SpeakerZone,
) -> Result<RewImportReport, String> {
    let parsed = parse_rew_bands(text)?;
    let filters_on = parsed.iter().filter(|b| b.enabled).count();
    let applied_bands: Vec<EqBand> = parsed
        .into_iter()
        .filter(|b| b.enabled)
        .take(20)
        .collect();
    let applied = applied_bands.len();
    let dropped = filters_on.saturating_sub(applied);
    if applied > 0 {
        // Fill any remaining slots with flat, disabled bands so the band
        // count stays exactly 20 (the workspace assumes 20 slots).
        let mut full = applied_bands;
        while full.len() < 20 {
            full.push(EqBand::default());
        }
        zone.eq_bands = full;
        zone.eq_enabled = Some(true);
    }
    Ok(RewImportReport {
        lines_found: {
            // Recount lines (parse consumed them): the report is built from
            // the same text, so this stays exact.
            text.lines()
                .filter(|l| {
                    let t = l.trim();
                    t.starts_with("Filter") && t.contains(':')
                })
                .count()
        },
        filters_on,
        applied,
        dropped,
    })
}
