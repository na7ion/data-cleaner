
# H8: the audit's failure patterns ---------------------------------------------
def q_rows(n, table):
    p = H / "output" / n / f"{table}_quarantine.csv"
    return list(csv.DictReader(open(p, encoding="utf-8-sig"))) if p.exists() else []


for n in ("H8_audit_fixes", "H8_audit_fixes_custom"):
    custom = n.endswith("custom")
    pr = load(n, "Products"); pq = q_rows(n, "Products")
    check(n, "master key unique: 8 products, one row each", len(pr) == 8 and len({r["Product_ID"] for r in pr}) == 8, len(pr))
    check(n, "junk product versions quarantined with a reason, good rows kept", len(pq) == 2 and all("Quarantined" in r["Quarantine_Reason"] for r in pq) and all(float(r["Unit_Cost"]) > 0 for r in pr), [(r["Product_ID"], r["Unit_Cost"]) for r in pq])
    cu = load(n, "Customers"); cq = q_rows(n, "Customers")
    check(n, "customers: 60 unique IDs, 3 duplicates quarantined", len(cu) == 60 and len({r["Customer_ID"] for r in cu}) == 60 and len(cq) == 3, (len(cu), len(cq)))
    od = load(n, "Orders"); oq = q_rows(n, "Orders")
    sent = [r for r in od if r["Qty"] and (float(r["Qty"]) <= 0 or float(r["Qty"]) == 99999)] + [r for r in od if r["Total"] and float(r["Total"]) >= 999999999]
    check(n, "no placeholder / invalid quantities or totals left in the clean Orders", not sent, len(sent))
    reasons = " ".join(r["Quarantine_Reason"] for r in oq)
    check(n, "quarantined orders keep their reasons (Placeholder, Rule)", "Placeholder Qty" in reasons and "Rule Qty" in reasons and "Placeholder Total" in reasons, reasons[:200])
    check(n, "IG → Instagram even though IG is more common", {r["Channel"] for r in od} <= {"Instagram", "Walk-in"}, {r["Channel"] for r in od})
    check(n, "Shiped → Shipped (equally common typo)", {r["Status"] for r in od} == {"Shipped"}, {r["Status"] for r in od})
    check(n, "currency written as PHP / USD", {r["Currency"] for r in od} <= {"PHP", "USD"}, {r["Currency"] for r in od})
    na = [r for r in od + oq if r["Order_ID"] == ""]
    check(n, "N/A order IDs blanked AND flagged", len(na) == 3 and all("Missing Order_ID: was" in r.get("DQ_Issues", "") for r in na), len(na))
    nd = [r for r in od if r["Order_Date"] == ""]
    check(n, "every blank Order_Date in the clean table has a reason", all(re.search(r"(Missing|Ambiguous|Invalid) Order_Date", r.get("DQ_Issues", "")) for r in nd), len(nd))
    check(n, "Valid_For_Aggregation column present", "Valid_For_Aggregation" in od[0])
    ch = list(csv.DictReader(open(H / "output" / n / "changes.csv", encoding="utf-8-sig")))
    check(n, "audit trail: type conversions and blanked placeholders logged, each with its source row", any(c["Reason"].startswith("text converted") for c in ch) and any(c["Reason"].startswith("placeholder") for c in ch) and all(c["Source_Row"] for c in ch), len(ch))
    summary = text(n, "schema_summary.md")
    amb = [r for r in od + oq if "Ambiguous Order_Date" in r.get("DQ_Issues", "")]
    if not custom:
        check(n, "unprovable dates left blank and flagged (no locale set)", bool(amb) and all(r["Order_Date"] == "" for r in amb), len(amb))
        check(n, "final validation: NOT production-ready (PHP + USD, no rate)", "NOT PRODUCTION-READY" in summary)
    else:
        check(n, "locale from dataprep_rules.ini: dates read day-first and flagged", bool(amb) and all(r["Order_Date"] != "" for r in amb) and "read as day-first" in amb[0]["DQ_Issues"], len(amb))
        ok = all(abs(float(r["Total_PHP"]) - float(r["Total"]) * (56 if r["Currency"] == "USD" else 1)) < 0.02 for r in od if r["Total"] and r["Currency"])
        check(n, "Total_PHP converted with the configured rate", "Total_PHP" in od[0] and ok)
        check(n, "configurable rule qty = >0..30 quarantines quantities above 30", all(float(r["Qty"]) <= 30 for r in od if r["Qty"]) and "Rule Qty" in reasons)
        check(n, "final validation: PRODUCTION-READY with rates configured", "PRODUCTION-READY:" in summary and "NOT PRODUCTION-READY" not in summary, [l for l in summary.splitlines() if "Blocker" in l][:3])
