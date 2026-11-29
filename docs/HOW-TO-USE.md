# DataPrep for Power BI: quick guide

DataPrep cleans messy Excel files and saves them in a format Power BI loads directly.
It also writes a ready-made prompt you can paste into Claude to get a dashboard design.
**Your data stays on your computer.** Only the prompt text you choose to copy is shared,
and it never includes names, emails, or phone numbers.

## 1. Clean your file
1. Double-click **DataPrep.exe**. No installation needed.
2. Click **Add Excel files…**, or drag your file onto the window.
3. Untick any sheets you don't want (for example a notes or lookup tab).
4. Choose how to handle the sheets:
   - **Stack all sheets into ONE table** if every sheet has the same columns (Jan, Feb, Mar…).
   - **One table per sheet** if the sheets hold different things (Sales, Products, Regions…).
5. Optional: type your department and what you want the dashboard to show.
6. Click **Clean & export**.

The files are saved in a **PowerBI_Ready** folder next to your Excel file:

| File | What it is |
|---|---|
| `cleaned_data.parquet` | Load this into Power BI |
| `cleaned_data.csv` | The same data, which you can open in Excel to check it |
| `claude_prompt.md` | The prompt for Claude (same as the **Copy prompt** button) |
| `schema_summary.md` | A report of every column and everything that was cleaned |

## 2. Load into Power BI
1. In the app, click **Copy Parquet file path**.
2. Open Power BI Desktop and choose **Get Data → More… → Parquet → Connect**.
3. Paste the path (Ctrl+V), click **OK**, then **Load**.

When you get new data later, run DataPrep again and save to the same folder.
In Power BI, click **Refresh**.

## 3. Get your dashboard design from Claude
1. In the app, click **Copy prompt for Claude**.
2. Open Claude and paste with Ctrl+V.
3. Claude replies with the data model, DAX measures, and a page-by-page layout.

## What DataPrep fixes automatically
- Report titles and blank rows above the real headers
- Column names such as `Amount ($)`, which become `Amount`
- Extra spaces, and placeholder values such as `N/A`, `-`, `#N/A`
- Numbers stored as text (`$1,200.50`, `(300)`, `15%`) and text dates (`02/03/2026`)
- **Total / Subtotal** rows, which would otherwise double your sums in Power BI
- Spelling differences like `sales` / `Sales` / `SALES`
- Empty rows and empty columns

To see what was changed, open **What was cleaned** in the app or read `schema_summary.md`.

## Problems?
- **"Windows protected your PC"**: click **More info → Run anyway**. (Your IT team can sign the app to remove this.)
- **"Could not create … is it open?"**: close the file in Power BI or Excel, then try again.
- **Dates look wrong (month and day swapped)**: under *More options*, change *Text dates like 03/04/2026 mean*.
