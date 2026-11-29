
# H7 ---------------------------------------------------------------------------
n = "H7_contacts_dates_near_duplicates"; t = truth(n)
cu = load(n, tables(n)[0])
want = lambda pat: int(re.search(pat, t).group(1))
check(n, "invalid emails flagged", sum("Invalid Email" in r.get("DQ_Issues", "") for r in cu) == want(r"(\d+) invalid emails"), sum("Invalid Email" in r.get("DQ_Issues", "") for r in cu))
mob = sum(("Invalid Mobile" in r.get("DQ_Issues", "") or "Unusual Mobile" in r.get("DQ_Issues", "")) for r in cu)
fixed_plus = any(c["Column"] == "Mobile" and c["Original_Value"].startswith("++") for c in csv.DictReader(open(H / "output" / n / "changes.csv", encoding="utf-8-sig")))
check(n, "invalid / unusual mobile numbers flagged (a recoverable '++63…' is reformatted and logged instead)", mob == want(r"(\d+) invalid mobile") or (mob == want(r"(\d+) invalid mobile") - 1 and fixed_plus), (mob, fixed_plus))
check(n, "placeholder and far-future signup dates flagged", sum("Unusual Signup_Date" in r.get("DQ_Issues", "") for r in cu) == want(r"(\d+) unusual signup"), sum("Unusual Signup_Date" in r.get("DQ_Issues", "") for r in cu))
dup = [r for r in cu if r["Customer_ID"] == "CU-0050"]
check(n, "near-duplicate kept (both rows) and flagged, not deleted", len(dup) == 2 and any("Near-duplicate" in r.get("DQ_Issues", "") for r in dup), [(r["Mobile"], r.get("DQ_Issues", "")[:60]) for r in dup])
check(n, "201 rows in, 201 rows out", len(cu) == 201, len(cu))
check(n, "names and emails not in prompt", not any(x in text(n, "claude_prompt.md") for x in ("Santos", "@acme.ph")))

# outputs present for every file ---------------------------------------------
import zipfile
for d in sorted((H / "output").iterdir()):
    n = d.name
    xl = list(d.glob("*_cleaned.xlsx"))
    ok_x = bool(xl)
    sheets = []
    if ok_x:
        with zipfile.ZipFile(xl[0]) as z:
            wbxml = z.read("xl/workbook.xml").decode()
            sheets = re.findall(r'<sheet name="([^"]+)"', wbxml)
    check(n, "Excel workbook with Summary, Exceptions, Removed_Rows, Changes, Column_Names", ok_x and all(s in sheets for s in ("Summary", "Exceptions", "Removed_Rows", "Changes", "Column_Names")), sheets)
    check(n, "column_names.csv and before_after_summary.csv written", (d / "column_names.csv").exists() and (d / "before_after_summary.csv").exists())
    rm = d / "removed_rows.csv"
    if rm.exists():
        rows = list(csv.DictReader(open(rm, encoding="utf-8-sig")))
        check(n, "removed rows keep their values (rollback)", all(r["Row_Values"] or r["Why_Removed"] == "blank row" for r in rows), rows[:1])
    ba = list(csv.DictReader(open(d / "before_after_summary.csv", encoding="utf-8-sig")))
    bad = [r for r in ba if r["Rows_In"] and int(r["Rows_In"]) != int(r["Removed"]) + int(r["Quarantined"]) + int(r["Rows_Out"])]
    check(n, "before/after adds up: rows in = removed + quarantined + rows out", not bad, bad[:2])
    check(n, "source file not modified (checksum unchanged)", (d / "source_md5_before.txt").read_text() == (d / "source_md5_after.txt").read_text())
