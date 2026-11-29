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
| `[rules]` | Allowed range per column (matched by name). Values outside are flagged as **Rule** violations and quarantined. `allow_returns = yes` (default) keeps consistent return lines; `no` quarantines every negative quantity. | `quantity = >0..10000`, `discount = 0..1`, `allow_returns = no` |
| `[sentinels]` | Filler numbers that mean "unknown" (all-9s like 999999 by default) | `values = -1, 12345` |
| `[currency]` | Exchange rates. With a base and rates, converted columns like `unit_price_PHP` are added. | `base = PHP`, `USD = 56.50` |
| `[quarantine]` | What goes to quarantine: placeholder numbers, rule violations, duplicate master IDs, outliers | `outliers = yes` |
| `[labels]` | Standard labels for any column (`*` = all columns) | `order_status = PENDNG => Pending` |

## Clean, flagged and quarantined rows
- **Clean table** (`<Table>.parquet`): every row that can be used. Each row has `DQ_Status`
  (Clean / Repaired / Warning / Error). Use **`Valid_For_Aggregation = TRUE`** in Power BI sums.
- **Quarantine table** (`<Table>_quarantine.parquet`): rows taken out of the clean table, each
  with its **`Quarantine_Reason`**: a placeholder number (999999), a business-rule violation, or a
  second version of a master ID. They are **not deleted**. Review them; don't load them into the model.
- **Removed rows** (`removed_rows.csv`): only blank rows, total rows and exact copies, each with its values.

## Production-ready check
The first quality check says either **PRODUCTION-READY** or **NOT PRODUCTION-READY**, followed by the
blockers. The blockers are:
- a master ID that still repeats
- a placeholder number or rule violation still in a clean table
- a measure column that is still text
- a date column that is still text
- currencies mixed with no exchange rate
