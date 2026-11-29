"""Score DataPrep's simulation output against the generator's ground truth."""
import csv, re, sys, pathlib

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


def distinct(rows, col):
    return len({r[col] for r in rows if r[col] != ""})


def total(rows, col, cond=lambda r: True):
    return round(sum(float(r[col]) for r in rows if r[col] != "" and cond(r)), 2)


def prompt(name):
    return (SIM / "output" / name / "claude_prompt.md").read_text(encoding="utf-8")


# ---------------------------------------------------------------- sales
n = "sales_register_q1_2025"; t = truth(n); r = load(n, "Jan_2025")
check(n, "1,200 rows after removing 3 duplicate invoices", len(r) == 1200, len(r))
for c, k in [("Region", 5), ("Category", 6), ("Sales_Person", 5), ("Product_Code", 36)]:
    check(n, f"{c}: {k} values", distinct(r, c) == k, distinct(r, c))
check(n, "Net_Amount total to the cent", total(r, "Net_Amount") == num(t, r"Net_Amount total: ([\d.]+)"), total(r, "Net_Amount"))
check(n, "Disc_Pct within 0–0.15", max(float(x["Disc_Pct"]) for x in r) <= 0.15)

n = "sales_pipeline_crm"; t = truth(n); r = load(n, "Opportunities")
check(n, "500 opportunities", len(r) == 500, len(r))
for c, k in [("Stage", 6), ("Lead_Source", 5), ("Owner", 4)]:
    check(n, f"{c}: {k} values", distinct(r, c) == k, distinct(r, c))
won = total(r, "Amount_PHP", lambda x: x["Stage"] == "Closed Won")
check(n, "Closed Won total", won == num(t, r"Closed Won amount total: ([\d.]+)"), won)
check(n, "Probability within 0–1", all(0 <= float(x["Probability"]) <= 1 for x in r))
orph = sum("Orphan" in x["DQ_Issues"] for x in r)
check(n, "orphan Account IDs flagged", orph == int(num(t, r"- (\d+) opportunities reference")), orph)
check(n, "close-before-created flagged", any("Date order" in x["DQ_Issues"] for x in r))
check(n, "owner names masked in prompt", "Carla Ramos" not in prompt(n))

n = "sales_store_report_eu"; t = truth(n); r = load(n, "Weekly_Sales")
check(n, "182 weekly rows", len(r) == 182, len(r))
check(n, "Revenue_EUR total (1.234,56 format)", total(r, "Revenue_EUR") == num(t, r"Revenue_EUR total ([\d.]+)"), total(r, "Revenue_EUR"))
check(n, "Country: 4 values (Deutschland/DE → Germany…)", distinct(r, "Country") == 4, distinct(r, "Country"))
check(n, "Week_Start are dates", all(re.fullmatch(r"\d{4}-\d{2}-\d{2}", x["Week_Start"]) for x in r))

# ---------------------------------------------------------------- hr
n = "hr_employee_master"; t = truth(n); r = load(n, "Employees")
check(n, "320 employees", len(r) == 320, len(r))
check(n, "Department: 5 values", distinct(r, "Department") == 5, distinct(r, "Department"))
check(n, "Status: 4 values", distinct(r, "Status") == 4, distinct(r, "Status"))
act = int(re.search(r"(\d+) Active", t).group(1))
check(n, f"{act} active employees", sum(x["Status"] == "Active" for x in r) == act, sum(x["Status"] == "Active" for x in r))
check(n, "active payroll total", total(r, "Monthly_Salary", lambda x: x["Status"] == "Active") == num(t, r"Active employees ([\d.]+)"))
lv = load(n, "Leave_Balances")
check(n, "Leave_Type: 2 values (VL/SL)", distinct(lv, "Leave_Type") == 2, distinct(lv, "Leave_Type"))
p = prompt(n)
leaks = [v for x in r[:80] for v in (x["Full_Name"], x["Email"], x["Mobile_No"], x["Birth_Date"]) if v and v in p]
check(n, "no names / emails / mobiles / birth dates in prompt", not leaks, leaks[:3])

n = "hr_attendance_q1_2025"; t = truth(n); r = load(n, "cleaned_data")
check(n, "2,400 attendance rows", len(r) == 2400, len(r))
check(n, "Hours_Worked total (8:30 / 8 hrs)", total(r, "Hours_Worked") == num(t, r"total ([\d.]+)"), total(r, "Hours_Worked"))
check(n, "Status: 4 values (P/A/L/OL)", distinct(r, "Status") == 4, distinct(r, "Status"))

# ---------------------------------------------------------------- finance
n = "fin_general_ledger_h1"; t = truth(n); r = load(n, "GL_Entries")
check(n, "800 lines", len(r) == 800, len(r))
d, c = total(r, "Debit"), total(r, "Credit")
check(n, "debits = credits = truth", d == c == num(t, r"Credit total = ([\d.]+)"), (d, c))
check(n, "Account_Code: 14 values, leading zeros kept", distinct(r, "Account_Code") == 14 and all(x["Account_Code"].startswith("0") for x in r), distinct(r, "Account_Code"))
check(n, "no false orphans", not any("Orphan" in x.get("DQ_Issues", "") for x in r))
check(n, "Cost_Center: 4 values", distinct(r, "Cost_Center") == 4, distinct(r, "Cost_Center"))

n = "fin_budget_vs_actual_2025"; t = truth(n); r = load(n, "BvA_2025")
check(n, "126 long rows", len(r) == 126, len(r))
check(n, "Budget total", total(r, "Value", lambda x: x["Measure"] == "Budget") == num(t, r"Budget total ([\d.]+)"))
check(n, "Actual total", total(r, "Value", lambda x: x["Measure"] == "Actual") == num(t, r"Actual total ([\d.]+)"))

n = "fin_accounts_payable_h1"; t = truth(n); r = load(n, "Invoices")
check(n, "350 invoices", len(r) == 350, len(r))
check(n, "Currency column present", "Currency" in r[0])
for cur, val in re.findall(r'"(\w{3}) ([\d.]+)"', t):
    got = total(r, "Amount", lambda x, cur=cur: x.get("Currency") == cur)
    check(n, f"{cur} total kept separate", got == float(val), got)
check(n, "Status: 4 values", distinct(r, "Status") == 4, distinct(r, "Status"))
check(n, "mixed-currency warning in prompt", "mixes currencies" in prompt(n))

n = "fin_expense_claims_h1"; t = truth(n); r = load(n, "cleaned_data")
check(n, "440 claims", len(r) == 440, len(r))
check(n, "Amount total (1234,50 + 1,234.50)", total(r, "Amount") == num(t, r"Amount total ([\d.]+)"), total(r, "Amount"))
check(n, "Category: 6 values", distinct(r, "Category") == 6, distinct(r, "Category"))
check(n, "Receipt is True/False", {x["Receipt"] for x in r} <= {"TRUE", "FALSE"}, {x["Receipt"] for x in r})
check(n, "Status: 4 values", distinct(r, "Status") == 4, distinct(r, "Status"))

n = "fin_cashflow_statement_h1"; r = load(n, "Cash_Flow_2025")
check(n, "54 long rows (computed line dropped)", len(r) == 54, len(r))
check(n, "Section column: 3 sections", distinct(r, "Section") == 3 if "Section" in r[0] else False)

# ---------------------------------------------------------------- technical
n = "it_helpdesk_tickets_h1"; t = truth(n); r = load(n, "Tickets")
check(n, "600 tickets", len(r) == 600, len(r))
for c, k in [("Priority", 4), ("Category", 5), ("Status", 4)]:
    check(n, f"{c}: {k} values", distinct(r, c) == k, distinct(r, c))
check(n, "Resolution time numeric in hours", "Resolution_Time_hours" in r[0])
check(n, "SLA_Met is True/False", {x["SLA_Met"] for x in r} <= {"TRUE", "FALSE", ""})
check(n, "requester emails masked", "@acme.ph" not in prompt(n))

# ---------------------------------------------------------------- logistics
n = "logistics_shipments_h1"; t = truth(n); r = load(n, "Shipments")
check(n, "700 shipments", len(r) == 700, len(r))
check(n, "Weight_kg total ('12,5 kg', '12.5kg')", total(r, "Weight_kg") == num(t, r"total ([\d.]+)"), total(r, "Weight_kg"))
for c, k in [("Carrier", 5), ("Destination", 6), ("Status", 4), ("Origin", 1)]:
    check(n, f"{c}: {k} values", distinct(r, c) == k, distinct(r, c))
check(n, "Transit_Days numeric", all(x["Transit_Days"] == "" or x["Transit_Days"].isdigit() for x in r))

# ---------------------------------------------------------------- report
passed = sum(1 for x in results if x[2])
cur = None
for name, what, ok, got in results:
    if name != cur:
        print(f"\n{name}")
        cur = name
    print(f"  {'PASS' if ok else 'FAIL'}  {what}" + ("" if ok else f"   (got {got})"))
print(f"\nSCORE: {passed} / {len(results)} checks passed")
