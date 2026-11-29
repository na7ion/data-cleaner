//! Standardizing category labels. Columns with the same name in different
//! tables (Sales.Country and Customers.Country) are resolved together so they
//! end up with identical spellings. Every change is logged as a Mapping.
//!
//! Rules, from safest to fuzziest:
//!  1. case / spacing / punctuation  ("europe ", "Europe.", "EUROPE" → "Europe")
//!  2. known aliases, applied only when the full name is also in the column
//!     ("APAC" → "Asia Pacific", "U.S.A." → "United States", "Deutschland" → "Germany")
//!  3. name order  ("Cole, Daniel" → "Daniel Cole" when "Daniel Cole" exists)
//!  4. for category-like columns only, rare variants of a common value:
//!     singular/plural, abbreviation ("Elec.", "SW"), small typos.

use crate::{Ctx, Mapping, Table};
use std::collections::{BTreeMap, HashMap};

/// Comparison key: lower-case, "&" = "and", punctuation and extra spaces removed.
/// norm_key without spaces: the form custom mappings and rules match on.
pub(crate) fn compact_key(s: &str) -> String {
    compact(&norm_key(s))
}

pub(crate) fn norm_key(s: &str) -> String {
    let s = s.to_lowercase().replace('&', " and ");
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            out.push(ch);
        } else if ch == '.' || ch == '\'' || ch == '’' {
            // "U.S.A." -> "usa", "N. America" -> "n america"
        } else {
            out.push(' ');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// variant key -> canonical key
const KNOWN_ALIASES: &[(&str, &str)] = &[
    // regions
    ("apac", "asia pacific"),
    ("asia pac", "asia pacific"),
    ("asiapac", "asia pacific"),
    ("eu", "europe"),
    ("latam", "latin america"),
    ("lat am", "latin america"),
    ("latin am", "latin america"),
    ("mea", "middle east and africa"),
    ("middle east africa", "middle east and africa"),
    ("na", "north america"),
    ("n america", "north america"),
    ("nam", "north america"),
    ("north am", "north america"),
    ("noram", "north america"),
    // countries
    ("us", "united states"),
    ("usa", "united states"),
    ("united states of america", "united states"),
    ("america", "united states"),
    ("uk", "united kingdom"),
    ("gb", "united kingdom"),
    ("great britain", "united kingdom"),
    ("britain", "united kingdom"),
    ("uae", "united arab emirates"),
    ("emirates", "united arab emirates"),
    ("deutschland", "germany"),
    ("espana", "spain"),
    ("españa", "spain"),
    ("italia", "italy"),
    ("brasil", "brazil"),
    ("méxico", "mexico"),
    ("the netherlands", "netherlands"),
    ("holland", "netherlands"),
    ("korea", "south korea"),
    ("republic of korea", "south korea"),
    ("ksa", "saudi arabia"),
    ("ph", "philippines"),
    ("phl", "philippines"),
    ("phils", "philippines"),
    ("prc", "china"),
    ("spore", "singapore"),
    // ISO country codes (only applied when the full name is in the column)
    ("sg", "singapore"), ("jp", "japan"), ("au", "australia"), ("de", "germany"), ("fr", "france"),
    ("es", "spain"), ("it", "italy"), ("ae", "united arab emirates"), ("in", "india"), ("id", "indonesia"),
    ("my", "malaysia"), ("th", "thailand"), ("vn", "vietnam"), ("cn", "china"), ("hk", "hong kong"),
    ("kr", "south korea"), ("ca", "canada"), ("mx", "mexico"), ("br", "brazil"), ("nl", "netherlands"),
    ("ch", "switzerland"), ("nz", "new zealand"), ("za", "south africa"), ("sa", "saudi arabia"),
    // common business codes
    ("p1", "critical"), ("p2", "high"), ("p3", "medium"), ("p4", "low"),
    ("sev1", "critical"), ("sev2", "high"), ("sev3", "medium"), ("sev4", "low"),
    ("wip", "in progress"), ("ip", "in progress"),
    ("vl", "vacation leave"), ("vl", "vacation"), ("sl", "sick leave"), ("sl", "sick"),
    ("el", "emergency leave"), ("ml", "maternity leave"), ("pl", "paternity leave"),
    ("pd", "paid"), ("o s", "out of stock"), ("oos", "out of stock"), ("tbc", "to be confirmed"),
    // units of measure
    ("pcs", "piece"), ("pc", "piece"), ("pcs", "pieces"), ("pc", "pieces"), ("ea", "each"), ("kgs", "kg"),
];

/// Values compared with spaces removed: "Fed Ex" = "FedEx", "E-mail" = "Email".
fn compact(k: &str) -> String {
    k.chars().filter(|c| !c.is_whitespace()).collect()
}

fn has_digit(k: &str) -> bool {
    k.chars().any(|c| c.is_ascii_digit())
}

struct Uf(Vec<usize>);
impl Uf {
    fn find(&mut self, x: usize) -> usize {
        if self.0[x] != x {
            let r = self.find(self.0[x]);
            self.0[x] = r;
        }
        self.0[x]
    }
    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.0[ra] = rb;
        }
    }
}

fn singular_word(w: &str) -> String {
    if w.len() > 4 && w.ends_with("ies") {
        format!("{}y", &w[..w.len() - 3])
    } else if w.len() > 4 && (w.ends_with("ses") || w.ends_with("xes") || w.ends_with("ches") || w.ends_with("shes")) {
        w[..w.len() - 2].to_string()
    } else if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") {
        w[..w.len() - 1].to_string()
    } else {
        w.to_string()
    }
}

fn singular(k: &str) -> String {
    k.split(' ').map(singular_word).collect::<Vec<_>>().join(" ")
}

/// Edit distance where swapping two neighbouring letters counts as one edit
/// ("Euorpe" → "Europe" = 1).
fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (n, m) = (a.len(), b.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=m {
        d[0][j] = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[n][m]
}

fn is_subsequence(short: &str, long: &str) -> bool {
    let mut it = long.chars();
    short.chars().all(|c| it.any(|x| x == c))
}

/// Extra words that don't change what a label means.
const SUFFIX_WORDS: &[&str] = &[
    "dept", "department", "division", "team", "unit", "group", "section", "office", "inc", "corp",
    "corporation", "co", "company", "ltd", "llc", "plc", "express", "logistics", "services", "service",
];
/// Extra words that DO change the meaning: never merge across them.
const QUALIFIERS: &[&str] = &[
    "partial", "partially", "not", "non", "un", "semi", "half", "pre", "post", "over", "under",
    "pending", "awaiting", "failed", "no", "never", "sub", "ex", "former", "previous", "past", "anti",
    "almost", "without", "incomplete", "cancelled", "canceled", "rejected", "reversed", "void",
];

/// Short form of one word: "mla" → "manila", "fin" → "finance", "ops" → "operations".
fn word_abbrev(v: &str, t: &str) -> bool {
    v.len() >= 2 && v.len() < t.len() && v.chars().next() == t.chars().next() && (t.starts_with(v) || is_subsequence(v, t))
}

/// Words of a label, without filler words.
fn words(k: &str) -> Vec<&str> {
    k.split(' ').filter(|w| !w.is_empty() && !matches!(*w, "and" | "of" | "the")).collect()
}

/// Does rare variant `v` look like an abbreviation / plural / typo / longer or
/// shorter form of `t`? (Keys are already lower-case, punctuation removed.)
fn fuzzy_rule(v: &str, t: &str) -> Option<&'static str> {
    // "active" vs "inactive", "paid" vs "unpaid": opposites, never the same value
    let negated = |a: &str, b: &str| ["in", "un", "non", "dis", "im", "ir", "il", "not"].iter().any(|p| b.strip_prefix(p).map(|r| r.trim_start_matches([' ', '-']) == a).unwrap_or(false));
    if negated(v, t) || negated(t, v) {
        return None;
    }
    if singular(v) == singular(t) {
        return Some("singular / plural");
    }
    // "complete" / "completed", "cancel" / "cancelled"
    let ed = |a: &str, b: &str| b.strip_prefix(a).map(|rest| matches!(rest, "d" | "ed" | "led")).unwrap_or(false);
    if !v.contains(' ') && !t.contains(' ') && (ed(v, t) || ed(t, v)) {
        return Some("word form (-ed)");
    }
    let vc = compact(v);
    let tc = compact(t);
    // prefix of the whole value ("Elec." → Electronics) or of its first word ("Partial" → Partially Paid)
    let first_word = t.split(' ').next().unwrap_or(t);
    if vc.len() >= 3 && !has_digit(&vc) && !has_digit(&tc) && !v.contains(' ') && ((vc.len() < tc.len() && !t.contains(' ') && tc.starts_with(&vc)) || (t.contains(' ') && vc.len() < first_word.len() && first_word.starts_with(&vc))) {
        return Some("abbreviation");
    }
    if (2..=4).contains(&vc.len()) && vc.chars().all(|c| c.is_alphabetic()) {
        let initials: String = t.split(' ').filter_map(|w| w.chars().next()).collect();
        if initials == vc || (vc.chars().next() == tc.chars().next() && is_subsequence(&vc, &tc) && !t.contains(' ')) {
            return Some("abbreviation");
        }
    }
    // single-letter code: "A" for "Active"
    if vc.len() == 1 && vc.chars().all(|c| c.is_alphabetic()) && tc.starts_with(&vc) {
        return Some("single-letter code");
    }
    let (vw, tw) = (words(v), words(t));
    // word by word: "Mla Branch" → "Manila Branch", "N Amer" → "North America"
    if vw.len() == tw.len() && vw.len() > 1 && vw.iter().zip(&tw).all(|(a, b)| a == b || word_abbrev(a, b)) {
        return Some("abbreviation");
    }
    // shorter / longer form: "Won" → "Closed Won", "DHL" → "DHL Express",
    // "Proposal Sent" → "Proposal", "Sales Dept" → "Sales" — but never when the
    // extra words change the meaning ("Partially Paid" is not "Paid")
    let (short, long, shorter) = if vw.len() < tw.len() { (&vw, &tw, true) } else { (&tw, &vw, false) };
    if !short.is_empty() && short.len() < long.len() && short.iter().all(|w| long.contains(w)) {
        let extra: Vec<&&str> = long.iter().filter(|w| !short.contains(w)).collect();
        // a one-letter piece is part of a name, not a word ("G-Cash" is GCash, not "Cash")
        if extra.iter().any(|w| QUALIFIERS.contains(w) || w.chars().count() == 1) {
            return None;
        }
        let suffix = extra.iter().all(|w| SUFFIX_WORDS.contains(w));
        return Some(match (shorter, suffix) {
            (true, true) => "shorter form (suffix words)",
            (true, false) => "shorter form",
            (false, true) => "longer form (suffix words)",
            (false, false) => "longer form",
        });
    }
    // spelling slip — never for codes/IDs with digits; short words allow one letter only
    let max_edits = if vc.len().min(tc.len()) >= 9 { 2 } else { 1 };
    if !has_digit(&vc) && !has_digit(&tc) && vc.len() >= 6 && tc.len() >= 6 && levenshtein(&vc, &tc) <= max_edits && vc.chars().next() == tc.chars().next() {
        return Some("typo");
    }
    None
}

/// Name order: "Cole, Daniel" -> key of "Daniel Cole"
fn swapped_name_key(orig: &str) -> Option<String> {
    let mut parts = orig.splitn(2, ',');
    let last = parts.next()?.trim();
    let first = parts.next()?.trim();
    if last.is_empty() || first.is_empty() || first.contains(',') {
        return None;
    }
    Some(norm_key(&format!("{first} {last}")))
}

pub(crate) struct FamilyOpts<'a> {
    pub standardize: bool,
    pub blank_na: bool,
    /// the column is a region/territory column ("NA" = North America is safe there)
    pub region_col: bool,
    /// also apply merges that add or drop a meaningful word ("Proposal Sent" → "Proposal")
    pub apply_suggested: bool,
    /// spellings used in master/dimension tables: they win
    pub master: &'a std::collections::HashSet<String>,
    /// the column holds people's names: spelling and abbreviation merges are only
    /// suggested ("Andersen" and "Anderson" are different people)
    pub people: bool,
}

pub(crate) struct Resolved {
    /// original -> (new value or blank, rule) — applied
    pub applied: HashMap<String, (Option<String>, String)>,
    /// (value, would become, rule) — suggested, not applied
    pub suggested: Vec<(String, String, String)>,
}

/// Rules that change meaning in some data sets: suggested unless confirmed.
fn rule_is_semantic(r: &str) -> bool {
    matches!(r, "shorter form" | "longer form")
}

/// Written in proper case ("Pending", "Bank Transfer") or as a short acronym ("COD").
fn is_proper_case(s: &str) -> bool {
    let letters: Vec<char> = s.chars().filter(|c| c.is_alphabetic()).collect();
    let upper = letters.iter().filter(|c| c.is_uppercase()).count();
    (upper > 0 && upper < letters.len()) || (upper == letters.len() && letters.len() <= 4 && !letters.is_empty())
}

/// "manila" → "Manila", "central luzon" → "Central Luzon", "COMPLETED" → "Completed".
fn title_case(s: &str) -> String {
    s.split(' ')
        .map(|w| {
            if w.len() <= 4 && w.chars().all(|c| c.is_uppercase()) && w.chars().any(|c| c.is_alphabetic()) {
                return w.to_string(); // acronym: COD, USD, NCR
            }
            let lw = w.to_lowercase();
            if matches!(lw.as_str(), "of" | "and" | "the" | "for" | "in" | "on" | "at" | "to" | "de" | "del") { return lw; }
            let mut c = lw.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Resolve one family of values.
fn resolve_family(counts: &BTreeMap<String, usize>, fo: &FamilyOpts) -> Resolved {
    // groups by key
    let mut keys: Vec<String> = Vec::new();
    let mut key_idx: HashMap<String, usize> = HashMap::new();
    let mut members: Vec<Vec<(&str, usize)>> = Vec::new();
    for (orig, &n) in counts {
        let k = norm_key(orig);
        let i = *key_idx.entry(compact(&k)).or_insert_with(|| {
            keys.push(k.clone());
            members.push(Vec::new());
            keys.len() - 1
        });
        members[i].push((orig.as_str(), n));
    }
    let g = keys.len();
    let gcount: Vec<usize> = members.iter().map(|m| m.iter().map(|x| x.1).sum()).collect();
    let total: usize = gcount.iter().sum();
    let has_master: Vec<bool> = members.iter().map(|m| m.iter().any(|(o, _)| fo.master.contains(*o))).collect();
    // `full` holds every merge; `safe` only those applied without confirmation
    let mut full = Uf((0..g).collect());
    let mut safe = Uf((0..g).collect());
    let mut rule: Vec<Option<&'static str>> = vec![None; g];
    let mut preferred: Vec<bool> = vec![false; g]; // canonical side of a known alias

    if fo.standardize {
        // known aliases (only if the canonical value exists in this family)
        for (i, k) in keys.iter().enumerate() {
            let ck = compact(k);
            // long alias spellings tolerate one slip ("Deutchland" = "Deutschland")
            let hit = KNOWN_ALIASES
                .iter()
                .filter(|(v, _)| compact(v) == ck || (ck.len() >= 8 && !has_digit(&ck) && levenshtein(&compact(v), &ck) <= 1))
                .find_map(|(_, canon)| key_idx.get(&compact(canon)).copied().filter(|&ci| ci != i));
            if let Some(ci) = hit {
                full.union(i, ci);
                // "NA" can also mean "not available": only automatic in region columns
                if ck != "na" || fo.region_col {
                    safe.union(i, ci);
                }
                rule[i] = Some(if ck == "na" { "known alias (NA = North America)" } else { "known alias" });
                preferred[ci] = true;
            }
        }
        // name order
        for (i, m) in members.iter().enumerate() {
            for (orig, _) in m {
                if let Some(sk) = swapped_name_key(orig) {
                    if let Some(&ci) = key_idx.get(&compact(&sk)) {
                        if ci != i {
                            full.union(i, ci);
                            safe.union(i, ci);
                            rule[i] = Some("name order (Last, First)");
                            preferred[ci] = true;
                        }
                    }
                }
            }
        }
        // fuzzy: category-like columns only
        let categorical = g <= 100 && (g as f64) <= 0.3 * total as f64;
        if categorical {
            // an abbreviation that is MORE common than its full form ("FB" vs "Facebook",
            // "INV" vs "Invoice"): the full form becomes the standard value
            for i in 0..g {
                if rule[i].is_some() || compact(&keys[i]).chars().count() > 4 {
                    continue;
                }
                // it must expand to exactly one value in the whole column ("Nego" could be
                // Negotiation or Negotiating: no), and be clearly the more common spelling
                let longs: Vec<usize> = (0..g).filter(|&t| t != i && fuzzy_rule(&keys[i], &keys[t]) == Some("abbreviation")).collect();
                if longs.len() == 1 && gcount[longs[0]] * 3 <= gcount[i] * 2 && gcount[i] * 50 >= total {
                    let t = longs[0];
                    full.union(i, t);
                    if !fo.people { safe.union(i, t); }
                    rule[i] = Some("abbreviation");
                    preferred[t] = true;
                }
            }
            let mut order: Vec<usize> = (0..g).collect();
            order.sort_by_key(|&i| gcount[i]);
            for i in order {
                if rule[i].is_some() {
                    continue;
                }
                // word-based rules are strong (2× rarer is enough); guesses need 5×
                // rule matches toward values clearly more common (2×); if there are none,
                // toward values about as common — those can only ever be suggested
                let matches = |min_ratio: usize, full: &mut Uf| -> Option<(usize, &'static str)> {
                    let all: Vec<(usize, &'static str)> = (0..g)
                        .filter(|&t| t != i && gcount[i] * min_ratio <= gcount[t] && rule[t].is_none())
                        .filter_map(|t| fuzzy_rule(&keys[i], &keys[t]).map(|r| (t, r)))
                        .collect();
                    // several candidates: the strongest kind of match decides (plural beats a prefix)
                    let rank = |r: &str| match r {
                        "singular / plural" => 0,
                        "word form (-ed)" | "typo" => 1,
                        "abbreviation" | "single-letter code" => 2,
                        _ => 3,
                    };
                    let best = all.iter().map(|(_, r)| rank(r)).min()?;
                    let all: Vec<(usize, &'static str)> = all.into_iter().filter(|(_, r)| rank(r) == best).collect();
                    let targets: std::collections::HashSet<usize> = all.iter().map(|(t, _)| full.find(*t)).collect();
                    (targets.len() == 1).then(|| all[0])
                };
                let strict = matches(2, &mut full);
                let loose = if strict.is_none() { matches(1, &mut full) } else { None };
                let Some((t, r)) = strict.or(loose) else { continue };
                if loose.is_some() {
                    // about as common as its match: spelling slips and word forms are still the
                    // same value ("PENDNG"/"Pending", "cancel"/"Cancelled"); anything else is only suggested
                    full.union(i, t);
                    if matches!(r, "typo" | "word form (-ed)" | "abbreviation") {
                        if !fo.people { safe.union(i, t); }
                        // two equally common spellings: the longer one is usually the correct
                        // word (a letter dropped: PENDNG / Pending, Shiped / Shipped)
                        if r != "abbreviation" {
                            let longer = if compact(&keys[i]).len() > compact(&keys[t]).len() { i } else { t };
                            preferred[longer] = true;
                        }
                    }
                    rule[i] = Some(r);
                    continue;
                }
                // applied automatically only if the variant is clearly rarer: word-based rules 2×,
                // guesses 5×; otherwise (e.g. "PENDNG" as common as "Pending") only suggested
                let word_rule = matches!(r, "singular / plural" | "shorter form (suffix words)" | "longer form (suffix words)" | "shorter form" | "longer form" | "word form (-ed)");
                let rare_enough = if word_rule { gcount[i] * 2 <= gcount[t] } else { gcount[i] * 5 <= gcount[t] };
                full.union(i, t);
                if rare_enough && !rule_is_semantic(r) {
                    if !fo.people { safe.union(i, t); }
                }
                rule[i] = Some(r);
            }
        }
    }

    // canonical display per set: the master's spelling first, then alias targets, then the most common
    let pick = |uf: &mut Uf| -> HashMap<usize, usize> {
        let mut best: HashMap<usize, usize> = HashMap::new();
        for i in 0..g {
            let r = uf.find(i);
            let e = best.entry(r).or_insert(i);
            let proper = |g: usize| members[g].iter().any(|(o, _)| is_proper_case(o));
            if (has_master[i], preferred[i], proper(i), gcount[i]) > (has_master[*e], preferred[*e], proper(*e), gcount[*e]) {
                *e = i;
            }
        }
        best
    };
    let display = |gi: usize| -> &str {
        let mut m = members[gi].clone();
        m.sort_by(|a, b| (fo.master.contains(b.0), is_proper_case(b.0), b.1).cmp(&(fo.master.contains(a.0), is_proper_case(a.0), a.1)).then(a.0.cmp(b.0)));
        m[0].0
    };
    // a category written only in lower (or long upper) case gets Title Case,
    // when the rest of the column is written properly ("manila" → "Manila")
    let proper_share = members.iter().filter(|m| m.iter().any(|(o, _)| is_proper_case(o))).count();
    let categorical = g <= 100 && (g as f64) <= 0.3 * total as f64;
    let tidy = |s: &str| -> String {
        let words_only = s.chars().all(|c| c.is_alphabetic() || c == ' ' || c == '-');
        if fo.standardize && categorical && words_only && !is_proper_case(s) && proper_share >= 1 && !fo.master.contains(s) {
            title_case(s)
        } else {
            s.to_string()
        }
    };
    let best_full = pick(&mut full);
    let best_safe = pick(&mut safe);
    let (applied_uf, best_applied) = if fo.apply_suggested { (&mut full, &best_full) } else { (&mut safe, &best_safe) };

    let mut full_sizes: HashMap<usize, usize> = HashMap::new();
    let mut full_root = Vec::with_capacity(g);
    let mut applied_root = Vec::with_capacity(g);
    for i in 0..g {
        applied_root.push(applied_uf.find(i));
    }
    for i in 0..g {
        let r = full.find(i);
        full_root.push(r);
        *full_sizes.entry(r).or_default() += 1;
    }
    let mut applied = HashMap::new();
    let mut suggested = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for i in 0..g {
        let canon = best_applied[&applied_root[i]];
        for (orig, _) in &members[i] {
            if fo.blank_na && compact(&keys[i]) == "na" && full_sizes[&full_root[i]] == 1 {
                applied.insert(orig.to_string(), (None, "placeholder NA → blank".to_string()));
                continue;
            }
            if !fo.standardize {
                continue;
            }
            let target_s = tidy(display(canon));
            let target = target_s.as_str();
            if *orig != target {
                let r = if i == canon { "case / spacing / punctuation" } else { rule[i].unwrap_or("case / spacing / punctuation") };
                applied.insert(orig.to_string(), (Some(target.to_string()), r.to_string()));
            }
        }
        if !fo.apply_suggested && fo.standardize {
            let now = tidy(display(canon));
            let would = tidy(display(best_full[&full_root[i]]));
            if now != would && seen.insert(now.clone()) {
                let r = rule[i].or_else(|| rule[canon]).unwrap_or("shorter / longer form");
                suggested.push((now, would, r.to_string()));
            }
        }
    }
    Resolved { applied, suggested }
}

fn excluded(name: &str) -> bool {
    let n = crate::ncol(name);
    n.starts_with("source") || n == "dqissues"
}


/// Columns whose values are not labels: identifiers and codes (OrderID, SKU,
/// reference numbers: "GHOST" and "Ghost", "ORD0003" and "ORD-0003" are different
/// keys), free text (notes, remarks), and columns where most values contain digits.
/// Their values are never re-cased or merged.
fn identifier_or_free_text(c: &crate::Column) -> bool {
    is_identifier(c) || is_free_text(c)
}

fn is_free_text(c: &crate::Column) -> bool {
    let n = crate::ncol(&c.name);
    ["note", "notes", "remark", "remarks", "comment", "comments", "description", "desc", "memo", "address", "details", "reason", "feedback"].iter().any(|w| n.ends_with(w))
}

fn is_identifier(c: &crate::Column) -> bool {
    let n = crate::ncol(&c.name);
    if crate::quality::id_like_name(&c.name) || ["ref", "reference", "serial", "serialno", "tin", "account"].iter().any(|w| n.ends_with(w)) {
        return true;
    }
    let crate::ColumnData::Text(v) = &c.data else { return false };
    let vals: Vec<&String> = v.iter().flatten().collect();
    let digits = vals.iter().filter(|s| s.chars().any(|ch| ch.is_ascii_digit())).count();
    !vals.is_empty() && digits * 2 > vals.len()
}

/// Identifier columns get one fix only: the same code typed in a different letter
/// case ("p1021" next to "P1021") takes the spelling that already exists — the
/// master table's, else the clearly most common one. Nothing else changes:
/// punctuation, spaces and leading zeros stay ("ORD0003" ≠ "ORD-0003"), and no
/// new casing is invented ("GHOST" never becomes "Ghost").
fn unify_identifier_case(tables: &mut [Table], ctx: &mut Ctx) {
    let mut fams: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    for (ti, t) in tables.iter().enumerate() {
        for (ci, c) in t.columns.iter().enumerate() {
            if c.data.is_text() && !excluded(&c.name) && is_identifier(c) && !is_free_text(c) {
                fams.entry(crate::ncol(&c.name)).or_default().push((ti, ci));
            }
        }
    }
    for (_, members) in fams {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut master = std::collections::HashSet::new();
        for &(ti, ci) in &members {
            if let crate::ColumnData::Text(v) = &tables[ti].columns[ci].data {
                for s in v.iter().flatten() {
                    *counts.entry(s.clone()).or_default() += 1;
                    if tables[ti].role == crate::Role::Dimension {
                        master.insert(s.clone());
                    }
                }
            }
        }
        let mut groups: BTreeMap<String, Vec<(&String, usize)>> = BTreeMap::new();
        for (s, &k) in &counts {
            groups.entry(s.trim().to_uppercase()).or_default().push((s, k));
        }
        // the column's own style: when ≥ 90% of its values are written in upper case
        // (ORD-105170), an odd lower-case "ord-105170" follows it
        let total: usize = counts.values().sum();
        let cased = |f: fn(&str) -> String| counts.iter().filter(|(s, _)| f(s) == **s && s.chars().any(|c| c.is_alphabetic())).map(|(_, k)| k).sum::<usize>();
        let style: Option<fn(&str) -> String> = if cased(str::to_uppercase) * 10 >= total * 9 {
            Some(str::to_uppercase)
        } else if cased(str::to_lowercase) * 10 >= total * 9 {
            Some(str::to_lowercase)
        } else {
            None
        };
        let mut map: HashMap<String, String> = HashMap::new();
        for g in groups.values().filter(|g| g.len() > 1) {
            let in_master: Vec<&&String> = g.iter().map(|(s, _)| s).filter(|s| master.contains(**s)).collect();
            let styled = style.and_then(|f| g.iter().map(|(s, _)| *s).find(|s| f(s) == **s));
            let target = if in_master.len() == 1 {
                (*in_master[0]).clone()
            } else if let Some(s) = styled {
                s.clone()
            } else {
                let mut by: Vec<&(&String, usize)> = g.iter().collect();
                by.sort_by(|a, b| b.1.cmp(&a.1));
                if by[0].1 < 2 * by[1].1 {
                    continue; // no clear standard spelling: leave them as they are
                }
                by[0].0.clone()
            };
            for (s, _) in g {
                if **s != target {
                    map.insert((*s).clone(), target.clone());
                }
            }
        }
        if map.is_empty() {
            continue;
        }
        for &(ti, ci) in &members {
            let tname = tables[ti].name.clone();
            let cname = tables[ti].columns[ci].name.clone();
            let mut per: BTreeMap<(String, String), usize> = BTreeMap::new();
            if let crate::ColumnData::Text(v) = &mut tables[ti].columns[ci].data {
                for s in v.iter_mut() {
                    if let Some(new) = s.as_ref().and_then(|o| map.get(o)) {
                        *per.entry((s.clone().unwrap(), new.clone())).or_default() += 1;
                        *s = Some(new.clone());
                    }
                }
            }
            for ((from, to), rows) in per {
                ctx.mappings.push(Mapping { table: tname.clone(), column: cname.clone(), from, to, rows, rule: "same ID in a different letter case".into() });
            }
        }
    }
}

/// Parse one CSV line (handles quotes).
fn csv_fields(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut q = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, q) {
            ('"', true) if chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            ('"', _) => q = !q,
            (',', false) => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|s| s.trim().to_string()).collect()
}

/// custom_mappings.csv: Column,From,To  (Column may be * for any column).
/// Lets the user teach synonyms no algorithm can know (Hotel → Lodging).
/// Match a value against a master list (e.g. Carriers.Carrier): known aliases
/// and the fuzzy rules, with the master as the authority (no frequency rule).
pub(crate) fn match_to_master(v: &str, masters: &[String]) -> Option<(String, &'static str)> {
    let k = norm_key(v);
    let ck = compact(&k);
    if let Some(m) = masters.iter().find(|m| compact(&norm_key(m)) == ck) {
        return Some((m.clone(), "case / spacing / punctuation"));
    }
    for (a, canon) in KNOWN_ALIASES {
        if compact(a) == ck {
            if let Some(m) = masters.iter().find(|m| compact(&norm_key(m)) == compact(canon)) {
                return Some((m.clone(), "known alias"));
            }
        }
    }
    let hits: Vec<(&String, &'static str)> = masters.iter().filter_map(|m| fuzzy_rule(&k, &norm_key(m)).map(|r| (m, r))).collect();
    (hits.len() == 1).then(|| (hits[0].0.clone(), hits[0].1))
}

pub(crate) fn load_custom(path: &std::path::Path) -> Vec<(String, String, String)> {
    let Ok(text) = std::fs::read_to_string(path) else { return vec![] };
    let mut out = Vec::new();
    for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let f = csv_fields(line);
        if f.len() < 3 || f[1].is_empty() {
            continue;
        }
        if i == 0 && f[0].eq_ignore_ascii_case("column") {
            continue;
        }
        let col = if f[0] == "*" || f[0].is_empty() { "*".to_string() } else { crate::ncol(&f[0]) };
        out.push((col, compact(&norm_key(&f[1])), f[2].clone()));
    }
    out
}

fn apply_custom(tables: &mut [Table], ctx: &mut Ctx) {
    if ctx.custom.is_empty() {
        return;
    }
    let custom = ctx.custom.clone();
    let mut applied = 0;
    for t in tables.iter_mut() {
        for c in t.columns.iter_mut() {
            if excluded(&c.name) {
                continue;
            }
            let cn = crate::ncol(&c.name);
            let rules: Vec<&(String, String, String)> = custom.iter().filter(|r| r.0 == "*" || r.0 == cn).collect();
            if rules.is_empty() {
                continue;
            }
            let mut per: BTreeMap<(String, String), usize> = BTreeMap::new();
            if let crate::ColumnData::Text(v) = &mut c.data {
                for s in v.iter_mut() {
                    let Some(orig) = s.clone() else { continue };
                    let k = compact(&norm_key(&orig));
                    if let Some(r) = rules.iter().find(|r| r.1 == k) {
                        if r.2 != orig {
                            *per.entry((orig, r.2.clone())).or_default() += 1;
                            *s = if r.2.is_empty() { None } else { Some(r.2.clone()) };
                        }
                    }
                }
            }
            for ((from, to), rows) in per {
                applied += rows;
                ctx.mappings.push(Mapping { table: t.name.clone(), column: c.name.clone(), from, to, rows, rule: "your custom_mappings.csv".into() });
            }
        }
    }
    if applied > 0 {
        ctx.notes.push(format!("Applied {applied} value change(s) from custom_mappings.csv."));
        ctx.applied("Values changed by your custom_mappings.csv", applied);
    }
}

pub(crate) fn standardize(tables: &mut [Table], ctx: &mut Ctx) {
    apply_custom(tables, ctx);
    if ctx.opts.standardize_categories {
        unify_identifier_case(tables, ctx);
    }
    // families: same normalized column name, text columns
    let mut families: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    for (ti, t) in tables.iter().enumerate() {
        for (ci, c) in t.columns.iter().enumerate() {
            if c.data.is_text() && !excluded(&c.name) && !identifier_or_free_text(c) {
                families.entry(crate::ncol(&c.name)).or_default().push((ti, ci));
            }
        }
    }
    for (fname, members) in families {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut master = std::collections::HashSet::new();
        for &(ti, ci) in &members {
            if let crate::ColumnData::Text(v) = &tables[ti].columns[ci].data {
                for s in v.iter().flatten() {
                    *counts.entry(s.clone()).or_default() += 1;
                    if tables[ti].role == crate::Role::Dimension {
                        master.insert(s.clone());
                    }
                }
            }
        }
        let fo = FamilyOpts {
            standardize: ctx.opts.standardize_categories,
            blank_na: ctx.opts.blank_placeholders,
            region_col: ["region", "continent", "territory", "geo", "zone"].iter().any(|w| fname.contains(w)),
            apply_suggested: ctx.opts.apply_suggested_merges,
            master: &master,
            people: {
                let vals: Vec<&str> = counts.keys().map(|s| s.as_str()).collect();
                crate::report::looks_personal_name(&tables[members[0].0].columns[members[0].1].name) || crate::report::looks_like_people(&vals)
            },
        };
        let res = resolve_family(&counts, &fo);
        let map = res.applied;
        if !res.suggested.is_empty() {
            let (ti0, ci0) = members[0];
            let cname0 = tables[ti0].columns[ci0].name.clone();
            for (from, to, rule) in &res.suggested {
                let rows: usize = members
                    .iter()
                    .map(|&(ti, ci)| (0..tables[ti].rows()).filter(|&i| {
                        let v = tables[ti].columns[ci].data.text_at(i);
                        v == Some(from.as_str()) || v.map(|v| map.get(v).and_then(|m| m.0.as_deref()) == Some(from.as_str())).unwrap_or(false)
                    }).count())
                    .sum();
                ctx.mappings.push(Mapping {
                    table: tables[ti0].name.clone(),
                    column: cname0.clone(),
                    from: from.clone(),
                    to: to.clone(),
                    rows,
                    rule: format!("SUGGESTED, not applied ({rule}) — confirm by adding it to custom_mappings.csv"),
                });
            }
            ctx.notes.push(format!(
                "Column '{cname0}': {} merge(s) that add or drop a word were only suggested, not applied (e.g. '{}' → '{}'). See value_mappings.csv.",
                res.suggested.len(), res.suggested[0].0, res.suggested[0].1
            ));
        }
        if map.is_empty() {
            continue;
        }
        let mut changed_total = 0;
        for &(ti, ci) in &members {
            let tname = tables[ti].name.clone();
            let cname = tables[ti].columns[ci].name.clone();
            let mut per: BTreeMap<(String, String, String), usize> = BTreeMap::new();
            if let crate::ColumnData::Text(v) = &mut tables[ti].columns[ci].data {
                for s in v.iter_mut() {
                    if let Some(orig) = s.clone() {
                        if let Some((new, rule)) = map.get(&orig) {
                            *per.entry((orig, new.clone().unwrap_or_default(), rule.clone())).or_default() += 1;
                            *s = new.clone();
                        }
                    }
                }
            }
            for ((from, to, rule), rows) in per {
                changed_total += rows;
                ctx.mappings.push(Mapping { table: tname.clone(), column: cname.clone(), from, to, rows, rule });
            }
        }
        // distinct after
        let mut after = std::collections::HashSet::new();
        let mut cname = String::new();
        for &(ti, ci) in &members {
            cname = tables[ti].columns[ci].name.clone();
            if let crate::ColumnData::Text(v) = &tables[ti].columns[ci].data {
                for s in v.iter().flatten() {
                    after.insert(s.clone());
                }
            }
        }
        if changed_total > 0 {
            let raw_variants = counts.len();
            if raw_variants != after.len() {
                ctx.notes.push(format!(
                    "Column '{cname}': {raw_variants} spellings → {} values ({changed_total} cells changed; see value_mappings.csv).",
                    after.len()
                ));
            }
            ctx.applied("Inconsistent labels standardized (case, spelling, abbreviations, name order)", changed_total);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Resolve with every merge applied (as if confirmed), region semantics on.
    fn resolve(vals: &[(&str, usize)]) -> HashMap<String, Option<String>> {
        resolve_with(vals, true, true, &[])
    }

    fn resolve_with(vals: &[(&str, usize)], apply_suggested: bool, region_col: bool, master: &[&str]) -> HashMap<String, Option<String>> {
        let counts: BTreeMap<String, usize> = vals.iter().map(|(s, n)| (s.to_string(), *n)).collect();
        let master: std::collections::HashSet<String> = master.iter().map(|s| s.to_string()).collect();
        let fo = FamilyOpts { standardize: true, blank_na: true, region_col, apply_suggested, master: &master, people: false };
        resolve_family(&counts, &fo).applied.into_iter().map(|(k, (v, _))| (k, v)).collect()
    }

    #[test]
    fn semantic_merges_are_only_suggested_by_default() {
        let vals = [("Proposal", 71), ("Proposal Sent", 17), ("Meals", 90), ("Meals & Entertainment", 8), ("proposal", 3)];
        let m = resolve_with(&vals, false, false, &[]);
        assert!(m.get("Proposal Sent").is_none());
        assert!(m.get("Meals & Entertainment").is_none());
        assert_eq!(m.get("proposal"), Some(&Some("Proposal".into())), "case fixes still apply");
        let m = resolve_with(&[("North America", 50), ("NA", 5)], false, false, &[]);
        assert!(m.get("NA").is_none(), "NA outside a region column is not merged or blanked");
        let m = resolve_with(&[("North America", 50), ("NA", 5)], false, true, &[]);
        assert_eq!(m.get("NA"), Some(&Some("North America".into())));
    }

    #[test]
    fn master_spelling_wins() {
        let m = resolve_with(&[("United Arab Emirates", 300), ("UAE", 21)], false, false, &["UAE"]);
        assert_eq!(m.get("United Arab Emirates"), Some(&Some("UAE".into())));
        assert!(m.get("UAE").is_none());
    }

    #[test]
    fn regions() {
        let m = resolve(&[
            ("Asia Pacific", 1365), ("APAC", 52), ("Asia-Pacific", 64), ("asia pacific", 57),
            ("Europe", 1216), ("Europe.", 55), ("EU", 67),
            ("Latin America", 879), ("LATAM", 51), ("Lat Am", 46),
            ("Middle East & Africa", 838), ("Middle East and Africa", 39), ("MEA", 34),
            ("North America", 661), ("N. America", 20), ("NA", 25),
        ]);
        for (v, want) in [("APAC", "Asia Pacific"), ("Asia-Pacific", "Asia Pacific"), ("Europe.", "Europe"), ("EU", "Europe"),
            ("LATAM", "Latin America"), ("Lat Am", "Latin America"), ("Middle East and Africa", "Middle East & Africa"),
            ("MEA", "Middle East & Africa"), ("N. America", "North America"), ("NA", "North America")] {
            assert_eq!(m.get(v), Some(&Some(want.to_string())), "{v}");
        }
    }

    #[test]
    fn countries_and_names() {
        let m = resolve(&[("United States", 147), ("USA", 34), ("U.S.A.", 28), ("US", 27), ("UAE", 156),
            ("United Arab Emirates", 73), ("Deutschland", 74), ("Germany", 143), ("Great Britain", 44), ("United Kingdom", 181)]);
        assert_eq!(m.get("U.S.A."), Some(&Some("United States".into())));
        assert_eq!(m.get("UAE"), Some(&Some("United Arab Emirates".into())));
        assert_eq!(m.get("Deutschland"), Some(&Some("Germany".into())));
        assert_eq!(m.get("Great Britain"), Some(&Some("United Kingdom".into())));
        let m = resolve(&[("Daniel Cole", 646), ("Cole, Daniel", 11), ("daniel cole", 10)]);
        assert_eq!(m.get("Cole, Daniel"), Some(&Some("Daniel Cole".into())));
        assert_eq!(m.get("daniel cole"), Some(&Some("Daniel Cole".into())));
    }

    #[test]
    fn categories() {
        let m = resolve(&[("Electronics", 1557), ("Elec.", 52), ("Electronic", 58), ("Appliances", 979), ("Appliance", 57),
            ("Software", 826), ("SW", 37), ("Furniture", 848), ("Furnitures", 50), ("Office Supplies", 1240),
            ("Office Supply", 59), ("Stationery", 58)]);
        assert_eq!(m.get("Elec."), Some(&Some("Electronics".into())));
        assert_eq!(m.get("Electronic"), Some(&Some("Electronics".into())));
        assert_eq!(m.get("Appliance"), Some(&Some("Appliances".into())));
        assert_eq!(m.get("SW"), Some(&Some("Software".into())));
        assert_eq!(m.get("Furnitures"), Some(&Some("Furniture".into())));
        assert_eq!(m.get("Office Supply"), Some(&Some("Office Supplies".into())));
        assert_eq!(m.get("Stationery"), None, "not guessable from spelling — fixed from master data instead");
    }

    #[test]
    fn stages_and_codes() {
        let m = resolve(&[("Prospecting", 80), ("Prospect", 9), ("Qualification", 75), ("Qual.", 8), ("Proposal", 79), ("Proposal Sent", 9),
            ("Negotiation", 70), ("Nego", 5), ("Negotiating", 6), ("Closed Won", 77), ("Won", 6), ("closed-won", 5), ("Closed Lost", 75), ("Lost", 7)]);
        for (v, want) in [("Prospect", "Prospecting"), ("Qual.", "Qualification"), ("Proposal Sent", "Proposal"), ("Nego", "Negotiation"),
            ("Negotiating", "Negotiation"), ("Won", "Closed Won"), ("closed-won", "Closed Won"), ("Lost", "Closed Lost")] {
            assert_eq!(m.get(v), Some(&Some(want.to_string())), "{v}");
        }
        let m = resolve(&[("Present", 1500), ("P", 90), ("Absent", 250), ("A", 30), ("Late", 260), ("L", 25), ("On Leave", 240), ("OL", 20), ("Leave", 15)]);
        for (v, want) in [("P", "Present"), ("A", "Absent"), ("L", "Late"), ("OL", "On Leave"), ("Leave", "On Leave")] {
            assert_eq!(m.get(v), Some(&Some(want.to_string())), "{v}");
        }
        let m = resolve(&[("Critical", 50), ("High", 60), ("Medium", 70), ("Low", 40), ("P1", 20), ("P2", 25), ("P3", 30), ("P4", 15), ("WIP", 10), ("In Progress", 60)]);
        assert_eq!(m.get("P1"), Some(&Some("Critical".into())));
        assert_eq!(m.get("WIP"), Some(&Some("In Progress".into())));
        let m = resolve(&[("ACC1005", 7), ("ACC1905", 1), ("ACC1006", 6)]);
        assert!(m.get("ACC1905").is_none(), "IDs are never typo-matched");
        let m = resolve(&[("Head Office", 300), ("Manila Branch", 280), ("Mla Branch", 20), ("HO", 15), ("Fed Ex", 10), ("FedEx", 200)]);
        assert_eq!(m.get("Mla Branch"), Some(&Some("Manila Branch".into())));
        assert_eq!(m.get("HO"), Some(&Some("Head Office".into())));
        assert_eq!(m.get("Fed Ex"), Some(&Some("FedEx".into())));
        let m = resolve(&[("Europe", 9000), ("Euorpe", 400), ("Germany", 3000), ("Deutchland", 120)]);
        assert_eq!(m.get("Euorpe"), Some(&Some("Europe".into())), "swapped letters are one slip");
        assert_eq!(m.get("Deutchland"), Some(&Some("Germany".into())), "misspelled known alias");
        let m = resolve(&[("Paid", 150), ("Partially Paid", 66), ("Unpaid", 60), ("Partial", 11), ("Not Started", 40), ("Started", 200)]);
        assert!(m.get("Partially Paid").is_none(), "qualifier words block merges");
        assert!(m.get("Not Started").is_none());
        assert_eq!(m.get("Partial"), Some(&Some("Partially Paid".into())));
    }

    #[test]
    fn no_harmful_suggestions() {
        let m = resolve_with(&[("GCash", 6251), ("G-Cash", 6217), ("Cash", 6418), ("cash", 6397)], true, false, &[]);
        assert_eq!(m.get("G-Cash"), Some(&Some("GCash".into())));
        assert_eq!(m.get("cash"), Some(&Some("Cash".into())));
        assert!(m.get("GCash").is_none() && m.get("Cash").is_none(), "GCash is not Cash: {m:?}");
        for (a, b) in [("Inactive", "active"), ("Taguig", "Baguio"), ("GCash", "Cash"), ("Unpaid", "Paid"), ("Disabled", "Enabled")] {
            let all = resolve_with(&[(a, 500), (b, 480)], true, false, &[]);
            let merged = |x: &str, y: &str| all.get(x).and_then(|v| v.as_deref()).map(|v| v.eq_ignore_ascii_case(y)).unwrap_or(false);
            assert!(!merged(a, b) && !merged(b, a), "{a} / {b} must stay separate: {all:?}");
        }
        let m = resolve_with(&[("Pending", 4500), ("PENDNG", 4600), ("Cancelled", 4400), ("cancel", 4500)], true, false, &[]);
        assert!(m.get("Pending").is_some() || m.get("PENDNG").is_some(), "{m:?}");
    }

    #[test]
    fn audit_label_cases() {
        // abbreviation more common than the full form
        let m = resolve_with(&[("FB", 7062), ("Facebook", 3575), ("INV", 25100), ("Invoice", 12461)], false, false, &[]);
        assert_eq!(m.get("FB"), Some(&Some("Facebook".into())));
        // equally common spelling slips and word forms are applied, proper case wins
        let m = resolve_with(&[("PENDNG", 4687), ("Pending", 4513), ("cancel", 4576), ("Cancelled", 4456), ("completed", 9036), ("COMPLETE", 4549), ("On Hold", 4595)], false, false, &[]);
        assert_eq!(m.get("PENDNG"), Some(&Some("Pending".into())));
        assert_eq!(m.get("cancel"), Some(&Some("Cancelled".into())));
        assert_eq!(m.get("COMPLETE"), Some(&Some("Completed".into())));
        assert_eq!(m.get("completed"), Some(&Some("Completed".into())));
        // lower-case only labels get Title Case when the column is written properly
        let m = resolve_with(&[("manila", 5236), ("Quezon City", 5000), ("Cebu City", 4900), ("central luzon", 4000)], false, false, &[]);
        assert_eq!(m.get("manila"), Some(&Some("Manila".into())));
        assert_eq!(m.get("central luzon"), Some(&Some("Central Luzon".into())));
        assert_eq!(title_case("pay via COD"), "Pay Via COD");
        // regressions found by the simulation
        let m = resolve(&[("Negotiation", 78), ("Negotiating", 3), ("Nego", 4), ("NEGOTIATION", 1)]);
        assert_eq!(m.get("Negotiating"), Some(&Some("Negotiation".into())));
        assert_eq!(m.get("Nego"), Some(&Some("Negotiation".into())));
        let m = resolve(&[("Meals", 90), ("Meal", 7), ("Meals & Entertainment", 8)]);
        assert_eq!(m.get("Meal"), Some(&Some("Meals".into())), "Meal is the singular of Meals, not an abbreviation of Meals & Entertainment");
        let m = resolve_with(&[("pcs", 16599), ("piece", 8232), ("unit", 8310)], false, false, &[]);
        assert_eq!(m.get("pcs"), Some(&Some("piece".into())), "all-lowercase column stays lowercase");
        assert!(m.get("unit").map(|v| v.as_deref() != Some("Piece")).unwrap_or(true), "unit is not assumed to be a piece");
    }

    #[test]
    fn na_is_blank_outside_geography() {
        let m = resolve(&[("Online", 10), ("NA", 2)]);
        assert_eq!(m.get("NA"), Some(&None));
    }
}
