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
| `<Sheet>.parquet` | One file per table. Load these into Power BI. Sheets with the same columns (Jan, Feb, Mar…) are combined into one. |
| `<Sheet>.csv` | The same data, which you can open in Excel to check it |
| `value_mappings.csv` | Every label DataPrep changed (e.g. `APAC` became `Asia Pacific`) and why |
| `rejected_values.csv` | Values that couldn't be converted (left blank, never silently lost) |
| `claude_prompt.md` | The prompt for Claude (same as the **Copy prompt** button) |
| `schema_summary.md` | The full report: quality checks, relationships, everything that was cleaned |

Every data table has a **DQ_Issues** column. It's blank for clean rows. Otherwise it says what was
repaired or what looks wrong, for example *Filled Category: from Products*,
*Corrected Quantity: -3 → 3*, or *Orphan CustomerID*.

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
- Numbers stored as text: `$1,200.50`, `USD 1078.42`, `210,22`, `(300)`, `15%`
- Dates in mixed formats (`2024.09.27`, `July 07, 2024`, `06-12-2023`, real Excel dates).
  The day/month order is worked out from the data.
- Percent written two ways in one column (`10` and `0.10`)
- Label variants: `europe`, `Europe.`, `EU` and `APAC` all become one spelling; so do `Cole, Daniel`
  and `Daniel Cole`; `Elec.` becomes `Electronics`
- Duplicate IDs (e.g. the same OrderID twice)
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
- **Dates look wrong (month and day swapped)**: under *More options*, change *Text dates like 03/04/2026 mean*.
  Rows where the order had to be guessed are marked *Ambiguous* in DQ_Issues.
