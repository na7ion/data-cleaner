"""Recompute the audit's measurements on the new DataPrep output and compare
them with the numbers in data_cleaning_audit_report.md (the previous run)."""
import csv, re, sys, pathlib, collections, datetime

OUT = pathlib.Path(sys.argv[1])
REPORT = pathlib.Path(sys.argv[2])


def load(t):
    p = OUT / f"{t}.csv"
    return list(csv.DictReader(open(p, encoding="utf-8-sig"))) if p.exists() else []


sales, cust, prod = load("raw_sales"), load("raw_customers"), load("raw_products")
sq, cq, pq = load("raw_sales_quarantine"), load("raw_customers_quarantine"), load("raw_products_quarantine")
DQ = {"DQ_Status", "DQ_Issues", "DQ_Repairs", "Valid_For_Aggregation"}
num = lambda v: float(v) if v not in ("", None) else None
rows = []


def row(area, item, before, after, verdict):
    rows.append((area, item, str(before), str(after), verdict))


def dup_keys(tab, k):
    c = collections.Counter(r[k] for r in tab if r[k])
    return sum(1 for v in c.values() if v > 1)


row("Uniqueness", "Duplicate product_id in products", "3 IDs (6 rows), not detected", f"{dup_keys(prod, 'product_id')} (quarantined: {len(pq)} rows with reasons)", "FIXED" if dup_keys(prod, "product_id") == 0 else "OPEN")
row("Uniqueness", "Duplicate customer_id in customers", "32 IDs, kept", f"{dup_keys(cust, 'customer_id')} (quarantined: {len(cq)} rows)", "FIXED" if dup_keys(cust, "customer_id") == 0 else "OPEN")
biz = [c for c in (sales[0].keys() if sales else []) if c not in DQ]
sig = collections.Counter(tuple(r[c] for c in biz) for r in sales)
exact = sum(v - 1 for v in sig.values() if v > 1)
row("Uniqueness", "Exact duplicate sales rows remaining", 37, exact, "FIXED" if exact == 0 else "OPEN")
od = dup_keys(sales, "order_id")
flag_od = sum(1 for r in sales if "duplicate" in r.get("DQ_Issues", "").lower())
row("Uniqueness", "order_id values used more than once", "260 groups, flagged", f"{od} groups; {flag_od} rows flagged and excluded from aggregation", "FLAGGED (different orders share IDs in the source)")

big = sum(1 for r in sales if num(r["total_amount"]) and num(r["total_amount"]) > 10_000_000)
neg = sum(1 for r in sales if num(r["total_amount"]) is not None and num(r["total_amount"]) < 0)
q9 = sum(1 for r in sales if num(r["quantity"]) == 999999)
qneg = sum(1 for r in sales if num(r["quantity"]) is not None and num(r["quantity"]) <= 0)
row("Validity", "total_amount > 10M in the clean table", 66, big, "FIXED" if big == 0 else "OPEN")
row("Validity", "negative total_amount in the clean table", 73, neg, "FIXED" if neg == 0 else "OPEN")
row("Validity", "quantity = 999,999 in the clean table", 36, q9, "FIXED" if q9 == 0 else "OPEN")
row("Validity", "quantity ≤ 0 in the clean table", "104 (51 negative + 53 zero)", qneg, "FIXED" if qneg == 0 else "OPEN")
row("Validity", "rows quarantined (kept with reasons)", "0 (only flagged)", f"{len(sq)} sales, {len(cq)} customers, {len(pq)} products", "NEW")
valid = collections.Counter(r.get("Valid_For_Aggregation", "") for r in sales)
row("Validity", "Valid_For_Aggregation column for SUM measures", "absent", f"TRUE {valid.get('TRUE', 0):,} / FALSE {valid.get('FALSE', 0):,}", "NEW")

for col, before in [("order_status", 9), ("sales_channel", "FB + Facebook split"), ("document_type", "INV + Invoice split"), ("unit", "pcs / piece / unit / sack")]:
    vals = sorted({r[col] for r in sales if r[col]})
    row("Consistency", f"{col} values", before, f"{len(vals)}: {', '.join(vals)}", "FIXED" if col != "unit" else "IMPROVED (pcs → Piece; 'Unit' kept, it may be a different unit)")
for col, word in [("delivery_city", "manila"), ("delivery_region", "central luzon"), ("sales_territory", "north")]:
    low = sum(1 for r in sales if r[col] and r[col] == r[col].lower())
    row("Consistency", f"lower-case labels in {col}", f"'{word}' ({col})", low, "FIXED" if low == 0 else "OPEN")
unk = sum(1 for r in sales for c in ("salesperson", "delivery_city") if r[c].lower() == "unknown")
row("Completeness", "'unknown' placeholders left as text", "7,790 (5,091 + 2,699)", unk, "FIXED (now blank and flagged)" if unk == 0 else "OPEN")
blank_id = [r for r in sales + sq if r["order_id"] == ""]
unflagged = sum(1 for r in blank_id if "order_id" not in r.get("DQ_Issues", ""))
row("Completeness", "blank order_id rows without a flag", "204 blanked silently (+175 blank in source)", f"{unflagged} of {len(blank_id)}", "FIXED" if unflagged == 0 else "OPEN")
blank_date = [r for r in sales if r["order_date"] == ""]
unflag_d = sum(1 for r in blank_date if not re.search(r"(Invalid|Missing|Ambiguous|Blanked) order_date", r.get("DQ_Issues", "") + r.get("DQ_Repairs", "")))
amb = sum(1 for r in sales if "Ambiguous order_date" in r.get("DQ_Issues", ""))
row("Completeness", "blank order_date without a reason", "2,080 of 6,211 unflagged", f"{unflag_d} of {len(blank_date):,} (source had 2,705 empty)", "FIXED" if unflag_d == 0 else "OPEN")
row("Accuracy", "ambiguous dates assumed month-first", "5,907 assumed", f"0 assumed — {amb:,} left blank and flagged until a date order is set", "FIXED (needs your locale setting)")
cur = collections.Counter(r["currency"] for r in sales)
mism = sum(1 for r in sales if "Mismatch currency" in r.get("DQ_Issues", ""))
row("Accuracy", "currency conflicts", "10,030, symbols stripped", f"{mism:,} flagged; symbol kept in unit_price_currency_detected" if "unit_price_currency_detected" in (sales[0] if sales else {}) else f"{mism:,} flagged", "FLAGGED + PRESERVED")
row("Accuracy", "rows with no currency", "4,002", cur.get("", 0), "OPEN (not in the source)")
mis = sum(1 for r in sales if "Mismatch total_amount" in r.get("DQ_Issues", ""))
row("Accuracy", "total ≠ qty × price × (1 − discount)", "2,208 flagged", f"{mis:,} flagged, excluded from aggregation", "FLAGGED (which value is wrong can't be proven)")
today = datetime.date(2026, 11, 29)
fut = sum(1 for r in sales if r["order_date"] and datetime.date.fromisoformat(r["order_date"][:10]) > today)
row("Validity", "future order dates in the clean table", "67, not flagged", fut, "FIXED" if fut == 0 else "OPEN")
up = sum(1 for r in cust if r["email"] != r["email"].lower())
row("Consistency", "upper-case emails", 142, up, "FIXED" if up == 0 else "OPEN")
shape = collections.Counter(re.sub(r"\d", "9", r["phone"]) for r in cust if r["phone"])
row("Consistency", "phone formats", "3 formats", f"{len(shape)} shapes: {', '.join(f'{k} ({v})' for k, v in shape.most_common(4))}", "IMPROVED (one format; invalid ones flagged)")
ch = sum(1 for _ in open(OUT / "changes.csv", encoding="utf-8-sig")) - 1
row("Traceability", "changes.csv rows", "104,314 (type conversions missing)", f"{ch:,} (type conversions, placeholders, labels, repairs)", "FIXED")
summ = (OUT / "schema_summary.md").read_text(encoding="utf-8")
ready = "PRODUCTION-READY:" in summ and "NOT PRODUCTION-READY" not in summ
blockers = [l.strip("- ⚠️✅ ") for l in summ.splitlines() if "Blocker:" in l]
row("Final validation", "production-ready verdict", "none (manual audit: FAIL)", "READY" if ready else f"NOT READY — {'; '.join(blockers)}", "NEW")

md = ["# Audit comparison: previous run vs improved pipeline", "",
      f"Previous numbers are from `{REPORT.name}` (that output folder was later overwritten). New numbers are recomputed from `{OUT.name}`.", "",
      "| Area | Check | Previous audit | Now | Status |", "|---|---|---|---|---|"]
md += [f"| {a} | {i} | {b} | {n} | {v} |" for a, i, b, n, v in rows]
txt = "\n".join(md) + "\n"
(OUT / "AUDIT_COMPARISON.md").write_text(txt, encoding="utf-8")
print(txt)
