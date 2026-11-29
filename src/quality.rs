//! Keys, roles, duplicates, repairs from reference data, validation.

use crate::aliases::norm_key;
use crate::{ncol, ColumnData, Ctx, Mapping, QualityCheck, Role, Table};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Comparable key: the value as written, trimmed, case ignored. Punctuation and
/// leading zeros are significant: "ORD0003" ≠ "ORD-0003" and "0101" ≠ "101" can be
/// different records. Case alone is not: "ord-105170" typed in lower case is the
/// same order as "ORD-105170" (seen on real data, where those rows were copies).
fn key_value(d: &ColumnData, i: usize) -> Option<String> {
    let s = match d {
        ColumnData::Text(v) => v[i].as_ref().map(|s| s.trim().to_uppercase())?,
        ColumnData::Int(v) => v[i].map(|x| x.to_string())?,
        _ => return None,
    };
    (!s.is_empty()).then_some(s)
}

pub(crate) fn id_like_name(name: &str) -> bool {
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

/// An ID column plus a line/item/sequence column that together identify each row
/// (OrderID repeats across the lines of one order; OrderID + LineNo does not).
fn find_composite_key(t: &Table) -> Option<(usize, usize)> {
    let n = t.rows();
    if n < 2 {
        return None;
    }
    let seq_words = ["line", "lineno", "linenumber", "item", "itemno", "seq", "sequence", "position", "pos", "lineitem"];
    for a in (0..t.columns.len()).filter(|&j| id_like_name(&t.columns[j].name) && matches!(t.columns[j].data, ColumnData::Text(_) | ColumnData::Int(_))) {
        let filled = (0..n).filter(|&i| key_value(&t.columns[a].data, i).is_some()).count();
        if (filled as f64) < 0.95 * n as f64 {
            continue;
        }
        for b in (0..t.columns.len()).filter(|&j| j != a) {
            let toks = crate::report::name_tokens(&t.columns[b].name);
            if !toks.iter().any(|w| seq_words.contains(&w.as_str())) && !seq_words.contains(&ncol(&t.columns[b].name).as_str()) {
                continue;
            }
            let pairs: Vec<String> = (0..n).filter_map(|i| Some(format!("{}|{}", key_value(&t.columns[a].data, i)?, t.columns[b].data.display(i)))).collect();
            let distinct = pairs.iter().collect::<HashSet<_>>().len();
            if distinct as f64 >= 0.95 * pairs.len() as f64 {
                return Some((a, b));
            }
        }
    }
    None
}

/// The row's business key (one column, or two for OrderID + LineNo).
pub(crate) fn row_key(t: &Table, i: usize) -> Option<String> {
    let k = key_value(&t.columns[t.key?].data, i)?;
    Some(match t.key2 {
        Some(k2) => format!("{k}|{}", t.columns[k2].data.display(i)),
        None => k,
    })
}

fn key_label(t: &Table) -> String {
    match (t.key, t.key2) {
        (Some(a), Some(b)) => format!("{} + {}", t.columns[a].name, t.columns[b].name),
        (Some(a), None) => t.columns[a].name.clone(),
        _ => String::new(),
    }
}

pub(crate) fn detect_keys_and_roles(tables: &mut [Table], ctx: &mut Ctx) {
    for t in tables.iter_mut().filter(|t| t.role != Role::Report) {
        t.key = find_key(t);
        t.key2 = None;
        if t.key.is_none() {
            if let Some((a, b)) = find_composite_key(t) {
                t.key = Some(a);
                t.key2 = Some(b);
            }
        }
    }
    // a smaller table whose ID column a bigger table uses is a master even if its IDs
    // repeat (raw_products: 10 IDs on 13 rows) — the duplicates are dealt with later
    let cols: Vec<(usize, Vec<String>)> = tables.iter().map(|t| (t.rows(), t.columns.iter().map(|c| ncol(&c.name)).collect())).collect();
    for ti in 0..tables.len() {
        if tables[ti].role == Role::Report || tables[ti].key.is_some() {
            continue;
        }
        let n = tables[ti].rows();
        let found = (0..tables[ti].columns.len()).find(|&j| {
            let c = &tables[ti].columns[j];
            let cn = ncol(&c.name);
            id_like_name(&c.name)
                && matches!(c.data, ColumnData::Text(_) | ColumnData::Int(_))
                && cols.iter().enumerate().any(|(oi, (rows, names))| oi != ti && *rows > n && names.contains(&cn) && tables[oi].role != Role::Report)
                && {
                    let vals: Vec<String> = (0..n).filter_map(|i| key_value(&c.data, i)).collect();
                    let d = vals.iter().collect::<HashSet<_>>().len();
                    vals.len() as f64 >= 0.9 * n as f64 && d as f64 >= 0.5 * vals.len() as f64
                }
        });
        tables[ti].key = found;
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
                let Some(v) = row_key(t, i) else { continue };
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
            let kname = key_label(t);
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

/// Filler numbers people type when the real value is unknown: 9999, 999999,
/// 999999999.99, -9999.
pub(crate) fn is_sentinel(v: f64) -> bool {
    let a = v.abs();
    let int = a.trunc();
    let frac = ((a - int) * 100.0).round() as u64;
    let s = format!("{}", int as u64);
    s.len() >= 4 && s.chars().all(|c| c == '9') && (frac == 0 || frac == 99)
}

/// How suspicious a row looks (for choosing which duplicate to keep).
fn badness(t: &Table, i: usize) -> usize {
    let mut b = t.issues[i].iter().filter(|s| crate::severity(s) != crate::Severity::Repair).count() * 3;
    for c in &t.columns {
        if c.data.is_null(i) {
            b += 1;
        } else if let Some(v) = c.data.f64_at(i) {
            if is_sentinel(v) || v < 0.0 {
                b += 3;
            }
        } else if let Some(s) = c.data.text_at(i) {
            if matches!(s.to_lowercase().as_str(), "unknown" | "n/a" | "tbd" | "test" | "dummy") {
                b += 2;
            }
        }
    }
    b
}

/// A master table must have one row per ID: keep the most complete, least
/// suspicious row and quarantine the others (removed_rows.csv keeps them).
pub(crate) fn enforce_master_keys(tables: &mut [Table], ctx: &mut Ctx) {
    if !ctx.opts.enforce_unique_master_keys {
        return;
    }
    for t in tables.iter_mut().filter(|t| t.role == Role::Dimension) {
        let Some(k) = t.key else { continue };
        let n = t.rows();
        let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
        for i in 0..n {
            if let Some(v) = key_value(&t.columns[k].data, i) {
                groups.entry(v).or_default().push(i);
            }
        }
        let mut keep = vec![true; n];
        let mut moved = 0;
        let kname = t.columns[k].name.clone();
        let mut dup_groups: Vec<Vec<usize>> = groups.into_values().filter(|g| g.len() > 1).collect();
        dup_groups.sort();
        for g in dup_groups {
            let best = *g.iter().min_by_key(|&&i| (badness(t, i), i)).unwrap();
            let others: Vec<usize> = g.iter().copied().filter(|&i| i != best).collect();
            let refs: Vec<String> = others.iter().map(|&i| t.origin[i].clone()).collect();
            for &i in &others {
                let b = t.origin[best].clone();
                t.issues[i].retain(|s| !s.starts_with("Near-duplicate") && !s.starts_with("Duplicate"));
                t.issues[i].push(format!("Quarantined {kname}: same {kname} as {b} in a master table — {b} was kept because it has fewer problems"));
                moved += 1;
            }
            // the kept row no longer needs its own near-duplicate flag
            t.issues[best].retain(|s| !s.starts_with("Near-duplicate") && !s.starts_with("Duplicate"));
            t.issues[best].push(format!("Deduplicated {kname}: other version(s) {} moved to the quarantine table", refs.join(", ")));
        }
        let _ = &mut keep;
        if moved > 0 {
            ctx.notes.push(format!("Table '{}' is a master table: {moved} row(s) with a repeated {kname} go to the quarantine table so every {kname} appears once (the most complete row was kept).", t.name));
            ctx.applied("Master-table rows with a repeated ID quarantined (one row per ID kept)", moved);
        }
    }
}

/// After all repairs, rows that have become exact copies (same ID and every value)
/// are removed — duplicates can appear only once blanks are filled.
pub(crate) fn final_exact_dedupe(tables: &mut [Table], ctx: &mut Ctx) {
    for t in tables.iter_mut().filter(|t| t.role != Role::Report && t.key.is_some()) {
        let n = t.rows();
        let mut seen: HashMap<Vec<String>, usize> = HashMap::new();
        let mut keep = vec![true; n];
        let mut removed = 0;
        for i in 0..n {
            let sig: Vec<String> = t.columns.iter().filter(|c| !ncol(&c.name).starts_with("source")).map(|c| c.data.display(i)).collect();
            match seen.get(&sig) {
                Some(&f) => {
                    keep[i] = false;
                    removed += 1;
                    ctx.removed.push((t.name.clone(), t.origin[i].clone(), format!("exact copy of {} (after cleaning)", t.origin[f]), row_values(t, i)));
                }
                None => {
                    seen.insert(sig, i);
                }
            }
        }
        if removed > 0 {
            // the surviving copy is no longer a duplicate of anything removed
            t.retain_rows(&keep);
            ctx.notes.push(format!("Table '{}': {removed} row(s) became exact copies once cleaned — removed (listed in removed_rows.csv).", t.name));
            ctx.applied("Exact duplicate rows removed (identical after cleaning)", removed);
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
        let live: Vec<usize> = (0..t.rows()).filter(|&i| !t.issues[i].iter().any(|s| s.starts_with("Quarantined"))).collect();
        let mut keys = HashSet::new();
        let mut attrs = Vec::new();
        for &i in &live {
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
                    for &i in &live {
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
                    for &i in &live {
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
        let displays: Vec<String> = live.iter().filter_map(|&i| t.columns[k].data.text_at(i).map(|s| s.to_string())).collect();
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
            // a text column with the same name only counts as the same field if its values
            // overlap with the master's (Orders.Status "Shipped" is not Products.Status "Active")
            let same_field: HashSet<String> = d
                .attrs
                .iter()
                .filter(|(an, _, m)| match m {
                    Master::Text(_, set) => t.find(an).map(|cj| {
                        let vals: HashSet<String> = (0..n).filter_map(|i| t.columns[cj].data.text_at(i).map(norm_key)).collect();
                        vals.is_empty() || vals.iter().filter(|v| set.contains(*v)).count() * 2 >= vals.len()
                    }).unwrap_or(false),
                    Master::Num(_) => true,
                })
                .map(|(an, _, _)| an.clone())
                .collect();
            for i in 0..n {
                let Some(kv) = key_value(&t.columns[fk].data, i) else { continue };
                if !d.keys.contains(&kv) {
                    orphans += 1;
                    orphan_keys.insert(kv);
                    t.issues[i].push(format!("Orphan {}: not found in {}", d.key_name, d.name));
                    continue;
                }
                for (an, aname, m) in &d.attrs {
                    if !same_field.contains(an) {
                        continue;
                    }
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

/// Business rules (dataprep_rules.ini [rules]), placeholder numbers
/// ([sentinels]) and extreme outliers — for every numeric column.
pub(crate) fn flag_invalid_and_outliers(tables: &mut [Table], ctx: &mut Ctx) {
    let rules = ctx.rules.clone();
    for t in tables.iter_mut().filter(|t| t.role != Role::Report) {
        let n = t.rows();
        // return lines: negative quantity, and the revenue is the matching negative amount
        let returns: HashSet<usize> = match (rules.allow_returns, find_any(t, QTY), find_any(t, PRICE), find_any(t, REV)) {
            (true, Some(q), Some(p), Some(r)) => {
                let d = find_any(t, DISC);
                (0..n)
                    .filter(|&i| {
                        let (Some(qv), Some(pv), Some(rv)) = (t.columns[q].data.f64_at(i), t.columns[p].data.f64_at(i), t.columns[r].data.f64_at(i)) else { return false };
                        let dv = d.and_then(|d| t.columns[d].data.f64_at(i)).unwrap_or(0.0);
                        let e = qv * pv * (1.0 - dv);
                        qv < 0.0 && rv < 0.0 && pv > 0.0 && (rv - e).abs() <= 0.011 + 0.001 * e.abs()
                    })
                    .collect()
            }
            _ => HashSet::new(),
        };
        for &i in &returns {
            t.issues[i].push("Return line: negative quantity with matching negative amounts (kept and included in totals)".into());
        }
        rescale_whole_percent_discount(t, ctx);
        if !returns.is_empty() {
            ctx.notes.push(format!("Table '{}': {} return line(s) (negative quantity and matching negative amounts) kept and flagged as Return — set allow_returns = no in dataprep_rules.ini to treat them as errors.", t.name, returns.len()));
        }
        for j in 0..t.columns.len() {
            if !t.columns[j].data.is_numeric() || Some(j) == t.key {
                continue;
            }
            let nm = ncol(&t.columns[j].name);
            let name = t.columns[j].name.clone();
            let is_qty = QTY.contains(&nm.as_str()) || role_matches("quantity", &nm);
            let is_price = PRICE.contains(&nm.as_str()) || role_matches("unitprice", &nm) || nm == "unitcost";
            let is_money = REV.contains(&nm.as_str()) || role_matches("revenue", &nm);
            let id_or_year = nm.ends_with("id") || nm.ends_with("no") || nm.ends_with("code") || nm.contains("year") || nm.contains("phone") || nm.contains("mobile");
            let bound = rules.bound_for(&name).cloned();
            let mut pos: Vec<f64> = (0..n).filter_map(|i| t.columns[j].data.f64_at(i)).filter(|v| *v > 0.0 && !rules.is_sentinel(*v)).collect();
            let med = median(&mut pos);
            let (mut sentinel, mut broken, mut out) = (0, 0, 0);
            // a rule that most of the column breaks doesn't fit the column (whole percents
            // under "discount = 0..1", a currency amount under a fraction rule): report it
            // instead of quarantining most of the table
            // (a rule you set yourself in dataprep_rules.ini is always applied)
            let bound = bound.filter(|b| {
                if rules.user_bounds.contains(&b.pattern) {
                    return true;
                }
                let vals: Vec<(usize, f64)> = (0..n).filter_map(|i| t.columns[j].data.f64_at(i).map(|v| (i, v))).filter(|(i, v)| !rules.is_sentinel(*v) && !(returns.contains(i) && *v < 0.0)).collect();
                let bad = vals.iter().filter(|(_, v)| b.check(*v).is_some()).count();
                let fits = bad < 5 || bad * 2 <= vals.len();
                if !fits {
                    ctx.warnings.push(format!(
                        "{}.{name}: the rule '{} = {}' doesn't fit this column — {bad} of {} values are outside it, so it was not applied (no rows quarantined for it). Check the values; if they are right, set the rule you want in dataprep_rules.ini{}.",
                        t.name, b.pattern, b.text(), vals.len(), if b.max.map(|m| m <= 1.0).unwrap_or(false) { format!(" (e.g. {} = 0..100 if these are whole percents)", b.pattern) } else { String::new() }
                    ));
                }
                fits
            });
            for i in 0..n {
                let Some(v) = t.columns[j].data.f64_at(i) else { continue };
                // an all-nines number is a filler only when it is far outside the column's
                // normal values (99999 among quantities of 1–40); a 9,999 price among prices
                // of 5,000–20,000 is a real price point. Your own [sentinels] values always count.
                let listed = rules.sentinels.iter().any(|s| (s - v).abs() < 1e-9);
                let far_out = med <= 0.0 || v.abs() > 20.0 * med;
                if !id_or_year && rules.is_sentinel(v) && (listed || far_out) {
                    t.issues[i].push(format!("Placeholder {name}: {} looks like a filler value, not a real number", crate::fmt_float(v)));
                    sentinel += 1;
                    continue;
                }
                if returns.contains(&i) && v < 0.0 {
                    continue; // a return line's negative quantity / amount / cost is expected
                }
                if let Some(why) = bound.as_ref().and_then(|b| b.check(v)) {
                    t.issues[i].push(format!("Rule {name}: {} {why} (rule '{}')", crate::fmt_float(v), bound.as_ref().unwrap().pattern));
                    broken += 1;
                    continue;
                }
                // money columns are derived amounts: only flag the truly extreme
                let factor = if is_money { 1000.0 } else { 50.0 };
                if (is_qty || is_price || is_money) && med > 0.0 && v > factor * med && v > 10.0 {
                    t.issues[i].push(format!("Outlier {name}: {} is over {}× the median ({})", crate::fmt_float(v), factor, crate::fmt_float(med)));
                    out += 1;
                }
            }
            let mut parts = Vec::new();
            if sentinel > 0 { parts.push(format!("{sentinel} placeholder number(s)")); }
            if broken > 0 { parts.push(format!("{broken} business-rule violation(s)")); }
            if out > 0 { parts.push(format!("{out} extreme outlier(s)")); }
            if !parts.is_empty() {
                ctx.notes.push(format!("Table '{}', column '{name}': {}.", t.name, parts.join(", ")));
            }
        }
    }
}

/// A discount column written in whole percents (5, 10, 15) next to amounts that
/// prove it (Revenue = Qty × Price × (1 − Discount/100) on most rows): rescaled to
/// fractions (0.05, 0.10, 0.15). Without that proof nothing is changed.
fn rescale_whole_percent_discount(t: &mut Table, ctx: &mut Ctx) {
    let (Some(d), Some(q), Some(p), Some(r)) = (find_any(t, DISC), find_any(t, QTY), find_any(t, PRICE), find_any(t, REV)) else { return };
    let n = t.rows();
    let vals: Vec<f64> = (0..n).filter_map(|i| t.columns[d].data.f64_at(i)).collect();
    if vals.is_empty() || vals.iter().any(|v| *v < 0.0 || *v > 100.0) || vals.iter().filter(|v| **v > 1.0).count() * 2 < vals.len() {
        return;
    }
    let (mut checked, mut ok) = (0, 0);
    for i in 0..n {
        let (Some(qv), Some(pv), Some(rv), Some(dv)) = (t.columns[q].data.f64_at(i), t.columns[p].data.f64_at(i), t.columns[r].data.f64_at(i), t.columns[d].data.f64_at(i)) else { continue };
        if qv == 0.0 {
            continue;
        }
        checked += 1;
        let e = qv * pv * (1.0 - dv / 100.0);
        if (rv - e).abs() <= 0.011 + 0.001 * e.abs() {
            ok += 1;
        }
    }
    if checked < 5 || (ok as f64) < 0.8 * checked as f64 {
        return;
    }
    let name = t.columns[d].name.clone();
    let mut changed = 0;
    for i in 0..n {
        if let Some(v) = t.columns[d].data.f64_at(i) {
            if v != 0.0 {
                t.columns[d].data.set_f64(i, v / 100.0);
                t.issues[i].push(format!("Rescaled {name}: {} read as {}% → {}", crate::fmt_float(v), crate::fmt_float(v), crate::fmt_float(v / 100.0)));
                changed += 1;
            }
        }
    }
    ctx.notes.push(format!("Table '{}': {name} is written in whole percents ({ok} of {checked} rows add up as Quantity × Price × (1 − {name}/100)) — rescaled to fractions.", t.name));
    ctx.applied("Whole-percent discounts rescaled to fractions (10 → 0.10)", changed);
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
    let ds: Vec<char> = main.chars().filter(|c| c.is_ascii_digit()).collect();
    let all_same = ds.windows(2).all(|w| w[0] == w[1]); // 00000000000, 9999999
    (7..=15).contains(&digits) && plus_ok && !all_same && main.chars().all(|c| c.is_ascii_digit() || " +()-./".contains(c))
}

const COUNTRY_CODES: &[&str] = &["971", "966", "852", "880", "63", "65", "61", "91", "81", "86", "60", "62", "66", "84", "82", "44", "49", "33", "39", "34", "64", "27", "20", "55", "52", "1"];

/// "+63 917 123 4567", "0917-123-4567", "(02) 8123-4567" → "+639171234567", "+63281234567".
fn normalize_phones(d: &mut ColumnData) {
    let n = d.len();
    let compact = |s: &str| -> String {
        let mut o = String::new();
        for c in s.trim().chars() {
            if c.is_ascii_digit() {
                o.push(c);
            } else if c == '+' && o.is_empty() {
                o.push('+');
            }
        }
        o
    };
    let mut codes: HashMap<&str, usize> = HashMap::new();
    for i in 0..n {
        if let Some(v) = d.text_at(i) {
            let c = compact(v);
            if let Some(rest) = c.strip_prefix('+') {
                if let Some(cc) = COUNTRY_CODES.iter().find(|cc| rest.starts_with(*cc)) {
                    *codes.entry(cc).or_default() += 1;
                }
            }
        }
    }
    let cc = codes.into_iter().max_by_key(|(_, c)| *c).map(|(k, _)| k);
    for i in 0..n {
        let Some(v) = d.text_at(i).map(|s| s.to_string()) else { continue };
        if v.chars().any(|c| c.is_alphabetic()) {
            continue; // "call me": left for validation
        }
        let mut c = compact(&v);
        if let Some(cc) = cc {
            if c.starts_with('0') && !c.starts_with("00") && c.len() >= 8 {
                c = format!("+{cc}{}", &c[1..]);
            }
        }
        if c != v && !c.is_empty() {
            d.set_text(i, Some(c));
        }
    }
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
            // one way of writing: emails in lower case, phones without spaces/dashes and
            // with the country code most numbers in the column use (0917… → +63917…)
            if t.columns[j].data.is_text() {
                if is_email {
                    for i in 0..n {
                        if let Some(v) = t.columns[j].data.text_at(i).map(|s| s.to_string()) {
                            let l = v.trim().to_lowercase();
                            if l != v {
                                t.columns[j].data.set_text(i, Some(l));
                            }
                        }
                    }
                } else {
                    normalize_phones(&mut t.columns[j].data);
                }
            }
            let vals: Vec<Option<String>> = (0..n).map(|i| if t.columns[j].data.is_null(i) { None } else { Some(t.columns[j].data.display(i)) }).collect();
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
                } else if !forward && d > today {
                    Some("is in the future")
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
        // only columns that were already empty in the source; a column emptied by
        // cleaning (e.g. every date unprovable) stays, so its flags explain why
        let had_data: HashSet<String> = t.before.iter().filter(|(_, v)| v.0 > 0).map(|(k, _)| k.clone()).collect();
        let empty = |c: &crate::Column| c.data.nonnull() == 0 && !had_data.contains(&c.name);
        let dropped: Vec<String> = t.columns.iter().filter(|c| empty(c)).map(|c| c.name.clone()).collect();
        if dropped.is_empty() {
            continue;
        }
        let names: Vec<Option<String>> = [t.key, t.key2, t.alt_key].iter().map(|k| k.map(|k| t.columns[k].name.clone())).collect();
        t.columns.retain(|c| !empty(c));
        let pos = |n: &Option<String>| n.as_ref().and_then(|k| t.columns.iter().position(|c| &c.name == k));
        let (k1, k2, ak) = (pos(&names[0]), pos(&names[1]), pos(&names[2]));
        t.key = k1;
        t.key2 = k2;
        t.alt_key = ak;
        ctx.notes.push(format!("Table '{}': removed {} completely blank column(s): {}.", t.name, before - t.columns.len(), dropped.join(", ")));
    }
}

/// Column names that should hold numbers: "Revenue", "UnitPrice", "Total_Sales"
/// (but not "SalesRep" or "ProductName").
pub(crate) fn measure_like(name: &str) -> bool {
    let n = ncol(name);
    ["revenue", "amount", "price", "cost", "quantity", "qty", "sales", "discount", "profit", "total", "units"]
        .iter()
        .any(|m| n.ends_with(m))
}

/// Self-checks reported to the user and the prompt.
pub(crate) fn final_checks(tables: &[Table], ctx: &mut Ctx) {
    let mut checks = Vec::new();
    for t in tables.iter().filter(|t| t.role != Role::Report && t.role != Role::Quarantine) {
        for c in &t.columns {
            if measure_like(&c.name) && c.data.is_text() {
                checks.push(QualityCheck { ok: false, text: format!("{}.{} looks like a number column but is still text — Power BI can't sum it.", t.name, c.name) });
            }
            if ncol(&c.name).contains("date") && c.data.is_text() {
                checks.push(QualityCheck { ok: false, text: format!("{}.{} looks like a date column but is still text.", t.name, c.name) });
            }
        }
        if t.key.is_some() {
            let vals: Vec<String> = (0..t.rows()).filter_map(|i| row_key(t, i)).collect();
            let distinct = vals.iter().collect::<HashSet<_>>().len();
            checks.push(QualityCheck {
                ok: distinct == vals.len(),
                text: if distinct == vals.len() {
                    format!("{}.{} is a unique key ({} rows).", t.name, key_label(t), t.rows())
                } else {
                    format!("{}.{} has {} duplicate value(s).", t.name, key_label(t), vals.len() - distinct)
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

/// Move rows that must not reach the model into `<table>_quarantine`
/// (placeholders, business-rule violations, duplicate master IDs — each switchable
/// in dataprep_rules.ini). Nothing is deleted; every row keeps its reason.
pub(crate) fn split_quarantine(tables: &mut Vec<Table>, ctx: &mut Ctx) {
    let r = ctx.rules.clone();
    let wanted = |s: &str| {
        let k = s.split([' ', ':']).next().unwrap_or("");
        (k == "Quarantined" && r.quarantine_master_duplicates)
            || (k == "Placeholder" && r.quarantine_placeholders)
            || (k == "Rule" && r.quarantine_rule_violations)
            || (k == "Outlier" && r.quarantine_outliers)
    };
    let mut out = Vec::new();
    for t in tables.iter_mut().filter(|t| t.role != Role::Report && t.role != Role::Quarantine) {
        let n = t.rows();
        let reasons: Vec<Option<String>> = (0..n)
            .map(|i| {
                let rs: Vec<&str> = t.issues[i].iter().filter(|s| wanted(s)).map(|s| s.as_str()).collect();
                (!rs.is_empty()).then(|| rs.join("; "))
            })
            .collect();
        let count = reasons.iter().flatten().count();
        if count == 0 {
            continue;
        }
        // most of the table would leave: that's a wrong rule or a wrong reading of the
        // file, not bad rows. Keep everything (flagged) and block the verdict instead.
        if n >= 10 && count * 2 > n {
            ctx.warnings.push(format!(
                "{}: {count} of {n} rows ({}%) would be quarantined — that usually means a rule doesn't fit this table, so nothing was moved. The rows stay flagged in DQ_Issues; check the reasons and adjust dataprep_rules.ini.",
                t.name,
                count * 100 / n
            ));
            ctx.quarantine_stopped.push(t.name.clone());
            continue;
        }
        let mask: Vec<bool> = reasons.iter().map(|x| x.is_some()).collect();
        let keep: Vec<bool> = mask.iter().map(|m| !m).collect();
        let mut q = t.clone();
        q.retain_rows(&mask);
        q.columns.insert(0, crate::Column { name: "Quarantine_Reason".into(), data: ColumnData::Text(reasons.into_iter().flatten().map(Some).collect()) });
        q.name = format!("{}_quarantine", t.name);
        q.role = Role::Quarantine;
        q.key = None;
        q.key2 = None;
        q.alt_key = None;
        q.pivot = None;
        t.retain_rows(&keep);
        ctx.notes.push(format!("Table '{}': {count} row(s) moved to '{}' with their reasons (placeholders, rule violations or duplicate master IDs) — kept, not deleted, and left out of the clean table.", t.name, q.name));
        ctx.applied("Rows moved to quarantine tables (kept with reasons, excluded from the model)", count);
        out.push(q);
    }
    tables.extend(out);
}

/// [currency] base + rates in dataprep_rules.ini: add `<amount>_<BASE>` columns so
/// amounts in different currencies can be summed.
pub(crate) fn convert_currencies(tables: &mut [Table], ctx: &mut Ctx) {
    let Some(base) = ctx.rules.base_currency.clone() else { return };
    let mut rates = ctx.rules.rates.clone();
    rates.insert(base.clone(), 1.0);
    for t in tables.iter_mut().filter(|t| t.role != Role::Report && t.role != Role::Quarantine) {
        let Some(cc) = t.columns.iter().position(|c| matches!(ncol(&c.name).as_str(), "currency" | "curr" | "currencycode" | "ccy") && c.data.is_text()) else { continue };
        let money: Vec<usize> = (0..t.columns.len())
            .filter(|&j| {
                let n = ncol(&t.columns[j].name);
                t.columns[j].data.is_numeric() && (role_matches("revenue", &n) || role_matches("unitprice", &n) || n.contains("cost") || n.contains("amount"))
            })
            .collect();
        let n = t.rows();
        for j in money {
            let name = t.columns[j].name.clone();
            let newname = format!("{name}_{base}");
            let mut missing = 0;
            let mut no_rate: BTreeMap<String, usize> = BTreeMap::new();
            let mut vals: Vec<Option<f64>> = vec![None; n];
            for i in 0..n {
                let Some(v) = t.columns[j].data.f64_at(i) else { continue };
                // an amount with no currency, or a currency with no rate, can't be converted:
                // every such row is counted and flagged, so the total isn't silently short
                let cur = t.columns[cc].data.text_at(i).map(|s| s.trim().to_uppercase()).filter(|s| !s.is_empty());
                match cur.as_ref().and_then(|c| rates.get(c)) {
                    Some(r) => vals[i] = Some((v * r * 100.0).round() / 100.0),
                    None => {
                        missing += 1;
                        let label = cur.clone().unwrap_or_else(|| "(blank)".into());
                        t.issues[i].push(format!("Missing rate {newname}: no exchange rate for currency {label} — {newname} left blank"));
                        *no_rate.entry(label).or_default() += 1;
                    }
                }
            }
            if missing > 0 {
                let list = no_rate.iter().map(|(c, k)| format!("{c} ({k})")).collect::<Vec<_>>().join(", ");
                ctx.unconverted.push((t.name.clone(), newname.clone(), missing));
                ctx.warnings.push(format!("{}.{newname}: {missing} amount(s) could not be converted — no rate for {list}. Add the rates under [currency] in dataprep_rules.ini.", t.name));
            }
            ctx.notes.push(format!("Table '{}': added {newname} — {name} converted to {base} with the rates in dataprep_rules.ini{}.", t.name, if missing > 0 { format!(" ({missing} row(s) have a currency without a rate and stay blank)") } else { String::new() }));
            t.columns.push(crate::Column { name: newname, data: ColumnData::Float(vals) });
        }
    }
}

/// Last gate before export, in three levels:
/// - NOT READY: the totals would be wrong if this were loaded as-is (empty or mostly
///   quarantined table, amounts that couldn't be converted, rule violations still in a
///   clean table, measures or dates still text, mixed currencies, repeated master keys,
///   repeated fact keys among rows that count in totals).
/// - READY WITH WARNINGS: safe to load, but some rows still carry problems a person
///   should look at (orphans, invalid / ambiguous / missing values, unfit rules…).
///   Each one is listed.
/// - READY: nothing left.
pub(crate) fn production_check(tables: &[Table], ctx: &mut Ctx) -> crate::Verdict {
    let mut blockers: Vec<String> = Vec::new();
    let mut warns: Vec<String> = Vec::new();
    let mut passes: Vec<String> = Vec::new();
    for t in tables.iter().filter(|t| t.role != Role::Report && t.role != Role::Quarantine) {
        let n = t.rows();
        if n == 0 {
            blockers.push(format!("{} is empty — no rows are left to load.", t.name));
            continue;
        }
        if ctx.quarantine_stopped.contains(&t.name) {
            blockers.push(format!("{}: most rows break a rule, so nothing was quarantined — a rule probably doesn't fit this table (see the warnings).", t.name));
        }
        let valid: Vec<bool> = (0..n).map(|i| crate::row_valid_for_totals(t, i)).collect();
        if let Some(k) = t.key {
            let vals: Vec<String> = (0..n).filter_map(|i| key_value(&t.columns[k].data, i)).collect();
            let d = vals.iter().collect::<HashSet<_>>().len();
            if t.role == Role::Dimension && d != vals.len() {
                blockers.push(format!("{}.{} is a master key but has {} repeated value(s).", t.name, t.columns[k].name, vals.len() - d));
            } else if t.role == Role::Dimension {
                passes.push(format!("{}.{}: one row per ID", t.name, t.columns[k].name));
            }
            if t.role != Role::Dimension {
                // repeated keys among rows that are summed double-count; repeated keys on
                // rows already excluded from totals (near-duplicates) only need a look
                let mut seen: HashMap<String, usize> = HashMap::new();
                for i in (0..n).filter(|&i| valid[i]) {
                    if let Some(kv) = row_key(t, i) {
                        *seen.entry(kv).or_default() += 1;
                    }
                }
                let dup: usize = seen.values().filter(|&&c| c > 1).map(|c| c - 1).sum();
                if dup > 0 {
                    blockers.push(format!("{}.{}: {dup} repeated value(s) among rows that count in totals — they would be added twice. Check them in DQ_Issues or tick \"Also remove near-duplicates\".", t.name, key_label(t)));
                }
            }
        }
        let bad = t.issues.iter().filter(|i| i.iter().any(|s| s.starts_with("Placeholder") || s.starts_with("Rule "))).count();
        if bad > 0 && !ctx.quarantine_stopped.contains(&t.name) {
            blockers.push(format!("{}: {bad} row(s) with placeholder numbers or rule violations are still in the clean table (quarantine is switched off).", t.name));
        }
        for c in &t.columns {
            let cn = ncol(&c.name);
            if c.data.is_text() && ["amount", "price", "quantity", "qty", "total", "revenue", "cost", "discount"].iter().any(|w| cn.ends_with(w)) {
                blockers.push(format!("{}.{} should hold numbers but is text.", t.name, c.name));
            }
            if c.data.is_text() && cn.ends_with("date") {
                blockers.push(format!("{}.{} should hold dates but is text.", t.name, c.name));
            }
        }
        if let Some(cc) = t.columns.iter().position(|c| matches!(ncol(&c.name).as_str(), "currency" | "curr" | "currencycode" | "ccy")) {
            let curs: HashSet<String> = (0..n).filter_map(|i| t.columns[cc].data.text_at(i).map(|s| s.to_uppercase())).collect();
            let converted = t.columns.iter().any(|c| ctx.rules.base_currency.as_ref().map(|b| c.name.ends_with(&format!("_{b}"))).unwrap_or(false));
            if curs.len() > 1 && !converted {
                let mut l: Vec<String> = curs.into_iter().collect();
                l.sort();
                blockers.push(format!("{} mixes currencies ({}) with no exchange rate — amounts can't be added up. Add [currency] base and rates to dataprep_rules.ini, or report each currency separately.", t.name, l.join(", ")));
            }
        }
        for (tn, col, k) in ctx.unconverted.iter().filter(|u| u.0 == t.name) {
            blockers.push(format!("{tn}.{col}: {k} amount(s) have no exchange rate and are blank — the converted total would be short."));
        }
        // what is still in the clean table, by kind of problem
        let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
        for row in &t.issues {
            let mut seen = HashSet::new();
            for s in row.iter().filter(|s| crate::severity(s) != crate::Severity::Repair) {
                let k = s.split(':').next().unwrap_or("").trim().to_string();
                if k.starts_with("Return line") || k.starts_with("Rescaled") || !seen.insert(k.clone()) {
                    continue;
                }
                *kinds.entry(k).or_default() += 1;
            }
        }
        for (k, c) in kinds {
            warns.push(format!("{}: {c} row(s) flagged '{k}' (see DQ_Issues).", t.name));
        }
    }
    // quarantined rows are out of the model on purpose, but a person should see them
    for q in tables.iter().filter(|t| t.role == Role::Quarantine && t.rows() > 0) {
        warns.push(format!("{} row(s) were moved to {} (left out of the model, with their reasons) — check that they really are bad rows.", q.rows(), q.name));
    }
    for w in &ctx.warnings {
        warns.push(w.clone());
    }
    for c in ctx.checks.iter().filter(|c| !c.ok) {
        warns.push(c.text.clone());
    }
    let mut seen = HashSet::new();
    warns.retain(|w| seen.insert(w.clone()));
    let verdict = if !blockers.is_empty() {
        crate::Verdict::NotReady
    } else if !warns.is_empty() {
        crate::Verdict::ReadyWithWarnings
    } else {
        crate::Verdict::Ready
    };
    let head = match verdict {
        crate::Verdict::Ready => "PRODUCTION-READY: the clean tables pass the final validation (unique keys, no placeholder numbers or rule violations, numeric measures, real dates, every amount in one currency or converted) and no rows are flagged.".to_string(),
        crate::Verdict::ReadyWithWarnings => format!("PRODUCTION-READY WITH WARNINGS: safe to load — totals are not affected — but {} item(s) below should be reviewed. Rows with Valid_For_Aggregation = FALSE are left out of totals.", warns.len()),
        crate::Verdict::NotReady => format!("NOT PRODUCTION-READY: {} blocker(s) would make totals wrong and must be resolved before loading into Power BI.", blockers.len()),
    };
    let mut checks = vec![crate::QualityCheck { ok: verdict != crate::Verdict::NotReady, text: head }];
    checks.extend(blockers.into_iter().map(|b| crate::QualityCheck { ok: false, text: format!("Blocker: {b}") }));
    checks.extend(warns.into_iter().map(|w| crate::QualityCheck { ok: false, text: format!("Review: {w}") }));
    checks.extend(passes.into_iter().map(|p| crate::QualityCheck { ok: true, text: p }));
    checks.extend(ctx.checks.drain(..).filter(|c| c.ok));
    ctx.checks = checks;
    verdict
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentinels() {
        for v in [9999.0, 99999.0, 999999.0, 999999999.99, -9999.0] {
            assert!(is_sentinel(v), "{v}");
        }
        for v in [999.0, 1999.0, 99.5, 12345.0, 0.0] {
            assert!(!is_sentinel(v), "{v}");
        }
    }

    #[test]
    fn emails_and_phones() {
        assert!(valid_email("maria.santos@acme.ph"));
        for bad in ["invalid-email", "miguel.dela cruz4@example.com", "maria@", "@acme.ph", "ana..cruz@acme.ph", "joy@acme"] {
            assert!(!valid_email(bad), "{bad}");
        }
        assert!(valid_phone("+63 917 123 4567") && valid_phone("(02) 8123-4567") && valid_phone("0917-123-4567"));
        for bad in ["12345", "call me", "00000000000", "++63 917 123 4567", "09XX1234567"] {
            assert!(!valid_phone(bad), "{bad}");
        }
        let mut d = ColumnData::Text(vec![Some("+63 917 123 4567".into()), Some("0918-555-0101".into()), Some("(02) 8123-4567".into()), Some("call me".into()), Some("+63 919 000 1111".into())]);
        normalize_phones(&mut d);
        let got: Vec<String> = (0..5).map(|i| d.display(i)).collect();
        assert_eq!(got, ["+639171234567", "+639185550101", "+63281234567", "call me", "+639190001111"]);
    }
}

/// Blank IDs and dates in fact tables are problems for the model even when they
/// were already blank in the source: flag them as Missing.
pub(crate) fn flag_missing_required(tables: &mut [Table], ctx: &mut Ctx) {
    for t in tables.iter_mut().filter(|t| t.role == Role::Fact) {
        let mut cols: Vec<usize> = t.key.into_iter().collect();
        cols.extend((0..t.columns.len()).filter(|&j| t.columns[j].data.is_date()));
        for j in cols {
            let name = t.columns[j].name.clone();
            let mut n = 0;
            for i in 0..t.rows() {
                let flagged = t.issues[i].iter().any(|s| s.split(':').next().map(|k| k.ends_with(&format!(" {name}"))).unwrap_or(false));
                if t.columns[j].data.is_null(i) && !flagged {
                    t.issues[i].push(format!("Missing {name}: blank in the source"));
                    n += 1;
                }
            }
            if n > 0 {
                ctx.notes.push(format!("Table '{}': {n} row(s) have no {name} in the source — flagged as Missing.", t.name));
            }
        }
    }
}
