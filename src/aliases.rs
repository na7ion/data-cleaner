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
    ("prc", "china"),
];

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

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        prev = cur;
    }
    prev[b.len()]
}

fn is_subsequence(short: &str, long: &str) -> bool {
    let mut it = long.chars();
    short.chars().all(|c| it.any(|x| x == c))
}

/// Does rare variant `v` look like an abbreviation / plural / typo of `t`?
fn fuzzy_rule(v: &str, t: &str) -> Option<&'static str> {
    if singular(v) == singular(t) {
        return Some("singular / plural");
    }
    let vc: String = v.chars().filter(|c| !c.is_whitespace()).collect();
    let tc: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    if vc.len() >= 3 && vc.len() < tc.len() && tc.starts_with(&vc) && !v.contains(' ') {
        return Some("abbreviation");
    }
    if (2..=4).contains(&vc.len()) && vc.chars().all(|c| c.is_alphabetic()) {
        let initials: String = t.split(' ').filter_map(|w| w.chars().next()).collect();
        if initials == vc || (vc.chars().next() == tc.chars().next() && is_subsequence(&vc, &tc) && !t.contains(' ')) {
            return Some("abbreviation");
        }
    }
    if vc.len() >= 6 && tc.len() >= 6 && levenshtein(&vc, &tc) <= 2 {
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

/// Resolve one family of values. Returns original -> (new value or blank, rule).
fn resolve_family(counts: &BTreeMap<String, usize>, standardize: bool, blank_na: bool) -> HashMap<String, (Option<String>, String)> {
    // groups by key
    let mut keys: Vec<String> = Vec::new();
    let mut key_idx: HashMap<String, usize> = HashMap::new();
    let mut members: Vec<Vec<(&str, usize)>> = Vec::new();
    for (orig, &n) in counts {
        let k = norm_key(orig);
        let i = *key_idx.entry(k.clone()).or_insert_with(|| {
            keys.push(k.clone());
            members.push(Vec::new());
            keys.len() - 1
        });
        members[i].push((orig.as_str(), n));
    }
    let g = keys.len();
    let gcount: Vec<usize> = members.iter().map(|m| m.iter().map(|x| x.1).sum()).collect();
    let total: usize = gcount.iter().sum();
    let mut uf = Uf((0..g).collect());
    let mut rule: Vec<Option<&'static str>> = vec![None; g];
    let mut preferred: Vec<bool> = vec![false; g]; // canonical side of a known alias

    if standardize {
        // known aliases (only if the canonical value exists in this family)
        for (i, k) in keys.iter().enumerate() {
            if let Some((_, canon)) = KNOWN_ALIASES.iter().find(|(v, _)| v == k) {
                if let Some(&ci) = key_idx.get(*canon) {
                    uf.union(i, ci);
                    rule[i] = Some("known alias");
                    preferred[ci] = true;
                }
            }
        }
        // name order
        for (i, m) in members.iter().enumerate() {
            for (orig, _) in m {
                if let Some(sk) = swapped_name_key(orig) {
                    if let Some(&ci) = key_idx.get(&sk) {
                        if ci != i {
                            uf.union(i, ci);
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
            let maxc = gcount.iter().copied().max().unwrap_or(0);
            let majors: Vec<usize> = (0..g).filter(|&i| gcount[i] as f64 >= 0.2 * maxc as f64).collect();
            for i in 0..g {
                if majors.contains(&i) || uf.find(i) != i && rule[i].is_some() {
                    continue;
                }
                let hits: Vec<(usize, &'static str)> = majors
                    .iter()
                    .filter(|&&t| t != i && gcount[i] * 5 <= gcount[t])
                    .filter_map(|&t| fuzzy_rule(&keys[i], &keys[t]).map(|r| (t, r)))
                    .collect();
                let targets: std::collections::HashSet<usize> = hits.iter().map(|(t, _)| uf.find(*t)).collect();
                if targets.len() == 1 {
                    uf.union(i, hits[0].0);
                    rule[i] = Some(hits[0].1);
                }
            }
        }
    }

    // canonical display per set
    let mut best: HashMap<usize, usize> = HashMap::new();
    for i in 0..g {
        let r = uf.find(i);
        let e = best.entry(r).or_insert(i);
        let better = (preferred[i], gcount[i]) > (preferred[*e], gcount[*e]);
        if better {
            *e = i;
        }
    }
    let display = |gi: usize| -> &str {
        let mut m = members[gi].clone();
        m.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        m[0].0
    };

    let mut sizes: HashMap<usize, usize> = HashMap::new();
    for i in 0..g {
        *sizes.entry(uf.find(i)).or_default() += 1;
    }
    let mut out = HashMap::new();
    for i in 0..g {
        let root = uf.find(i);
        let canon = best[&root];
        let set_size = sizes[&root];
        for (orig, _) in &members[i] {
            if blank_na && keys[i] == "na" && set_size == 1 {
                out.insert(orig.to_string(), (None, "placeholder NA → blank".to_string()));
                continue;
            }
            if !standardize {
                continue;
            }
            let target = display(canon);
            if *orig != target {
                let r = if i == canon { "case / spacing / punctuation" } else { rule[i].unwrap_or("case / spacing / punctuation") };
                out.insert(orig.to_string(), (Some(target.to_string()), r.to_string()));
            }
        }
    }
    out
}

fn excluded(name: &str) -> bool {
    let n = crate::ncol(name);
    n.starts_with("source") || n == "dqissues"
}

pub(crate) fn standardize(tables: &mut [Table], ctx: &mut Ctx) {
    // families: same normalized column name, text columns
    let mut families: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    for (ti, t) in tables.iter().enumerate() {
        for (ci, c) in t.columns.iter().enumerate() {
            if c.data.is_text() && !excluded(&c.name) {
                families.entry(crate::ncol(&c.name)).or_default().push((ti, ci));
            }
        }
    }
    for (_, members) in families {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for &(ti, ci) in &members {
            if let crate::ColumnData::Text(v) = &tables[ti].columns[ci].data {
                for s in v.iter().flatten() {
                    *counts.entry(s.clone()).or_default() += 1;
                }
            }
        }
        let before = counts.keys().map(|k| norm_key(k)).collect::<std::collections::HashSet<_>>().len();
        let map = resolve_family(&counts, ctx.opts.standardize_categories, ctx.opts.blank_placeholders);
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
            let _ = before;
            ctx.applied("Inconsistent labels standardized (case, spelling, abbreviations, name order)", changed_total);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(vals: &[(&str, usize)]) -> HashMap<String, Option<String>> {
        let counts: BTreeMap<String, usize> = vals.iter().map(|(s, n)| (s.to_string(), *n)).collect();
        resolve_family(&counts, true, true).into_iter().map(|(k, (v, _))| (k, v)).collect()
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
    fn na_is_blank_outside_geography() {
        let m = resolve(&[("Online", 10), ("NA", 2)]);
        assert_eq!(m.get("NA"), Some(&None));
    }
}
