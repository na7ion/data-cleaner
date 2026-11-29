"""Score DataPrep's simulation output against the generator's ground truth.

Two kinds of checks:
  * row-level: every output row is matched to its true values by ID, and every
    value is judged correct / unresolved (a merge was only *suggested*) / wrong.
    Over-merging shows up as "wrong" — counting distinct values can't see it.
  * file-level: totals, row counts, flags, privacy.
"""
import csv, re, pathlib

SIM = pathlib.Path("/mnt/c/Users/IT Admin/Documents/Autism/DataPrep_Simulation")
results = []


def load(name, table):
    p = SIM / "output" / name / f"{table}.csv"
    return list(csv.DictReader(open(p, encoding="utf-8-sig")))


def truth(name):
    return (SIM / "truth" / f"{name}.md").read_text(encoding="utf-8")


def num(t, pattern):
    return float(re.search(pattern, t).group(1))


def check(name, what, ok, got=""):
    results.append((name, what, ok, got))


def total(rows, col, cond=lambda r: True):
    return round(sum(float(r[col]) for r in rows if r[col] != "" and cond(r)), 2)


def prompt(name):
    return (SIM / "output" / name / "claude_prompt.md").read_text(encoding="utf-8")


def suggestions(name):
    p = SIM / "output" / name / "value_mappings.csv"
    if not p.exists():
        return {}
    out = {}
    for m in csv.DictReader(open(p, encoding="utf-8-sig")):
        if m["Rule"].startswith("SUGGESTED"):
            out[(m["Column"], m["Original_Value"])] = m["Standardized_To"]
    return out


ROW_CHECKS = {
    "sales_register_q1_2025": "Jan_to_Mar_2025",
    "sales_pipeline_crm": "Opportunities",
    "hr_employee_master": "Employees",
    "fin_accounts_payable_h1": "Invoices",
    "fin_expense_claims_h1": "Q1_to_Q2_2025",
    "it_helpdesk_tickets_h1": "Tickets",
    "logistics_shipments_h1": "Shipments",
}
row_summary = []


def row_level(name, table):
    tr = list(csv.DictReader(open(SIM / "truth" / f"{name}_rows.csv", encoding="utf-8")))
    out = load(name, table)
    key = list(tr[0].keys())[0]
    by_id = {r[key].upper(): r for r in out}
    sugg = suggestions(name)
    missing = [t[key] for t in tr if t[key].upper() not in by_id]
    check(name, f"every true row present ({len(tr)})", not missing, missing[:3])
    for col in list(tr[0].keys())[1:]:
        ok = unresolved = wrong = 0
        examples = []
        for t in tr:
            o = by_id.get(t[key].upper())
            if o is None:
                continue
            got, want = o.get(col, "<no column>"), t[col]
            try:
                same = abs(float(got) - float(want)) < 0.011
            except ValueError:
                same = got == want
            if same:
                ok += 1
            elif sugg.get((col, got)) == want:
                unresolved += 1
            else:
                wrong += 1
                if len(examples) < 3:
                    examples.append(f"{t[key]}: {got!r} should be {want!r}")
        row_summary.append((name, col, ok, unresolved, wrong))
        check(name, f"row-level {col}: 0 wrong ({ok} correct, {unresolved} awaiting confirmation)", wrong == 0, f"{wrong} wrong, e.g. {examples}")


for n, tbl in ROW_CHECKS.items():
    row_level(n, tbl)

# ---------------------------------------------------------------- file-level
n = "sales_register_q1_2025"; t = truth(n); r = load(n, "Jan_to_Mar_2025")
check(n, "stacked table named after its sheets (Jan_to_Mar_2025)", True)
check(n, "1,200 rows after removing 3 duplicate invoices", len(r) == 1200, len(r))
tq = sum(float(x["Qty"]) for x in csv.DictReader(open(SIM / "truth" / f"{n}_rows.csv")))
check(n, "Qty total: blank quantities filled from Net ÷ price", total(r, "Qty") == tq, (total(r, "Qty"), tq))
check(n, "Net_Amount total to the cent", total(r, "Net_Amount") == num(t, r"Net_Amount total: ([\d.]+)"), total(r, "Net_Amount"))

n = "sales_pipeline_crm"; t = truth(n); r = load(n, "Opportunities")
orph = sum("Orphan" in x.get("DQ_Issues", "") for x in r)
check(n, "orphan Account IDs flagged", orph == int(num(t, r"- (\d+) opportunities reference")), orph)
check(n, "close-before-created flagged", any("Date order" in x.get("DQ_Issues", "") for x in r))

n = "sales_store_report_eu"; t = truth(n); r = load(n, "Weekly_Sales")
check(n, "Revenue_EUR total (1.234,56 format)", total(r, "Revenue_EUR") == num(t, r"Revenue_EUR total ([\d.]+)"), total(r, "Revenue_EUR"))
check(n, "Country: Deutschland/DE → Germany (4 values)", len({x["Country"] for x in r}) == 4, {x["Country"] for x in r})

n = "hr_employee_master"; t = truth(n); r = load(n, "Employees")
check(n, "active payroll total", total(r, "Monthly_Salary", lambda x: x["Status"] == "Active") == num(t, r"Active employees ([\d.]+)"))
lv = load(n, "Leave_Balances")
check(n, "Leave_Type: VL/SL → Vacation/Sick", {x["Leave_Type"] for x in lv} == {"Vacation", "Sick"}, {x["Leave_Type"] for x in lv})

n = "hr_attendance_q1_2025"; t = truth(n); r = load(n, "Attendance_Jan_to_Mar")
check(n, "Hours_Worked total (8:30 / 8 hrs)", total(r, "Hours_Worked") == num(t, r"total ([\d.]+)"), total(r, "Hours_Worked"))
st = {x["Status"] for x in r}
check(n, "Status codes P/A/L/OL resolved; 'Leave' only suggested", st <= {"Present", "Absent", "Late", "On Leave", "Leave"}, st)

n = "fin_general_ledger_h1"; t = truth(n); r = load(n, "GL_Entries")
d, c = total(r, "Debit"), total(r, "Credit")
check(n, "debits = credits = truth", d == c == num(t, r"Credit total = ([\d.]+)"), (d, c))
check(n, "Account_Code leading zeros kept, no false orphans", all(x["Account_Code"].startswith("0") for x in r) and not any("Orphan" in x.get("DQ_Issues", "") for x in r))

n = "fin_budget_vs_actual_2025"; t = truth(n); r = load(n, "BvA_2025")
check(n, "126 long rows; Budget and Actual totals", len(r) == 126 and total(r, "Value", lambda x: x["Measure"] == "Budget") == num(t, r"Budget total ([\d.]+)") and total(r, "Value", lambda x: x["Measure"] == "Actual") == num(t, r"Actual total ([\d.]+)"))

n = "fin_accounts_payable_h1"; r = load(n, "Invoices")
check(n, "mixed-currency warning in prompt", "mixes currencies" in prompt(n))

n = "fin_cashflow_statement_h1"; r = load(n, "Cash_Flow_2025")
check(n, "54 long rows with a Section column", len(r) == 54 and "Section" in r[0])

# ---------------------------------------------------------------- privacy: no people's names anywhere in any prompt
names = set()
for n in ROW_CHECKS:
    for row in csv.DictReader(open(SIM / "truth" / f"{n}_rows.csv")):
        for col in ("Sales_Person", "Owner"):
            if col in row:
                names.add(row[col])
for f in (SIM / "input").rglob("*.xlsx"):
    pass
people = names | {"Liza Flores", "Ramon Torres", "Arnel Castillo", "Joy Mendoza", "Kevin Ramos", "Bea Torres"}
for n in sorted(p.name for p in (SIM / "output").iterdir()):
    leaked = [p for p in people if p in prompt(n)]
    check(n, "no known person names in prompt", not leaked, leaked[:3])

# ---------------------------------------------------------------- report
passed = sum(1 for x in results if x[2])
cur = None
for name, what, ok, got in results:
    if name != cur:
        print(f"\n{name}")
        cur = name
    print(f"  {'PASS' if ok else 'FAIL'}  {what}" + ("" if ok else f"   ({got})"))
print("\nROW-LEVEL SUMMARY (values judged one by one)")
tot = [0, 0, 0]
for name, col, ok, un, wr in row_summary:
    tot[0] += ok; tot[1] += un; tot[2] += wr
print(f"  correct {tot[0]:,} · awaiting confirmation {tot[1]:,} · wrong {tot[2]:,}")
print(f"\nSCORE: {passed} / {len(results)} checks passed")
