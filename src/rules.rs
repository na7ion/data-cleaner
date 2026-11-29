//! Configurable rules: `dataprep_rules.ini` in the output folder (or next to the
//! input file). Every rule has a built-in default; a template with all of them
//! is written to the output folder on every run.

use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateOrder {
    /// use proof inside each column; dates that can't be proven are left blank and flagged
    Auto,
    DayFirst,
    MonthFirst,
}

impl DateOrder {
    pub fn label(&self) -> &'static str {
        match self {
            DateOrder::Auto => "auto",
            DateOrder::DayFirst => "day_first",
            DateOrder::MonthFirst => "month_first",
        }
    }
}

/// min/max for columns whose name matches a pattern ("quantity", "unit_price").
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Bound {
    pub pattern: String,
    pub min: Option<f64>,
    pub min_exclusive: bool,
    pub max: Option<f64>,
}

impl Bound {
    pub(crate) fn check(&self, v: f64) -> Option<String> {
        if let Some(m) = self.min {
            if (self.min_exclusive && v <= m) || (!self.min_exclusive && v < m) {
                return Some(format!("must be {}{}", if self.min_exclusive { "> " } else { "≥ " }, crate::fmt_float(m)));
            }
        }
        if let Some(m) = self.max {
            if v > m {
                return Some(format!("must be ≤ {}", crate::fmt_float(m)));
            }
        }
        None
    }
    pub(crate) fn text(&self) -> String {
        format!(
            "{}{}..{}",
            if self.min_exclusive { ">" } else { "" },
            self.min.map(crate::fmt_float).unwrap_or_default(),
            self.max.map(crate::fmt_float).unwrap_or_default()
        )
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Rules {
    pub source: Option<String>,
    pub date_order: Option<DateOrder>,
    pub bounds: Vec<Bound>,
    pub all_nines: bool,
    pub sentinels: Vec<f64>,
    /// a negative quantity whose amounts are negative too and add up is a return line, not an error
    pub allow_returns: bool,
    pub base_currency: Option<String>,
    pub rates: HashMap<String, f64>,
    pub quarantine_placeholders: bool,
    pub quarantine_rule_violations: bool,
    pub quarantine_master_duplicates: bool,
    pub quarantine_outliers: bool,
    /// (column ncol or "*", value key, replacement)
    pub labels: Vec<(String, String, String)>,
    /// rule patterns the user set to something other than the default (always applied,
    /// even when most of a column breaks them)
    pub user_bounds: std::collections::HashSet<String>,
}

impl Default for Rules {
    fn default() -> Self {
        let b = |p: &str, min: Option<f64>, ex: bool, max: Option<f64>| Bound { pattern: crate::ncol(p), min, min_exclusive: ex, max };
        Rules {
            source: None,
            date_order: None,
            bounds: vec![
                // zero is a real quantity (free item, cancelled line); below zero is not, unless it is a return line
                b("quantity", Some(0.0), false, None),
                b("qty", Some(0.0), false, None),
                b("unit_price", Some(0.0), true, None),
                b("price", Some(0.0), true, None),
                b("cost", Some(0.0), false, None),
                b("discount", Some(0.0), false, Some(1.0)),
                b("total_amount", Some(0.0), false, None),
                b("line_total", Some(0.0), false, None),
                b("reorder_level", Some(0.0), false, None),
                b("stock", Some(0.0), false, None),
            ],
            all_nines: true,
            sentinels: vec![],
            allow_returns: true,
            base_currency: None,
            rates: HashMap::new(),
            quarantine_placeholders: true,
            quarantine_rule_violations: true,
            quarantine_master_duplicates: true,
            quarantine_outliers: false,
            labels: vec![],
            user_bounds: Default::default(),
        }
    }
}

fn parse_bound(pattern: &str, spec: &str) -> Option<Bound> {
    let s = spec.trim();
    let (min_s, max_s) = s.split_once("..")?;
    let mut min_s = min_s.trim();
    let mut ex = false;
    if let Some(r) = min_s.strip_prefix(">=") {
        min_s = r;
    } else if let Some(r) = min_s.strip_prefix('>') {
        min_s = r;
        ex = true;
    }
    let num = |x: &str| -> Option<Option<f64>> {
        let x = x.trim();
        if x.is_empty() { Some(None) } else { x.parse::<f64>().ok().map(Some) }
    };
    Some(Bound { pattern: crate::ncol(pattern), min: num(min_s)?, min_exclusive: ex, max: num(max_s)? })
}

fn yes(v: &str) -> bool {
    matches!(v.trim().to_lowercase().as_str(), "yes" | "true" | "on" | "1")
}

impl Rules {
    pub(crate) fn parse(text: &str) -> (Rules, Vec<String>) {
        let mut r = Rules::default();
        let mut problems = Vec::new();
        let mut section = String::new();
        let mut custom_bounds: Vec<Bound> = Vec::new();
        for (n, raw) in text.lines().enumerate() {
            let line = raw.split([';', '#']).next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = line[1..line.len() - 1].trim().to_lowercase();
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                problems.push(format!("line {}: expected key = value", n + 1));
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            match section.as_str() {
                "dates" if k == "order" => {
                    r.date_order = match v.to_lowercase().as_str() {
                        "auto" => Some(DateOrder::Auto),
                        "day_first" | "dmy" => Some(DateOrder::DayFirst),
                        "month_first" | "mdy" => Some(DateOrder::MonthFirst),
                        _ => {
                            problems.push(format!("line {}: [dates] order must be auto, day_first or month_first", n + 1));
                            None
                        }
                    }
                }
                "rules" if k == "allow_returns" => r.allow_returns = yes(v),
                "rules" => match parse_bound(k, v) {
                    Some(b) => custom_bounds.push(b),
                    None => problems.push(format!("line {}: rule must look like  quantity = >0..10000", n + 1)),
                },
                "sentinels" if k == "all_nines" => r.all_nines = yes(v),
                "sentinels" if k == "values" => {
                    r.sentinels = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                }
                "currency" if k == "base" => r.base_currency = Some(v.to_uppercase()),
                "currency" => match v.parse::<f64>() {
                    Ok(x) if x > 0.0 => {
                        r.rates.insert(k.to_uppercase(), x);
                    }
                    _ => problems.push(format!("line {}: exchange rate must be a positive number", n + 1)),
                },
                "quarantine" => match k {
                    "placeholder_numbers" => r.quarantine_placeholders = yes(v),
                    "rule_violations" => r.quarantine_rule_violations = yes(v),
                    "duplicate_master_ids" => r.quarantine_master_duplicates = yes(v),
                    "outliers" => r.quarantine_outliers = yes(v),
                    _ => problems.push(format!("line {}: unknown quarantine switch '{k}'", n + 1)),
                },
                "labels" => match v.split_once("=>") {
                    Some((from, to)) => {
                        let col = if k == "*" { "*".to_string() } else { crate::ncol(k) };
                        r.labels.push((col, crate::aliases::compact_key(from.trim()), to.trim().to_string()));
                    }
                    None => problems.push(format!("line {}: label rule must look like  order_status = PENDNG => Pending", n + 1)),
                },
                _ => problems.push(format!("line {}: unknown setting '{k}' in [{section}]", n + 1)),
            }
        }
        // a rule from the file replaces the default with the same pattern
        let defaults = Rules::default().bounds;
        for b in custom_bounds {
            if !defaults.contains(&b) {
                r.user_bounds.insert(b.pattern.clone());
            }
            r.bounds.retain(|x| x.pattern != b.pattern);
            r.bounds.push(b);
        }
        (r, problems)
    }

    /// dataprep_rules.ini in the output folder, else next to the input file.
    pub(crate) fn load(out_dir: &Path, input_dir: Option<&Path>) -> (Rules, Vec<String>) {
        for dir in [Some(out_dir), input_dir].into_iter().flatten() {
            let p = dir.join("dataprep_rules.ini");
            if let Ok(t) = std::fs::read_to_string(&p) {
                let (mut r, problems) = Rules::parse(t.trim_start_matches('\u{feff}'));
                r.source = Some(p.display().to_string());
                return (r, problems);
            }
        }
        (Rules::default(), vec![])
    }

    /// The rule for a column: exact pattern first, then the longest pattern it contains.
    pub(crate) fn bound_for(&self, column: &str) -> Option<&Bound> {
        let n = crate::ncol(column);
        // a fraction rule ("discount = 0..1") never covers an amount column by a
        // partial name match: Discount_Amount holds money, not a fraction
        let money = ["amount", "amt", "value", "total", "price", "cost", "sum", "revenue"].iter().any(|w| n.contains(w));
        self.bounds.iter().find(|b| b.pattern == n).or_else(|| {
            self.bounds
                .iter()
                .filter(|b| b.pattern.len() >= 3 && n.contains(&b.pattern))
                .filter(|b| !(money && b.max.map(|m| m <= 1.0).unwrap_or(false) && !["amount", "amt", "value", "total", "price", "cost", "sum", "revenue"].iter().any(|w| b.pattern.contains(w))))
                .max_by_key(|b| b.pattern.len())
        })
    }

    pub(crate) fn is_sentinel(&self, v: f64) -> bool {
        (self.all_nines && crate::quality::is_sentinel(v)) || self.sentinels.iter().any(|s| (s - v).abs() < 1e-9)
    }

    pub(crate) fn template(&self) -> String {
        let mut s = String::from(
"; DataPrep rules. Save this file as dataprep_rules.ini in the output folder
; (or next to your Excel file) and run again. Lines starting with ; are comments.

[dates]
; how to read dates like 03/04/2026 when nothing in the column proves the order:
; auto = leave them blank and flag them,  day_first = 3 April,  month_first = March 4
",
        );
        s.push_str(&format!("order = {}\n\n", self.date_order.unwrap_or(DateOrder::Auto).label()));
        s.push_str("[rules]\n; column name (or part of it) = min..max   (>0.. means above 0; leave a side empty for no limit)\n; values outside are flagged as Rule violations and, by default, quarantined\n");
        for b in &self.bounds {
            s.push_str(&format!("{} = {}\n", b.pattern, b.text()));
        }
        s.push_str("; a negative quantity whose revenue is the matching negative amount is a return line:\n; yes = keep it (flagged Return line, counted in totals); no = treat it as a rule violation\n");
        s.push_str(&format!("allow_returns = {}\n", if self.allow_returns { "yes" } else { "no" }));
        s.push_str("\n[sentinels]\n; filler numbers that mean \"unknown\" (e.g. 999999): flagged and quarantined\n");
        s.push_str(&format!("all_nines = {}\n", if self.all_nines { "yes" } else { "no" }));
        s.push_str(&format!("values = {}\n", self.sentinels.iter().map(|v| crate::fmt_float(*v)).collect::<Vec<_>>().join(", ")));
        s.push_str("\n[currency]\n; base = PHP and one rate per currency (1 unit = this many base units) adds a converted column\n; e.g.  base = PHP   and   USD = 56.50\n");
        if let Some(b) = &self.base_currency {
            s.push_str(&format!("base = {b}\n"));
        }
        for (c, r) in &self.rates {
            s.push_str(&format!("{c} = {r}\n"));
        }
        s.push_str(&format!(
            "\n[quarantine]\n; rows moved to a separate <table>_quarantine table (never deleted)\nplaceholder_numbers = {}\nrule_violations = {}\nduplicate_master_ids = {}\noutliers = {}\n",
            if self.quarantine_placeholders { "yes" } else { "no" },
            if self.quarantine_rule_violations { "yes" } else { "no" },
            if self.quarantine_master_duplicates { "yes" } else { "no" },
            if self.quarantine_outliers { "yes" } else { "no" }
        ));
        s.push_str("\n[labels]\n; canonical labels:  column = written value => standard value   (* = any column)\n; e.g.  order_status = PENDNG => Pending     sales_channel = FB => Facebook     unit = pcs => piece\n");
        for (c, f, t) in &self.labels {
            s.push_str(&format!("{c} = {f} => {t}\n"));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rules_file() {
        let (r, problems) = Rules::parse(
            "[dates]\norder = day_first\n[rules]\nquantity = >0..5000\ndiscount = 0..0.5\n[sentinels]\nvalues = -1, 12345\n[currency]\nbase = php\nUSD = 56.5\n[quarantine]\noutliers = yes\n[labels]\norder_status = PENDNG => Pending\n* = FB => Facebook\n",
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(r.date_order, Some(DateOrder::DayFirst));
        assert_eq!(r.bound_for("Quantity").unwrap().check(6000.0).is_some(), true);
        assert_eq!(r.bound_for("order_quantity").unwrap().check(0.0).is_some(), true, "contains 'quantity', > 0");
        assert!(r.bound_for("discount").unwrap().check(0.6).is_some());
        assert!(r.is_sentinel(12345.0) && r.is_sentinel(-1.0) && r.is_sentinel(999999.0));
        assert_eq!(r.base_currency.as_deref(), Some("PHP"));
        assert_eq!(r.rates.get("USD"), Some(&56.5));
        assert!(r.quarantine_outliers);
        assert_eq!(r.labels.len(), 2);
        let (_, bad) = Rules::parse("[rules]\nquantity = lots\n[dates]\norder = sideways\n");
        assert_eq!(bad.len(), 2, "bad lines are reported, not ignored");
        // round trip
        assert!(Rules::default().bound_for("total_amount").unwrap().check(-100.0).is_some(), "defaults match column names with underscores");
        let (again, p2) = Rules::parse(&r.template());
        assert!(p2.is_empty(), "{p2:?}");
        assert_eq!(again.bounds, r.bounds);
        assert!(again.allow_returns, "returns are allowed by default");
        let (no_ret, _) = Rules::parse("[rules]\nallow_returns = no\n");
        assert!(!no_ret.allow_returns);
        let (again2, p3) = Rules::parse(&no_ret.template());
        assert!(p3.is_empty() && !again2.allow_returns, "allow_returns round-trips through the template");
    }
}
