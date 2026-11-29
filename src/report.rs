//! Column profiles (privacy-aware), the Claude prompt and the cleaning report.
//! Every statement in the prompt comes from something measured in this run.

use crate::{ColumnData, ColumnProfile, Ctx, PromptContext, Role, RunResult, Table, TableSummary};
use chrono::{NaiveDate, NaiveDateTime};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(crate) fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn fmt_num(v: f64, decimals: bool) -> String {
    let neg = v < 0.0;
    let a = v.abs();
    let mut int = a.trunc() as u64;
    let mut frac = ((a - a.trunc()) * 100.0).round() as u64;
    if frac == 100 {
        int += 1;
        frac = 0;
    }
    let mut s = thousands(int as usize);
    if decimals {
        s.push_str(&format!(".{frac:02}"));
    }
    if neg { format!("-{s}") } else { s }
}

fn magnitude(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    let p = v.abs().log10().floor() as i32;
    let s = fmt_num(10f64.powi(p.max(0)), false);
    if v < 0.0 { format!("-{s}") } else { s }
}

fn mask_pattern(s: &str) -> String {
    let mut out: String = s
        .chars()
        .take(24)
        .map(|c| if c.is_ascii_digit() { '9' } else if c.is_uppercase() { 'X' } else if c.is_alphabetic() { 'x' } else { c })
        .collect();
    if s.chars().count() > 24 {
        out.push('…');
    }
    out
}

pub(crate) fn name_tokens(name: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for ch in name.chars() {
        if !ch.is_alphanumeric() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if ch.is_uppercase() && prev_lower && !cur.is_empty() {
            tokens.push(std::mem::take(&mut cur));
        }
        prev_lower = ch.is_lowercase();
        cur.extend(ch.to_lowercase());
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

/// Column names that hold personal data.
pub(crate) fn looks_personal_name(name: &str) -> bool {
    const ALWAYS: &[&str] = &[
        "email", "mail", "phone", "mobile", "cellphone", "telephone", "tel", "address", "street",
        "ssn", "sss", "tin", "passport", "birthday", "birthdate", "dob", "salary", "salaries",
        "wage", "wages", "iban", "password", "pwd", "ip", "nric", "philhealth", "pagibig", "gsis",
        "license", "licence", "surname", "firstname", "lastname", "fullname", "middlename",
        "username",
    ];
    // people roles: personal when the column holds the person (no qualifier)
    const PERSON: &[&str] = &[
        "employee", "emp", "customer", "client", "contact", "user", "staff", "person", "patient",
        "student", "manager", "owner", "agent", "rep", "representative", "salesperson",
        "salesman", "requester", "assignee", "approver", "buyer", "seller", "member", "applicant",
        "cashier", "technician", "supervisor", "head", "lead", "reviewer", "handler", "preparer",
        "auditor", "inspector", "driver", "recruiter", "interviewer", "first", "last", "full", "middle",
        "consultant", "advisor", "adviser", "officer", "clerk", "doctor", "physician", "nurse",
        "teacher", "instructor", "engineer", "accountant", "sender", "recipient", "receiver",
        "requestor", "attendee", "guest", "visitor", "worker", "associate", "specialist",
        "coordinator", "analyst", "developer", "volunteer", "tenant", "beneficiary", "payee",
    ];
    const QUALIFIER: &[&str] = &[
        "id", "code", "count", "type", "no", "number", "segment", "group", "category", "status",
        "class", "level", "region", "country", "tier", "since", "date",
    ];
    let t = name_tokens(name);
    if t.is_empty() {
        return false;
    }
    if t.iter().any(|w| ALWAYS.contains(&w.as_str())) {
        return true;
    }
    if t.iter().any(|w| QUALIFIER.contains(&w.as_str())) {
        return false;
    }
    // "Approved_By", "Handled_By", "Assigned_To"
    if t.len() >= 2 && (t.last().map(|w| w == "by").unwrap_or(false) || (t.contains(&"assigned".to_string()) && t.contains(&"to".to_string()))) {
        return true;
    }
    if t.len() == 1 && t[0] == "name" {
        return true;
    }
    for (i, w) in t.iter().enumerate() {
        if w == "name" && i > 0 && PERSON.contains(&t[i - 1].as_str()) {
            return true;
        }
    }
    // "SalesRep", "Account Manager", "Employee"
    PERSON.contains(&t[t.len() - 1].as_str()) && !["first", "last", "full", "middle"].contains(&t[t.len() - 1].as_str())
}

/// Common given names (international + Filipino/Spanish + Asian romanized).
const FIRST_NAMES: &[&str] = &[
    "aaron", "abigail", "adam", "adrian", "ahmed", "aisha", "alan", "albert", "alex", "alexander", "alice", "alicia", "allan", "alma", "amanda", "amir", "amy", "ana", "andrea", "andrew", "angel", "angela", "angelica", "anita", "ann", "anna", "anne", "anthony", "antonio", "april", "arnel", "arthur", "arturo", "ashley", "barbara", "bea", "ben", "benjamin", "bernard", "beth", "betty", "bianca", "bill", "bob", "brandon", "brian", "bruce", "camille", "carl", "carla", "carlo", "carlos", "carmen", "carol", "caroline", "catherine", "cecilia", "charles", "charlie", "charlotte", "chen", "cherry", "chris", "christian", "christine", "christopher", "cindy", "claire", "clara", "daniel", "danilo", "david", "dennis", "diana", "diego", "dolores", "donald", "donna", "dorothy", "edgar", "eduardo", "edward", "edwin", "elena", "elizabeth", "ella", "elsa", "emily", "emma", "eric", "erika", "ernesto", "eva", "fatima", "felix", "fernando", "francis", "francisco", "frank", "gabriel", "gary", "george", "gerald", "gina", "gloria", "grace", "greg", "hannah", "hans", "harold", "harry", "hassan", "helen", "henry", "hiro", "hiroshi", "ian", "imelda", "irene", "isabel", "ivan", "jack", "jacob", "james", "jane", "janet", "jasmine", "jason", "javier", "jean", "jeff", "jennifer", "jenny", "jerome", "jessica", "jesus", "jim", "joan", "joe", "john", "jonathan", "jorge", "jose", "joseph", "josephine", "joshua", "joy", "juan", "judy", "julia", "julie", "justin", "karen", "kate", "katherine", "kelly", "ken", "kenji", "kevin", "kim", "kimberly", "laura", "lauren", "lea", "lee", "leo", "liam", "lily", "linda", "lisa", "liza", "lorna", "louis", "lucas", "lucia", "luis", "luz", "lyn", "maria", "marco", "marcus", "margaret", "maria", "marie", "mario", "mark", "marta", "martin", "mary", "matthew", "maya", "mei", "melissa", "michael", "michelle", "miguel", "mike", "ming", "mohammed", "monica", "nancy", "natalie", "nathan", "nicole", "noah", "nora", "olivia", "omar", "oscar", "pablo", "pamela", "paolo", "patricia", "patrick", "paul", "pedro", "peter", "priya", "rachel", "rafael", "raj", "ramon", "raul", "rebecca", "ricardo", "richard", "rico", "robert", "roberto", "rodrigo", "rosa", "rose", "ruby", "ryan", "sam", "samuel", "sandra", "sara", "sarah", "scott", "sean", "sharon", "sofia", "sophia", "stephen", "steven", "susan", "tariq", "teresa", "thomas", "tim", "tina", "tom", "tony", "victor", "victoria", "vincent", "wei", "william", "yuki", "yusuf", "zara",
];

/// Values that look like people's names: 2–3 capitalised words (or "Last, First")
/// where the given name is a common first name, for most distinct values.
pub(crate) fn looks_like_people(vals: &[&str]) -> bool {
    let distinct: std::collections::BTreeSet<&str> = vals.iter().copied().take(5000).collect();
    if distinct.is_empty() {
        return false;
    }
    let person = |v: &&str| {
        let (first, rest) = match v.split_once(',') {
            Some((last, first)) => (first.trim(), last.trim()),
            None => match v.split_once(' ') {
                Some((f, r)) => (f.trim(), r.trim()),
                None => return false,
            },
        };
        let words: Vec<&str> = rest.split_whitespace().collect();
        let cap = |w: &str| w.chars().next().map(|c| c.is_uppercase()).unwrap_or(false) && w.chars().all(|c| c.is_alphabetic() || c == '.' || c == '-' || c == '\'');
        !words.is_empty()
            && words.len() <= 2
            && words.iter().all(|w| cap(w))
            && cap(first)
            && FIRST_NAMES.contains(&first.trim_end_matches('.').to_lowercase().as_str())
    };
    let hits = distinct.iter().filter(|v| person(v)).count();
    hits * 2 >= distinct.len() && hits >= 1
}

/// Free text that mentions a person ("Follow up with Liza Flores") or an email.
fn mentions_people(vals: &[&str]) -> bool {
    let distinct: std::collections::BTreeSet<&str> = vals.iter().copied().take(5000).collect();
    let hit = |v: &&str| {
        if v.split_whitespace().any(|w| w.contains('@') && w.contains('.')) {
            return true;
        }
        let w: Vec<&str> = v.split(|c: char| !c.is_alphabetic() && c != '-' && c != '\x27').filter(|x| !x.is_empty()).collect();
        w.windows(2).any(|p| {
            FIRST_NAMES.contains(&p[0].to_lowercase().as_str())
                && p[0].chars().next().map(|c| c.is_uppercase()).unwrap_or(false)
                && p[1].chars().next().map(|c| c.is_uppercase()).unwrap_or(false)
        })
    };
    let n = distinct.iter().filter(|v| hit(v)).count();
    n > 0 && n * 10 >= distinct.len() * 3
}

/// Column names whose values are business categories, safe to show in the prompt.
fn safe_category_name(name: &str) -> bool {
    const SAFE: &[&str] = &[
        "region", "country", "city", "province", "state", "territory", "area", "zone", "continent", "market",
        "category", "subcategory", "segment", "type", "class", "group", "status", "stage", "channel", "source",
        "method", "mode", "priority", "level", "tier", "department", "dept", "division", "brand", "product",
        "carrier", "currency", "payment", "month", "quarter", "weekday", "day", "season", "shift", "size",
        "color", "colour", "plan", "condition", "os", "platform", "branch", "warehouse", "location", "site",
        "store", "outcome", "result", "line", "family", "model", "unit", "uom", "frequency", "severity",
        "kind", "flag", "language", "industry", "sector", "service", "item", "storage", "processor", "memory",
    ];
    let t = name_tokens(name);
    !t.is_empty() && !looks_personal_name(name) && t.iter().any(|w| SAFE.contains(&w.as_str()) || SAFE.iter().any(|s| w.ends_with(s) && w.len() > s.len() + 2))
}

/// Columns of free text: never show their values.
fn free_text_name(name: &str) -> bool {
    let t = name_tokens(name);
    t.iter().any(|w| matches!(w.as_str(), "note" | "notes" | "comment" | "comments" | "remark" | "remarks" | "description" | "details" | "memo" | "feedback" | "message" | "narrative" | "reason" | "explanation"))
}

fn looks_personal_values(vals: &[&str]) -> bool {
    let sample: Vec<&&str> = vals.iter().take(300).collect();
    if sample.is_empty() {
        return false;
    }
    let email = sample.iter().filter(|v| v.contains('@') && v.contains('.') && !v.contains(' ')).count();
    let phone = sample
        .iter()
        .filter(|v| {
            let digits = v.chars().filter(|c| c.is_ascii_digit()).count();
            let date_shaped = v.len() <= 10 && v.chars().filter(|c| *c == '-' || *c == '/' || *c == '.').count() == 2;
            digits >= 7 && !date_shaped && v.chars().all(|c| c.is_ascii_digit() || " +-().".contains(c))
        })
        .count();
    (email + phone) * 2 > sample.len()
}

fn profile(c: &crate::Column, strict: bool, show_values: bool, issue_kinds: &BTreeMap<String, usize>) -> ColumnProfile {
    let n = c.data.len();
    let blanks = n - c.data.nonnull();
    if matches!(c.name.as_str(), "DQ_Issues" | "DQ_Repairs" | "DQ_Status") {
        let want_repair = c.name == "DQ_Repairs";
        let mut sorted: Vec<(&String, &usize)> = issue_kinds
            .iter()
            .filter(|(k, _)| c.name == "DQ_Status" || (crate::severity(k) == crate::Severity::Repair) == want_repair)
            .collect();
        sorted.sort_by(|a, b| b.1.cmp(a.1));
        let kinds: Vec<String> = sorted.iter().take(14).map(|(k, v)| format!("{k} ({})", thousands(**v))).collect();
        let description = match c.name.as_str() {
            "DQ_Status" => {
                let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
                for i in 0..n {
                    if let Some(s) = c.data.text_at(i) {
                        *counts.entry(s).or_default() += 1;
                    }
                }
                format!("row status: {}", counts.iter().map(|(k, v)| format!("{k} {}", thousands(*v))).collect::<Vec<_>>().join(", "))
            }
            "DQ_Issues" => format!("problems still in the data (warnings and errors); blank = no problem; {} row(s); kinds: {}", thousands(c.data.nonnull()), if kinds.is_empty() { "none".into() } else { kinds.join(", ") }),
            _ => format!("what DataPrep filled or corrected (not problems); {} row(s); kinds: {}", thousands(c.data.nonnull()), if kinds.is_empty() { "none".into() } else { kinds.join(", ") }),
        };
        return ColumnProfile { name: c.name.clone(), type_label: "Text".into(), blanks, distinct: 0, description };
    }
    let (distinct, description) = match &c.data {
        ColumnData::Bool(v) => {
            let t = v.iter().filter(|x| **x == Some(true)).count();
            let nn = n - blanks;
            (2, format!("TRUE/FALSE flag, ~{}% TRUE", if nn > 0 { 100 * t / nn } else { 0 }))
        }
        ColumnData::Int(_) | ColumnData::Float(_) => {
            let vals: Vec<f64> = (0..n).filter_map(|i| c.data.f64_at(i)).collect();
            let is_int = matches!(c.data, ColumnData::Int(_));
            let distinct = vals.iter().map(|x| x.to_bits()).collect::<HashSet<_>>().len();
            let min = vals.iter().copied().fold(f64::INFINITY, f64::min);
            let max = vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let avg = if vals.is_empty() { 0.0 } else { vals.iter().sum::<f64>() / vals.len() as f64 };
            let private = strict || looks_personal_name(&c.name);
            let d = if vals.is_empty() {
                "no values".into()
            } else if private {
                format!("values roughly between {} and {}+ (exact values hidden){}", magnitude(min), magnitude(max), if min < 0.0 { "; includes negatives" } else { "" })
            } else {
                format!("range {} to {}, average {}", fmt_num(min, !is_int), fmt_num(max, !is_int), fmt_num(avg, true))
            };
            (distinct, d)
        }
        ColumnData::Date(v) => {
            let vals: Vec<&NaiveDate> = v.iter().flatten().collect();
            let d = match (vals.iter().min(), vals.iter().max()) {
                _ if looks_personal_name(&c.name) => "personal data — dates hidden".to_string(),
                (Some(a), Some(b)) if strict => format!("spans {} to {}", a.format("%Y-%m"), b.format("%Y-%m")),
                (Some(a), Some(b)) => format!("range {} to {}", a.format("%Y-%m-%d"), b.format("%Y-%m-%d")),
                _ => "no values".into(),
            };
            (vals.iter().collect::<HashSet<_>>().len(), d)
        }
        ColumnData::DateTime(v) => {
            let vals: Vec<&NaiveDateTime> = v.iter().flatten().collect();
            let d = match (vals.iter().min(), vals.iter().max()) {
                _ if looks_personal_name(&c.name) => "personal data — dates hidden".to_string(),
                (Some(a), Some(b)) if strict => format!("spans {} to {}", a.format("%Y-%m"), b.format("%Y-%m")),
                (Some(a), Some(b)) => format!("range {} to {}", a.format("%Y-%m-%d %H:%M"), b.format("%Y-%m-%d %H:%M")),
                _ => "no values".into(),
            };
            (vals.iter().collect::<HashSet<_>>().len(), d)
        }
        ColumnData::Text(v) => {
            let vals: Vec<&str> = v.iter().flatten().map(|s| s.as_str()).collect();
            let mut freq: HashMap<&str, usize> = HashMap::new();
            for s in vals.iter().copied() {
                *freq.entry(s).or_default() += 1;
            }
            let distinct = freq.len();
            let mut by_freq: Vec<(&str, usize)> = freq.into_iter().collect();
            by_freq.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            let personal = looks_personal_name(&c.name) || looks_personal_values(&vals) || looks_like_people(&vals) || mentions_people(&vals);
            let categorical = !free_text_name(&c.name) && distinct <= 50 && (distinct as f64) <= 0.5 * vals.len().max(1) as f64;
            // by default only clearly safe category columns show values, and never values
            // that look like identifiers (letters + digits: "TIN-100000", "AB-12")
            let safe = (show_values || safe_category_name(&c.name)) && !by_freq.iter().any(|(s, _)| s.chars().any(|ch| ch.is_ascii_digit()) && s.chars().any(|ch| ch.is_alphabetic()));
            let d = if vals.is_empty() {
                "no values".into()
            } else if categorical && !personal && !strict && safe {
                let shown: Vec<String> = by_freq.iter().take(if distinct <= 8 { 8 } else { 4 }).map(|(s, _)| format!("\"{s}\"")).collect();
                format!("category with {distinct} distinct value(s): {}{}", shown.join(", "), if distinct > shown.len() { ", …" } else { "" })
            } else {
                let mut pats: Vec<String> = Vec::new();
                for (s, _) in by_freq.iter() {
                    let p = format!("\"{}\"", mask_pattern(s));
                    if !pats.contains(&p) {
                        pats.push(p);
                    }
                    if pats.len() == 2 {
                        break;
                    }
                }
                let kind = if personal {
                    "personal data — values masked"
                } else if categorical {
                    "category — values masked"
                } else if distinct as f64 >= 0.95 * vals.len() as f64 {
                    "identifier — values masked"
                } else {
                    "free text / identifier — values masked"
                };
                format!("{kind}; {} distinct value(s); pattern e.g. {} (X=letter, 9=digit)", thousands(distinct), pats.join(", "))
            };
            (distinct, d)
        }
    };
    ColumnProfile { name: c.name.clone(), type_label: c.data.type_label().to_string(), blanks, distinct, description }
}

fn issue_kinds(t: &Table) -> BTreeMap<String, usize> {
    let mut m = BTreeMap::new();
    for row in &t.issues {
        for i in row {
            let kind = i.split(':').next().unwrap_or(i).to_string();
            *m.entry(kind).or_default() += 1;
        }
    }
    m
}

pub(crate) fn summarize(t: &Table, ctx: &Ctx) -> TableSummary {
    let kinds = issue_kinds(t);
    let preview_rows = t.rows().min(50);
    TableSummary {
        name: t.name.clone(),
        file_name: format!("{}.parquet", t.name),
        role: t.role.label().to_string(),
        sheets: t.sheets.clone(),
        rows: t.rows(),
        key: t.key.map(|k| match t.key2 { Some(k2) => format!("{} + {}", t.columns[k].name, t.columns[k2].name), None => t.columns[k].name.clone() }),
        profiles: t.columns.iter().map(|c| profile(c, ctx.opts.strict_privacy, ctx.opts.show_values, &kinds)).collect(),
        preview_header: t.columns.iter().map(|c| c.name.clone()).collect(),
        preview: (0..preview_rows).map(|i| t.columns.iter().map(|c| c.data.display(i)).collect()).collect(),
    }
}

fn schema_block(tables: &[TableSummary]) -> String {
    let mut s = String::new();
    for t in tables {
        s.push_str(&format!(
            "\n#### `{}` — {} ({} rows{}; from sheet{} {})\n",
            t.file_name,
            t.role,
            crate::report::thousands(t.rows),
            t.key.as_ref().map(|k| format!(", key `{k}`")).unwrap_or_default(),
            if t.sheets.len() > 1 { "s" } else { "" },
            t.sheets.join(", ")
        ));
        for p in &t.profiles {
            let blank = if t.rows > 0 && p.blanks > 0 && p.name != "DQ_Issues" {
                format!("; {}% blank", ((p.blanks as f64 / t.rows as f64) * 100.0).ceil() as usize)
            } else {
                String::new()
            };
            s.push_str(&format!("- `{}` ({}) — {}{}\n", p.name, p.type_label, p.description, blank));
        }
    }
    s
}

pub(crate) fn build_prompt(tables: &[TableSummary], ctx: &Ctx, pctx: &PromptContext, flagged_rows: usize, repaired_rows: usize) -> String {
    let domain = if pctx.domain.trim().is_empty() { "Not specified — infer the most likely domain from the column names".to_string() } else { pctx.domain.trim().to_string() };
    let goal = if pctx.goal.trim().is_empty() { "Not specified — propose the most valuable KPIs and trends for this data".to_string() } else { pctx.goal.trim().to_string() };
    let data_tables: Vec<&TableSummary> = tables.iter().filter(|t| !t.role.starts_with("report") && !t.role.starts_with("quarantined")).collect();
    let quarantine: Vec<&TableSummary> = tables.iter().filter(|t| t.role.starts_with("quarantined")).collect();
    let reports: Vec<&TableSummary> = tables.iter().filter(|t| t.role.starts_with("report")).collect();
    let files: Vec<String> = tables.iter().map(|t| format!("`{}` ({})", t.file_name, t.role)).collect();

    let applied: Vec<String> = ctx.applied.iter().map(|(k, v)| format!("- {k}: {}", thousands(*v))).collect();

    let mut known = Vec::new();
    if flagged_rows > 0 {
        known.push(format!("- {} row(s) have a warning or error: `DQ_Status` is Warning/Error and `DQ_Issues` says why (kinds are listed in the schema above).", thousands(flagged_rows)));
    }
    if repaired_rows > 0 {
        known.push(format!("- {} row(s) were repaired by the pipeline (`DQ_Repairs`); these are corrections, not open problems.", thousands(repaired_rows)));
    }
    if !ctx.rejected.is_empty() {
        known.push(format!("- {} value(s) could not be converted and were left blank; they are listed in `rejected_values.csv`.", thousands(ctx.rejected.len())));
    }
    for c in ctx.checks.iter().filter(|c| !c.ok) {
        known.push(format!("- {}", c.text));
    }
    for (ok, r) in &ctx.reconciliation {
        if *ok {
            known.push(format!("- Reconciliation passed: {r}"));
        }
    }
    if known.is_empty() {
        known.push("- None detected.".into());
    }
    let rel = if ctx.relationships.is_empty() {
        "- None detected (single table).".to_string()
    } else {
        ctx.relationships.iter().map(|r| format!("- {r}")).collect::<Vec<_>>().join("\n")
    };
    let report_note = if reports.is_empty() {
        String::new()
    } else {
        format!(
            "\nThe report table(s) {} were pivot/report sheets in the workbook. They have been unpivoted to long format (Period, Value) and are kept separate: they summarize the same data as the fact table, so use them only to cross-check totals, not as facts in the model.\n",
            reports.iter().map(|t| format!("`{}`", t.file_name)).collect::<Vec<_>>().join(", ")
        )
    };
    let report_note = if quarantine.is_empty() {
        report_note
    } else {
        format!(
            "{report_note}\nThe quarantine table(s) {} hold rows taken out of the clean tables (placeholder numbers, business-rule violations, duplicate master IDs), each with a `Quarantine_Reason`. Do **not** load them into the model; they are for review.\n",
            quarantine.iter().map(|t| format!("`{}` ({} rows)", t.file_name, thousands(t.rows))).collect::<Vec<_>>().join(", ")
        )
    };

    format!(
"I have cleaned and transformed a multi-sheet Excel dataset locally using a custom data pipeline and exported it as Power BI-ready Parquet files. To protect data privacy, I am sharing only the table structure, column names, data types, and anonymized sample values below — not the actual dataset. Only business categories (such as region, status or product category) show real values; names, emails, phone numbers, IDs and free text are masked as patterns.

Act as an expert Power BI Architect and Data Analyst. Based on the schema below, design a complete, executive-ready Power BI dashboard blueprint that I can build immediately in Power BI Desktop.

### Dataset Details
- **Domain / Department:** {domain}
- **Files:** {files}
- **Row Count:** {rows} data rows across {ntables} data table(s)
- **Business Goal:** {goal}

### Tables & Detected Relationships
{rel}
{report_note}
### Cleaned Schema & Sample Structure
{schema}
### Cleaning Already Applied (measured in this run)
{applied}

### Known Data-Quality Issues (still in the data)
{known}

### Please Provide:
1. **Data Modeling & Date Table:**
   - Whether I should create a separate DAX `Calendar` table and how to link it to my date column(s).
   - The star schema to build from these tables (relationships, cardinality, filter direction), using my exact table and column names.
2. **Essential DAX Measures:**
   - Copy-pasteable DAX code for 6–8 high-value KPIs (including totals, averages, MoM/YoY comparisons, and ratios relevant to my domain).
   - Measures should respect `DQ_Status` where it matters (e.g. a toggle to exclude rows with Warning/Error).
3. **Dashboard Layout & Visual Specifications (Page by Page):**
   - **Top Row (KPI Cards):** Which measures to place at the top.
   - **Main Charts:** Exact Power BI visual types (e.g., Clustered Bar, Line Chart, Matrix), which columns go into the X-axis, Y-axis, and Legend, and any sorting rules.
   - **Slicers & Filters:** Which fields to turn into slicers for clean interactivity.
   - A small **Data Quality** page based on `DQ_Status`, `DQ_Issues` and `DQ_Repairs`.
4. **Power BI Setup Tips:**
   - Formatting rules (currency, percentages, conditional formatting) and performance tips specific to this structure.
   - Point out anything in the schema that limits what can be measured.
",
        files = files.join(", "),
        rows = thousands(data_tables.iter().map(|t| t.rows).sum()),
        ntables = data_tables.len(),
        schema = schema_block(tables),
        applied = if applied.is_empty() { "- Nothing needed fixing.".into() } else { applied.join("\n") },
        known = known.join("\n"),
    )
}

pub(crate) fn build_summary_md(res: &RunResult, ctx: &Ctx) -> String {
    let mut s = String::from("# DataPrep — Cleaning Report & Schema\n\n");
    s.push_str(&format!("Generated: {}\n\n", chrono::Local::now().format("%Y-%m-%d %H:%M")));
    s.push_str("## Quality checks\n");
    for c in &res.checks {
        s.push_str(&format!("- {} {}\n", if c.ok { "✅" } else { "⚠️" }, c.text));
    }
    if res.checks.is_empty() {
        s.push_str("- (no checks applicable)\n");
    }
    if !res.warnings.is_empty() {
        s.push_str("\n## Warnings\n");
        for w in &res.warnings {
            s.push_str(&format!("- {w}\n"));
        }
    }
    s.push_str("\n## Relationships\n");
    for r in &res.relationships {
        s.push_str(&format!("- {r}\n"));
    }
    if res.relationships.is_empty() {
        s.push_str("- none detected\n");
    }
    s.push_str("\n## Output tables\n");
    for t in &res.tables {
        s.push_str(&format!(
            "\n### `{}` — {}, {} rows, {} columns{}\n\nFrom: {}\n\n",
            t.file_name,
            t.role,
            thousands(t.rows),
            t.profiles.len(),
            t.key.as_ref().map(|k| format!(", key `{k}`")).unwrap_or_default(),
            t.sheets.join(", ")
        ));
        s.push_str("| Column | Type | Blank | Distinct | Details |\n|---|---|---|---|---|\n");
        for p in &t.profiles {
            s.push_str(&format!("| {} | {} | {} | {} | {} |\n", p.name, p.type_label, thousands(p.blanks), thousands(p.distinct), p.description.replace('|', "/")));
        }
    }
    s.push_str("\n## What was cleaned (counts)\n");
    for (k, v) in &ctx.applied {
        s.push_str(&format!("- {k}: {}\n", thousands(*v)));
    }
    s.push_str("\n## Details\n");
    for n in &res.notes {
        s.push_str(&format!("- {n}\n"));
    }
    s.push_str(&format!(
        "\n## Files\n- `value_mappings.csv`: every label that was changed, with the rule used ({} mappings)\n- `rejected_values.csv`: values that could not be converted ({})\n- `DQ_Issues` column in each table: why a row was flagged or repaired ({} rows)\n",
        res.mappings.len(),
        res.rejected,
        res.flagged_rows
    ));
    if let Some(t) = res.tables.first() {
        s.push_str("\n## Load into Power BI\n1. Power BI Desktop → **Get Data → Parquet**.\n2. Paste the full path of each `.parquet` file, e.g. `");
        s.push_str(&res.out_dir.join(&t.file_name).display().to_string());
        s.push_str("`.\n3. Click **Load**, then create the relationships listed above in **Model view**.\n4. To refresh after re-running DataPrep, save to the same folder and click **Refresh** in Power BI.\n");
    }
    let _ = Role::Fact;
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pii() {
        assert!(looks_personal_name("Employee_Name"));
        assert!(looks_personal_name("Email"));
        assert!(looks_personal_name("Name"));
        assert!(looks_personal_name("SalesRep"));
        assert!(looks_personal_name("Sales_Rep"));
        assert!(looks_personal_name("CustomerName"));
        assert!(looks_personal_name("Salary"));
        assert!(!looks_personal_name("Product_Name"));
        assert!(!looks_personal_name("Customer_Type"));
        assert!(!looks_personal_name("CustomerID"));
        assert!(!looks_personal_name("Department"));
        assert!(!looks_personal_name("Region"));
        assert!(!looks_personal_values(&["2024-01-15", "2023-12-01"]));
        assert!(looks_personal_name("Approved_By"));
        assert!(looks_personal_name("Assigned_To"));
        assert!(looks_personal_name("Store_Head"));
        assert!(looks_like_people(&["Liza Flores", "Ramon Torres"]));
        assert!(looks_like_people(&["Santos, Maria", "Joy Mendoza", "Kevin Ramos"]));
        assert!(!looks_like_people(&["Office Supplies", "North America", "Closed Won"]));
        assert!(looks_personal_values(&["+63 912 345 6789", "0917-123-4567"]));
    }
}

/// Before/after numbers, shared by the report, the app and the Excel Summary sheet.
pub(crate) struct BeforeAfter {
    pub tables: Vec<Vec<String>>,
    pub columns: Vec<Vec<String>>,
    pub modified: usize,
    pub removed: usize,
    pub quarantined: usize,
    pub flagged: usize,
}

pub(crate) fn before_after(tables: &[Table], ctx: &Ctx) -> BeforeAfter {
    let mut out = Vec::new();
    let mut cols = Vec::new();
    let (mut tot_in, mut tot_rm, mut tot_out, mut tot_mod, mut tot_flag) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut tot_q = 0usize;
    for t in tables {
        let n = t.rows();
        let flagged = t.issues.iter().filter(|i| i.iter().any(|s| crate::severity(s) != crate::Severity::Repair)).count();
        if t.role == crate::Role::Quarantine {
            continue;
        }
        if t.role == crate::Role::Report {
            out.push(vec![t.name.clone(), String::new(), String::new(), String::new(), n.to_string(), String::new(), flagged.to_string(), format!("report sheet unpivoted to {n} long rows (for cross-checking)")]);
            continue;
        }
        let qname = format!("{}_quarantine", t.name);
        let quarantined = tables.iter().find(|q| q.name == qname).map(|q| q.rows()).unwrap_or(0);
        let rows_in: usize = ctx.rows_in.iter().filter(|(s, _)| t.sheets.contains(s)).map(|x| x.1).sum();
        let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
        for r in ctx.removed.iter().filter(|r| t.sheets.contains(&r.0) || r.0 == t.name) {
            let key = r.2.split(" of ").next().unwrap_or(&r.2).split(" as ").next().unwrap_or(&r.2).to_string();
            *reasons.entry(key).or_default() += 1;
        }
        let removed: usize = reasons.values().sum();
        let mut modified: HashSet<&str> = ctx.changes.iter().filter(|c| c.table == t.name).map(|c| c.origin.as_str()).collect();
        for (i, iss) in t.issues.iter().enumerate() {
            if iss.iter().any(|s| crate::severity(s) == crate::Severity::Repair) {
                modified.insert(t.origin[i].as_str());
            }
        }
        let notes = reasons.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("; ");
        let notes = match (notes.is_empty(), quarantined) {
            (true, 0) => "nothing removed or quarantined".to_string(),
            (true, q) => format!("{q} row(s) in {qname}"),
            (false, 0) => format!("removed — {notes}"),
            (false, q) => format!("removed — {notes}; {q} row(s) in {qname}"),
        };
        out.push(vec![t.name.clone(), rows_in.to_string(), removed.to_string(), quarantined.to_string(), n.to_string(), modified.len().to_string(), flagged.to_string(), notes]);
        tot_q += quarantined;
        tot_in += rows_in;
        tot_rm += removed;
        tot_out += n;
        tot_mod += modified.len();
        tot_flag += flagged;
        for c in &t.columns {
            let after_filled = c.data.nonnull();
            let after_distinct = (0..n).filter(|&i| !c.data.is_null(i)).map(|i| c.data.display(i)).collect::<HashSet<_>>().len();
            let (bf, bd) = t.before.get(&c.name).map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or(("new column".into(), "new column".into()));
            let changed = ctx.changes.iter().filter(|x| x.table == t.name && x.column == c.name).count();
            let flagged_c = t
                .issues
                .iter()
                .filter(|iss| iss.iter().any(|s| crate::severity(s) != crate::Severity::Repair && s.split(':').next().map(|k| k.ends_with(&format!(" {}", c.name))).unwrap_or(false)))
                .count();
            cols.push(vec![t.name.clone(), c.name.clone(), c.data.type_label().to_string(), bf, after_filled.to_string(), bd, after_distinct.to_string(), changed.to_string(), flagged_c.to_string()]);
        }
    }
    out.push(vec!["ALL DATA TABLES".into(), tot_in.to_string(), tot_rm.to_string(), tot_q.to_string(), tot_out.to_string(), tot_mod.to_string(), tot_flag.to_string(), format!("{} value(s) could not be converted (rejected_values.csv)", ctx.rejected.len())]);
    BeforeAfter { tables: out, columns: cols, modified: tot_mod, removed: tot_rm, quarantined: tot_q, flagged: tot_flag }
}

pub(crate) fn before_after_md(ba: &BeforeAfter) -> String {
    let mut s = String::from("\n## Before and after\n\n");
    s.push_str(&format!(
        "**{} row(s) modified · {} row(s) removed · {} row(s) flagged.** Every removed row is in `removed_rows.csv` (with its values) and every changed cell in `changes.csv` (old and new value).\n\n",
        thousands(ba.modified),
        thousands(ba.removed),
        thousands(ba.flagged)
    ));
    s.push_str("| Table | Rows in | Removed | Rows out | Rows modified | Rows flagged | Notes |\n|---|---|---|---|---|---|---|\n");
    for r in &ba.tables {
        s.push_str(&format!("| {} |\n", r.join(" | ")));
    }
    s.push_str("\n| Table | Column | Type after | Filled before | Filled after | Distinct before | Distinct after | Cells changed | Rows flagged |\n|---|---|---|---|---|---|---|---|---|\n");
    for r in &ba.columns {
        s.push_str(&format!("| {} |\n", r.join(" | ")));
    }
    s
}
