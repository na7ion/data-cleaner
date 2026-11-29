//! Keys, roles, duplicates, repairs from reference data, validation.

use crate::aliases::norm_key;
use crate::{ncol, ColumnData, Ctx, Mapping, QualityCheck, Role, Table};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Comparable key: case, spaces and punctuation ignored; numeric codes
/// compared without leading zeros ("0101" = "101").
fn key_value(d: &ColumnData, i: usize) -> Option<String> {
    let raw = match d {
        ColumnData::Text(v) => v[i].as_ref().map(|s| norm_key(s))?,
        ColumnData::Int(v) => v[i].map(|x| x.to_string())?,
        _ => return None,
    };
    let c: String = raw.chars().filter(|ch| !ch.is_whitespace()).collect();
    if !c.is_empty() && c.chars().all(|ch| ch.is_ascii_digit()) {
        let t = c.trim_start_matches('0');
        return Some(if t.is_empty() { "0".into() } else { t.to_string() });
    }
    Some(c)
}

fn id_like_name(name: &str) -> bool {
    let n = ncol(name);
    n == "id" || n.ends_with("id") || n.ends_with("code") || n.ends_with("key") || n.ends_with("sku")
        || n.ends_with("no") && n.len() > 2 || n.ends_with("number")
}

/// Business key: an ID-like column (or the first column) that is ≥95% filled
/// and ≥95% unique.
fn find_key(t: &Table) -> Option<usize> {
    let n = t.rows();
    if n < 2 {
        return None;
    }
    let mut cands: Vec<usize> = (0..t.columns.len()).filter(|&j| id_like_name(&t.columns[j].name)).collect();
    if !cands.contains(&0) {
        cands.push(0);
    }
    for j in cands {
        let d = &t.columns[j].data;
        if !matches!(d, ColumnData::Text(_) | ColumnData::Int(_)) {
            continue;
        }
        let vals: Vec<String> = (0..n).filter_map(|i| key_value(d, i)).collect();
        if (vals.len() as f64) < 0.95 * n as f64 {
            continue;
        }
        let distinct = vals.iter().collect::<HashSet<_>>().len();
        if distinct as f64 >= 0.95 * vals.len() as f64 {
            return Some(j);
        }
    }
    None
}

pub(crate) fn detect_keys_and_roles(tables: &mut [Table], ctx: &mut Ctx) {
    for t in tables.iter_mut().filter(|t| t.role != Role::Report) {
        t.key = find_key(t);
    }
    // dimension: its key column appears in another, larger table
    let info: Vec<(Option<String>, usize, Vec<String>, bool)> = tables
        .iter()
        .map(|t| {
            (
                t.key.map(|k| ncol(&t.columns[k].name)),
                t.rows(),
                t.columns.iter().map(|c| ncol(&c.name)).collect(),
                t.role == Role::Report,
            )
        })
        .collect();
    for (ti, t) in tables.iter_mut().enumerate() {
        if t.role == Role::Report {
            continue;
        }
        let is_dim = info[ti].0.as_ref().map(|k| {
            info.iter().enumerate().any(|(oi, o)| oi != ti && !o.3 && o.1 > info[ti].1 && o.2.contains(k) && o.0.as_ref() != Some(k))
        }) == Some(true);
        let refs_dim = info.iter().enumerate().any(|(oi, o)| {
            oi != ti && !o.3 && o.0.as_ref().map(|k| info[ti].2.contains(k) && info[ti].0.as_ref() != Some(k) && o.1 < info[ti].1).unwrap_or(false)
        });
        let has_date_and_measure = t.columns.iter().any(|c| c.data.is_date()) && t.columns.iter().any(|c| c.data.is_numeric());
        t.role = if is_dim {
            Role::Dimension
        } else if refs_dim || has_date_and_measure {
            Role::Fact
        } else {
            Role::Table
        };
    }
    let _ = ctx;
    detect_alt_keys(tables);
}

/// A small table whose unique *name* column is what a bigger table uses
/// (Weekly_Sales.Store → Stores.Store, Employees.Department → Departments.Department).
fn detect_alt_keys(tables: &mut [Table]) {
    let n = tables.len();
    for ti in 0..n {
        if tables[ti].role == Role::Report {
            continue;
        }
        let rows = tables[ti].rows();
        let mut found = None;
        for (j, c) in tables[ti].columns.iter().enumerate() {
            if Some(j) == tables[ti].key || !c.data.is_text() {
                continue;
            }
            let vals: Vec<String> = (0..rows).filter_map(|i| key_value(&c.data, i)).collect();
            let set: HashSet<&String> = vals.iter().collect();
            if (vals.len() as f64) < 0.95 * rows as f64 || set.len() != vals.len() || rows < 2 {
                continue;
            }
            let cn = ncol(&c.name);
            let used = (0..n).any(|oi| {
                let o = &tables[oi];
                if oi == ti || o.role == Role::Report || o.rows() <= rows {
                    return false;
                }
                let Some(fj) = o.find(&cn) else { return false };
                let fv: Vec<String> = (0..o.rows()).filter_map(|i| key_value(&o.columns[fj].data, i)).collect();
                !fv.is_empty() && fv.iter().filter(|v| set.contains(v)).count() as f64 >= 0.9 * fv.len() as f64
            });
            if used {
                found = Some(j);
                break;
            }
        }
        if let Some(j) = found {
            tables[ti].alt_key = Some(j);
            tables[ti].role = Role::Dimension;
        }
    }
}

/// "Col=value; Col=value" for the removed-rows log.
fn row_values(t: &Table, i: usize) -> String {
    t.columns.iter().filter(|c| !c.data.is_null(i)).map(|c| format!("{}={}", c.name, c.data.display(i))).collect::<Vec<_>>().join("; ")
}

pub(crate) fn dedupe(tables: &mut [Table], ctx: &mut Ctx) {
    for t in tables.iter_mut().filter(|t| t.role != Role::Report) {
        let n = t.rows();
        let mut keep = vec![true; n];
        if let (Some(k), true) = (t.key, ctx.opts.dedupe_on_key) {
            let mut first: HashMap<String, usize> = HashMap::new();
            let (mut exact, mut conflicting, mut kept, mut near) = (0, 0, 0, 0);
            let mut near_flag: Vec<(usize, usize, String)> = Vec::new();
            let mut flag: Vec<(usize, usize, String)> = Vec::new();
            for i in 0..n {
                let Some(v) = key_value(&t.columns[k].data, i) else { continue };
                match first.get(&v) {
                    Some(&f) => {
                        let differing: Vec<String> = t
                            .columns
                            .iter()
                            .enumerate()
                            .filter(|(j, c)| *j != k && !ncol(&c.name).starts_with("source") && c.data.display(i) != c.data.display(f))
                            .map(|(_, c)| c.name.clone())
                            .collect();
                        if differing.is_empty() {
                            keep[i] = false;
                            exact += 1;
                            ctx.removed.push((t.name.clone(), t.origin[i].clone(), format!("exact copy of {}", t.origin[f]), row_values(t, i)));
                        } else if differing.len() <= 2 && ctx.opts.remove_near_duplicates {
                            keep[i] = false; // near-duplicate: same record with a small edit
                            conflicting += 1;
                            ctx.removed.push((t.name.clone(), t.origin[i].clone(), format!("same {} as {} with different {} — first occurrence kept", t.columns[k].name, t.origin[f], differing.join(", ")), row_values(t, i)));
                        } else if differing.len() <= 2 {
                            // near-duplicate: kept for a person to decide
                            near += 1;
                            near_flag.push((i, f, differing.join(", ")));
                        } else {
                            // many values differ: probably a separate record (e.g. a line item) — keep both
                            kept += 1;
                            flag.push((i, f, differing.join(", ")));
                        }
                    }
                    None => {
                        first.insert(v, i);
                    }
                }
            }
            let kname = t.columns[k].name.clone();
            for (i, f, cols) in &near_flag {
                t.issues[*i].push(format!("Near-duplicate {kname}: same as {} except {cols} — kept for review (tick \"Remove near-duplicates\" to keep only the first)", t.origin[*f]));
            }
            if near > 0 {
                ctx.notes.push(format!("Table '{}': {near} near-duplicate row(s) (same {kname}, 1–2 columns different) — kept and flagged for review.", t.name));
            }
            for (i, f, cols) in &flag {
                t.issues[*i].push(format!("Duplicate {kname}: same {kname} as {} but different {cols} — kept, check whether it is a separate record", t.origin[*f]));
            }
            if kept > 0 {
                ctx.notes.push(format!("Table '{}': {kept} row(s) share a {kname} with another row but differ in several columns — kept and flagged (they may be separate line items).", t.name));
            }
            let removed = exact + conflicting;
            if removed > 0 {
                ctx.notes.push(format!(
                    "Table '{}': removed {removed} row(s) repeating a {kname} ({exact} exact copies, {conflicting} near-copies differing in 1–2 columns — the first occurrence was kept).",
                    t.name
                ));
                ctx.applied(&format!("Duplicate rows removed (same {kname})"), removed);
            }
        } else {
            // no ID column: exact copies are removed only if asked, otherwise flagged
            let mut seen: HashMap<Vec<String>, usize> = HashMap::new();
            let mut dup = 0;
            for i in 0..n {
                let sig: Vec<String> = t.columns.iter().filter(|c| !ncol(&c.name).starts_with("source")).map(|c| c.data.display(i)).collect();
                match seen.get(&sig) {
                    Some(&f) => {
                        dup += 1;
                        if ctx.opts.drop_duplicates {
                            keep[i] = false;
                            ctx.removed.push((t.name.clone(), t.origin[i].clone(), format!("exact copy of {}", t.origin[f]), row_values(t, i)));
                        } else {
                            let o = t.origin[f].clone();
                            t.issues[i].push(format!("Duplicate row: exact copy of {o} (no ID column, so it was kept)"));
                        }
                    }
                    None => {
                        seen.insert(sig, i);
                    }
                }
            }
            if dup > 0 && ctx.opts.drop_duplicates {
                ctx.notes.push(format!("Table '{}': removed {dup} exact duplicate row(s).", t.name));
                ctx.applied("Exact duplicate rows removed", dup);
            } else if dup > 0 {
                ctx.notes.push(format!("Table '{}': {dup} row(s) are exact copies of an earlier row — flagged, not removed (tick \"Remove exact duplicate rows\" to remove them).", t.name));
            }
        }
        if keep.iter().any(|k| !k) {
            t.retain_rows(&keep);
        }
    }
}

enum Master {
    Text(HashMap<String, Option<String>>, HashSet<String>),
    Num(HashMap<String, Option<f64>>),
}

/// Fill blanks and fix labels that aren't valid master values, using
/// dimension tables (ProductID → Category, CustomerID → CustomerName).
pub(crate) fn repair_from_dimensions(tables: &mut [Table], ctx: &mut Ctx) {
    // snapshot dimension lookups
    struct Dim {
        name: String,
        key_n: String,
        key_name: String,
        keys: HashSet<String>,
        /// the master's own spellings of the key (for text keys like Carrier names)
        displays: Vec<String>,
        attrs: Vec<(String, String, Master)>, // ncol, display name, master
    }
    let mut dims = Vec::new();
    for t in tables.iter().filter(|t| t.role == Role::Dimension) {
      for k in [t.key, t.alt_key].into_iter().flatten() {
        let mut keys = HashSet::new();
        let mut attrs = Vec::new();
        for i in 0..t.rows() {
            if let Some(v) = key_value(&t.columns[k].data, i) {
                keys.insert(v);
            }
        }
        for (j, c) in t.columns.iter().enumerate() {
            if j == k {
                continue;
            }
            let m = match &c.data {
                ColumnData::Text(_) => {
                    let mut map = HashMap::new();
                    let mut set = HashSet::new();
                    for i in 0..t.rows() {
                        if let Some(kv) = key_value(&t.columns[k].data, i) {
                            let v = c.data.text_at(i).map(|s| s.to_string());
                            if let Some(x) = &v {
                                set.insert(norm_key(x));
                            }
                            map.entry(kv).or_insert(v);
                        }
                    }
                    Master::Text(map, set)
                }
                d if d.is_numeric() => {
                    let mut map = HashMap::new();
                    for i in 0..t.rows() {
                        if let Some(kv) = key_value(&t.columns[k].data, i) {
                            map.entry(kv).or_insert(d.f64_at(i));
                        }
                    }
                    Master::Num(map)
                }
                _ => continue,
            };
            attrs.push((ncol(&c.name), c.name.clone(), m));
        }
        let displays: Vec<String> = (0..t.rows()).filter_map(|i| t.columns[k].data.text_at(i).map(|s| s.to_string())).collect();
        dims.push(Dim { name: t.name.clone(), key_n: ncol(&t.columns[k].name), key_name: t.columns[k].name.clone(), keys, displays, attrs });
      }
    }

    for t in tables.iter_mut().filter(|t| t.role != Role::Report) {
        for d in &dims {
            if d.name == t.name {
                continue;
            }
            let Some(fk) = t.find(&d.key_n) else { continue };
            let n = t.rows();
            // text keys not in the master: match them to a master spelling first ("2Go" → "2GO Logistics")
            if t.columns[fk].data.is_text() && !d.displays.is_empty() {
                let mut fixes: BTreeMap<String, (String, &'static str)> = BTreeMap::new();
                for i in 0..n {
                    let Some(v) = t.columns[fk].data.text_at(i) else { continue };
                    if d.keys.contains(&key_value(&t.columns[fk].data, i).unwrap_or_default()) || fixes.contains_key(v) {
                        continue;
                    }
                    if let Some(m) = crate::aliases::match_to_master(v, &d.displays) {
                        fixes.insert(v.to_string(), m);
                    }
                }
                let mut counts: BTreeMap<String, usize> = BTreeMap::new();
                for i in 0..n {
                    let Some(v) = t.columns[fk].data.text_at(i).map(|s| s.to_string()) else { continue };
                    if let Some((m, _)) = fixes.get(&v) {
                        t.columns[fk].data.set_text(i, Some(m.clone()));
                        t.issues[i].push(format!("Corrected {}: '{v}' → '{m}' (master list in {})", d.key_name, d.name));
                        *counts.entry(v).or_default() += 1;
                    }
                }
                for (from, rows) in counts {
                    let (to, rule) = &fixes[&from];
                    ctx.mappings.push(Mapping { table: t.name.clone(), column: t.columns[fk].name.clone(), from, to: to.clone(), rows, rule: format!("master list in {} ({rule})", d.name) });
                    ctx.applied(&format!("{} values matched to the {} master list", t.columns[fk].name, d.name), rows);
                }
            }
            let mut orphans = 0;
            let mut orphan_keys = HashSet::new();
            let mut filled: BTreeMap<String, usize> = BTreeMap::new();
            let mut fixed: BTreeMap<(String, String, String), usize> = BTreeMap::new();
            for i in 0..n {
                let Some(kv) = key_value(&t.columns[fk].data, i) else { continue };
                if !d.keys.contains(&kv) {
                    orphans += 1;
                    orphan_keys.insert(kv);
                    t.issues[i].push(format!("Orphan {}: not found in {}", d.key_name, d.name));
                    continue;
                }
                for (an, aname, m) in &d.attrs {
                    let Some(cj) = t.find(an) else { continue };
                    match m {
                        Master::Text(map, set) => {
                            if !t.columns[cj].data.is_text() {
                                continue;
                            }
                            let Some(Some(master)) = map.get(&kv) else { continue };
                            let cur = t.columns[cj].data.text_at(i).map(|s| s.to_string());
                            match cur {
                                None => {
                                    t.columns[cj].data.set_text(i, Some(master.clone()));
                                    t.issues[i].push(format!("Filled {aname}: from {}", d.name));
                                    *filled.entry(aname.clone()).or_default() += 1;
                                }
                                Some(v) if !set.contains(&norm_key(&v)) => {
                                    t.columns[cj].data.set_text(i, Some(master.clone()));
                                    t.issues[i].push(format!("Corrected {aname}: '{v}' is not a valid value in {} → '{master}'", d.name));
                                    *fixed.entry((aname.clone(), v, master.clone())).or_default() += 1;
                                }
                                _ => {}
                            }
                        }
                        Master::Num(map) => {
                            if !t.columns[cj].data.is_numeric() || !t.columns[cj].data.is_null(i) {
                                continue;
                            }
                            if let Some(Some(v)) = map.get(&kv) {
                                t.columns[cj].data.set_f64(i, *v);
                                t.issues[i].push(format!("Filled {aname}: from {}", d.name));
                                *filled.entry(aname.clone()).or_default() += 1;
                            }
                        }
                    }
                }
            }
            ctx.relationships.push(format!(
                "{}.{} → {}.{} (many-to-one){}",
                t.name,
                t.columns[fk].name,
                d.name,
                d.key_name,
                if orphans > 0 { format!("; {orphans} row(s) / {} key(s) not found in {}", orphan_keys.len(), d.name) } else { String::new() }
            ));
            for (col, c) in &filled {
                ctx.notes.push(format!("Table '{}': filled {c} blank {col} value(s) from {} (via {}).", t.name, d.name, d.key_name));
                ctx.applied(&format!("Blank {col} filled from {} master data", d.name), *c);
            }
            for ((col, from, to), c) in &fixed {
                ctx.mappings.push(Mapping {
                    table: t.name.clone(),
                    column: col.clone(),
                    from: from.clone(),
                    to: to.clone(),
                    rows: *c,
                    rule: format!("master data ({} via {})", d.name, d.key_name),
                });
            }
            let nfixed: usize = fixed.values().sum();
            if nfixed > 0 {
                ctx.notes.push(format!("Table '{}': corrected {nfixed} label(s) that are not valid in {} (e.g. category typos).", t.name, d.name));
                ctx.applied(&format!("Invalid labels corrected from {} master data", d.name), nfixed);
            }
            if orphans > 0 {
                ctx.notes.push(format!(
                    "Table '{}': {orphans} row(s) reference a {} that is not in {} — flagged in DQ_Issues.",
                    t.name, d.key_name, d.name
                ));
            }
        }
    }
}

/// Fill blank labels from a column that determines them (Country → Region).
pub(crate) fn fill_from_related_columns(tables: &mut [Table], ctx: &mut Ctx) {
    for t in tables.iter_mut().filter(|t| t.role != Role::Report) {
        let n = t.rows();
        let text_cols: Vec<usize> = (0..t.columns.len())
            .filter(|&j| t.columns[j].data.is_text() && !ncol(&t.columns[j].name).starts_with("source"))
            .collect();
        let distinct = |j: usize| -> usize { (0..n).filter_map(|i| t.columns[j].data.text_at(i)).collect::<HashSet<_>>().len() };
        let dcount: HashMap<usize, usize> = text_cols.iter().map(|&j| (j, distinct(j))).collect();
        let nonnull: HashMap<usize, usize> = text_cols.iter().map(|&j| (j, t.columns[j].data.nonnull())).collect();
        let mut plans = Vec::new();
        for &b in &text_cols {
            if dcount[&b] > 60 || nonnull[&b] == n || dcount[&b] < 2 {
                continue;
            }
            let mut best: Option<(f64, usize, usize, HashMap<String, (String, usize)>)> = None;
            for &a in &text_cols {
                if a == b || dcount[&a] < dcount[&b] || dcount[&a] as f64 > 0.9 * nonnull[&a] as f64 {
                    continue;
                }
                let mut counts: HashMap<(&str, &str), usize> = HashMap::new();
                let mut both = 0;
                for i in 0..n {
                    if let (Some(x), Some(y)) = (t.columns[a].data.text_at(i), t.columns[b].data.text_at(i)) {
                        *counts.entry((x, y)).or_default() += 1;
                        both += 1;
                    }
                }
                if (both as f64) < 0.5 * n as f64 {
                    continue;
                }
                let mut per_a: HashMap<&str, (&str, usize, usize)> = HashMap::new(); // best b, best count, total
                for ((x, y), c) in &counts {
                    let e = per_a.entry(x).or_insert((y, 0, 0));
                    e.2 += c;
                    if *c > e.1 {
                        e.0 = y;
                        e.1 = *c;
                    }
                }
                let pure: usize = per_a.values().map(|v| v.1).sum();
                let purity = pure as f64 / both as f64;
                if purity >= 0.98 && best.as_ref().map(|bb| (purity, std::cmp::Reverse(dcount[&a])) > (bb.0, std::cmp::Reverse(bb.1))).unwrap_or(true) {
                    let map = per_a.iter().filter(|(_, v)| v.1 >= 2).map(|(k, v)| (k.to_string(), (v.0.to_string(), v.1))).collect();
                    best = Some((purity, dcount[&a], a, map));
                }
            }
            if let Some((_, _, a, map)) = best {
                plans.push((a, b, map));
            }
        }
        for (a, b, map) in plans {
            let (an, bn) = (t.columns[a].name.clone(), t.columns[b].name.clone());
            let mut c = 0;
            for i in 0..n {
                if !t.columns[b].data.is_null(i) {
                    continue;
                }
                let Some(x) = t.columns[a].data.text_at(i).map(|s| s.to_string()) else { continue };
                if let Some((y, _)) = map.get(&x) {
                    t.columns[b].data.set_text(i, Some(y.clone()));
                    t.issues[i].push(format!("Filled {bn}: from {an}"));
                    c += 1;
                }
            }
            if c > 0 {
                ctx.notes.push(format!("Table '{}': filled {c} blank {bn} value(s) from {an} (each {an} always has the same {bn}).", t.name));
                ctx.applied(&format!("Blank {bn} filled from {an}"), c);
            }
        }
    }
}

/// Find a numeric column for a role: exact names first, then by pattern
/// ("Disc_Pct", "Net_Amount", "Qty_Sold", "Unit_Price_USD").
fn find_any(t: &Table, names: &[&str]) -> Option<usize> {
    let numeric = |j: &usize| t.columns[*j].data.is_numeric();
    if let Some(j) = names.iter().find_map(|n| t.find(n).filter(numeric)) {
        return Some(j);
    }
    let role = names[0];
    (0..t.columns.len()).filter(numeric).find(|&j| role_matches(role, &ncol(&t.columns[j].name)))
}

fn role_matches(role: &str, n: &str) -> bool {
    let has = |s: &str| n.contains(s);
    match role {
        "quantity" => (has("qty") || has("quantity") || n == "pcs" || n == "pieces") && !has("price") && !has("amount"),
        "unitprice" => has("price") && !has("total") && !has("disc"),
        "discount" => (n.starts_with("disc") || has("discount")) && !has("amount") && !has("value"),
        "revenue" => ["amount", "revenue", "sales", "linetotal", "total"].iter().any(|e| n.ends_with(e))
            && !["qty", "price", "disc", "cost", "tax", "count"].iter().any(|x| has(x)),
        _ => false,
    }
}

const QTY: &[&str] = &["quantity", "qty", "units", "unitssold", "quantitysold"];
const PRICE: &[&str] = &["unitprice", "price", "priceperunit", "sellingprice"];
const DISC: &[&str] = &["discount", "disc", "discountpct", "discountrate"];
const REV: &[&str] = &["revenue", "sales", "amount", "netsales", "linetotal", "totalsales", "salesamount", "netamount", "total"];

/// For each row of `t`, the value of dimension column `attr_n` looked up via
/// the shared key (e.g. Products.UnitPrice via ProductID).
fn master_numeric(tables: &[Table], t: &Table, attr_n: &str) -> Option<Vec<Option<f64>>> {
    for d in tables.iter().filter(|d| d.role == Role::Dimension && d.name != t.name) {
        let Some(k) = d.key else { continue };
        let Some(a) = d.find(attr_n).filter(|&a| d.columns[a].data.is_numeric()) else { continue };
        let Some(fk) = t.find(&ncol(&d.columns[k].name)) else { continue };
        let mut map = HashMap::new();
        for i in 0..d.rows() {
            if let Some(kv) = key_value(&d.columns[k].data, i) {
                map.entry(kv).or_insert(d.columns[a].data.f64_at(i));
            }
        }
        return Some((0..t.rows()).map(|i| key_value(&t.columns[fk].data, i).and_then(|kv| map.get(&kv).copied().flatten())).collect());
    }
    None
}

fn positive_median(t: &Table, j: usize) -> f64 {
    let mut v: Vec<f64> = (0..t.rows()).filter_map(|i| t.columns[j].data.f64_at(i)).filter(|v| *v > 0.0).collect();
    median(&mut v)
}

/// Revenue = Quantity × UnitPrice × (1 − Discount): if the data follows it,
/// fill blanks from it, repair the one inconsistent value when the other two
/// (and master data) agree, and flag the rest. Also Cost = Quantity × UnitCost.
pub(crate) fn check_formulas(tables: &mut [Table], ctx: &mut Ctx) {
    let masters: Vec<(Option<Vec<Option<f64>>>, Option<Vec<Option<f64>>>)> = tables
        .iter()
        .map(|t| {
            let price = find_any(t, PRICE).and_then(|p| master_numeric(tables, t, &ncol(&t.columns[p].name)));
            let unit_cost = t.find("cost").and_then(|_| master_numeric(tables, t, "unitcost"));
            (price, unit_cost)
        })
        .collect();
    for (ti, t) in tables.iter_mut().enumerate() {
        if t.role == Role::Report {
            continue;
        }
        let master_price = &masters[ti].0;
        let (Some(q), Some(p), Some(r)) = (find_any(t, QTY), find_any(t, PRICE), find_any(t, REV)) else { continue };
        let d = find_any(t, DISC);
        let n = t.rows();
        let expected = |t: &Table, i: usize| -> Option<f64> {
            let qv = t.columns[q].data.f64_at(i)?;
            let pv = t.columns[p].data.f64_at(i)?;
            let dv = match d { Some(d) => t.columns[d].data.f64_at(i)?, None => 0.0 };
            Some(qv * pv * (1.0 - dv))
        };
        let close = |a: f64, b: f64| (a - b).abs() <= 0.011 + 0.001 * b.abs();
        let (mut checked, mut ok) = (0, 0);
        for i in 0..n {
            if let (Some(e), Some(rv)) = (expected(t, i), t.columns[r].data.f64_at(i)) {
                checked += 1;
                if close(rv, e) {
                    ok += 1;
                }
            }
        }
        if checked < 20 || (ok as f64) < 0.8 * checked as f64 {
            continue;
        }
        let (qn, pn, rn) = (t.columns[q].name.clone(), t.columns[p].name.clone(), t.columns[r].name.clone());
        let formula = match d {
            Some(d) => format!("{qn} × {pn} × (1 − {})", t.columns[d].name),
            None => format!("{qn} × {pn}"),
        };
        ctx.notes.push(format!("Table '{}': {rn} = {formula} holds for {ok} of {checked} rows.", t.name));
        let (qmed, pmed) = (positive_median(t, q), positive_median(t, p));
        let valid = |v: f64, med: f64| v > 0.0 && (med <= 0.0 || v <= 50.0 * med);
        let pn2 = pn.clone();
        let (mut fill_r, mut fill_q, mut bad, mut unverified) = (0, 0, 0, 0);
        let (mut fix_p, mut fix_q, mut fix_r) = (0, 0, 0);
        for i in 0..n {
            let rv = t.columns[r].data.f64_at(i);
            match (expected(t, i), rv) {
                (Some(e), None) => {
                    t.columns[r].data.set_f64(i, (e * 100.0).round() / 100.0);
                    t.issues[i].push(format!("Filled {rn}: computed as {formula}"));
                    fill_r += 1;
                }
                (Some(e), Some(rv)) if !close(rv, e) => {
                    let qv = t.columns[q].data.f64_at(i).unwrap();
                    let pv = t.columns[p].data.f64_at(i).unwrap();
                    let dv = d.and_then(|d| t.columns[d].data.f64_at(i)).unwrap_or(0.0);
                    let mp = master_price.as_ref().and_then(|m| m[i]);
                    let (q_ok, p_ok) = (valid(qv, qmed), valid(pv, pmed));
                    let p_matches_master = mp.map(|m| close(pv, m)).unwrap_or(false);
                    // 1. price wrong: Revenue and Quantity agree with the master price
                    if let (false, true, Some(m)) = (p_ok && p_matches_master, q_ok, mp) {
                        if close(rv, qv * m * (1.0 - dv)) {
                            t.columns[p].data.set_f64(i, m);
                            t.issues[i].push(format!("Corrected {pn2}: {} → {} (master price; matches {rn})", crate::fmt_float(pv), crate::fmt_float(m)));
                            fix_p += 1;
                            continue;
                        }
                    }
                    // 2. quantity wrong: Revenue ÷ price gives a whole number
                    if !q_ok && p_ok && dv < 1.0 {
                        let implied = rv / (pv * (1.0 - dv));
                        if (implied - implied.round()).abs() < 0.01 && implied.round() >= 1.0 && valid(implied.round(), qmed) {
                            t.columns[q].data.set_f64(i, implied.round());
                            t.issues[i].push(format!("Corrected {qn}: {} → {} (from {rn} ÷ price)", crate::fmt_float(qv), implied.round()));
                            fix_q += 1;
                            continue;
                        }
                    }
                    // 3. revenue wrong: quantity valid, price valid and equal to master price
                    if q_ok && p_ok && p_matches_master {
                        let newr = (e * 100.0).round() / 100.0;
                        t.columns[r].data.set_f64(i, newr);
                        t.issues[i].push(format!("Corrected {rn}: {} → {} (= {formula}; quantity and price are valid)", crate::fmt_float(rv), crate::fmt_float(newr)));
                        fix_r += 1;
                        continue;
                    }
                    t.issues[i].push(format!("Mismatch {rn}: {} but {formula} = {}", crate::fmt_float(rv), crate::fmt_float((e * 100.0).round() / 100.0)));
                    bad += 1;
                }
                (None, Some(rv)) => {
                    let mut filled = false;
                    if t.columns[q].data.is_null(i) {
                        let pv = t.columns[p].data.f64_at(i);
                        let dv = match d { Some(d) => t.columns[d].data.f64_at(i), None => Some(0.0) };
                        if let (Some(pv), Some(dv)) = (pv, dv) {
                            if pv > 0.0 && dv < 1.0 {
                                let qv = rv / (pv * (1.0 - dv));
                                if (qv - qv.round()).abs() < 0.01 && qv.round() > 0.0 {
                                    t.columns[q].data.set_f64(i, qv.round());
                                    t.issues[i].push(format!("Filled {qn}: computed from {rn}"));
                                    fill_q += 1;
                                    filled = true;
                                }
                            }
                        }
                    }
                    if !filled {
                        // can't be checked: say so instead of staying silent
                        let missing: Vec<String> = [Some(q), Some(p), d]
                            .into_iter()
                            .flatten()
                            .filter(|&c| t.columns[c].data.is_null(i))
                            .map(|c| t.columns[c].name.clone())
                            .collect();
                        t.issues[i].push(format!("Unverified {rn}: can't be checked because {} is blank", missing.join("/")));
                        unverified += 1;
                    }
                }
                _ => {}
            }
        }
        ctx.applied(&format!("Blank {rn} computed from {formula}"), fill_r);
        ctx.applied(&format!("Blank {qn} computed from {rn}"), fill_q);
        if unverified > 0 {
            ctx.notes.push(format!("Table '{}': {unverified} row(s) have a {rn} that can't be checked against {formula} (an input is blank) — flagged as Unverified.", t.name));
        }
        ctx.applied(&format!("Invalid {pn} corrected to the master price (confirmed by {rn})"), fix_p);
        ctx.applied(&format!("Invalid {qn} corrected from {rn} ÷ price"), fix_q);
        ctx.applied(&format!("Inconsistent {rn} recomputed (quantity and master price valid)"), fix_r);
        let fixed = fix_p + fix_q + fix_r;
        if fixed > 0 {
            ctx.notes.push(format!(
                "Table '{}': repaired {fixed} row(s) where exactly one of {qn}/{pn}/{rn} was inconsistent ({fix_p} price, {fix_q} quantity, {fix_r} revenue); originals are in DQ_Issues.",
                t.name
            ));
        }
        if bad > 0 {
            ctx.notes.push(format!("Table '{}': {bad} row(s) where {rn} ≠ {formula} — kept as-is, flagged in DQ_Issues.", t.name));
        }
    }
    // second pass (after quantity repairs): Cost = Quantity × master UnitCost
    for (ti, t) in tables.iter_mut().enumerate() {
        let Some(uc) = &masters[ti].1 else { continue };
        let (Some(q), Some(c)) = (find_any(t, QTY), t.find("cost").filter(|&c| t.columns[c].data.is_numeric())) else { continue };
        cost_formula(t, q, c, uc, ctx);
    }
}

fn cost_formula(t: &mut Table, q: usize, c: usize, uc: &[Option<f64>], ctx: &mut Ctx) {
    let close = |a: f64, b: f64| (a - b).abs() <= 0.011 + 0.001 * b.abs();
    let n = t.rows();
    let (mut checked, mut ok) = (0, 0);
    for i in 0..n {
        if let (Some(qv), Some(cv), Some(u)) = (t.columns[q].data.f64_at(i), t.columns[c].data.f64_at(i), uc[i]) {
            checked += 1;
            if close(cv, qv * u) {
                ok += 1;
            }
        }
    }
    if checked < 20 || (ok as f64) < 0.8 * checked as f64 {
        return;
    }
    let (qn, cn) = (t.columns[q].name.clone(), t.columns[c].name.clone());
    let mut filled = 0;
    for i in 0..n {
        if !t.columns[c].data.is_null(i) {
            continue;
        }
        if let (Some(qv), Some(u)) = (t.columns[q].data.f64_at(i), uc[i]) {
            if qv > 0.0 {
                t.columns[c].data.set_f64(i, (qv * u * 100.0).round() / 100.0);
                t.issues[i].push(format!("Filled {cn}: {qn} × UnitCost from master data"));
                filled += 1;
            }
        }
    }
    ctx.notes.push(format!("Table '{}': {cn} = {qn} × UnitCost (master) holds for {ok} of {checked} rows; filled {filled} blank(s).", t.name));
    ctx.applied(&format!("Blank {cn} computed as {qn} × UnitCost"), filled);
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if v.is_empty() { 0.0 } else { v[v.len() / 2] }
}

/// Negative / zero quantities and prices, impossible discounts, extreme outliers.
pub(crate) fn flag_invalid_and_outliers(tables: &mut [Table], ctx: &mut Ctx) {
    for t in tables.iter_mut().filter(|t| t.role != Role::Report) {
        let n = t.rows();
        for j in 0..t.columns.len() {
            if !t.columns[j].data.is_numeric() || Some(j) == t.key {
                continue;
            }
            let nm = ncol(&t.columns[j].name);
            let name = t.columns[j].name.clone();
            let is_qty = QTY.contains(&nm.as_str()) || role_matches("quantity", &nm);
            let is_price = PRICE.contains(&nm.as_str()) || role_matches("unitprice", &nm) || nm == "unitcost";
            let is_disc = DISC.contains(&nm.as_str()) || role_matches("discount", &nm);
            let is_money = REV.contains(&nm.as_str()) || role_matches("revenue", &nm);
            if !(is_qty || is_price || is_disc || is_money) {
                continue;
            }
            let mut pos: Vec<f64> = (0..n).filter_map(|i| t.columns[j].data.f64_at(i)).filter(|v| *v > 0.0).collect();
            let med = median(&mut pos);
            let (mut neg, mut zero, mut out, mut disc_bad) = (0, 0, 0, 0);
            for i in 0..n {
                let Some(v) = t.columns[j].data.f64_at(i) else { continue };
                if is_disc {
                    if !(0.0..=1.0).contains(&v) {
                        t.issues[i].push(format!("Invalid {name}: {} is outside 0–100%", crate::fmt_float(v)));
                        disc_bad += 1;
                    }
                    continue;
                }
                if v < 0.0 && (is_qty || is_price) {
                    t.issues[i].push(format!("Invalid {name}: negative ({})", crate::fmt_float(v)));
                    neg += 1;
                } else if v == 0.0 && (is_qty || is_price) {
                    t.issues[i].push(format!("Invalid {name}: zero"));
                    zero += 1;
                } else if (is_qty || is_price) && med > 0.0 && v > 50.0 * med && v > 10.0 {
                    t.issues[i].push(format!("Outlier {name}: {} is over 50× the median ({})", crate::fmt_float(v), crate::fmt_float(med)));
                    out += 1;
                }
            }
            let total = neg + zero + out + disc_bad;
            if total > 0 {
                let mut parts = Vec::new();
                if neg > 0 { parts.push(format!("{neg} negative")); }
                if zero > 0 { parts.push(format!("{zero} zero")); }
                if out > 0 { parts.push(format!("{out} extreme outlier(s)")); }
                if disc_bad > 0 { parts.push(format!("{disc_bad} outside 0–100%")); }
                ctx.notes.push(format!("Table '{}', column '{name}': flagged {} in DQ_Issues (values kept).", t.name, parts.join(", ")));
            }
        }
    }
}

const START_WORDS: &[&str] = &[
    "created", "create", "opened", "open", "start", "started", "ship", "shipped", "invoice", "order",
    "hire", "hired", "issue", "issued", "booking", "booked", "request", "requested", "posting",
    "submitted", "received", "join", "joined", "enrolled",
];
const END_WORDS: &[&str] = &[
    "close", "closed", "closing", "end", "ended", "delivered", "delivery", "due", "paid", "payment",
    "resolved", "completed", "completion", "finish", "finished", "returned", "approved", "expiry",
    "expiration", "separation", "resigned",
];

/// End dates before start dates (Expected_Close < Created, Delivered < Ship_Date).
pub(crate) fn check_date_order(tables: &mut [Table], ctx: &mut Ctx) {
    for t in tables.iter_mut().filter(|t| t.role != Role::Report) {
        let dates: Vec<usize> = (0..t.columns.len()).filter(|&j| t.columns[j].data.is_date()).collect();
        let kind = |j: usize, list: &[&str]| crate::report::name_tokens(&t.columns[j].name).iter().any(|w| list.contains(&w.as_str()));
        let starts: Vec<usize> = dates.iter().copied().filter(|&j| kind(j, START_WORDS) && !kind(j, END_WORDS)).collect();
        let ends: Vec<usize> = dates.iter().copied().filter(|&j| kind(j, END_WORDS)).collect();
        for &s in &starts {
            for &e in &ends {
                if s == e {
                    continue;
                }
                let n = t.rows();
                let pairs: Vec<usize> = (0..n).filter(|&i| t.columns[s].data.date_at(i).is_some() && t.columns[e].data.date_at(i).is_some()).collect();
                let bad: Vec<usize> = pairs.iter().copied().filter(|&i| t.columns[e].data.date_at(i) < t.columns[s].data.date_at(i)).collect();
                if bad.is_empty() || pairs.len() < 10 || bad.len() as f64 > 0.2 * pairs.len() as f64 {
                    continue; // none, too few, or the columns don't mean start/end
                }
                let (sn, en) = (t.columns[s].name.clone(), t.columns[e].name.clone());
                for &i in &bad {
                    t.issues[i].push(format!("Date order: {en} is before {sn}"));
                }
                ctx.notes.push(format!("Table '{}': {} row(s) have {en} before {sn} — flagged in DQ_Issues.", t.name, bad.len()));
            }
        }
    }
}

fn valid_email(s: &str) -> bool {
    let s = s.trim();
    let Some((local, domain)) = s.split_once('@') else { return false };
    let ok_chars = |x: &str, extra: &str| !x.is_empty() && x.chars().all(|c| c.is_alphanumeric() || extra.contains(c));
    let labels: Vec<&str> = domain.split('.').collect();
    ok_chars(local, "._%+-'")
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && labels.len() >= 2
        && labels.iter().all(|l| ok_chars(l, "-") && !l.starts_with('-') && !l.ends_with('-'))
        && labels.last().map(|t| t.len() >= 2 && t.chars().all(|c| c.is_alphabetic())).unwrap_or(false)
}

/// 7–15 digits, only digits / spaces / + ( ) - . and an optional extension.
fn valid_phone(s: &str) -> bool {
    let main = s.to_lowercase();
    let main = main.split(['x', '#']).next().unwrap_or("").replace("ext", "");
    let digits = main.chars().filter(|c| c.is_ascii_digit()).count();
    let plus_ok = main.trim().find('+').map(|p| p == 0).unwrap_or(true) && main.matches('+').count() <= 1;
    (7..=15).contains(&digits) && plus_ok && main.chars().all(|c| c.is_ascii_digit() || " +()-./".contains(c))
}

/// Email and phone columns: flag values that can't be real addresses / numbers.
pub(crate) fn validate_contacts(tables: &mut [Table], ctx: &mut Ctx) {
    for t in tables.iter_mut().filter(|t| t.role != Role::Report) {
        for j in 0..t.columns.len() {
            if !t.columns[j].data.is_text() && !t.columns[j].data.is_numeric() {
                continue;
            }
            let toks = crate::report::name_tokens(&t.columns[j].name);
            let has = |w: &[&str]| toks.iter().any(|x| w.contains(&x.as_str()));
            let n = t.rows();
            let vals: Vec<Option<String>> = (0..n).map(|i| if t.columns[j].data.is_null(i) { None } else { Some(t.columns[j].data.display(i)) }).collect();
            let nn = vals.iter().flatten().count().max(1);
            let at = vals.iter().flatten().filter(|v| v.contains('@')).count();
            let is_email = has(&["email", "mail", "e"]) && (toks.contains(&"email".to_string()) || toks.contains(&"mail".to_string())) || at * 2 > nn;
            let is_phone = !is_email && has(&["phone", "mobile", "cellphone", "cell", "telephone", "tel", "fax", "landline", "viber", "whatsapp"]);
            if !is_email && !is_phone {
                continue;
            }
            let name = t.columns[j].name.clone();
            // most phone numbers in a column have the same number of digits
            let digits = |v: &str| v.chars().filter(|c| c.is_ascii_digit()).count();
            let mut lens: HashMap<usize, usize> = HashMap::new();
            if is_phone {
                for v in vals.iter().flatten().filter(|v| valid_phone(v)) {
                    *lens.entry(digits(v)).or_default() += 1;
                }
            }
            let usual: Vec<usize> = {
                let total: usize = lens.values().sum();
                lens.iter().filter(|(_, c)| **c * 10 >= total).map(|(l, _)| *l).collect()
            };
            let mut bad = 0;
            for (i, v) in vals.iter().enumerate() {
                let Some(v) = v else { continue };
                let ok = if is_email { valid_email(v) } else { valid_phone(v) };
                if !ok {
                    t.issues[i].push(format!("Invalid {name}: '{v}' is not a valid {}", if is_email { "email address" } else { "phone number" }));
                    bad += 1;
                } else if is_phone && !usual.is_empty() && usual.iter().all(|l| digits(v).abs_diff(*l) > 1) {
                    t.issues[i].push(format!("Unusual {name}: '{v}' has {} digits, most numbers here have {}", digits(v), usual.iter().map(|l| l.to_string()).collect::<Vec<_>>().join(" or ")));
                    bad += 1;
                }
            }
            if bad > 0 {
                ctx.notes.push(format!("Table '{}', column '{name}': {bad} invalid {} flagged.", t.name, if is_email { "email address(es)" } else { "phone number(s)" }));
            }
        }
    }
}

/// Dates that are probably wrong: placeholders (1900-01-01), far in the future,
/// or decades away from the rest of the column.
pub(crate) fn validate_dates(tables: &mut [Table], ctx: &mut Ctx) {
    let today = chrono::Local::now().date_naive();
    for t in tables.iter_mut().filter(|t| t.role != Role::Report) {
        for j in 0..t.columns.len() {
            if !t.columns[j].data.is_date() {
                continue;
            }
            let name = t.columns[j].name.clone();
            let toks = crate::report::name_tokens(&name);
            let forward = toks.iter().any(|w| ["due", "expiry", "expiration", "expected", "plan", "planned", "target", "forecast", "end", "renewal", "maturity", "valid", "until", "deadline", "scheduled"].contains(&w.as_str()));
            let n = t.rows();
            let mut ds: Vec<chrono::NaiveDate> = (0..n).filter_map(|i| t.columns[j].data.date_at(i)).collect();
            if ds.len() < 5 {
                continue;
            }
            ds.sort();
            let median = ds[ds.len() / 2];
            let mut bad = 0;
            for i in 0..n {
                let Some(d) = t.columns[j].data.date_at(i) else { continue };
                let why = if matches!((d.format("%m-%d").to_string().as_str(), d.format("%Y").to_string().as_str()), ("01-01", "1900") | ("12-30", "1899") | ("12-31", "1899") | ("01-01", "1970") | ("12-31", "9999")) {
                    Some("looks like a placeholder date")
                } else if !forward && d > today + chrono::Duration::days(366) {
                    Some("is more than a year in the future")
                } else if (d - median).num_days().abs() > 365 * 30 && !crate::report::looks_personal_name(&name) {
                    Some("is decades away from the rest of the column")
                } else {
                    None
                };
                if let Some(w) = why {
                    t.issues[i].push(format!("Unusual {name}: {} {w}", d.format("%Y-%m-%d")));
                    bad += 1;
                }
            }
            if bad > 0 {
                ctx.notes.push(format!("Table '{}', column '{name}': {bad} unusual date(s) flagged (placeholders, far future, or decades off).", t.name));
            }
        }
    }
}

pub(crate) fn drop_blank_columns(tables: &mut [Table], ctx: &mut Ctx) {
    for t in tables.iter_mut() {
        let before = t.columns.len();
        let dropped: Vec<String> = t.columns.iter().filter(|c| c.data.nonnull() == 0).map(|c| c.name.clone()).collect();
        if dropped.is_empty() {
            continue;
        }
        let key_name = t.key.map(|k| t.columns[k].name.clone());
        t.columns.retain(|c| c.data.nonnull() > 0);
        t.key = key_name.and_then(|k| t.columns.iter().position(|c| c.name == k));
        ctx.notes.push(format!("Table '{}': removed {} completely blank column(s): {}.", t.name, before - t.columns.len(), dropped.join(", ")));
    }
}

/// Column names that should hold numbers: "Revenue", "UnitPrice", "Total_Sales"
/// (but not "SalesRep" or "ProductName").
fn measure_like(name: &str) -> bool {
    let n = ncol(name);
    ["revenue", "amount", "price", "cost", "quantity", "qty", "sales", "discount", "profit", "total", "units"]
        .iter()
        .any(|m| n.ends_with(m))
}

/// Self-checks reported to the user and the prompt.
pub(crate) fn final_checks(tables: &[Table], ctx: &mut Ctx) {
    let mut checks = Vec::new();
    for t in tables.iter().filter(|t| t.role != Role::Report) {
        for c in &t.columns {
            if measure_like(&c.name) && c.data.is_text() {
                checks.push(QualityCheck { ok: false, text: format!("{}.{} looks like a number column but is still text — Power BI can't sum it.", t.name, c.name) });
            }
            if ncol(&c.name).contains("date") && c.data.is_text() {
                checks.push(QualityCheck { ok: false, text: format!("{}.{} looks like a date column but is still text.", t.name, c.name) });
            }
        }
        if let Some(k) = t.key {
            let vals: Vec<String> = (0..t.rows()).filter_map(|i| key_value(&t.columns[k].data, i)).collect();
            let distinct = vals.iter().collect::<HashSet<_>>().len();
            checks.push(QualityCheck {
                ok: distinct == vals.len(),
                text: if distinct == vals.len() {
                    format!("{}.{} is a unique key ({} rows).", t.name, t.columns[k].name, t.rows())
                } else {
                    format!("{}.{} has {} duplicate value(s).", t.name, t.columns[k].name, vals.len() - distinct)
                },
            });
        }
        let measures_ok = t.columns.iter().filter(|c| measure_like(&c.name)).all(|c| !c.data.is_text());
        if measures_ok && t.columns.iter().any(|c| measure_like(&c.name)) {
            checks.push(QualityCheck { ok: true, text: format!("{}: all amount/quantity columns are numeric.", t.name) });
        }
    }
    for w in &ctx.warnings {
        checks.push(QualityCheck { ok: false, text: w.clone() });
    }
    for (ok, text) in &ctx.reconciliation {
        checks.push(QualityCheck { ok: *ok, text: format!("Reconciliation: {text}") });
    }
    ctx.checks = checks;
}
