//! Parsing numbers and dates the way they actually appear in spreadsheets.

use crate::Cell;
use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Numbers
// ---------------------------------------------------------------------------

const CURRENCY_CODES: &[&str] = &[
    "USD", "EUR", "GBP", "JPY", "PHP", "INR", "AUD", "CAD", "SGD", "CNY", "HKD", "CHF", "NZD",
    "ZAR", "AED", "SAR", "MXN", "BRL", "KRW", "IDR", "MYR", "THB", "VND", "SEK", "NOK", "DKK",
    "PLN", "TRY", "RUB", "EGP", "ARS", "CLP", "COP", "PEN",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Num {
    pub value: f64,
    /// written with a % sign (value already divided by 100)
    pub percent: bool,
    /// used a decimal comma ("210,22")
    pub decimal_comma: bool,
    /// currency written with the value ("USD 12", "$12", "₱12")
    pub currency: Option<&'static str>,
}

fn groups_ok(int: &str, sep: char) -> bool {
    let parts: Vec<&str> = int.split(sep).collect();
    if parts.len() == 1 {
        return !int.is_empty();
    }
    !parts[0].is_empty() && parts[0].len() <= 3 && parts[1..].iter().all(|p| p.len() == 3)
}

/// Returns a plain "1234.56" string, or None if separators make no sense.
/// `dc_locale`: the column uses decimal commas, so "1,234" means 1.234.
fn normalize_separators(t: &str, dc_locale: bool) -> Option<(String, bool)> {
    let has_dot = t.contains('.');
    let has_comma = t.contains(',');
    if has_dot && has_comma {
        let last_dot = t.rfind('.').unwrap();
        let last_comma = t.rfind(',').unwrap();
        if last_comma > last_dot {
            // 1.234,56
            let (int, frac) = (&t[..last_comma], &t[last_comma + 1..]);
            if !groups_ok(int, '.') || frac.is_empty() {
                return None;
            }
            Some((format!("{}.{}", int.replace('.', ""), frac), true))
        } else {
            // 1,234.56
            let (int, frac) = (&t[..last_dot], &t[last_dot + 1..]);
            if !groups_ok(int, ',') {
                return None;
            }
            Some((format!("{}.{}", int.replace(',', ""), frac), false))
        }
    } else if has_comma {
        let parts: Vec<&str> = t.split(',').collect();
        if parts.len() == 2 && !parts[0].is_empty() && !parts[1].is_empty() && (parts[1].len() != 3 || dc_locale) {
            Some((format!("{}.{}", parts[0], parts[1]), true))
        } else if groups_ok(t, ',') {
            Some((t.replace(',', ""), false))
        } else {
            None
        }
    } else if has_dot && t.matches('.').count() > 1 {
        groups_ok(t, '.').then(|| (t.replace('.', ""), false))
    } else if has_dot && dc_locale && t.split('.').nth(1).map(|f| f.len() == 3).unwrap_or(false) {
        Some((t.replace('.', ""), false)) // "1.234" in a decimal-comma column = 1234
    } else {
        Some((t.to_string(), false))
    }
}

/// "15,000-20,000", "2,000 – 10,000", "$100 to $200": two numbers written as a range.
pub(crate) fn is_number_range(s: &str) -> bool {
    let t = s.trim().replace(" to ", "-").replace(['–', '—'], "-");
    match t.split_once('-') {
        Some((a, b)) if !a.trim().is_empty() => parse_number(a, false).is_some() && parse_number(b, false).is_some(),
        _ => false,
    }
}

/// Parse "$1,234.50", "USD 1078.42", "834.46 USD", "210,22", "(300)", "15%",
/// "10.0 %", "1.234,56". Leading-zero codes ("00123") are not numbers.
pub(crate) fn parse_number(s: &str, dc_locale: bool) -> Option<Num> {
    let mut t = s.trim().to_string();
    if t.is_empty() {
        return None;
    }
    let mut neg = false;
    if t.len() > 2 && t.starts_with('(') && t.ends_with(')') {
        neg = true;
        t = t[1..t.len() - 1].trim().to_string();
    }
    // sign written before a currency code ("-USD 413.16", "+EUR 5")
    if let Some(rest) = t.strip_prefix('-') {
        let r = rest.trim_start();
        if r.len() > 3 && CURRENCY_CODES.iter().any(|c| r.to_ascii_uppercase().starts_with(c)) {
            neg = !neg;
            t = r.to_string();
        }
    } else if let Some(rest) = t.strip_prefix('+') {
        let r = rest.trim_start();
        if r.len() > 3 && CURRENCY_CODES.iter().any(|c| r.to_ascii_uppercase().starts_with(c)) {
            t = r.to_string();
        }
    }
    let mut currency: Option<&'static str> = None;
    for (sym, code) in [('$', "USD"), ('€', "EUR"), ('£', "GBP"), ('₱', "PHP"), ('¥', "JPY"), ('₹', "INR")] {
        if t.contains(sym) {
            currency = Some(code);
        }
    }
    for _ in 0..2 {
        let up = t.to_ascii_uppercase();
        let mut changed = false;
        for c in CURRENCY_CODES {
            if t.len() > 3 && up.starts_with(c) && !t.as_bytes()[3].is_ascii_alphabetic() {
                currency = Some(c);
                t = t[3..].trim().to_string();
                changed = true;
                break;
            }
            if t.len() > 3 && up.ends_with(c) && !t.as_bytes()[t.len() - 4].is_ascii_alphabetic() {
                currency = Some(c);
                t = t[..t.len() - 3].trim().to_string();
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    let mut t: String = t
        .chars()
        .filter(|c| !matches!(c, '$' | '€' | '£' | '¥' | '₱' | '₹' | '\u{a0}' | ' ' | '\''))
        .collect();
    if t.starts_with('-') {
        neg = !neg;
        t.remove(0);
    } else if t.starts_with('+') {
        t.remove(0);
    }
    // currency symbol after the sign ("-$5") was already removed above
    let percent = t.ends_with('%');
    if percent {
        t.pop();
    }
    // scientific notation as Excel writes it: "1e3", "2.5E-4", "1.2E+6"
    if !percent && currency.is_none() {
        if let Some((m, e)) = t.split_once(['e', 'E']) {
            let mant_ok = !m.is_empty() && m.chars().all(|c| c.is_ascii_digit() || c == '.') && m.matches('.').count() <= 1 && m.chars().any(|c| c.is_ascii_digit()) && !(m.len() > 1 && m.starts_with('0') && !m.starts_with("0."));
            let exp = e.strip_prefix('+').unwrap_or(e);
            let exp_ok = { let d = exp.strip_prefix('-').unwrap_or(exp); !d.is_empty() && d.len() <= 3 && d.chars().all(|c| c.is_ascii_digit()) };
            if mant_ok && exp_ok && m.chars().filter(|c| c.is_ascii_digit()).count() <= 15 {
                let v: f64 = format!("{m}e{exp}").parse().ok()?;
                let v = if neg { -v } else { v };
                return v.is_finite().then_some(Num { value: v, percent: false, decimal_comma: false, currency: None });
            }
        }
    }
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',') {
        return None;
    }
    if !t.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    if t.len() > 1 && t.starts_with('0') && !t.starts_with("0.") && !t.starts_with("0,") {
        return None; // 00123 is an ID
    }
    if t.chars().filter(|c| c.is_ascii_digit()).count() > 15 {
        return None;
    }
    let (plain, decimal_comma) = normalize_separators(&t, dc_locale)?;
    let mut v: f64 = plain.parse().ok()?;
    if neg {
        v = -v;
    }
    if percent {
        v /= 100.0;
    }
    v.is_finite().then_some(Num { value: v, percent, decimal_comma, currency })
}

/// "1,234" or "1.234": one separator followed by exactly three digits — means
/// 1234 or 1.234 depending on the country.
pub(crate) fn is_ambiguous_number(s: &str) -> bool {
    let t: String = s.chars().filter(|c| c.is_ascii_digit() || *c == '.' || *c == ',').collect();
    let seps: Vec<(usize, char)> = t.char_indices().filter(|(_, c)| *c == '.' || *c == ',').collect();
    seps.len() == 1 && t.len() - seps[0].0 - 1 == 3 && seps[0].0 <= 3 && seps[0].0 > 0
}

/// Does the column prove which separator is the decimal one? (any "12.5",
/// "12,5", "1,234.56" or "1.234,56")
pub(crate) fn column_has_number_evidence(texts: &[&str]) -> bool {
    texts.iter().any(|s| {
        let t: String = s.chars().filter(|c| c.is_ascii_digit() || *c == '.' || *c == ',').collect();
        let both = t.contains('.') && t.contains(',');
        let single_non3 = ['.', ','].iter().any(|&c| t.matches(c).count() == 1 && t.split(c).nth(1).map(|f| !f.is_empty() && f.len() != 3).unwrap_or(false));
        both || single_non3
    })
}

/// Does this column write decimals with a comma? (any "12,5" / "1.234,56"
/// and no "1,234.56").
pub(crate) fn column_uses_decimal_comma(texts: &[&str]) -> bool {
    let mut dc = 0;
    let mut thousands_comma = 0;
    for t in texts {
        let t: String = t.chars().filter(|c| c.is_ascii_digit() || *c == '.' || *c == ',').collect();
        match (t.rfind(','), t.rfind('.')) {
            (Some(c), Some(d)) if c > d => dc += 1,
            (Some(c), Some(d)) if d > c => thousands_comma += 1,
            (Some(c), None) if t[c + 1..].len() != 3 && t.matches(',').count() == 1 => dc += 1,
            _ => {}
        }
    }
    dc > 0 && thousands_comma == 0
}

// ---------------------------------------------------------------------------
// Numbers with units ("12.5 kg", "4h 30m", "270 mins", "3 days")
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum UnitKind {
    Mass,
    Duration,
    /// pieces, units, sacks… (a count: the unit is just removed)
    Count,
}

pub(crate) struct UnitDef {
    pub names: &'static [&'static str],
    pub kind: UnitKind,
    /// size in the base unit (kg, hours)
    pub factor: f64,
    pub label: &'static str,
}

pub(crate) const UNITS: &[UnitDef] = &[
    UnitDef { names: &["kg", "kgs", "kilo", "kilos", "kilogram", "kilograms"], kind: UnitKind::Mass, factor: 1.0, label: "kg" },
    UnitDef { names: &["g", "gr", "gram", "grams"], kind: UnitKind::Mass, factor: 0.001, label: "g" },
    UnitDef { names: &["lb", "lbs", "pound", "pounds"], kind: UnitKind::Mass, factor: 0.45359237, label: "lb" },
    UnitDef { names: &["t", "ton", "tons", "tonne", "tonnes"], kind: UnitKind::Mass, factor: 1000.0, label: "t" },
    UnitDef { names: &["s", "sec", "secs", "second", "seconds"], kind: UnitKind::Duration, factor: 1.0 / 3600.0, label: "seconds" },
    UnitDef { names: &["m", "min", "mins", "minute", "minutes"], kind: UnitKind::Duration, factor: 1.0 / 60.0, label: "minutes" },
    UnitDef { names: &["h", "hr", "hrs", "hour", "hours"], kind: UnitKind::Duration, factor: 1.0, label: "hours" },
    UnitDef { names: &["d", "day", "days"], kind: UnitKind::Duration, factor: 24.0, label: "days" },
    UnitDef { names: &["wk", "wks", "week", "weeks"], kind: UnitKind::Duration, factor: 168.0, label: "weeks" },
    UnitDef { names: &["pcs", "pc", "piece", "pieces", "unit", "units", "ea", "each", "item", "items", "sack", "sacks", "box", "boxes", "pack", "packs", "bag", "bags", "bottle", "bottles", "can", "cans", "set", "sets", "pair", "pairs", "roll", "rolls", "carton", "cartons", "case", "cases"], kind: UnitKind::Count, factor: 1.0, label: "units" },
];

/// "12.5 kg" → (12.5 in kg, Mass, unit #0); "4h 30m" → (4.5 hours, Duration, h).
/// Returns the value in the base unit and the index of the first unit used.
pub(crate) fn parse_with_unit(s: &str) -> Option<(f64, UnitKind, usize)> {
    let lower = s.trim().to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    let mut i = 0;
    let mut total = 0.0;
    let mut kind = None;
    let mut first_unit = None;
    while i < chars.len() {
        while i < chars.len() && chars[i] == ' ' {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let start = i;
        while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.' || chars[i] == ',') {
            i += 1;
        }
        if start == i {
            return None;
        }
        let num: String = chars[start..i].iter().collect();
        let (plain, _) = normalize_separators(&num, false)?;
        let v: f64 = plain.parse().ok()?;
        while i < chars.len() && chars[i] == ' ' {
            i += 1;
        }
        let us = i;
        while i < chars.len() && chars[i].is_alphabetic() {
            i += 1;
        }
        let unit: String = chars[us..i].iter().collect();
        if unit.is_empty() {
            return None;
        }
        let idx = UNITS.iter().position(|u| u.names.contains(&unit.as_str()))?;
        let u = &UNITS[idx];
        if kind.map(|k| k != u.kind).unwrap_or(false) {
            return None;
        }
        kind = Some(u.kind);
        first_unit.get_or_insert(idx);
        total += v * u.factor;
        // allow "4h 30m" and "4 h, 30 m"
        while i < chars.len() && (chars[i] == ' ' || chars[i] == ',' || chars[i] == '&') {
            i += 1;
        }
    }
    Some((total, kind?, first_unit?))
}

/// "8:30" or "8:30:15" as a duration → 8.5 hours
pub(crate) fn parse_hmm(s: &str) -> Option<f64> {
    let p: Vec<&str> = s.trim().split(':').collect();
    if !(2..=3).contains(&p.len()) || p.iter().any(|x| x.is_empty() || !x.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let h: f64 = p[0].parse().ok()?;
    let m: f64 = p[1].parse().ok()?;
    let sec: f64 = if p.len() == 3 { p[2].parse().ok()? } else { 0.0 };
    (m < 60.0 && sec < 60.0).then_some(h + m / 60.0 + sec / 3600.0)
}

/// "8:05 AM", "17:12", "08:02" → (hour, minute)
pub(crate) fn parse_clock(s: &str) -> Option<NaiveTime> {
    let t = s.trim();
    if !t.contains(':') {
        return None;
    }
    parse_time(&t.to_uppercase())
}

// ---------------------------------------------------------------------------
// Dates
// ---------------------------------------------------------------------------

pub(crate) fn parse_iso(s: &str) -> Option<NaiveDateTime> {
    let s = s.trim();
    for f in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(d) = NaiveDateTime::parse_from_str(s, f) {
            return Some(d);
        }
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok().and_then(|d| d.and_hms_opt(0, 0, 0))
}

const NAMED_FORMATS: &[&str] = &[
    "%B %d, %Y", "%b %d, %Y", "%B %d %Y", "%b %d %Y", "%d %B %Y", "%d %b %Y", "%d-%b-%Y",
    "%d-%B-%Y", "%d-%b-%y", "%d %b, %Y", "%b-%d-%Y", "%A, %B %d, %Y", "%a, %b %d, %Y",
];

fn year_ok(y: i32) -> bool {
    (1900..=2200).contains(&y)
}

fn parse_time(t: &str) -> Option<NaiveTime> {
    let t = t.trim();
    for f in ["%H:%M:%S%.f", "%H:%M:%S", "%H:%M", "%I:%M %p", "%I:%M:%S %p", "%I:%M%p"] {
        if let Ok(x) = NaiveTime::parse_from_str(t, f) {
            return Some(x);
        }
    }
    None
}

fn shape(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_digit() { '9' } else if c.is_alphabetic() { 'a' } else { c })
        .collect()
}

/// Split "15/01/2026 10:30" into date part and optional time part.
fn split_time(s: &str) -> (&str, Option<&str>) {
    let s = s.trim();
    for sep in ['T', ' '] {
        if let Some(p) = s.find(sep) {
            let (d, t) = (&s[..p], &s[p + 1..]);
            if t.contains(':') && !d.is_empty() {
                return (d, Some(t));
            }
        }
    }
    (s, None)
}

/// Numeric date parts: "2024.09.27" → [2024, 9, 27]
fn numeric_parts(d: &str) -> Option<[u32; 3]> {
    let parts: Vec<&str> = d.split(['/', '-', '.']).collect();
    if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || p.len() > 4 || !p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    Some([parts[0].parse().ok()?, parts[1].parse().ok()?, parts[2].parse().ok()?])
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Order {
    Ymd,
    Dmy,
    Mdy,
}

fn make_date(p: [u32; 3], first_len: usize, last_len: usize, order: Order) -> Option<NaiveDate> {
    let fix_year = |y: u32, len: usize| -> i32 {
        if len == 2 {
            if y < 70 { 2000 + y as i32 } else { 1900 + y as i32 }
        } else {
            y as i32
        }
    };
    let (y, m, d) = match order {
        Order::Ymd => (fix_year(p[0], first_len), p[1], p[2]),
        Order::Dmy => (fix_year(p[2], last_len), p[1], p[0]),
        Order::Mdy => (fix_year(p[2], last_len), p[0], p[1]),
    };
    if !year_ok(y) {
        return None;
    }
    NaiveDate::from_ymd_opt(y, m, d)
}

/// Written like a date ("31/31/2024", "2024-99-45", "20241399") even if it can't exist.
pub(crate) fn date_shaped(s: &str) -> bool {
    let (d, _) = split_time(s);
    numeric_parts(d).is_some() || (d.len() == 8 && d.chars().all(|c| c.is_ascii_digit()) && d.starts_with('2'))
}

pub(crate) struct DateResolution {
    pub values: Vec<Option<NaiveDateTime>>,
    /// non-blank cells that could not be read as a date
    pub failed: Vec<usize>,
    /// rows where day/month order had to be assumed
    pub ambiguous: Vec<usize>,
    pub ambiguous_order: Option<Order>,
    pub text_converted: usize,
    pub serials: usize,
}

/// Try to read a column as dates. Day/month order is decided per text shape
/// ("99/99/9999" and "99-99-9999" can differ): a first part > 12 proves
/// day-first, a second part > 12 proves month-first.
pub(crate) fn resolve_dates(cells: &[Cell], day_first: bool) -> Option<DateResolution> {
    let nonnull = cells.iter().filter(|c| !c.is_null()).count();
    if nonnull == 0 {
        return None;
    }
    let dt_cells = cells.iter().filter(|c| matches!(c, Cell::DateTime(_))).count();

    // group text values by shape
    let mut by_shape: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, c) in cells.iter().enumerate() {
        if let Cell::Text(s) = c {
            let (d, _) = split_time(s);
            by_shape.entry(shape(d)).or_default().push(i);
        }
    }
    let mut values: Vec<Option<NaiveDateTime>> = vec![None; cells.len()];
    let mut ambiguous = Vec::new();
    let mut ambiguous_order = None;
    let mut text_converted = 0;
    let default = if day_first { Order::Dmy } else { Order::Mdy };

    for (shp, idxs) in &by_shape {
        let has_letters = shp.contains('a');
        // decide order for numeric shapes
        let mut order_for_shape: Option<Order> = None;
        let mut mixed = false;
        let mut evidence = false;
        if !has_letters {
            let mut dmy = false;
            let mut mdy = false;
            let mut ymd = false;
            for &i in idxs {
                let Cell::Text(s) = &cells[i] else { continue };
                let (d, _) = split_time(s);
                if let Some(p) = numeric_parts(d) {
                    let first_len = d.split(['/', '-', '.']).next().map(|x| x.len()).unwrap_or(0);
                    if first_len == 4 {
                        ymd = true;
                    } else if p[0] > 12 && p[1] <= 12 {
                        dmy = true;
                    } else if p[1] > 12 && p[0] <= 12 {
                        mdy = true;
                    }
                }
            }
            order_for_shape = Some(if ymd {
                Order::Ymd
            } else if dmy && !mdy {
                Order::Dmy
            } else if mdy && !dmy {
                Order::Mdy
            } else {
                mixed = dmy && mdy;
                default
            });
            evidence = dmy || mdy;
        }
        for &i in idxs {
            let Cell::Text(s) = &cells[i] else { continue };
            let (d, t) = split_time(s);
            let time = match t {
                Some(t) => match parse_time(t) {
                    Some(x) => x,
                    None => continue,
                },
                None => NaiveTime::from_hms_opt(0, 0, 0).unwrap(),
            };
            let date = if shp == "99999999" {
                // compact YYYYMMDD ("20240309")
                NaiveDate::parse_from_str(d, "%Y%m%d").ok().filter(|x| year_ok(x.year()))
            } else if has_letters {
                // keep trying formats until one gives a plausible year ("08-Jan-22" is 2022, not 22 AD)
                NAMED_FORMATS.iter().find_map(|f| NaiveDate::parse_from_str(d, f).ok().filter(|x| year_ok(x.year())))
            } else if let Some(p) = numeric_parts(d) {
                let segs: Vec<&str> = d.split(['/', '-', '.']).collect();
                let (fl, ll) = (segs[0].len(), segs[2].len());
                let mut order = order_for_shape.unwrap_or(default);
                if order != Order::Ymd {
                    if mixed {
                        // decide this value on its own evidence
                        if p[0] > 12 {
                            order = Order::Dmy;
                        } else if p[1] > 12 {
                            order = Order::Mdy;
                        }
                    }
                    if p[0] <= 12 && p[1] <= 12 && p[0] != p[1] {
                        let proven = !mixed && evidence;
                        if !proven {
                            ambiguous.push(i);
                            ambiguous_order = Some(order);
                        }
                    }
                }
                make_date(p, fl, ll, order)
            } else {
                None
            };
            if let Some(dd) = date {
                values[i] = Some(dd.and_time(time));
                text_converted += 1;
            }
        }
    }

    // Excel serial numbers mixed into a date column
    let date_like = dt_cells + text_converted;
    let mut serials = 0;
    for (i, c) in cells.iter().enumerate() {
        match c {
            Cell::DateTime(d) => values[i] = Some(*d),
            Cell::Float(_) | Cell::Int(_) if date_like * 2 >= nonnull => {
                let v = match c {
                    Cell::Float(f) => *f,
                    Cell::Int(n) => *n as f64,
                    _ => unreachable!(),
                };
                if (20000.0..=80000.0).contains(&v) {
                    let base = NaiveDate::from_ymd_opt(1899, 12, 30).unwrap().and_hms_opt(0, 0, 0).unwrap();
                    let secs = (v * 86400.0).round() as i64;
                    values[i] = Some(base + Duration::seconds(secs));
                    serials += 1;
                }
            }
            _ => {}
        }
    }
    if (date_like + serials) * 2 < nonnull {
        return None; // not a date column
    }
    let failed = cells
        .iter()
        .enumerate()
        .filter(|(i, c)| !c.is_null() && values[*i].is_none())
        .map(|(i, _)| i)
        .collect();
    Some(DateResolution { values, failed, ambiguous, ambiguous_order, text_converted, serials })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(s: &str) -> Option<f64> {
        parse_number(s, false).map(|x| x.value)
    }

    #[test]
    fn numbers() {
        assert_eq!(n("1,234.50"), Some(1234.5));
        assert_eq!(n("$15,400.50"), Some(15400.5));
        assert_eq!(n("USD 1078.42"), Some(1078.42));
        assert_eq!(n("834.46 USD"), Some(834.46));
        assert_eq!(n("1,078.42 USD"), Some(1078.42));
        assert_eq!(n("-USD 1,727.28"), Some(-1727.28));
        assert_eq!(n("- USD 413.16"), Some(-413.16));
        assert_eq!(n("+EUR 5"), Some(5.0));
        assert_eq!(n("USD -12.5"), Some(-12.5));
        assert_eq!(n("-USDX 5"), None);
        assert_eq!(n("15,000-20,000"), None, "a range is not one number");
        assert_eq!(n("1e3"), Some(1000.0));
        assert_eq!(n("2.5E-4"), Some(0.00025));
        assert_eq!(n("-1.2E+6"), Some(-1_200_000.0));
        for bad in ["e5", "1e", "1e5000", "INF", "inf", "NaN", "1E5X", "12E3A"] {
            assert_eq!(n(bad), None, "{bad}");
        }
        for r in ["15,000-20,000", "2,000 – 10,000", "$100 to $200"] {
            assert!(is_number_range(r), "{r}");
        }
        for r in ["-500", "For dispose", "2024-05", "SO-1001"] {
            assert!(!is_number_range(r), "{r}");
        }
        assert_eq!(n("(200)"), Some(-200.0));
        assert_eq!(n("12.5%"), Some(0.125));
        assert_eq!(n("10.0 %"), Some(0.1));
        assert_eq!(n("210,22"), Some(210.22));
        assert_eq!(n("1077,11"), Some(1077.11));
        assert_eq!(n("59,1"), Some(59.1));
        assert_eq!(n("1.234,56"), Some(1234.56));
        assert_eq!(n("1,234"), Some(1234.0));
        assert_eq!(parse_number("1,234", true).map(|x| x.value), Some(1.234));
        assert_eq!(n("00123"), None);
        assert_eq!(n("abc"), None);
        assert_eq!(n("2026-01-15"), None);
        assert_eq!(n("ORD-1"), None);
    }

    fn dates(vals: &[&str], day_first: bool) -> Vec<Option<NaiveDate>> {
        let cells: Vec<Cell> = vals.iter().map(|s| Cell::Text(s.to_string())).collect();
        let r = resolve_dates(&cells, day_first).unwrap();
        r.values.iter().map(|o| o.map(|d| d.date())).collect()
    }

    fn d(y: i32, m: u32, dd: u32) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(y, m, dd)
    }

    #[test]
    fn mixed_date_formats() {
        let v = dates(
            &["2024.09.27", "July 07, 2024", "06-12-2023", "25-12-2023", "07 Sep 2024", "September 07, 2024", "01/15/2026", "02/03/2026"],
            false,
        );
        assert_eq!(v[0], d(2024, 9, 27));
        assert_eq!(v[1], d(2024, 7, 7));
        assert_eq!(v[2], d(2023, 12, 6)); // "-" shape proven day-first by 25-12-2023
        assert_eq!(v[3], d(2023, 12, 25));
        assert_eq!(v[4], d(2024, 9, 7));
        assert_eq!(v[5], d(2024, 9, 7));
        assert_eq!(v[6], d(2026, 1, 15)); // "/" shape proven month-first
        assert_eq!(v[7], d(2026, 2, 3));
        assert_eq!(dates(&["20240309", "2024-03-10"], false)[0], d(2024, 3, 9));
        assert_eq!(dates(&["08-Jan-22", "19-Dec-23"], false)[0], d(2022, 1, 8), "two-digit year with a month name");
        assert_eq!(dates(&["02/12/22", "27/11/24"], false)[0], d(2022, 12, 2), "two-digit year, day-first proven by 27");
    }

    #[test]
    fn ambiguous_dates_are_reported() {
        let cells: Vec<Cell> = ["03/04/2026", "05/06/2026"].iter().map(|s| Cell::Text(s.to_string())).collect();
        let r = resolve_dates(&cells, true).unwrap();
        assert_eq!(r.ambiguous.len(), 2);
        assert_eq!(r.values[0].map(|x| x.date()), d(2026, 4, 3));
        assert_eq!(dates(&["1/5/24"], false)[0], d(2024, 1, 5));
    }

    #[test]
    fn units_and_currency() {
        let kg = |s: &str| parse_with_unit(s).map(|x| (x.0 * 1000.0).round() / 1000.0);
        assert_eq!(kg("12.5 kg"), Some(12.5));
        assert_eq!(kg("12,5 kg"), Some(12.5));
        assert_eq!(kg("12.5kg"), Some(12.5));
        assert_eq!(kg("4h 30m"), Some(4.5));
        assert_eq!(kg("270 mins"), Some(4.5));
        assert_eq!(kg("3 days"), Some(72.0));
        assert_eq!(kg("8 hrs"), Some(8.0));
        assert_eq!(parse_with_unit("Manila PH"), None);
        assert_eq!(parse_with_unit("4 kg 3 h"), None);
        assert_eq!(parse_hmm("8:30"), Some(8.5));
        assert_eq!(parse_clock("5:12 pm").map(|t| t.format("%H:%M").to_string()), Some("17:12".into()));
        assert_eq!(parse_number("EUR 1.234,56", false).unwrap().currency, Some("EUR"));
        assert_eq!(parse_number("₱1,200.00", false).unwrap().currency, Some("PHP"));
        assert_eq!(parse_number("1200", false).unwrap().currency, None);
    }

    #[test]
    fn dataset_formats() {
        let vals = ["20240309", "2024-03-09 14:22:00", "Mar 09, 2024", "31/31/2024", "13/05/2024", "05/13/2024", "05/06/2024", "2024-03-10"];
        let cells: Vec<Cell> = vals.iter().map(|s| Cell::Text(s.to_string())).collect();
        let r = resolve_dates(&cells, false).unwrap();
        let got: Vec<Option<String>> = r.values.iter().map(|o| o.map(|d| d.format("%Y-%m-%d").to_string())).collect();
        assert_eq!(got[0].as_deref(), Some("2024-03-09"), "{got:?}");
        assert_eq!(got[1].as_deref(), Some("2024-03-09"), "{got:?}");
        assert_eq!(got[2].as_deref(), Some("2024-03-09"), "{got:?}");
        assert_eq!(got[3], None);
        assert_eq!(got[4].as_deref(), Some("2024-05-13"));
        assert_eq!(got[5].as_deref(), Some("2024-05-13"));
    }

    #[test]
    fn non_dates() {
        let cells: Vec<Cell> = ["Anna Ali", "Raj Kim"].iter().map(|s| Cell::Text(s.to_string())).collect();
        assert!(resolve_dates(&cells, false).is_none());
    }
}
