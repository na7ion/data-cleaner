# DataPrep for Power BI: quick guide

DataPrep cleans messy Excel workbooks and saves them in a format Power BI loads directly.
It also writes a ready-made prompt you can paste into Claude to get a dashboard design.
**Your data stays on your computer.** Only the prompt text you choose to copy is shared,
and it never includes names, emails, or phone numbers.

## 1. Clean your file
1. Double-click **DataPrep.exe**. No installation needed.
2. Click **Add Excel files…**, or drag your file onto the window.
3. DataPrep labels each sheet:
   - **data table**: cleaned and loaded.
   - **report / pivot**: turned into a long table and used to double-check the totals.
   - **notes / README**: unticked, because it isn't data.

   Untick anything else you don't want.
4. Optional: type your department and what you want the dashboard to show.
5. Click **Clean & export**.

The files are saved in a **PowerBI_Ready** folder next to your Excel file:

| File | What it is |
|---|---|
| `<YourFile>_PowerBI.zip` | **Everything below in one file**, to send, attach or archive. Click **📦 Show the .zip** in the app. (Untick *Also put everything in one .zip file* under *More options* to skip it.) |
| `<YourFile>_cleaned.xlsx` | **Start here.** One workbook: a *Summary* sheet (before/after), one sheet per cleaned table, plus *Exceptions*, *Removed_Rows*, *Changes*, *Label_Changes* and *Column_Names* |
| `<Sheet>.parquet` | One file per table. Load these into Power BI. Sheets with the same columns (Jan, Feb, Mar…) are combined into one. |
| `<Sheet>.csv` | The same data as CSV |
| `before_after_summary.csv` | Rows in, removed, rows out, rows modified and rows flagged, per table |
| `dq_log.csv` | The exception report: one line per problem or repair (severity, type, column, detail) |
| `removed_rows.csv` | Every row taken out (blank, total, exact duplicate), **with its values** |
| `changes.csv` | Every changed cell: original value, new value, and why (for rollback) |
| `column_names.csv` | Original column name → output column name |
| `value_mappings.csv` | Every label that was changed (e.g. `APAC` → `Asia Pacific`), plus **SUGGESTED** merges that wait for your OK |
| `rejected_values.csv` | Values that couldn't be converted (left blank, never silently lost) |
| `claude_prompt.md` | The prompt for Claude (same as the **Copy prompt** button) |
| `schema_summary.md` | The full report: quality checks, relationships, before/after tables, everything that was cleaned |

Your original Excel file is **never changed**. To undo everything, just use the original again;
to undo one change, look it up in `changes.csv` or `removed_rows.csv`.

Every data table gets three quality columns:
- **DQ_Status**: *Clean*, *Repaired*, *Warning* or *Error*
- **DQ_Issues**: problems still in the data, e.g. *Orphan CustomerID*, *Invalid Email*,
  *Near-duplicate OrderID*, *Ambiguous Order_Date*, *Unusual Signup_Date*
- **DQ_Repairs**: what DataPrep fixed, e.g. *Filled Category: from Products*, *Corrected Quantity: -3 → 3*

**Near-duplicates** (same ID, one or two values different) are kept and flagged, not deleted.
Tick *Also remove near-duplicates* if you have checked them.

## 2. Load into Power BI
1. Choose **Get Data → More… → Parquet → Connect** and paste the path of each `.parquet` file.
   (**Copy Parquet file path** in the app copies the first one.)
2. Click **Load**.
3. In **Model view**, link the tables as listed under *Relationships* in `schema_summary.md`,
   e.g. `Sales.ProductID → Products.ProductID`.
4. Leave the *report / pivot* tables out of the model. They're only for checking totals.

When you get new data later, run DataPrep again and save to the same folder.
In Power BI, click **Refresh**.

## 3. Get your dashboard design from Claude
1. In the app, click **Copy prompt for Claude**.
2. Open Claude and paste with Ctrl+V.
3. Claude replies with the data model, DAX measures, and a page-by-page layout.

## What DataPrep fixes automatically
- Report titles above the headers, blank rows, Total / Subtotal rows (including "Europe Total")
- Numbers stored as text: `$1,200.50`, `USD 1078.42`, `-USD 413.16`, `210,22`, `(300)`, `15%`
- Notes and ranges in a number column (`Market price` holding `For dispose` or `15,000-20,000`):
  if at least half the column is numbers, it becomes a number column. The notes and ranges are left
  blank there, flagged, listed in `rejected_values.csv`, and kept word for word in a new
  `<column>_Note` column (e.g. `Market_price_Note`).
- Dates in mixed formats (`2024.09.27`, `July 07, 2024`, `06-12-2023`, `08-Jan-22`, real Excel dates).
  The day/month order is worked out from the data.
- Percent written two ways in one column (`10` and `0.10`)
- Label variants: `europe`, `Europe.`, `EU` and `APAC` all become one spelling; so do `Cole, Daniel`
  and `Daniel Cole`; `Elec.` becomes `Electronics`
- Duplicate IDs (e.g. the same OrderID twice, or the same OrderID + LineNo)
- Return lines: a row with a negative quantity whose revenue is the matching negative amount
  (e.g. Qty `-2`, Price `100`, Revenue `-200`) is kept, flagged **Return line**, and counted in totals.
  A negative quantity whose amounts don't add up is quarantined. See `allow_returns` below.
- Blanks that can be looked up: Category from the Products sheet, Region from Country, and similar
- Rows where Revenue ≠ Quantity × Price × (1 − Discount): the one wrong value is repaired when
  the other two (and the master sheet) agree. Otherwise the row is flagged.
- Pivot/report sheets: unpivoted, then compared against the cleaned data. The
  **Reconciliation** checks tell you whether the totals match.

## Problems?
- **"Windows protected your PC"**: click **More info → Run anyway**. (Your IT team can sign the app to remove this.)
- **"Could not create … is it open?"**: close the file in Power BI or Excel, then try again.
- **A label was changed wrongly, or two labels mean the same thing** (e.g. `Hotel` and `Lodging`):
  create `custom_mappings.csv` in the output folder and run again. It has three columns:

  ```
  Column,From,To
  Category,Hotel,Lodging
  Status,For Approval,Pending
  *,N/R,
  ```
  `*` means any column; an empty `To` blanks the value. Your rules are applied first.
  To turn automatic label changes off entirely, untick *Standardize labels* under *More options*.
- **Dates look wrong (month and day swapped), or many dates are blank and marked *Ambiguous***:
  when nothing in the file proves whether `03/04/2026` is 3 April or 4 March, DataPrep leaves the date
  blank and writes *Ambiguous* in DQ_Issues instead of guessing. If you know the order, change
  *Text dates like 03/04/2026 mean* under *More options*, or put `order = day_first` (or `month_first`)
  under `[dates]` in `dataprep_rules.ini`. Then run again.

## Rules you can change: `dataprep_rules.ini`
Every run writes **`dataprep_rules_template.ini`** to the output folder. Copy it to
**`dataprep_rules.ini`** (in the output folder, or next to your Excel file), edit it, and run again.

| Section | What it controls | Example |
|---|---|---|
| `[dates]` | How to read dates like 03/04/2026 when nothing proves the order. `auto` (default) leaves them **blank and flagged**. | `order = day_first` |
| `[rules]` | Allowed range per column (matched by name). Values outside are flagged as **Rule** violations and quarantined. A built-in rule that most of a column breaks (e.g. `discount = 0..1` on whole percents) is not applied and is reported instead; a rule you set here always applies. Zero quantities are allowed by default. `allow_returns = yes` (default) keeps consistent return lines; `no` quarantines every negative quantity. | `quantity = >0..10000`, `discount = 0..1`, `allow_returns = no` |
| `[sentinels]` | Filler numbers that mean "unknown". By default an all-9s number (9999, 999999) counts only when it is far outside the column's normal values (more than 20× the median); values you list here always count. | `values = -1, 12345` |
| `[currency]` | Exchange rates. With a base and rates, converted columns like `unit_price_PHP` are added. | `base = PHP`, `USD = 56.50` |
| `[quarantine]` | What goes to quarantine: placeholder numbers, rule violations, duplicate master IDs, outliers | `outliers = yes` |
| `[labels]` | Standard labels for any column (`*` = all columns) | `order_status = PENDNG => Pending` |

## Clean, flagged and quarantined rows
- **Clean table** (`<Table>.parquet`): every row that can be used. It always has four quality
  columns, even when every row is clean, so a Power BI refresh never loses them:
  `Valid_For_Aggregation`, `DQ_Status` (Clean / Repaired / Warning / Error), `DQ_Issues`, `DQ_Repairs`.
- **`Valid_For_Aggregation = FALSE`** means the row's *amounts* must not be added up: an outlier, a
  near-duplicate, a placeholder or rule violation, an amount with no exchange rate, or an amount
  that is still blank or invalid. Filter on `Valid_For_Aggregation = TRUE` in your sums.
  Rows with a problem in a *descriptive* field only (an orphan CustomerID, an unreadable date) stay
  `TRUE`, because their amounts are real and leaving them out would understate the totals. They
  have `DQ_Status = Error` or `Warning`; filter on `DQ_Status` too if you want only fully clean rows.
- **Quarantine table** (`<Table>_quarantine.parquet`): rows taken out of the clean table, each
  with its **`Quarantine_Reason`**: a placeholder number (999999), a business-rule violation, or a
  second version of a master ID. They are **not deleted**. Review them; don't load them into the model.
  If **more than half** of a table would be quarantined, nothing is moved: that almost always means a
  rule doesn't fit the table, so the rows stay (flagged) and the run is NOT PRODUCTION-READY.
- **Removed rows** (`removed_rows.csv`): only blank rows, total rows and exact copies, each with its values.

## Production-ready check
The first quality check gives one of three verdicts:

| Verdict | Meaning |
|---|---|
| **PRODUCTION-READY** | Nothing left to review. |
| **PRODUCTION-READY WITH WARNINGS** | Safe to load: the totals are right. Each *Review* line below it names rows or columns a person should look at (orphan IDs, unreadable or ambiguous dates, quarantined rows, near-duplicates…). |
| **NOT PRODUCTION-READY** | Loading as-is would give wrong totals. Each *Blocker* line says what to fix. |

The blockers are:
- an empty table, or one where most rows break a rule
- amounts that couldn't be converted (a currency with no rate in `[currency]`)
- currencies mixed with no exchange rate at all
- a placeholder number or rule violation still in a clean table
- a master ID that repeats, or a fact ID that repeats among rows that count in totals
- a measure or date column that is still text

## IDs, names and privacy
- **ID and code columns** (OrderID, SKU, Account_Code, references…) are never turned into numbers
  when they hold codes like `AB-12` or `0101`, never re-spelled, and never merged by punctuation:
  `ORD0003` and `ORD-0003` stay two orders, `0101` and `101` two codes. The one fix applied is the
  letter case of a code that already exists (`p1021` → `P1021` when the master has `P1021`).
- **People's names** are never merged automatically. `Andersen` vs `Anderson` is only *suggested*
  in `value_mappings.csv`.
- **The Claude prompt** shows real values only for business-category columns (Region, Status,
  Category, Channel…). Names, emails, phones, IDs and free text appear as patterns such as
  `"XXX-9999"`. Tick *Also show example values* under *More options* to include more, or
  *Strict privacy* to hide even the categories.

## Re-running and output files
- A run into the same folder first deletes the files the previous run wrote (they are listed in
  `dataprep_manifest.txt`), so Power BI never picks up an old table next to the new ones. Your own
  files there (`dataprep_rules.ini`, `custom_mappings.csv`, anything else) are never touched.
- If a run fails, it removes what it had half-written and leaves `DATAPREP_FAILED.txt` with the reason.
- In the CSV files, text that Excel would run as a formula (`=HYPERLINK(…)`, `@SUM(…)`) starts with
  an apostrophe so it opens as plain text. The Parquet files keep the original value.
- Excel cells hold at most 32,767 characters; longer text is cut in the `.xlsx` only.
- A sheet with a stray value far below or to the right of the data (e.g. in cell XFD1048576) is
  refused with a message: delete the empty rows and columns after your table and save again.
