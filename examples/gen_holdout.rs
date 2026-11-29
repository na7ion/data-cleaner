//! Hold-out test set: the hard cases the independent review asked for.
//!   H1 ambiguous 1,234 / 1.234 and dates with no day/month proof
//!   H2 line-item OrderIDs (many lines per order) + exact duplicate lines
//!   H3 line items where OrderID is *almost* unique + a conflicting duplicate
//!   H4 mid-table subtotals, a real product called "Total Care Plan",
//!      two tables side by side, two tables stacked
//!   H5 people's names in oddly named columns, meaning-changing labels
//!      (Paid / Partially Paid / Unpaid / Not Paid), master spelling (UAE)
//!   H6 100,000 rows
//! Each file gets a truth JSON-ish markdown + row truth CSV.
//!
//! cargo run --release --example gen_holdout -- <out_dir>
use rust_xlsxwriter::{Workbook, Worksheet};
use std::path::PathBuf;

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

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
    fn int(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % ((hi - lo + 1) as u64)) as i64
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[(self.next() % v.len() as u64) as usize]
    }
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn hdr(ws: &mut Worksheet, r: u32, c0: u16, h: &[&str]) -> Res {
    for (c, x) in h.iter().enumerate() {
        ws.write_string(r, c0 + c as u16, *x)?;
    }
    Ok(())
}

struct Out {
    root: PathBuf,
}
impl Out {
    fn save(&self, name: &str, mut wb: Workbook, truth: &[String], rows: Option<(&[&str], Vec<Vec<String>>)>) -> Res {
        std::fs::create_dir_all(self.root.join("input"))?;
        std::fs::create_dir_all(self.root.join("truth"))?;
        wb.save(self.root.join("input").join(format!("{name}.xlsx")))?;
        std::fs::write(self.root.join("truth").join(format!("{name}.txt")), truth.join("\n") + "\n")?;
        if let Some((h, rows)) = rows {
            let mut s = h.join(",") + "\n";
            for r in rows {
                s.push_str(&r.join(","));
                s.push('\n');
            }
            std::fs::write(self.root.join("truth").join(format!("{name}_rows.csv")), s)?;
        }
        println!("wrote {name}.xlsx");
        Ok(())
    }
}

fn thousands(v: i64, sep: char) -> String {
    let s = v.to_string();
    let mut out = String::new();
    for (k, ch) in s.chars().enumerate() {
        if k > 0 && (s.len() - k) % 3 == 0 {
            out.push(sep);
        }
        out.push(ch);
    }
    out
}

// H1 -------------------------------------------------------------------------
fn h1(o: &Out, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let mut truth = vec![];
    // US ledger: only "1,234"-style integers — no proof of locale
    let ws = wb.add_worksheet();
    ws.set_name("US_Ledger")?;
    hdr(ws, 0, 0, &["Ref", "Amount_USD"])?;
    let mut us = 0i64;
    for k in 0..120u32 {
        let v = rng.int(1000, 99999);
        us += v;
        ws.write_string(k + 1, 0, &format!("US-{k:04}"))?;
        ws.write_string(k + 1, 1, &thousands(v, ','))?;
    }
    truth.push(format!("US_Ledger.Amount_USD total = {us} (read as thousands); all 120 values flagged Ambiguous + a warning"));
    // EU ledger: "1.234" with proof elsewhere in the column ("980,25")
    let ws = wb.add_worksheet();
    ws.set_name("EU_Ledger")?;
    hdr(ws, 0, 0, &["Referenz", "Betrag_EUR"])?;
    let mut eu = 0.0;
    for k in 0..120u32 {
        let (txt, v) = if k % 4 == 0 {
            let c = rng.int(10000, 99999);
            (format!("{},{:02}", c / 100, c % 100), c as f64 / 100.0)
        } else {
            let v = rng.int(1000, 99999);
            (thousands(v, '.'), v as f64)
        };
        eu += v;
        ws.write_string(k + 1, 0, &format!("EU-{k:04}"))?;
        ws.write_string(k + 1, 1, &txt)?;
    }
    truth.push(format!("EU_Ledger.Betrag_EUR total = {:.2} ('1.234' = 1234 because '980,25' proves decimal comma); 0 Ambiguous flags", r2(eu)));
    // dates without proof
    let ws = wb.add_worksheet();
    ws.set_name("Events")?;
    hdr(ws, 0, 0, &["Event_ID", "Event_Date", "Attendees"])?;
    for k in 0..60u32 {
        let (m, d) = (rng.int(1, 12), rng.int(1, 12));
        let d = if d == m { (d % 12) + 1 } else { d };
        ws.write_string(k + 1, 0, &format!("EV-{k:03}"))?;
        ws.write_string(k + 1, 1, &format!("{m:02}/{d:02}/2025"))?;
        ws.write_number(k + 1, 2, rng.int(5, 300) as f64)?;
    }
    truth.push("Events.Event_Date: no value proves day/month order → every one of the 60 rows flagged Ambiguous".into());
    o.save("H1_ambiguous_numbers_and_dates", wb, &truth, None)
}

// H2 / H3 --------------------------------------------------------------------
fn lines(o: &Out, rng: &mut Rng, name: &str, multi_share: f64, conflicting: bool) -> Res {
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    ws.set_name("Order_Lines")?;
    hdr(ws, 0, 0, &["OrderID", "Line", "Product", "Qty", "Unit_Price", "Line_Total", "Status"])?;
    let products = ["Desk", "Chair", "Lamp", "Shelf", "Monitor Arm", "Cable Kit"];
    let mut r = 1u32;
    let mut truth_rows = vec![];
    let mut written: Vec<Vec<String>> = vec![];
    for o_id in 0..400u32 {
        let n = if rng.f() < multi_share { rng.int(2, 3) } else { 1 };
        for line in 1..=n {
            let p = *rng.pick(&products);
            let q = rng.int(1, 9) as f64;
            let price = r2(20.0 + rng.f() * 300.0);
            let row = vec![format!("SO-{:05}", 70000 + o_id), line.to_string(), p.to_string(), q.to_string(), format!("{price:.2}"), format!("{:.2}", r2(q * price)), "Open".to_string()];
            truth_rows.push(row.clone());
            written.push(row);
        }
    }
    // 6 exact duplicate lines pasted at the end
    let dups: Vec<Vec<String>> = written.iter().step_by(50).take(6).cloned().collect();
    written.extend(dups.clone());
    // a conflicting duplicate: same single-line order, Status edited
    let mut conflict_src = None;
    if conflicting {
        if let Some(src) = truth_rows.iter().find(|x| x[1] == "1" && truth_rows.iter().filter(|y| y[0] == x[0]).count() == 1) {
            let mut c = src.clone();
            c[6] = "Cancelled".into();
            conflict_src = Some(src[0].clone());
            written.push(c);
        }
    }
    for w in &written {
        for (c, v) in w.iter().enumerate() {
            if matches!(c, 1 | 3 | 4 | 5) {
                ws.write_number(r, c as u16, v.parse::<f64>()?)?;
            } else {
                ws.write_string(r, c as u16, v)?;
            }
        }
        r += 1;
    }
    let mut truth = vec![
        format!("{} true order lines over 400 orders (multi-line share {multi_share}); every line must be kept", truth_rows.len()),
        "6 exact duplicate lines pasted at the end: removed or flagged, never silently kept as new data".into(),
    ];
    if let Some(c) = &conflict_src {
        truth.push(format!("{c}: a second row with Status 'Cancelled' — near-duplicate; if removed it must be listed in removed_rows.csv"));
    }
    o.save(name, wb, &truth, Some((&["OrderID", "Line", "Product", "Qty", "Unit_Price", "Line_Total", "Status"], truth_rows)))
}

// H4 -------------------------------------------------------------------------
fn h4(o: &Out, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let mut truth = vec![];
    // mid-table subtotals + a real product named "Total Care Plan"
    let ws = wb.add_worksheet();
    ws.set_name("Region_Sales")?;
    hdr(ws, 0, 0, &["Region", "Product", "Units", "Revenue", "Account_Manager"])?;
    let mut r = 1u32;
    let (mut units_all, mut rev_all) = (0.0, 0.0);
    for reg in ["North", "South", "East"] {
        let (mut su, mut sr) = (0.0, 0.0);
        for p in ["Basic Plan", "Pro Plan", "Total Care Plan", "Add-on Pack"] {
            let u = rng.int(5, 80) as f64;
            let rev = r2(u * 49.5);
            su += u;
            sr += rev;
            ws.write_string(r, 0, reg)?;
            ws.write_string(r, 1, p)?;
            ws.write_number(r, 2, u)?;
            ws.write_number(r, 3, rev)?;
            ws.write_string(r, 4, *rng.pick(&["Unit A", "Unit B"]))?;
            r += 1;
        }
        ws.write_string(r, 1, "Subtotal")?;
        ws.write_number(r, 2, su)?;
        ws.write_number(r, 3, r2(sr))?;
        r += 1;
        units_all += su;
        rev_all += sr;
    }
    ws.write_string(r, 0, "Grand Total")?;
    ws.write_number(r, 2, units_all)?;
    ws.write_number(r, 3, r2(rev_all))?;
    truth.push(format!("Region_Sales: 12 product rows kept (incl. 3 'Total Care Plan' rows); Units total = {units_all}; Revenue total = {:.2}", r2(rev_all)));
    // side by side
    let ws = wb.add_worksheet();
    ws.set_name("Side_by_Side")?;
    hdr(ws, 0, 0, &["Month", "Branch", "Actual_Sales"])?;
    hdr(ws, 0, 4, &["Branch_Code", "Branch_Name", "Annual_Target"])?;
    for k in 0..12u32 {
        ws.write_string(k + 1, 0, &format!("2025-{:02}", k + 1))?;
        ws.write_string(k + 1, 1, *rng.pick(&["Makati", "Cebu", "Davao"]))?;
        ws.write_number(k + 1, 2, rng.int(1000, 9000) as f64)?;
    }
    for (k, (c, n)) in [("MKT", "Makati"), ("CEB", "Cebu"), ("DVO", "Davao")].iter().enumerate() {
        ws.write_string(k as u32 + 1, 4, *c)?;
        ws.write_string(k as u32 + 1, 5, *n)?;
        ws.write_number(k as u32 + 1, 6, rng.int(50000, 90000) as f64)?;
    }
    truth.push("Side_by_Side: split into two tables — (Month, Branch, Actual_Sales) 12 rows and (Branch_Code, Branch_Name, Annual_Target) 3 rows".into());
    // stacked
    let ws = wb.add_worksheet();
    ws.set_name("Stacked")?;
    hdr(ws, 0, 0, &["Order_No", "Customer_Code", "Order_Value"])?;
    for k in 0..20u32 {
        ws.write_string(k + 1, 0, &format!("ORD-{k:03}"))?;
        ws.write_string(k + 1, 1, &format!("C{:03}", rng.int(1, 40)))?;
        ws.write_number(k + 1, 2, rng.int(100, 5000) as f64)?;
    }
    ws.write_string(23, 0, "Returns")?;
    hdr(ws, 24, 0, &["Return_ID", "Reason", "Refund"])?;
    for k in 0..8u32 {
        ws.write_string(25 + k, 0, &format!("RET-{k:02}"))?;
        ws.write_string(25 + k, 1, *rng.pick(&["Damaged", "Wrong item", "Late"]))?;
        ws.write_number(25 + k, 2, rng.int(50, 900) as f64)?;
    }
    truth.push("Stacked: split into two tables — Orders (20 rows) and Returns (8 rows)".into());
    o.save("H4_layouts_subtotals_two_tables", wb, &truth, None)
}

// H5 -------------------------------------------------------------------------
fn h5(o: &Out, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let people = ["Liza Flores", "Ramon Torres", "Joy Mendoza", "Kevin Ramos", "Carla Ramos", "Paolo Cruz"];
    {
        let ws = wb.add_worksheet();
        ws.set_name("Countries")?;
        hdr(ws, 0, 0, &["Country_Code", "Country", "Region"])?;
        for (k, (c, n, r)) in [("AE", "UAE", "Middle East"), ("PH", "Philippines", "Asia"), ("SG", "Singapore", "Asia")].iter().enumerate() {
            ws.write_string(k as u32 + 1, 0, *c)?;
            ws.write_string(k as u32 + 1, 1, *n)?;
            ws.write_string(k as u32 + 1, 2, *r)?;
        }
    }
    let ws = wb.add_worksheet();
    ws.set_name("Requests")?;
    hdr(ws, 0, 0, &["Request_ID", "Country_Code", "Country", "Payment_Status", "Shipping", "Handled_By", "Prepared_By", "Contact_Person", "Notes", "Amount"])?;
    let pay = ["Paid", "Paid", "Paid", "Partially Paid", "Unpaid", "Not Paid"];
    let ship = ["Shipped", "Shipped", "Not Shipped", "Partially Shipped"];
    let mut rows = vec![];
    for k in 0..300u32 {
        let (cc, cn) = *rng.pick(&[("AE", "United Arab Emirates"), ("PH", "Philippines"), ("SG", "Singapore")]);
        let p = *rng.pick(&pay);
        let s = *rng.pick(&ship);
        let who = *rng.pick(&people);
        let id = format!("RQ-{k:04}");
        ws.write_string(k + 1, 0, &id)?;
        ws.write_string(k + 1, 1, cc)?;
        ws.write_string(k + 1, 2, cn)?;
        ws.write_string(k + 1, 3, p)?;
        ws.write_string(k + 1, 4, s)?;
        ws.write_string(k + 1, 5, who)?;
        ws.write_string(k + 1, 6, *rng.pick(&people))?;
        ws.write_string(k + 1, 7, *rng.pick(&people))?;
        ws.write_string(k + 1, 8, &format!("Follow up with {} next week", rng.pick(&people)))?;
        ws.write_number(k + 1, 9, rng.int(100, 9000) as f64)?;
        let master_cn = if cc == "AE" { "UAE" } else { cn };
        rows.push(vec![id, master_cn.to_string(), p.to_string(), s.to_string()]);
    }
    let truth = vec![
        "No person name (Liza Flores, Ramon Torres, …) may appear in the prompt — they sit in Handled_By, Prepared_By, Contact_Person and inside Notes".to_string(),
        "Payment_Status keeps 4 distinct meanings: Paid, Partially Paid, Unpaid, Not Paid (none merged into Paid)".into(),
        "Shipping keeps Shipped, Not Shipped, Partially Shipped".into(),
        "Country uses the master's spelling 'UAE' (the Countries sheet), not 'United Arab Emirates'".into(),
    ];
    o.save("H5_people_meanings_master", wb, &truth, Some((&["Request_ID", "Country", "Payment_Status", "Shipping"], rows)))
}

// H6 -------------------------------------------------------------------------
fn h6(o: &Out, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    ws.set_name("Transactions")?;
    hdr(ws, 0, 0, &["Txn_ID", "Txn_Date", "Branch", "Category", "Qty", "Unit_Price", "Amount"])?;
    let mut total = 0.0;
    for k in 0..100_000u32 {
        let q = rng.int(1, 10) as f64;
        let p = r2(5.0 + rng.f() * 500.0);
        let a = r2(q * p);
        total += a;
        ws.write_string(k + 1, 0, &format!("T{:07}", k))?;
        ws.write_string(k + 1, 1, &format!("2025-{:02}-{:02}", rng.int(1, 12), rng.int(1, 28)))?;
        ws.write_string(k + 1, 2, *rng.pick(&["Makati", "Ortigas", "Cebu", "Davao", "Iloilo"]))?;
        ws.write_string(k + 1, 3, *rng.pick(&["Food", "Drinks", "Snacks", "Household"]))?;
        ws.write_number(k + 1, 4, q)?;
        ws.write_number(k + 1, 5, p)?;
        if k % 10 == 0 {
            ws.write_string(k + 1, 6, &format!("₱{a:.2}"))?;
        } else {
            ws.write_number(k + 1, 6, a)?;
        }
    }
    o.save("H6_100k_rows", wb, &[format!("100,000 rows; Amount total = {:.2}; must finish in a reasonable time", r2(total))], None)
}

// H7 -------------------------------------------------------------------------
fn h7(o: &Out, rng: &mut Rng) -> Res {
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    ws.set_name("Customers")?;
    hdr(ws, 0, 0, &["Customer_ID", "Full_Name", "Email", "Mobile", "Signup_Date", "Tier"])?;
    let firsts = ["Maria", "Jose", "Ana", "Mark", "Grace", "Paolo"];
    let lasts = ["Santos", "Reyes", "Cruz", "Garcia", "Mendoza", "Flores"];
    let bad_emails = ["maria@", "joy.mendoza@acme", "kevin ramos@acme.ph", "@acme.ph", "ana..cruz@acme.ph"];
    let bad_phones = ["12345", "call me", "0917-123", "++63 917 123 4567"];
    let mut r = 1u32;
    let (mut n_bad_email, mut n_bad_phone, mut n_bad_date) = (0, 0, 0);
    for k in 0..200u32 {
        let name = format!("{} {}", rng.pick(&firsts), rng.pick(&lasts));
        let email = if k % 40 == 7 {
            n_bad_email += 1;
            bad_emails[(k / 40) as usize % bad_emails.len()].to_string()
        } else {
            format!("{}.{}{}@acme.ph", name.split(' ').next().unwrap().to_lowercase(), name.split(' ').nth(1).unwrap().to_lowercase(), k)
        };
        let phone = if k % 50 == 11 {
            n_bad_phone += 1;
            bad_phones[(k / 50) as usize % bad_phones.len()].to_string()
        } else if k % 2 == 0 {
            format!("+63 917 {:03} {:04}", rng.int(100, 999), rng.int(1000, 9999))
        } else {
            format!("0917-{:03}-{:04}", rng.int(100, 999), rng.int(1000, 9999))
        };
        let date = match k {
            13 | 77 => {
                n_bad_date += 1;
                "1900-01-01".to_string()
            }
            101 => {
                n_bad_date += 1;
                "2099-06-30".to_string()
            }
            _ => format!("2024-{:02}-{:02}", rng.int(1, 12), rng.int(1, 28)),
        };
        let row = [format!("CU-{k:04}"), name, email, phone, date, rng.pick(&["Gold", "Silver", "Bronze"]).to_string()];
        for (c, v) in row.iter().enumerate() {
            ws.write_string(r, c as u16, v)?;
        }
        r += 1;
        if k == 50 {
            // near-duplicate: same customer, new mobile number
            let mut d = row.clone();
            d[3] = "+63 918 555 0101".into();
            for (c, v) in d.iter().enumerate() {
                ws.write_string(r, c as u16, v)?;
            }
            r += 1;
        }
    }
    let truth = vec![
        format!("{n_bad_email} invalid emails flagged (Invalid Email)"),
        format!("{n_bad_phone} invalid mobile numbers flagged (Invalid Mobile)"),
        format!("{n_bad_date} unusual signup dates flagged (2 placeholders 1900-01-01, 1 in 2099)"),
        "CU-0050 appears twice with a different Mobile: both rows kept, the second flagged Near-duplicate (not deleted)".into(),
        "201 rows in, 201 rows out".into(),
    ];
    o.save("H7_contacts_dates_near_duplicates", wb, &truth, None)
}

// H8 -------------------------------------------------------------------------
/// The failure patterns from the data-quality audit, written generically.
fn h8(o: &Out, rng: &mut Rng) -> Res {
    for (name, custom) in [("H8_audit_fixes", false), ("H8_audit_fixes_custom", true)] {
        let mut rng2 = Rng(rng.0);
        let rng = &mut rng2;
        let mut wb = Workbook::new();
        {
            let ws = wb.add_worksheet();
            ws.set_name("Products")?;
            hdr(ws, 0, 0, &["Product_ID", "Product_Name", "Unit_Cost", "Reorder_Level", "Status"])?;
            let mut r = 1u32;
            for k in 0..8u32 {
                let id = format!("PRD-{k:03}");
                for (c, v) in [id.clone(), format!("Item {k}"), format!("{}", 50 + k * 10), "20".into(), "Active".into()].iter().enumerate() {
                    if c == 2 || c == 3 { ws.write_number(r, c as u16, v.parse::<f64>()?)?; } else { ws.write_string(r, c as u16, v)?; }
                }
                r += 1;
                if k == 2 || k == 5 {
                    // a junk second version of the same product
                    let (cost, lvl) = if k == 2 { (-150.0, -10.0) } else { (999999.0, 99999.0) };
                    ws.write_string(r, 0, &id)?;
                    ws.write_string(r, 1, &format!("Item {k}"))?;
                    ws.write_number(r, 2, cost)?;
                    ws.write_number(r, 3, lvl)?;
                    ws.write_string(r, 4, "Unknown")?;
                    r += 1;
                }
            }
        }
        {
            let ws = wb.add_worksheet();
            ws.set_name("Customers")?;
            hdr(ws, 0, 0, &["Customer_ID", "Customer_Name", "City"])?;
            let mut r = 1u32;
            for k in 0..60u32 {
                for (c, v) in [format!("CUS-{k:03}"), format!("Store {k}"), (*rng.pick(&["Cebu City", "Davao City", "Makati"])).to_string()].iter().enumerate() {
                    ws.write_string(r, c as u16, v)?;
                }
                r += 1;
                if k % 20 == 3 {
                    ws.write_string(r, 0, &format!("CUS-{k:03}"))?;
                    ws.write_string(r, 1, &format!("Store {k}"))?;
                    ws.write_string(r, 2, "Iloilo City")?;
                    r += 1;
                }
            }
        }
        let ws = wb.add_worksheet();
        ws.set_name("Orders")?;
        hdr(ws, 0, 0, &["Order_ID", "Order_Date", "Customer_ID", "Product_ID", "Channel", "Status", "Qty", "Unit_Price", "Currency", "Total"])?;
        for k in 0..400u32 {
            let r = k + 1;
            let qty = match k { 10 | 11 | 12 => 99999.0, 20 | 21 => -3.0, _ => rng.int(1, 40) as f64 };
            let price = (rng.int(100, 900) as f64) + 0.5;
            let total = match k { 30 | 31 => 999999999.99, _ => ((qty * price) * 100.0).round() / 100.0 };
            ws.write_string(r, 0, &if matches!(k, 40 | 41 | 42) { "N/A".to_string() } else { format!("ORD-{:05}", 10000 + k) })?;
            ws.write_string(r, 1, &if k % 20 == 0 { format!("{:02}/{:02}/2025", rng.int(1, 12), rng.int(1, 12)) } else { format!("2025-{:02}-{:02}", rng.int(1, 12), rng.int(1, 28)) })?;
            ws.write_string(r, 2, &format!("CUS-{:03}", rng.int(0, 59)))?;
            ws.write_string(r, 3, &format!("PRD-{:03}", rng.int(0, 7)))?;
            ws.write_string(r, 4, if k % 3 == 0 { "Instagram" } else if k % 3 == 1 { "IG" } else { "Walk-in" })?;
            ws.write_string(r, 5, if k % 2 == 0 { "Shiped" } else { "Shipped" })?;
            ws.write_number(r, 6, qty)?;
            ws.write_number(r, 7, price)?;
            ws.write_string(r, 8, *rng.pick(&["PHP", "php", "₱", "USD", "$"]))?;
            ws.write_number(r, 9, total)?;
        }
        let truth = vec![
            "Products: 8 product IDs; the 2 junk duplicates (cost -150 / 999999) go to Products_quarantine and the good rows stay".to_string(),
            "Customers: 60 IDs, the 3 duplicated ones keep one row each; 3 rows quarantined".into(),
            "Orders: qty 99999 (3), qty -3 (2, allow_returns = no) and total 999999999.99 (2) rows are quarantined with reasons".into(),
            "Channel: IG -> Instagram (abbreviation more common than the full form); Status: Shiped -> Shipped (equally common typo)".into(),
            "Order_ID 'N/A' (3 rows) flagged Missing Order_ID; currency php/₱/$ written as PHP/USD".into(),
            if custom {
                "custom rules: day_first dates converted and flagged; Total_PHP added (USD = 56); qty above 30 quarantined; PRODUCTION-READY".into()
            } else {
                "default rules: 20 unprovable dates left blank and flagged; NOT PRODUCTION-READY because PHP and USD are mixed with no rate".into()
            },
        ];
        o.save(name, wb, &truth, None)?;
        // the audit treats a negative quantity as invalid even when its total adds up,
        // so both variants turn return lines off (allow_returns defaults to yes)
        std::fs::write(
            o.root.join("truth").join(format!("{name}.ini")),
            if custom {
                "[dates]\norder = day_first\n[rules]\nqty = >0..30\nallow_returns = no\n[currency]\nbase = PHP\nUSD = 56\n"
            } else {
                "[rules]\nallow_returns = no\n"
            },
        )?;
    }
    Ok(())
}

fn main() -> Res {
    let root = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "holdout".into()));
    let o = Out { root };
    let mut rng = Rng(0xD1B54A32D192ED03);
    h1(&o, &mut rng)?;
    lines(&o, &mut rng, "H2_line_items_many", 0.6, false)?;
    lines(&o, &mut rng, "H3_line_items_rare", 0.03, true)?;
    h4(&o, &mut rng)?;
    h5(&o, &mut rng)?;
    h6(&o, &mut rng)?;
    h7(&o, &mut rng)?;
    h8(&o, &mut rng)?;
    Ok(())
}
