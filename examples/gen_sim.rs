//! Simulation generator: 12 messy multi-sheet workbooks across departments,
//! each with a ground-truth file. Pivot/report sheets are computed from the
//! CLEAN data so DataPrep's reconciliation can score itself.
//!
//! cargo run --release --example gen_sim -- <out_dir>
use chrono::{Datelike, Duration, NaiveDate};
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook, Worksheet};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

// ---------------------------------------------------------------- helpers

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn f(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn chance(&mut self, p: f64) -> bool {
        self.f() < p
    }
    fn int(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % ((hi - lo + 1) as u64)) as i64
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[(self.next() % v.len() as u64) as usize]
    }
    fn money(&mut self, lo: f64, hi: f64) -> f64 {
        r2(lo + self.f() * (hi - lo))
    }
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

#[derive(Clone, Debug)]
enum V {
    S(String),
    N(f64),
    D(NaiveDate),
    E,
}
fn s(x: impl Into<String>) -> V {
    V::S(x.into())
}

fn put(ws: &mut Worksheet, r: u32, c: u16, v: &V, df: &Format) -> Res {
    match v {
        V::S(x) if !x.is_empty() => {
            ws.write_string(r, c, x)?;
        }
        V::N(n) => {
            ws.write_number(r, c, *n)?;
        }
        V::D(d) => {
            let e = ExcelDateTime::from_ymd(d.year() as u16, d.month() as u8, d.day() as u8)?;
            ws.write_datetime_with_format(r, c, &e, df)?;
        }
        _ => {}
    }
    Ok(())
}

fn row(ws: &mut Worksheet, r: u32, vals: &[V], df: &Format) -> Res {
    for (c, v) in vals.iter().enumerate() {
        put(ws, r, c as u16, v, df)?;
    }
    Ok(())
}

fn header(ws: &mut Worksheet, r: u32, h: &[&str]) -> Res {
    for (c, x) in h.iter().enumerate() {
        ws.write_string(r, c as u16, *x)?;
    }
    Ok(())
}

fn thousands(v: f64, sep: char, dec: char) -> String {
    let neg = v < 0.0;
    let s = format!("{:.2}", v.abs());
    let (int, frac) = s.split_once('.').unwrap();
    let mut out = String::new();
    for (k, ch) in int.chars().enumerate() {
        if k > 0 && (int.len() - k) % 3 == 0 {
            out.push(sep);
        }
        out.push(ch);
    }
    format!("{}{out}{dec}{frac}", if neg { "-" } else { "" })
}

#[derive(Clone, Copy)]
enum Money {
    Us,
    Eu,
    Ph,
}

/// A messy rendering of an amount (p = chance of being text).
fn money_v(rng: &mut Rng, v: f64, style: Money, p: f64) -> V {
    if !rng.chance(p) {
        return V::N(v);
    }
    let us = thousands(v.abs(), ',', '.');
    let eu = thousands(v.abs(), '.', ',');
    let txt = match style {
        Money::Us => match rng.int(0, 4) {
            0 => format!("${us}"),
            1 => format!("USD {:.2}", v.abs()),
            2 => us.clone(),
            3 => format!("{:.2} USD", v.abs()),
            _ => format!("${us}"),
        },
        Money::Eu => match rng.int(0, 3) {
            0 => eu.clone(),
            1 => format!("{:.2}", v.abs()).replace('.', ","),
            2 => format!("€{eu}"),
            _ => format!("{eu} EUR"),
        },
        Money::Ph => match rng.int(0, 2) {
            0 => format!("₱{us}"),
            1 => format!("PHP {us}"),
            _ => us.clone(),
        },
    };
    if v < 0.0 {
        if matches!(style, Money::Eu) { s(format!("-{txt}")) } else { s(format!("({txt})")) }
    } else {
        s(txt)
    }
}

fn date_v(rng: &mut Rng, d: NaiveDate, fmts: &[&str], p: f64) -> V {
    if rng.chance(p) {
        { let f: &str = *rng.pick(fmts); s(d.format(f).to_string()) }
    } else {
        V::D(d)
    }
}

/// clean label most of the time, else a listed variant or a case/space mess.
fn label(rng: &mut Rng, clean: &str, alts: &[&str], p: f64) -> String {
    if !rng.chance(p) {
        return clean.to_string();
    }
    if !alts.is_empty() && rng.chance(0.6) {
        return rng.pick(alts).to_string();
    }
    match rng.int(0, 3) {
        0 => clean.to_lowercase(),
        1 => clean.to_uppercase(),
        2 => format!("{clean} "),
        _ => format!(" {clean}"),
    }
}

fn labelp(rng: &mut Rng, choices: &[&str], alts: &[&str], p: f64) -> String {
    let c = *rng.pick(choices);
    label(rng, c, alts, p)
}

fn personp(rng: &mut Rng, choices: &[&str], p: f64) -> V {
    let c = *rng.pick(choices);
    person_v(rng, c, p)
}

fn blank(rng: &mut Rng) -> V {
    s(*rng.pick(&["N/A", "-", "null", "", "n/a", "#N/A"]))
}

fn swap_name(n: &str) -> String {
    match n.split_once(' ') {
        Some((f, l)) => format!("{l}, {f}"),
        None => n.to_string(),
    }
}

fn person_v(rng: &mut Rng, n: &str, p: f64) -> V {
    if !rng.chance(p) {
        return s(n);
    }
    match rng.int(0, 2) {
        0 => s(swap_name(n)),
        1 => s(n.to_lowercase()),
        _ => s(n.replace(' ', "  ")),
    }
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

struct Truth(Vec<String>);
impl Truth {
    fn add(&mut self, s: impl Into<String>) {
        self.0.push(format!("- {}", s.into()));
    }
}

struct Ctx {
    root: PathBuf,
    df: Format,
}

fn save(ctx: &Ctx, dept: &str, name: &str, mut wb: Workbook, truth: Truth, issues: &[&str]) -> Res {
    let dir = ctx.root.join("input").join(dept);
    std::fs::create_dir_all(&dir)?;
    wb.save(dir.join(format!("{name}.xlsx")))?;
    let tdir = ctx.root.join("truth");
    std::fs::create_dir_all(&tdir)?;
    let mut t = format!("# {name}.xlsx ({dept})\n\n## Injected problems\n");
    for i in issues {
        t.push_str(&format!("- {i}\n"));
    }
    t.push_str("\n## Expected after cleaning\n");
    t.push_str(&truth.0.join("\n"));
    t.push('\n');
    std::fs::write(tdir.join(format!("{name}.md")), t)?;
    println!("wrote {dept}/{name}.xlsx");
    Ok(())
}

/// A wide pivot: label columns, one column per period, optional Total column/row.
#[allow(clippy::too_many_arguments)]
fn pivot_sheet(
    wb: &mut Workbook,
    name: &str,
    title: &str,
    label_names: &[&str],
    periods: &[String],
    data: &BTreeMap<Vec<String>, BTreeMap<usize, f64>>,
    group_subtotals: bool,
    rng: &mut Rng,
    df: &Format,
) -> Res {
    let ws = wb.add_worksheet();
    ws.set_name(name)?;
    ws.write_string(0, 0, title)?;
    let mut h: Vec<String> = label_names.iter().map(|x| x.to_string()).collect();
    h.extend(periods.iter().cloned());
    h.push("Grand Total".into());
    for (c, x) in h.iter().enumerate() {
        ws.write_string(2, c as u16, x)?;
    }
    let mut r = 3u32;
    let mut last_group: Option<String> = None;
    let mut group_sum: BTreeMap<usize, f64> = BTreeMap::new();
    let flush = |ws: &mut Worksheet, r: &mut u32, g: &str, sums: &BTreeMap<usize, f64>| -> Res {
        ws.write_string(*r, 0, &format!("{g} Total"))?;
        for (p, v) in sums {
            ws.write_number(*r, (label_names.len() + p) as u16, r2(*v))?;
        }
        *r += 2;
        Ok(())
    };
    for (labels, vals) in data {
        if group_subtotals {
            if let Some(g) = &last_group {
                if g != &labels[0] {
                    flush(ws, &mut r, g, &group_sum)?;
                    group_sum.clear();
                }
            }
        }
        for (c, l) in labels.iter().enumerate() {
            // blank-filled group labels in hierarchical pivots
            let show = !(group_subtotals && c == 0 && last_group.as_deref() == Some(l.as_str()) && labels.len() > 1);
            if show {
                ws.write_string(r, c as u16, l)?;
            }
        }
        let mut tot = 0.0;
        for p in 0..periods.len() {
            let v = r2(*vals.get(&p).unwrap_or(&0.0));
            tot += v;
            *group_sum.entry(p).or_default() += v;
            let cell = if rng.chance(0.08) { s(format!("${}", thousands(v, ',', '.'))) } else { V::N(v) };
            put(ws, r, (label_names.len() + p) as u16, &cell, df)?;
        }
        ws.write_number(r, (label_names.len() + periods.len()) as u16, r2(tot))?;
        last_group = Some(labels[0].clone());
        r += 1;
    }
    if group_subtotals {
        if let Some(g) = &last_group {
            flush(ws, &mut r, g, &group_sum)?;
        }
    }
    ws.write_string(r, 0, "Grand Total")?;
    Ok(())
}

// ---------------------------------------------------------------- reference data

const REGIONS: [&str; 5] = ["Asia Pacific", "Europe", "North America", "Latin America", "Middle East & Africa"];
fn region_alts(r: &str) -> &'static [&'static str] {
    match r {
        "Asia Pacific" => &["APAC", "Asia-Pacific", "asia pacific"],
        "Europe" => &["EU", "Europe.", "EUROPE"],
        "North America" => &["NA", "N. America", "north america"],
        "Latin America" => &["LATAM", "Lat Am"],
        _ => &["MEA", "Middle East and Africa"],
    }
}
const FIRST: [&str; 16] = ["Maria", "Jose", "Ana", "Mark", "Grace", "Paolo", "Liza", "Ramon", "Carla", "Miguel", "Jenny", "Rico", "Bea", "Kevin", "Joy", "Arnel"];
const LAST: [&str; 12] = ["Santos", "Reyes", "Cruz", "Bautista", "Garcia", "Mendoza", "Torres", "Flores", "Ramos", "Aquino", "Navarro", "Castillo"];
fn person(rng: &mut Rng) -> String {
    format!("{} {}", rng.pick(&FIRST), rng.pick(&LAST))
}

// ---------------------------------------------------------------- SALES 1

fn sales_register(ctx: &Ctx, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let df = &ctx.df;
    let cats = ["Laptops", "Monitors", "Accessories", "Networking", "Software", "Printers"];
    let cat_alts: BTreeMap<&str, &[&str]> = BTreeMap::from([
        ("Laptops", &["Laptop", "LAPTOPS"][..]),
        ("Monitors", &["Monitor", "Mon."][..]),
        ("Accessories", &["Accessory", "Acc."][..]),
        ("Networking", &["Network", "NW"][..]),
        ("Software", &["SW", "Softwares"][..]),
        ("Printers", &["Printer"][..]),
    ]);
    let products: Vec<(String, String, &str, f64)> = (0..36)
        .map(|i| {
            let c = cats[i % cats.len()];
            (format!("PRD-{:03}", i + 1), format!("{} Model {}", c.trim_end_matches('s'), 100 + i * 7), c, rng.money(15.0, 1800.0))
        })
        .collect();
    let reps = ["Maria Santos", "Jose Reyes", "Ana Cruz", "Mark Bautista", "Grace Garcia"];
    let customers: Vec<String> = (0..60).map(|i| format!("{} {}", ["Bluewave", "Northstar", "Peak", "Summit", "Harbor", "Golden", "Prime", "Atlas", "Vertex", "Pioneer"][i % 10], ["Trading", "Corp.", "Holdings", "Retail", "Solutions", "Inc."][i % 6])).collect();

    let mut truth_rows = 0;
    let mut total = 0.0;
    let mut pivot: BTreeMap<Vec<String>, BTreeMap<usize, f64>> = BTreeMap::new();
    let mut first_rows: Vec<Vec<V>> = Vec::new();
    let mut truth_reg: Vec<Vec<String>> = Vec::new();
    for (mi, mname) in ["Jan", "Feb", "Mar"].iter().enumerate() {
        let ws = wb.add_worksheet();
        ws.set_name(&format!("{mname}_2025"))?;
        ws.write_string(0, 0, &format!("ACME Distribution - Sales Register ({mname} 2025)"))?;
        ws.write_string(1, 0, "Prepared by: Finance Ops | Amounts in USD")?;
        header(ws, 3, &["Invoice No", "Date", "Customer", "Region", "Product Code", "Category", "Qty", "Unit Price", "Disc %", "Net Amount", "Sales Person"])?;
        let mut r = 4;
        let (mut sq, mut sa) = (0.0, 0.0);
        for k in 0..400 {
            let d = date(2025, mi as u32 + 1, rng.int(1, 28) as u32);
            let p = rng.pick(&products).clone();
            let qty = rng.int(1, 12) as f64;
            let disc = *rng.pick(&[0.0, 0.0, 0.05, 0.1, 0.15]);
            let net = r2(qty * p.3 * (1.0 - disc));
            let region = *rng.pick(&REGIONS);
            truth_rows += 1;
            total += net;
            *pivot.entry(vec![region.to_string()]).or_default().entry(mi).or_default() += net;
            sq += qty;
            sa += net;
            let disc_v = match rng.int(0, 5) {
                0 => s(format!("{}%", disc * 100.0)),
                1 => V::N(disc * 100.0),
                _ => V::N(disc),
            };
            let vals = vec![
                s(format!("INV-{}{:04}", mi + 1, k)),
                date_v(rng, d, &["%m/%d/%Y", "%B %d, %Y", "%Y-%m-%d"], 0.3),
                s(label(rng, rng_pick_static(&customers, k).as_str(), &[], 0.08)),
                s(label(rng, region, region_alts(region), 0.15)),
                s(if rng.chance(0.08) { p.0.to_lowercase() } else { p.0.clone() }),
                if rng.chance(0.04) { V::E } else { s(label(rng, p.2, cat_alts[p.2], 0.12)) },
                if rng.chance(0.02) { s("N/A") } else { V::N(qty) },
                money_v(rng, p.3, Money::Us, 0.1),
                disc_v,
                money_v(rng, net, Money::Us, 0.15),
                person_v(rng, *rng_pick_static(&reps, k * 7 + mi), 0.1),
            ];
            truth_reg.push(vec![format!("INV-{}{:04}", mi + 1, k), region.to_string(), p.2.to_string(), rng_pick_static(&reps, k * 7 + mi).to_string(), format!("{qty}"), format!("{net:.2}")]);
            if k < 3 && mi == 0 {
                first_rows.push(vals.clone());
            }
            if rng.chance(0.01) {
                r += 1; // blank row
            }
            row(ws, r, &vals, df)?;
            r += 1;
        }
        if mi == 2 {
            // duplicates: January invoices pasted again into March
            for v in &first_rows {
                row(ws, r, v, df)?;
                r += 1;
            }
        }
        ws.write_string(r + 1, 0, "TOTAL")?;
        ws.write_number(r + 1, 6, sq)?;
        ws.write_number(r + 1, 9, r2(sa))?;
    }
    {
        let ws = wb.add_worksheet();
        ws.set_name("Products")?;
        header(ws, 0, &["Product Code", "Product Name", "Category", "List Price"])?;
        for (i, p) in products.iter().enumerate() {
            row(ws, i as u32 + 1, &[s(&p.0), s(&p.1), s(p.2), V::N(p.3)], df)?;
        }
    }
    let periods: Vec<String> = ["Jan-2025", "Feb-2025", "Mar-2025"].iter().map(|x| x.to_string()).collect();
    pivot_sheet(&mut wb, "Summary", "Net Sales by Region - Q1 2025", &["Region"], &periods, &pivot, false, rng, df)?;
    save_rows(ctx, "sales_register_q1_2025", &["Invoice_No", "Region", "Category", "Sales_Person", "Qty", "Net_Amount"], &truth_reg)?;
    let mut t = Truth(vec![]);
    t.add(format!("One fact table (Jan+Feb+Mar stacked): {truth_rows} rows (3 duplicated invoices removed)"));
    t.add("Products is a dimension (Product_Code key); Summary is a report and reconciles at 100%");
    t.add("Region: 5 values; Category: 6 values; Sales_Person: 5 values; Product_Code: 36 values");
    t.add(format!("Net_Amount total: {:.2}", total));
    t.add("Disc_Pct between 0 and 0.15");
    save(ctx, "sales", "sales_register_q1_2025", wb, t, &[
        "3 monthly sheets with 2 title rows, blank rows and a TOTAL row each",
        "Region abbreviations (APAC, EU, NA, LATAM, MEA) and case/space variants",
        "Category plurals/abbreviations (Laptop, Mon., Acc., NW, SW, Softwares) and 4% blanks",
        "Product codes in lower case; Qty 'N/A'; dates as text in 3 formats",
        "Unit price / net amount as text ($1,234.50, USD 1234.50, 1234.50 USD)",
        "Disc % written as 0.10, 10 and '10%'",
        "Sales person as 'Last, First', lower case, double spaces",
        "3 January invoices pasted again at the end of March",
    ])
}

fn save_rows(ctx: &Ctx, name: &str, header: &[&str], rows: &[Vec<String>]) -> Res {
    let tdir = ctx.root.join("truth");
    std::fs::create_dir_all(&tdir)?;
    let esc = |s: &String| if s.contains([',', '"']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.clone() };
    let mut out = header.join(",") + "\n";
    for r in rows {
        out.push_str(&r.iter().map(esc).collect::<Vec<_>>().join(","));
        out.push('\n');
    }
    std::fs::write(tdir.join(format!("{name}_rows.csv")), out)?;
    Ok(())
}

fn rng_pick_static<T>(v: &[T], k: usize) -> &T {
    &v[k % v.len()]
}

// ---------------------------------------------------------------- SALES 2

fn sales_pipeline(ctx: &Ctx, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let df = &ctx.df;
    {
        let ws = wb.add_worksheet();
        ws.set_name("README")?;
        ws.write_string(0, 0, "CRM export - opportunities pipeline")?;
        ws.write_string(2, 0, "Source")?;
        ws.write_string(2, 1, "Exported from the CRM on 2025-07-01 by the sales operations team, not reviewed")?;
        ws.write_string(3, 0, "Note")?;
        ws.write_string(3, 1, "Amounts are in Philippine pesos; probability is the rep's own estimate")?;
    }
    let industries = ["Retail", "Manufacturing", "Healthcare", "Education", "Government", "BPO"];
    let owners = ["Carla Ramos", "Miguel Aquino", "Jenny Navarro", "Rico Castillo"];
    let accounts: Vec<(String, String, &str, &str)> = (0..80)
        .map(|i| (format!("ACC{:04}", 1001 + i), format!("{} {}", ["Luzon", "Visayas", "Mindanao", "Metro", "Pacific", "Island"][i % 6], ["Foods", "Hospital", "College", "Steel", "Mart", "Logistics", "Outsourcing", "LGU"][i % 8]), industries[i % 6], owners[i % 4]))
        .collect();
    {
        let ws = wb.add_worksheet();
        ws.set_name("Accounts")?;
        header(ws, 0, &["Account ID", "Account Name", "Industry", "Account Owner"])?;
        for (i, a) in accounts.iter().enumerate() {
            row(ws, i as u32 + 1, &[s(&a.0), s(&a.1), s(a.2), s(a.3)], df)?;
        }
    }
    let stages = ["Prospecting", "Qualification", "Proposal", "Negotiation", "Closed Won", "Closed Lost"];
    let stage_alts: BTreeMap<&str, &[&str]> = BTreeMap::from([
        ("Prospecting", &["Prospect"][..]),
        ("Qualification", &["Qualified", "Qual."][..]),
        ("Proposal", &["Proposal Sent"][..]),
        ("Negotiation", &["Negotiating", "Nego"][..]),
        ("Closed Won", &["Won", "closed-won", "Closed - Won"][..]),
        ("Closed Lost", &["Lost", "closed-lost"][..]),
    ]);
    let sources = ["Website", "Referral", "Trade Show", "Cold Call", "Partner"];
    let ws = wb.add_worksheet();
    ws.set_name("Opportunities")?;
    header(ws, 0, &["Opp ID", "Account ID", "Opportunity", "Stage", "Amount (PHP)", "Probability", "Created", "Expected Close", "Owner", "Lead Source"])?;
    let mut won = 0.0;
    let mut truth_pipe: Vec<Vec<String>> = Vec::new();
    let mut orphans = 0;
    for k in 0..500u32 {
        let a = rng.pick(&accounts).clone();
        let st = *rng.pick(&stages);
        let amt = r2((rng.int(50, 5000) * 1000) as f64);
        if st == "Closed Won" {
            won += amt;
        }
        let prob = match st { "Closed Won" => 1.0, "Closed Lost" => 0.0, _ => *rng.pick(&[0.1, 0.25, 0.5, 0.75, 0.9]) };
        let created = date(2025, 1, 1) + Duration::days(rng.int(0, 150));
        let close = created + Duration::days(rng.int(-10, 120)); // some close before created
        let acc = if rng.chance(0.03) { orphans += 1; format!("ACC{:04}", 1900 + k) } else { a.0.clone() };
        row(ws, k + 1, &[
            s(format!("OPP-{:05}", 20000 + k)),
            s(acc),
            s(format!("{} - {}", a.1, ["Renewal", "New Deployment", "Expansion", "Pilot"][(k % 4) as usize])),
            s(label(rng, st, stage_alts[st], 0.18)),
            money_v(rng, amt, Money::Ph, 0.5),
            match rng.int(0, 3) { 0 => s(format!("{}%", prob * 100.0)), 1 => V::N(prob * 100.0), _ => V::N(prob) },
            V::D(created),
            date_v(rng, close, &["%d/%m/%Y"], 0.6),
            person_v(rng, a.3, 0.1),
            { let src = *rng.pick(&sources); truth_pipe.push(vec![format!("OPP-{:05}", 20000 + k), st.to_string(), src.to_string(), a.3.to_string(), format!("{amt:.2}")]); s(label(rng, src, match src { "Website" => &["web"][..], "Trade Show" => &["Tradeshow"][..], "Referral" => &["referal"][..], _ => &[][..] }, 0.15)) },
        ], df)?;
    }
    save_rows(ctx, "sales_pipeline_crm", &["Opp_ID", "Stage", "Lead_Source", "Owner", "Amount_PHP"], &truth_pipe)?;
    let mut t = Truth(vec![]);
    t.add("Opportunities is the fact (500 rows, key Opp_ID); Accounts a dimension (Account_ID); README skipped");
    t.add("Stage: 6 values; Lead_Source: 5 values; Owner: 4 values");
    t.add(format!("Closed Won amount total: {won:.2} PHP"));
    t.add("Probability between 0 and 1");
    t.add(format!("{orphans} opportunities reference an Account ID not in Accounts"));
    t.add("Expected_Close day-first text dates (dd/mm/yyyy) read correctly");
    t.add("Some Expected_Close dates are before Created (should be flagged)");
    save(ctx, "sales", "sales_pipeline_crm", wb, t, &[
        "README sheet",
        "Stage variants: Won, closed-won, Closed - Won, Qual., Nego, Prospect",
        "Amounts in pesos as ₱1,250,000.00 / PHP 1,250,000.00 / plain numbers",
        "Probability as 0.75, 75 and '75%'",
        "Expected close as dd/mm/yyyy text (day-first) mixed with Excel dates",
        "Some close dates before the created date",
        "Lead source typos (referal, Tradeshow, web)",
        "3% orphan Account IDs",
    ])
}

// ---------------------------------------------------------------- SALES 3 (European formats)

fn sales_stores(ctx: &Ctx, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let df = &ctx.df;
    let stores: Vec<(String, &str, &str, &str)> = vec![
        ("ST-01".into(), "Berlin Mitte", "Germany", "North"),
        ("ST-02".into(), "Hamburg Hafen", "Germany", "North"),
        ("ST-03".into(), "Madrid Centro", "Spain", "South"),
        ("ST-04".into(), "Barcelona Diagonal", "Spain", "South"),
        ("ST-05".into(), "Milano Duomo", "Italy", "South"),
        ("ST-06".into(), "Paris Opera", "France", "West"),
        ("ST-07".into(), "Lyon Part-Dieu", "France", "West"),
    ];
    let country_alts = |c: &str| -> &'static [&'static str] {
        match c { "Germany" => &["Deutschland", "DE"], "Spain" => &["España", "Espana"], "Italy" => &["Italia"], _ => &["FR"] }
    };
    let ws = wb.add_worksheet();
    ws.set_name("Weekly_Sales")?;
    header(ws, 0, &["Store", "Week Start", "Country", "Revenue (EUR)", "Transactions", "Avg Basket"])?;
    let mut r = 1;
    let mut pivot: BTreeMap<Vec<String>, BTreeMap<usize, f64>> = BTreeMap::new();
    let mut total = 0.0;
    let mut w = date(2025, 1, 6);
    while w.year() == 2025 && w.month() <= 6 {
        for st in &stores {
            let rev = rng.money(8000.0, 60000.0);
            let tx = rng.int(300, 2500) as f64;
            total += rev;
            *pivot.entry(vec![st.3.to_string(), st.1.to_string()]).or_default().entry(w.month0() as usize).or_default() += rev;
            row(ws, r, &[
                s(st.1),
                s(w.format("%d.%m.%Y").to_string()),
                s(label(rng, st.2, country_alts(st.2), 0.2)),
                money_v(rng, rev, Money::Eu, 0.85),
                V::N(tx),
                s(thousands(rev / tx, '.', ',')),
            ], df)?;
            r += 1;
        }
        w += Duration::days(7);
    }
    {
        let ws = wb.add_worksheet();
        ws.set_name("Stores")?;
        header(ws, 0, &["Store ID", "Store", "Country", "Area", "Store Manager"])?;
        for (i, st) in stores.iter().enumerate() {
            row(ws, i as u32 + 1, &[s(&st.0), s(st.1), s(st.2), s(st.3), s(person(rng))], df)?;
        }
    }
    // report with "Jan-25" style headers and area subtotals
    let periods: Vec<String> = (0..6).map(|m| format!("{}-25", MONTHS[m])).collect();
    pivot_sheet(&mut wb, "Store_Report", "Revenue by Area and Store, H1 2025 (EUR)", &["Area", "Store"], &periods, &pivot, true, rng, df)?;
    let mut t = Truth(vec![]);
    t.add(format!("Weekly_Sales: {} rows; Revenue_EUR total {:.2}", r - 1, total));
    t.add("Week_Start read as dates from dd.mm.yyyy text");
    t.add("Revenue 1.234,56 / 1234,56 / €1.234,56 / 1.234,56 EUR all numeric");
    t.add("Country: 4 values");
    t.add("Store_Report recognised as a report (headers Jan-25 … Jun-25) and reconciles with Weekly_Sales by Store per month");
    save(ctx, "sales", "sales_store_report_eu", wb, t, &[
        "European number format (1.234,56) and dd.mm.yyyy dates, all as text",
        "Country in local languages (Deutschland, España, Italia) and codes (DE, FR)",
        "Avg Basket as text with decimal comma",
        "Report sheet with two-digit-year month headers (Jan-25) and area subtotal rows",
        "Store column in the fact holds store names, the master's key is Store ID",
    ])
}

// ---------------------------------------------------------------- HR 1

fn hr_master(ctx: &Ctx, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let df = &ctx.df;
    let depts = ["Human Resources", "Information Technology", "Finance", "Operations", "Sales"];
    let dept_alts: BTreeMap<&str, &[&str]> = BTreeMap::from([
        ("Human Resources", &["HR", "H.R."][..]),
        ("Information Technology", &["IT", "I.T."][..]),
        ("Finance", &["Fin.", "FINANCE"][..]),
        ("Operations", &["Ops", "Operation"][..]),
        ("Sales", &["sales", "Sales Dept"][..]),
    ]);
    let titles = ["Associate", "Senior Associate", "Supervisor", "Manager", "Director"];
    let ws = wb.add_worksheet();
    ws.set_name("Employees")?;
    ws.write_string(0, 0, "Employee Masterlist as of June 30, 2025 - CONFIDENTIAL")?;
    header(ws, 2, &["Emp ID", "Full Name", "Department", "Job Title", "Hire Date", "Birth Date", "Monthly Salary", "Status", "Email", "Mobile No.", "Manager ID"])?;
    let mut active = 0;
    let mut payroll = 0.0;
    let mut truth_emp: Vec<Vec<String>> = Vec::new();
    for k in 0..320u32 {
        let name = person(rng);
        let d = *rng.pick(&depts);
        let st = *rng.pick(&["Active", "Active", "Active", "Active", "Resigned", "Terminated", "On Leave"]);
        let sal = (rng.int(18, 180) * 1000) as f64;
        if st == "Active" {
            active += 1;
            payroll += sal;
        }
        let hire = date(2012, 1, 1) + Duration::days(rng.int(0, 4900));
        let birth = date(1965, 1, 1) + Duration::days(rng.int(0, 13000));
        let id = format!("E{:04}", k + 1);
        truth_emp.push(vec![id.clone(), d.to_string(), st.to_string(), format!("{sal}")]);
        row(ws, k + 3, &[
            s(if rng.chance(0.05) { id.to_lowercase() } else { id }),
            person_v(rng, &name, 0.08),
            s(label(rng, d, dept_alts[d], 0.25)),
            s(labelp(rng, &titles, &[], 0.1)),
            date_v(rng, hire, &["%m/%d/%Y", "%d-%b-%Y", "%B %d, %Y"], 0.35),
            date_v(rng, birth, &["%m/%d/%Y"], 0.3),
            money_v(rng, sal, Money::Ph, 0.4),
            s(label(rng, st, match st { "Active" => &["A", "active"][..], "Resigned" => &["Resigned "][..], _ => &[][..] }, 0.12)),
            s(format!("{}.{}@acme.ph", name.split(' ').next().unwrap().to_lowercase(), name.split(' ').nth(1).unwrap().to_lowercase())),
            s(format!("09{}", rng.int(100000000, 999999999))),
            if k < 10 { V::E } else { s(format!("E{:04}", rng.int(1, 10))) },
        ], df)?;
    }
    {
        let ws = wb.add_worksheet();
        ws.set_name("Departments")?;
        header(ws, 0, &["Dept Code", "Department", "Cost Center", "Head"])?;
        for (i, (c, d)) in ["HR", "IT", "FIN", "OPS", "SLS"].iter().zip(depts).enumerate() {
            row(ws, i as u32 + 1, &[s(*c), s(d), s(format!("CC-{}", 100 + i * 10)), s(person(rng))], df)?;
        }
    }
    {
        let ws = wb.add_worksheet();
        ws.set_name("Leave_Balances")?;
        header(ws, 0, &["Emp ID", "Leave Type", "Entitled", "Taken", "Remaining"])?;
        let mut r = 1;
        for k in 0..320u32 {
            for lt in ["Vacation", "Sick"] {
                let ent = if lt == "Vacation" { 15.0 } else { 10.0 };
                let taken = rng.int(0, ent as i64) as f64;
                row(ws, r, &[s(format!("E{:04}", k + 1)), s(label(rng, lt, &["VL", "SL"], 0.2)), V::N(ent), V::N(taken), V::N(ent - taken)], df)?;
                r += 1;
            }
        }
    }
    save_rows(ctx, "hr_employee_master", &["Emp_ID", "Department", "Status", "Monthly_Salary"], &truth_emp)?;
    let mut t = Truth(vec![]);
    t.add("Employees: 320 rows, key Emp_ID (5% lower-case IDs unified)");
    t.add(format!("Department: 5 values (HR/H.R. → Human Resources, IT/I.T. → Information Technology, Fin., Ops…); Status: 4 values; {active} Active"));
    t.add(format!("Monthly_Salary numeric; total of Active employees {payroll:.2} PHP"));
    t.add("Full_Name, Email, Mobile_No, Birth_Date, Monthly_Salary must NOT appear in the prompt");
    t.add("Leave_Type: 2 values (VL → Vacation, SL → Sick)");
    save(ctx, "hr", "hr_employee_master", wb, t, &[
        "Title row marked CONFIDENTIAL",
        "Department as names, codes (HR, IT) and dotted codes (H.R., I.T.), Fin., Ops",
        "Status codes (A) and case variants",
        "Salaries as ₱45,000.00 / PHP 45,000.00 / numbers",
        "Hire dates in 3 text formats; birth dates (personal data)",
        "Email and mobile numbers (personal data)",
        "Leave types as VL / SL codes",
    ])
}

// ---------------------------------------------------------------- HR 2

fn hr_attendance(ctx: &Ctx, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let df = &ctx.df;
    let emps: Vec<(String, String, &str)> = (0..40).map(|k| (format!("E{:04}", k + 1), person(rng), *rng.pick(&["Operations", "Sales", "Finance", "Information Technology"]))).collect();
    let mut pivot: BTreeMap<Vec<String>, BTreeMap<usize, f64>> = BTreeMap::new();
    let mut rows_total = 0;
    let mut hours_total = 0.0;
    for (mi, m) in ["Jan", "Feb", "Mar"].iter().enumerate() {
        let ws = wb.add_worksheet();
        ws.set_name(&format!("Attendance_{m}"))?;
        header(ws, 0, &["Emp ID", "Employee", "Department", "Work Date", "Time In", "Time Out", "Hours Worked", "Status", "OT Hours"])?;
        let mut r = 1;
        for day in 1..=28 {
            let d = date(2025, mi as u32 + 1, day);
            if d.weekday().number_from_monday() > 5 {
                continue;
            }
            for e in &emps {
                let status = *rng.pick(&["Present", "Present", "Present", "Present", "Present", "Present", "Late", "Absent", "On Leave"]);
                let (tin, hours) = match status {
                    "Absent" | "On Leave" => (None, 0.0),
                    "Late" => (Some((9, rng.int(5, 50) as u32)), 7.5),
                    _ => (Some((8, rng.int(0, 10) as u32)), 8.0 + rng.int(0, 4) as f64 * 0.5),
                };
                rows_total += 1;
                hours_total += hours;
                *pivot.entry(vec![e.2.to_string()]).or_default().entry(mi).or_default() += hours;
                let hours_v = if hours == 0.0 { V::N(0.0) } else {
                    match rng.int(0, 5) {
                        0 => s(format!("{}:{:02}", hours.trunc(), ((hours.fract()) * 60.0) as u32)),
                        1 => s(format!("{} hrs", hours)),
                        _ => V::N(hours),
                    }
                };
                let status_v = s(label(rng, status, match status { "Present" => &["P"][..], "Absent" => &["A"][..], "Late" => &["L"][..], _ => &["OL", "Leave"][..] }, 0.2));
                row(ws, r, &[
                    s(&e.0),
                    s(&e.1),
                    s(e.2),
                    date_v(rng, d, &["%m/%d/%Y"], 0.2),
                    match tin { Some((h, m)) => s(if rng.chance(0.5) { format!("{h:02}:{m:02}") } else { format!("{h}:{m:02} AM") }), None => V::E },
                    match tin { Some(_) => s(format!("{}:{:02} PM", 5 + (hours as u32).saturating_sub(8), rng.int(0, 59))), None => V::E },
                    hours_v,
                    status_v,
                    if rng.chance(0.1) { s("-") } else { V::N((hours - 8.0).max(0.0)) },
                ], df)?;
                r += 1;
            }
        }
    }
    let periods: Vec<String> = ["Jan 2025", "Feb 2025", "Mar 2025"].iter().map(|x| x.to_string()).collect();
    pivot_sheet(&mut wb, "Hours_by_Dept", "Total Hours Worked by Department", &["Department"], &periods, &pivot, false, rng, df)?;
    let mut t = Truth(vec![]);
    t.add(format!("One stacked attendance table: {rows_total} rows"));
    t.add(format!("Hours_Worked numeric in hours (8:30 → 8.5, '8 hrs' → 8); total {hours_total:.1}"));
    t.add("Status: 4 values (P → Present, A → Absent, L → Late, OL/Leave → On Leave)");
    t.add("Hours_by_Dept reconciles with the attendance table by Department per month");
    save(ctx, "hr", "hr_attendance_q1_2025", wb, t, &[
        "3 monthly sheets with identical columns",
        "Hours worked as 8.5, '8:30' and '8 hrs'",
        "Time in as 08:05 and 8:05 AM; time out as 5:12 PM",
        "Status codes P / A / L / OL",
        "OT hours '-' for blanks",
        "Pivot of hours by department and month (headers 'Jan 2025')",
    ])
}

// ---------------------------------------------------------------- FINANCE 1

fn fin_ledger(ctx: &Ctx, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let df = &ctx.df;
    let coa = [
        ("0101", "Cash on Hand", "Asset"), ("0102", "Cash in Bank", "Asset"), ("0110", "Accounts Receivable", "Asset"),
        ("0150", "Inventory", "Asset"), ("0201", "Accounts Payable", "Liability"), ("0210", "Accrued Expenses", "Liability"),
        ("0301", "Share Capital", "Equity"), ("0401", "Sales Revenue", "Revenue"), ("0410", "Service Revenue", "Revenue"),
        ("0501", "Cost of Sales", "Expense"), ("0510", "Salaries Expense", "Expense"), ("0520", "Rent Expense", "Expense"),
        ("0530", "Utilities Expense", "Expense"), ("0540", "Depreciation Expense", "Expense"),
    ];
    {
        let ws = wb.add_worksheet();
        ws.set_name("Chart_of_Accounts")?;
        header(ws, 0, &["Account Code", "Account Name", "Account Type"])?;
        for (i, a) in coa.iter().enumerate() {
            row(ws, i as u32 + 1, &[s(a.0), s(a.1), s(a.2)], df)?;
        }
    }
    let ccs = ["Head Office", "Manila Branch", "Cebu Branch", "Davao Branch"];
    let ws = wb.add_worksheet();
    ws.set_name("GL_Entries")?;
    ws.write_string(0, 0, "General Ledger Detail - FY2025 H1")?;
    header(ws, 2, &["Journal No", "Line", "Posting Date", "Account Code", "Description", "Debit", "Credit", "Cost Center"])?;
    let mut r = 3;
    let (mut td, mut tc) = (0.0, 0.0);
    let mut lines = 0;
    for j in 0..400u32 {
        let d = date(2025, 1, 1) + Duration::days(rng.int(0, 180));
        let amt = rng.money(500.0, 250000.0);
        let (dr, cr) = (rng.pick(&coa).0, rng.pick(&coa).0);
        let cc = *rng.pick(&ccs);
        for (line, (acct, debit)) in [(dr, true), (cr, false)].iter().enumerate() {
            lines += 1;
            if *debit { td += amt } else { tc += amt }
            // some account codes typed as numbers (Excel drops the leading zero)
            let acct_v = if rng.chance(0.15) { V::N(acct.parse::<f64>().unwrap()) } else { s(*acct) };
            row(ws, r, &[
                s(format!("JV-{:05}", 10000 + j)),
                V::N(line as f64 + 1.0),
                date_v(rng, d, &["%Y-%m-%d", "%m/%d/%Y"], 0.25),
                acct_v,
                s(format!("{} {}", ["Payment", "Accrual", "Reclass", "Billing", "Adjustment"][(j % 5) as usize], j)),
                if *debit { money_v(rng, amt, Money::Ph, 0.3) } else { V::E },
                if *debit { V::E } else { money_v(rng, amt, Money::Ph, 0.3) },
                s(label(rng, cc, &["HO", "Mla Branch", "CEBU"], 0.15)),
            ], df)?;
            r += 1;
        }
    }
    let mut t = Truth(vec![]);
    t.add(format!("GL_Entries: {lines} rows; the key is Journal_No + Line (no single-column key)"));
    t.add(format!("Debit total = Credit total = {td:.2} / {tc:.2}"));
    t.add("Account_Code stays text with leading zeros; numeric codes like 101 must match '0101' in Chart_of_Accounts (no false orphans)");
    t.add("Cost_Center: 4 values (HO → Head Office, Mla Branch → Manila Branch)");
    save(ctx, "finance", "fin_general_ledger_h1", wb, t, &[
        "Title row above the header",
        "15% of account codes stored as numbers (0101 became 101)",
        "Debit/credit in separate columns, amounts as ₱/PHP text",
        "Cost centre abbreviations (HO, Mla Branch, CEBU)",
        "Journal No repeats on each line: no single-column key",
    ])
}

// ---------------------------------------------------------------- FINANCE 2

fn fin_budget(ctx: &Ctx, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let df = &ctx.df;
    let merge = Format::new();
    let depts = ["Sales", "Marketing", "Operations", "IT", "HR", "Finance", "Admin"];
    let ws = wb.add_worksheet();
    ws.set_name("BvA_2025")?;
    ws.write_string(0, 0, "Budget vs Actual - Operating Expenses 2025 (PHP '000)")?;
    ws.write_string(1, 0, "Variance = Actual - Budget")?;
    header(ws, 4, &["Department"])?;
    let mut tb = 0.0;
    let mut ta = 0.0;
    for m in 0..6u16 {
        let c = 1 + m * 3;
        ws.merge_range(3, c, 3, c + 2, &format!("{} 2025", MONTHS[m as usize]), &merge)?;
        ws.write_string(4, c, "Budget")?;
        ws.write_string(4, c + 1, "Actual")?;
        ws.write_string(4, c + 2, "Variance")?;
    }
    let mut sums = vec![0.0; 18];
    for (i, d) in depts.iter().enumerate() {
        let r = 5 + i as u32;
        ws.write_string(r, 0, *d)?;
        for m in 0..6usize {
            let b = (rng.int(200, 2000)) as f64;
            let a = r2(b * (0.8 + rng.f() * 0.4));
            tb += b;
            ta += a;
            let c = 1 + m as u16 * 3;
            ws.write_number(r, c, b)?;
            put(ws, r, c + 1, &if rng.chance(0.1) { s(thousands(a, ',', '.')) } else { V::N(a) }, df)?;
            put(ws, r, c + 2, &if a - b < 0.0 && rng.chance(0.5) { s(format!("({})", thousands((a - b).abs(), ',', '.'))) } else { V::N(r2(a - b)) }, df)?;
            sums[m * 3] += b;
            sums[m * 3 + 1] += a;
            sums[m * 3 + 2] += a - b;
        }
    }
    let tr = 5 + depts.len() as u32;
    ws.write_string(tr, 0, "Total Opex")?;
    for (k, v) in sums.iter().enumerate() {
        ws.write_number(tr, 1 + k as u16, r2(*v))?;
    }
    {
        let ws = wb.add_worksheet();
        ws.set_name("Notes")?;
        ws.write_string(0, 0, "Notes")?;
        ws.write_string(1, 0, "Budget approved by the board in November 2024; Q2 reforecast not yet reflected in these figures")?;
    }
    let mut t = Truth(vec![]);
    t.add("BvA_2025 detected as a report with a 2-row header: month (upper) × Budget/Actual/Variance (lower)");
    t.add("Long table: Department, Measure (Budget/Actual/Variance), Period (2025-01…2025-06), Value; 7 departments × 6 months × 3 = 126 rows");
    t.add(format!("Budget total {tb:.2}; Actual total {ta:.2}"));
    t.add("'Total Opex' row dropped; negative variances '(12.50)' read as negatives; Notes sheet skipped");
    save(ctx, "finance", "fin_budget_vs_actual_2025", wb, t, &[
        "Two title rows; merged month headers above Budget/Actual/Variance",
        "Negative variances in parentheses",
        "Some actuals as text with thousands separators",
        "Total Opex row",
        "Notes sheet",
    ])
}

// ---------------------------------------------------------------- FINANCE 3

fn fin_ap(ctx: &Ctx, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let df = &ctx.df;
    let vendors = [
        ("V001", "ABC Office Supplies Inc.", "Philippines", "Net 30", "PHP"),
        ("V002", "Global Cloud Services LLC", "United States", "Net 45", "USD"),
        ("V003", "EuroParts GmbH", "Germany", "Net 60", "EUR"),
        ("V004", "Metro Janitorial Services", "Philippines", "Net 15", "PHP"),
        ("V005", "Pacific Freight Co.", "Singapore", "Net 30", "USD"),
        ("V006", "Island Power Corp.", "Philippines", "Net 30", "PHP"),
    ];
    {
        let ws = wb.add_worksheet();
        ws.set_name("Vendors")?;
        header(ws, 0, &["Vendor ID", "Vendor Name", "Country", "Payment Terms", "Currency"])?;
        for (i, v) in vendors.iter().enumerate() {
            row(ws, i as u32 + 1, &[s(v.0), s(v.1), s(v.2), s(v.3), s(v.4)], df)?;
        }
    }
    let ws = wb.add_worksheet();
    ws.set_name("Invoices")?;
    header(ws, 0, &["Invoice No", "Vendor ID", "Vendor Name", "Invoice Date", "Due Date", "Amount", "Status", "Paid Date", "Approved By"])?;
    let mut by_cur: BTreeMap<&str, f64> = BTreeMap::new();
    let mut truth_ap: Vec<Vec<String>> = Vec::new();
    for k in 0..350u32 {
        let v = rng.pick(&vendors);
        let amt = match v.4 { "PHP" => rng.money(5000.0, 900000.0), _ => rng.money(200.0, 40000.0) };
        *by_cur.entry(v.4).or_default() += amt;
        let inv = date(2025, 1, 1) + Duration::days(rng.int(0, 170));
        let due = inv + Duration::days(v.3[4..].parse::<i64>().unwrap());
        let st = *rng.pick(&["Paid", "Paid", "Unpaid", "Overdue", "Partially Paid"]);
        truth_ap.push(vec![format!("AP-{:06}", 500000 + k), st.to_string(), v.4.to_string(), format!("{amt:.2}")]);
        let amt_txt = match v.4 {
            "PHP" => if rng.chance(0.5) { format!("PHP {}", thousands(amt, ',', '.')) } else { format!("₱{}", thousands(amt, ',', '.')) },
            "USD" => format!("USD {}", thousands(amt, ',', '.')),
            _ => format!("EUR {}", thousands(amt, '.', ',')),
        };
        let name = match rng.int(0, 9) {
            0 => v.1.to_uppercase(),
            1 => v.1.replace(" Inc.", ", Inc").replace(" Co.", " Company"),
            2 => v.1.to_lowercase(),
            _ => v.1.to_string(),
        };
        row(ws, k + 1, &[
            s(format!("AP-{:06}", 500000 + k)),
            s(v.0),
            s(name),
            V::D(inv),
            date_v(rng, due, &["%m/%d/%Y"], 0.3),
            s(amt_txt),
            s(label(rng, st, match st { "Paid" => &["Pd", "PAID"][..], "Unpaid" => &["unpaid"][..], "Partially Paid" => &["Partial"][..], _ => &[][..] }, 0.2)),
            if st == "Paid" { V::D(due - Duration::days(rng.int(0, 10))) } else { V::E },
            personp(rng, &["Liza Flores", "Ramon Torres"], 0.1),
        ], df)?;
    }
    save_rows(ctx, "fin_accounts_payable_h1", &["Invoice_No", "Status", "Currency", "Amount"], &truth_ap)?;
    let mut t = Truth(vec![]);
    t.add("Invoices: 350 rows, key Invoice_No; Vendors dimension (Vendor_ID)");
    t.add(format!("Amount is in THREE currencies in one column — totals per currency: {:?}", by_cur.iter().map(|(c, v)| format!("{c} {v:.2}")).collect::<Vec<_>>()));
    t.add("Amounts must NOT be summed across currencies; a currency must be kept per row");
    t.add("Status: 4 values (Pd/PAID → Paid, Partial → Partially Paid)");
    t.add("Vendor_Name variants resolved to the master names");
    save(ctx, "finance", "fin_accounts_payable_h1", wb, t, &[
        "Amount column mixes PHP, USD and EUR (currency only in the text)",
        "EUR amounts use decimal commas (EUR 1.234,56)",
        "Vendor name variants (upper/lower case, ', Inc', 'Company')",
        "Status abbreviations (Pd, Partial)",
        "Paid date blank for unpaid invoices",
    ])
}

// ---------------------------------------------------------------- FINANCE 4

fn fin_expenses(ctx: &Ctx, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let df = &ctx.df;
    let cats = ["Travel", "Meals", "Lodging", "Transportation", "Office Supplies", "Communication"];
    let cat_alts: BTreeMap<&str, &[&str]> = BTreeMap::from([
        ("Travel", &["travel ", "Travels"][..]),
        ("Meals", &["Meal", "Meals & Entertainment"][..]),
        ("Lodging", &["Hotel", "Accommodation"][..]),
        ("Transportation", &["Transpo", "Taxi/Grab"][..]),
        ("Office Supplies", &["Supplies", "Office Supply"][..]),
        ("Communication", &["Comms", "Phone/Internet"][..]),
    ]);
    let mut truth_exp: Vec<Vec<String>> = Vec::new();
    let mut total = 0.0;
    let mut n = 0;
    for (qi, q) in ["Q1_2025", "Q2_2025"].iter().enumerate() {
        let ws = wb.add_worksheet();
        ws.set_name(*q)?;
        ws.write_string(0, 0, &format!("Expense Claims {}", q.replace('_', " ")))?;
        header(ws, 2, &["Claim ID", "Employee", "Department", "Expense Date", "Category", "Amount", "Receipt?", "Approved By", "Status"])?;
        for k in 0..220u32 {
            let d = date(2025, (qi * 3 + 1) as u32, 1) + Duration::days(rng.int(0, 89));
            let c = *rng.pick(&cats);
            let amt = rng.money(150.0, 25000.0);
            total += amt;
            n += 1;
            let receipt_raw = *rng.pick(&["Y", "N", "Yes", "No", "yes", "TRUE"]);
            let receipt_truth = if matches!(receipt_raw, "N" | "No") { "FALSE" } else { "TRUE" };
            let amt_v = match rng.int(0, 3) {
                0 => s(format!("{:.2}", amt).replace('.', ",")),
                1 => s(thousands(amt, ',', '.')),
                _ => V::N(amt),
            };
            row(ws, k + 3, &[
                s(format!("EC-{}{:04}", qi + 1, k)),
                s(person(rng)),
                s(*rng.pick(&["Sales", "Operations", "Finance", "IT"])),
                date_v(rng, d, &["%d/%m/%Y", "%Y-%m-%d"], 0.4),
                s(label(rng, c, cat_alts[c], 0.25)),
                amt_v,
                s(receipt_raw),
                s(person(rng)),
                { let st = *rng.pick(&["Approved", "Pending", "Rejected", "Reimbursed"]); truth_exp.push(vec![format!("EC-{}{:04}", qi + 1, k), c.to_string(), st.to_string(), format!("{amt:.2}"), receipt_truth.to_string()]); s(label(rng, st, match st { "Approved" => &["Appr."][..], "Pending" => &["For Approval"][..], _ => &[][..] }, 0.15)) },
            ], df)?;
        }
    }
    save_rows(ctx, "fin_expense_claims_h1", &["Claim_ID", "Category", "Status", "Amount", "Receipt"], &truth_exp)?;
    let mut t = Truth(vec![]);
    t.add(format!("One stacked table of {n} claims; Amount total {total:.2}"));
    t.add("Amount mixes '1234,50' (decimal comma) and '1,234.50' in the same column — both numeric");
    t.add("Category: 6 values (Hotel/Accommodation → Lodging, Transpo/Taxi/Grab → Transportation, Comms → Communication…)");
    t.add("Receipt: Y/Yes/yes/TRUE vs N/No → a True/False column");
    t.add("Expense_Date day-first text (dd/mm/yyyy) read correctly");
    save(ctx, "finance", "fin_expense_claims_h1", wb, t, &[
        "Two quarterly sheets with title rows",
        "Amounts '1234,50' and '1,234.50' mixed in one column",
        "Category synonyms (Hotel/Accommodation, Taxi/Grab, Comms, Phone/Internet)",
        "Receipt flag as Y / N / Yes / No / TRUE",
        "dd/mm/yyyy text dates",
        "Status abbreviations (Appr., For Approval)",
    ])
}

// ---------------------------------------------------------------- FINANCE 5

fn fin_cashflow(ctx: &Ctx, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let df = &ctx.df;
    let ws = wb.add_worksheet();
    ws.set_name("Cash_Flow_2025")?;
    ws.write_string(0, 0, "Statement of Cash Flows - January to June 2025")?;
    ws.write_string(1, 0, "(in PHP)")?;
    let mut h = vec!["Line Item".to_string()];
    h.extend((0..6).map(|m| format!("{}-2025", MONTHS[m])));
    h.push("H1 Total".into());
    for (c, x) in h.iter().enumerate() {
        ws.write_string(3, c as u16, x)?;
    }
    let sections: [(&str, &[&str]); 3] = [
        ("Operating Activities", &["Net Income", "Depreciation", "Change in Receivables", "Change in Payables"]),
        ("Investing Activities", &["Capital Expenditure", "Proceeds from Asset Sales"]),
        ("Financing Activities", &["Loan Proceeds", "Loan Repayments", "Dividends Paid"]),
    ];
    let mut r = 4;
    let mut detail_lines = 0;
    let mut net = vec![0.0; 6];
    for (sec, lines) in sections {
        ws.write_string(r, 0, sec)?;
        r += 1;
        let mut sub = vec![0.0; 6];
        for l in lines {
            detail_lines += 1;
            ws.write_string(r, 0, &format!("  {l}"))?;
            let mut tot = 0.0;
            for m in 0..6 {
                let neg = matches!(*l, "Capital Expenditure" | "Loan Repayments" | "Dividends Paid" | "Change in Receivables");
                let v = r2(rng.money(50000.0, 900000.0) * if neg { -1.0 } else { 1.0 });
                sub[m] += v;
                net[m] += v;
                tot += v;
                put(ws, r, 1 + m as u16, &money_v(rng, v, Money::Ph, 0.3), df)?;
            }
            ws.write_number(r, 7, r2(tot))?;
            r += 1;
        }
        ws.write_string(r, 0, &format!("Total {sec}"))?;
        for m in 0..6 {
            ws.write_number(r, 1 + m as u16, r2(sub[m]))?;
        }
        r += 2;
    }
    ws.write_string(r, 0, "Net Change in Cash")?;
    for m in 0..6 {
        ws.write_number(r, 1 + m as u16, r2(net[m]))?;
    }
    {
        let ws = wb.add_worksheet();
        ws.set_name("Assumptions")?;
        ws.write_string(0, 0, "Assumptions")?;
        ws.write_string(1, 0, "Prepared using the indirect method; FX translated at month-end closing rates")?;
    }
    let mut t = Truth(vec![]);
    t.add(format!("Cash_Flow_2025 is a report: {detail_lines} detail lines × 6 months = {} long rows", detail_lines * 6));
    t.add("Section headings (Operating/Investing/Financing) kept as a Section column, not lost");
    t.add("'Total … Activities' rows and the H1 Total column dropped");
    t.add("'Net Change in Cash' is a computed line and should be flagged/dropped (it double-counts)");
    t.add("Negative amounts '(12,000.00)' read as negatives; leading spaces in line items trimmed");
    save(ctx, "finance", "fin_cashflow_statement_h1", wb, t, &[
        "Statement layout: section headings, indented line items, section totals",
        "Negative amounts in parentheses with ₱/PHP",
        "'Net Change in Cash' computed line not labelled 'Total'",
        "H1 Total column",
        "Assumptions notes sheet",
    ])
}

// ---------------------------------------------------------------- TECHNICAL

fn it_tickets(ctx: &Ctx, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let df = &ctx.df;
    {
        let ws = wb.add_worksheet();
        ws.set_name("README")?;
        ws.write_string(0, 0, "Helpdesk export")?;
        ws.write_string(1, 0, "Exported from the ticketing tool; priority scheme changed from P1-P4 to Critical-Low in March")?;
    }
    let assets: Vec<(String, &str, &str)> = (0..60).map(|i| (format!("AST-{:04}", 1000 + i), ["Laptop", "Desktop", "Printer", "Switch", "Phone"][i % 5], ["Makati HQ", "Ortigas", "Cebu", "Davao"][i % 4])).collect();
    {
        let ws = wb.add_worksheet();
        ws.set_name("Assets")?;
        header(ws, 0, &["Asset Tag", "Asset Type", "Location"])?;
        for (i, a) in assets.iter().enumerate() {
            row(ws, i as u32 + 1, &[s(&a.0), s(a.1), s(a.2)], df)?;
        }
    }
    let techs = ["Arnel Castillo", "Joy Mendoza", "Kevin Ramos", "Bea Torres"];
    let cats = ["Hardware", "Software", "Network", "Access Request", "Email"];
    let prios = [("Critical", "P1"), ("High", "P2"), ("Medium", "P3"), ("Low", "P4")];
    let ws = wb.add_worksheet();
    ws.set_name("Tickets")?;
    header(ws, 0, &["Ticket #", "Opened", "Closed", "Requester", "Requester Email", "Category", "Priority", "Status", "Assigned To", "Resolution Time", "SLA Met", "Asset Tag"])?;
    let mut truth_it: Vec<Vec<String>> = Vec::new();
    let mut open = 0;
    for k in 0..600u32 {
        let opened = date(2025, 1, 1) + Duration::days(rng.int(0, 150));
        let (oh, om) = (rng.int(7, 18), rng.int(0, 59));
        let p = rng.pick(&prios);
        let st = *rng.pick(&["Closed", "Closed", "Closed", "Resolved", "Open", "In Progress"]);
        let mins = rng.int(20, 60 * 48);
        let is_open = matches!(st, "Open" | "In Progress");
        if is_open {
            open += 1;
        }
        let res_v = if is_open { V::E } else {
            match rng.int(0, 3) {
                0 => s(format!("{}h {}m", mins / 60, mins % 60)),
                1 => s(format!("{mins} mins")),
                _ => V::N(r2(mins as f64 / 60.0)),
            }
        };
        let closed = opened + Duration::minutes(mins);
        let name = person(rng);
        let a = rng.pick(&assets);
        row(ws, k + 1, &[
            s(format!("INC{:07}", 100000 + k)),
            s(format!("{} {:02}:{:02}", opened.format("%Y-%m-%d"), oh, om)),
            if is_open { V::E } else { s(format!("{} {:02}:{:02}", closed.format("%Y-%m-%d"), (oh + mins / 60) % 24, om)) },
            s(&name),
            s(format!("{}@acme.ph", name.to_lowercase().replace(' ', "."))),
            { let cat = *rng.pick(&cats); truth_it.push(vec![format!("INC{:07}", 100000 + k), p.0.to_string(), cat.to_string(), st.to_string(), if is_open { String::new() } else { format!("{:.4}", mins as f64 / 60.0) }]); s(label(rng, cat, match cat { "Hardware" => &["H/W"][..], "Software" => &["S/W"][..], "Network" => &["N/W"][..], "Access Request" => &["Access"][..], _ => &["E-mail"][..] }, 0.2)) },
            s(if opened.month() < 3 { p.1.to_string() } else { p.0.to_string() }),
            s(label(rng, st, match st { "In Progress" => &["WIP"][..], "Closed" => &["closed"][..], "Resolved" => &["Resolved "][..], _ => &[][..] }, 0.15)),
            if is_open && rng.chance(0.3) { V::E } else { personp(rng, &techs, 0.15) },
            res_v,
            if is_open { V::E } else { s(*rng.pick(&["Y", "N", "Yes", "TRUE", "FALSE"])) },
            s(&a.0),
        ], df)?;
    }
    save_rows(ctx, "it_helpdesk_tickets_h1", &["Ticket_No", "Priority", "Category", "Status", "Resolution_Time_hours"], &truth_it)?;
    let mut t = Truth(vec![]);
    t.add("Tickets: 600 rows (key Ticket_No); Assets dimension (Asset_Tag); README skipped");
    t.add("Opened/Closed as date-times");
    t.add("Priority: 4 values — P1..P4 (Jan–Feb) must map to Critical/High/Medium/Low");
    t.add("Category: 5 values (H/W → Hardware, N/W → Network, S/W → Software, E-mail → Email)");
    t.add("Resolution_Time in one unit (hours): '4h 30m' → 4.5, '270 mins' → 4.5");
    t.add(format!("{open} open tickets with blank Closed/Resolution (not errors)"));
    t.add("Requester and Requester_Email masked in the prompt");
    save(ctx, "technical", "it_helpdesk_tickets_h1", wb, t, &[
        "Priority scheme changed mid-file: P1–P4, then Critical/High/Medium/Low",
        "Category abbreviations (H/W, S/W, N/W, E-mail)",
        "Opened/closed as 'YYYY-MM-DD HH:MM' text",
        "Resolution time as '4h 30m', '270 mins' and decimal hours",
        "SLA met as Y/N/Yes/TRUE/FALSE",
        "Status variants (WIP, closed)",
        "Requester names and emails (personal data)",
    ])
}

// ---------------------------------------------------------------- LOGISTICS

fn logistics(ctx: &Ctx, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let df = &ctx.df;
    let carriers = [("DHL", "DHL Express"), ("FDX", "FedEx"), ("UPS", "UPS"), ("LBC", "LBC Express"), ("2GO", "2GO Logistics")];
    let car_alts: BTreeMap<&str, &[&str]> = BTreeMap::from([
        ("DHL Express", &["DHL", "D.H.L.", "dhl express"][..]),
        ("FedEx", &["Fedex", "FEDEX", "Fed Ex"][..]),
        ("UPS", &["U.P.S."][..]),
        ("LBC Express", &["LBC"][..]),
        ("2GO Logistics", &["2GO", "2Go"][..]),
    ]);
    {
        let ws = wb.add_worksheet();
        ws.set_name("Carriers")?;
        header(ws, 0, &["Carrier Code", "Carrier", "Rate per kg"])?;
        for (i, c) in carriers.iter().enumerate() {
            row(ws, i as u32 + 1, &[s(c.0), s(c.1), V::N(r2(1.5 + i as f64 * 0.75))], df)?;
        }
    }
    let dests = ["Philippines", "Singapore", "Japan", "United States", "United Arab Emirates", "Australia"];
    let dest_alts: BTreeMap<&str, &[&str]> = BTreeMap::from([
        ("Philippines", &["PH", "Phils."][..]),
        ("Singapore", &["SG", "S'pore"][..]),
        ("Japan", &["JP"][..]),
        ("United States", &["USA", "U.S."][..]),
        ("United Arab Emirates", &["UAE"][..]),
        ("Australia", &["AU"][..]),
    ]);
    let ws = wb.add_worksheet();
    ws.set_name("Shipments")?;
    header(ws, 0, &["Shipment ID", "Ship Date", "Delivered", "Origin", "Destination", "Carrier", "Weight", "Freight Cost", "Status", "Transit Days"])?;
    let mut pivot: BTreeMap<Vec<String>, BTreeMap<usize, f64>> = BTreeMap::new();
    let mut weight_total = 0.0;
    let mut truth_log: Vec<Vec<String>> = Vec::new();
    for k in 0..700u32 {
        let sd = date(2025, 1, 1) + Duration::days(rng.int(0, 178));
        let c = rng.pick(&carriers);
        let w = r2(0.5 + rng.f() * 80.0);
        weight_total += w;
        let cost = r2(w * (1.5 + carriers.iter().position(|x| x.0 == c.0).unwrap() as f64 * 0.75) + 25.0);
        *pivot.entry(vec![c.1.to_string()]).or_default().entry(sd.month0() as usize).or_default() += cost;
        let st = *rng.pick(&["Delivered", "Delivered", "Delivered", "In Transit", "Delayed", "Returned"]);
        let days = rng.int(1, 12);
        let delivered = matches!(st, "Delivered" | "Returned");
        let dest = *rng.pick(&dests);
        truth_log.push(vec![format!("SHP-{:06}", 300000 + k), c.1.to_string(), dest.to_string(), st.to_string(), format!("{w}")]);
        let w_v = match rng.int(0, 4) {
            0 => s(format!("{w} kg")),
            1 => s(format!("{} kg", w).replace('.', ",")),
            2 => s(format!("{w}kg")),
            _ => V::N(w),
        };
        row(ws, k + 1, &[
            s(format!("SHP-{:06}", 300000 + k)),
            date_v(rng, sd, &["%d-%b-%Y", "%m/%d/%Y"], 0.3),
            if delivered { V::D(sd + Duration::days(days)) } else { V::E },
            s(label(rng, "Manila, Philippines", &["Manila PH", "MNL"], 0.2)),
            s(label(rng, dest, dest_alts[dest], 0.25)),
            s(label(rng, c.1, car_alts[c.1], 0.3)),
            w_v,
            money_v(rng, cost, Money::Us, 0.3),
            s(label(rng, st, match st { "Delivered" => &["delivered"][..], "In Transit" => &["In-Transit"][..], "Delayed" => &["DELAYED"][..], _ => &[][..] }, 0.15)),
            if delivered { s(format!("{days} days")) } else { V::E },
        ], df)?;
    }
    let periods: Vec<String> = (0..6).map(|m| format!("{}-2025", MONTHS[m])).collect();
    pivot_sheet(&mut wb, "Cost_by_Carrier", "Freight Cost by Carrier and Month (USD)", &["Carrier"], &periods, &pivot, false, rng, df)?;
    save_rows(ctx, "logistics_shipments_h1", &["Shipment_ID", "Carrier", "Destination", "Status", "Weight_kg"], &truth_log)?;
    let mut t = Truth(vec![]);
    t.add("Shipments: 700 rows (key Shipment_ID); Carriers dimension; Cost_by_Carrier report reconciles by Carrier per month");
    t.add(format!("Weight numeric in kg ('12.5 kg', '12,5 kg', '12.5kg'); total {weight_total:.2}"));
    t.add("Carrier: 5 values (DHL/D.H.L. → DHL Express, Fed Ex → FedEx, LBC → LBC Express, 2GO → 2GO Logistics)");
    t.add("Destination: 6 values (PH/Phils. → Philippines, SG/S'pore → Singapore, JP, AU…)");
    t.add("Transit_Days numeric ('3 days' → 3); blank for undelivered shipments");
    t.add("Status: 4 values");
    save(ctx, "logistics", "logistics_shipments_h1", wb, t, &[
        "Weight with units: '12.5 kg', '12,5 kg', '12.5kg'",
        "Transit days as '3 days'",
        "Carrier names vs codes (DHL, D.H.L., Fed Ex, LBC, 2GO)",
        "Destination country codes (PH, SG, JP, AU) and abbreviations (Phils., S'pore)",
        "Origin written 3 ways",
        "Freight cost as $ text",
        "Delivered date blank for shipments in transit",
    ])
}

// ---------------------------------------------------------------- main

fn main() -> Res {
    let out = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "simulation".into()));
    let ctx = Ctx { root: out.clone(), df: Format::new().set_num_format("yyyy-mm-dd") };
    let mut rng = Rng(0x9E3779B97F4A7C15);
    sales_register(&ctx, &mut rng)?;
    sales_pipeline(&ctx, &mut rng)?;
    sales_stores(&ctx, &mut rng)?;
    hr_master(&ctx, &mut rng)?;
    hr_attendance(&ctx, &mut rng)?;
    fin_ledger(&ctx, &mut rng)?;
    fin_budget(&ctx, &mut rng)?;
    fin_ap(&ctx, &mut rng)?;
    fin_expenses(&ctx, &mut rng)?;
    fin_cashflow(&ctx, &mut rng)?;
    it_tickets(&ctx, &mut rng)?;
    logistics(&ctx, &mut rng)?;
    let _ = Path::new(".");
    Ok(())
}
