# Pre-test checklist: what DataPrep does

Status of each checklist item. ✅ = built and covered by an automated test.

## A. Data integrity
| Item | How | Test |
|---|---|---|
| ✅ Preserve the original datasets separately | Sheets with different columns always stay separate tables; only identical layouts are stacked (switchable). Two tables on one sheet are split. | pilot, H4 |
| ✅ Retain original column names and records | The source file is never modified. `column_names.csv` maps each original header to its output name; `changes.csv` keeps every original value; *Keep original column names* is an option. | H1–H7 output check |
| ✅ Remove exact duplicate records | Removed when the table has an ID (e.g. OrderID) and logged with their values; tables without an ID flag them (removal is an option) | pilot, sim, H2 |
| ✅ Detect near-duplicates without deleting them | Same ID with 1–2 values different → kept and flagged *Near-duplicate*; removal is an option | pilot (6), H3, H7 |
| ✅ Identify missing and null values | N/A, -, null, #N/A → blank; filled-before/after per column in the before/after summary; blanks that block a check are flagged | sim, H7 |

## B. Data standardization
| Item | How | Test |
|---|---|---|
| ✅ Text casing and whitespace | Always | sim row-level |
| ✅ Spelling inconsistencies where rules exist | Built-in rules + `custom_mappings.csv`; word-changing merges only suggested | sim row-level (0 wrong) |
| ✅ Order statuses and payment methods | Label rules (codes like Pd, WIP, P1–P4) + custom mappings; meaning-changing words never merged | H5, sim |
| ✅ Booleans (Yes/No/Y/N/TRUE/FALSE) | → True/False column | sim (Receipt, SLA_Met) |

## C. Data type conversion
| Item | How | Test |
|---|---|---|
| ✅ Quantities and prices to numbers | Incl. currency, units (12.5 kg), decimal commas | pilot, sim |
| ✅ Normalize date formats | Mixed text formats, Excel dates and serials → YYYY-MM-DD | pilot, sim |
| ✅ Flag ambiguous or invalid dates | *Ambiguous* (no day/month proof), *Invalid* (unreadable), *Unusual* (1900-01-01 placeholders, far future, decades off), *Date order* (end before start) | H1, H7, sim |
| ✅ Currency symbols and thousands separators | Mixed currencies split into a Currency column; ambiguous 1,234 flagged | H1, sim AP |
| ✅ Identify invalid numeric values | `rejected_values.csv` + *Invalid* flag | unit tests |

## D. Data validation
| Item | How | Test |
|---|---|---|
| ✅ Negative and zero quantities | *Invalid Quantity* | pilot |
| ✅ Unusually high values / outliers | > 50× the median for quantity and price columns (deliberately conservative) | pilot |
| ✅ Validate emails and phone numbers | *Invalid Email*; *Invalid* / *Unusual Mobile* (bad characters, 7–15 digits, or a length unlike the rest of the column) | H7 |
| ✅ Customer and product references | *Orphan* flags, matching to master lists | pilot, sim |
| ✅ Inconsistent totals and discounts | Revenue = Qty × Price × (1 − Disc), discounts outside 0–100%, percent scale, report reconciliation | pilot, sim |

## E. Export and reporting
| Item | How | Test |
|---|---|---|
| ✅ Separate exception report | `dq_log.csv` and the *Exceptions* sheet in the workbook | H1–H7 output check |
| ✅ Records modified / removed / flagged | Headline line in the app and the report; per table in `before_after_summary.csv` | H1–H7: rows in = removed + rows out |
| ✅ Export to Excel and CSV | `<file>_cleaned.xlsx` (typed cells, filters, frozen header) + CSV + Parquet | H1–H7 output check |
| ✅ Preserve original data for rollback | Source untouched; `removed_rows.csv` holds each removed row's values; `changes.csv` holds each changed cell's original value | H1–H7 output check |
| ✅ Before-and-after summary | Per table (rows in → removed → out, modified, flagged) and per column (filled, distinct, cells changed, rows flagged) | H1–H7 output check |

## Known limits
- Outlier detection is a simple rule, not statistics per group.
- Phone validation checks format and consistency, not whether a number exists.
- Excel sheets hold at most 1,048,575 rows; bigger tables are complete in CSV/Parquet, and a warning says so.
