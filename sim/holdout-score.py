"""Score the hold-out set: behaviour on hard cases, not distinct-value counts."""
import csv, re, pathlib

H = pathlib.Path("/mnt/c/Users/IT Admin/Documents/Autism/DataPrep_Holdout")
results = []


def check(name, what, ok, got=""):
    results.append((name, what, ok, got))


def tables(name):
    return sorted(p.stem for p in (H / "output" / name).glob("*.csv") if p.stem not in ("value_mappings", "rejected_values", "dq_log", "removed_rows", "changes", "column_names", "before_after_summary") and not p.stem.endswith("_quarantine"))


def load(name, table):
    return list(csv.DictReader(open(H / "output" / name / f"{table}.csv", encoding="utf-8-sig")))


def truth(name):
    return (H / "truth" / f"{name}.txt").read_text(encoding="utf-8")


def text(name, f):
    p = H / "output" / name / f
    return p.read_text(encoding="utf-8-sig") if p.exists() else ""


def total(rows, col):
    return round(sum(float(r[col]) for r in rows if r.get(col, "") != ""), 2)


# H1 ---------------------------------------------------------------------------
n = "H1_ambiguous_numbers_and_dates"; t = truth(n)
us = load(n, "US_Ledger")
check(n, "US '1,234' amounts read as thousands (total exact)", total(us, "Amount_USD") == float(re.search(r"Amount_USD total = (\d+)", t).group(1)), total(us, "Amount_USD"))
check(n, "every ambiguous US amount flagged", sum("Ambiguous Amount_USD" in r.get("DQ_Issues", "") for r in us) == 120, sum("Ambiguous" in r.get("DQ_Issues", "") for r in us))
check(n, "ambiguity warning shown", "could mean" in text(n, "schema_summary.md"))
eu = load(n, "EU_Ledger")
check(n, "EU '1.234' = 1234 because the column proves decimal comma (total exact)", total(eu, "Betrag_EUR") == float(re.search(r"Betrag_EUR total = ([\d.]+)", t).group(1)), total(eu, "Betrag_EUR"))
check(n, "EU amounts not flagged as ambiguous", not any("Ambiguous" in r.get("DQ_Issues", "") for r in eu))
ev = load(n, "Events")
check(n, "unprovable dates are not guessed: left blank (no date order set)", all(r["Event_Date"] == "" for r in ev), [r["Event_Date"] for r in ev[:3]])
check(n, "all 60 unprovable dates flagged Ambiguous", sum("Ambiguous Event_Date" in r.get("DQ_Issues", "") for r in ev) == 60, sum("Ambiguous" in r.get("DQ_Issues", "") for r in ev))

# H2 / H3 ----------------------------------------------------------------------
for n in ("H2_line_items_many", "H3_line_items_rare"):
    tr = list(csv.DictReader(open(H / "truth" / f"{n}_rows.csv")))
    out = load(n, tables(n)[0])
    have = {(r["OrderID"], r["Line"], r["Product"], r["Qty"]) for r in out}
    missing = [x for x in tr if (x["OrderID"], x["Line"], x["Product"], x["Qty"]) not in have]
    check(n, f"every one of the {len(tr)} true order lines kept", not missing, f"{len(missing)} lost, e.g. {missing[:2]}")
    extra = len(out) - len(tr)
    flagged = sum(("Duplicate" in r.get("DQ_Issues", "")) for r in out)
    removed = text(n, "removed_rows.csv").count("\n") - 1 if text(n, "removed_rows.csv") else 0
    check(n, "the 6 pasted duplicate lines are removed or flagged", (extra <= 0 and removed >= 6) or flagged >= 6, f"extra rows {extra}, flagged {flagged}, removed {removed}")
    if n == "H3_line_items_rare":
        m = re.search(r"(SO-\d+): a second row", truth(n)).group(1)
        rr = text(n, "removed_rows.csv")
        cancelled = [r for r in out if r["OrderID"] == m and r["Status"] == "Cancelled"]
        check(n, "conflicting duplicate removed AND listed in removed_rows.csv (or kept and flagged)", (not cancelled and "Status" in rr) or any("duplicate" in r.get("DQ_Issues", "").lower() for r in cancelled), (len(cancelled), "Status" in rr))

# H4 ---------------------------------------------------------------------------
n = "H4_layouts_subtotals_two_tables"; t = truth(n)
rs = load(n, "Region_Sales")
check(n, "12 product rows kept, subtotal + grand total rows removed", len(rs) == 12, len(rs))
check(n, "'Total Care Plan' product rows kept (3)", sum(r["Product"] == "Total Care Plan" for r in rs) == 3, sum(r["Product"] == "Total Care Plan" for r in rs))
check(n, "Units total exact", total(rs, "Units") == float(re.search(r"Units total = ([\d.]+)", t).group(1)), total(rs, "Units"))
tb = tables(n)
cols = {tn: set(load(n, tn)[0].keys()) for tn in tb}
check(n, "side-by-side sheet split into Actual_Sales and Annual_Target tables",
      any({"Month", "Branch", "Actual_Sales"} <= c and "Annual_Target" not in c for c in cols.values()) and any({"Branch_Code", "Annual_Target"} <= c and "Actual_Sales" not in c for c in cols.values()), tb)
check(n, "stacked sheet split into Orders and Returns tables",
      any("Order_No" in c and "Return_ID" not in c for c in cols.values()) and any("Return_ID" in c for c in cols.values()), tb)

# H5 ---------------------------------------------------------------------------
n = "H5_people_meanings_master"
p = text(n, "claude_prompt.md")
people = ["Liza Flores", "Ramon Torres", "Joy Mendoza", "Kevin Ramos", "Carla Ramos", "Paolo Cruz"]
leak = [x for x in people if x in p]
check(n, "no person names in the prompt (Handled_By, Prepared_By, Contact_Person, Notes)", not leak, leak)
tr = {r["Request_ID"]: r for r in csv.DictReader(open(H / "truth" / f"{n}_rows.csv"))}
out = load(n, "Requests")
for col in ("Payment_Status", "Shipping", "Country"):
    wrong = [(r["Request_ID"], r[col], tr[r["Request_ID"]][col]) for r in out if r[col] != tr[r["Request_ID"]][col]]
    check(n, f"row-level {col}: 0 wrong", not wrong, f"{len(wrong)} wrong, e.g. {wrong[:3]}")

# H6 ---------------------------------------------------------------------------
n = "H6_100k_rows"; t = truth(n)
big = load(n, tables(n)[0])
secs = float(text(n, "time.txt").split("=")[1])
check(n, "100,000 rows out", len(big) == 100000, len(big))
check(n, "Amount total exact", total(big, "Amount") == float(re.search(r"Amount total = ([\d.]+)", t).group(1)), total(big, "Amount"))
check(n, f"finishes in under 60 s (took {secs:.1f} s)", secs < 60, secs)

exec(open("/mnt/c/Users/IT Admin/Documents/Autism/holdout-score-extra.py").read())

exec(open("/mnt/c/Users/IT Admin/Documents/Autism/holdout-score-h8.py").read())

passed = sum(1 for x in results if x[2])
cur = None
for name, what, ok, got in results:
    if name != cur:
        print(f"\n{name}")
        cur = name
    print(f"  {'PASS' if ok else 'FAIL'}  {what}" + ("" if ok else f"   ({got})"))
print(f"\nHOLD-OUT SCORE: {passed} / {len(results)} checks passed")
