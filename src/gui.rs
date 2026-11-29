
use dataprep::{is_supported, list_sheets, run, Options, PromptContext, RunResult, SheetKind, SheetMeta, SheetRef};
use eframe::egui::{self, Color32, RichText};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const ACCENT: Color32 = Color32::from_rgb(0x1f, 0x6f, 0xeb);
const OK: Color32 = Color32::from_rgb(0x1a, 0x7f, 0x37);
const WARN: Color32 = Color32::from_rgb(0xb2, 0x6b, 0x00);
const ERR: Color32 = Color32::from_rgb(0xc6, 0x28, 0x28);

struct FileEntry {
    path: PathBuf,
    sheets: Vec<(SheetMeta, bool)>,
    error: Option<String>,
}

type Job = Arc<Mutex<Option<Result<RunResult, String>>>>;

struct App {
    files: Vec<FileEntry>,
    opts: Options,
    ctx: PromptContext,
    out_dir: Option<PathBuf>,
    job: Option<Job>,
    result: Option<RunResult>,
    error: Option<String>,
    toast: Option<(String, f64)>,
    preview_table: usize,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_theme(egui::Theme::Light);
        cc.egui_ctx.style_mut(|s| {
            s.spacing.item_spacing = egui::vec2(8.0, 6.0);
            s.spacing.button_padding = egui::vec2(10.0, 5.0);
        });
        cc.egui_ctx.set_zoom_factor(1.1);
        Self {
            files: Vec::new(),
            opts: Options::default(),
            ctx: PromptContext::default(),
            out_dir: None,
            job: None,
            result: None,
            error: None,
            toast: None,
            preview_table: 0,
        }
    }

    fn add_file(&mut self, path: PathBuf) {
        if !is_supported(&path) {
            self.error = Some(format!(
                "{} is not an Excel file (.xlsx, .xlsm, .xlsb, .xls, .ods).",
                path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
            ));
            return;
        }
        if self.files.iter().any(|f| f.path == path) {
            return;
        }
        if self.out_dir.is_none() {
            if let Some(parent) = path.parent() {
                self.out_dir = Some(parent.join("PowerBI_Ready"));
            }
        }
        let entry = match list_sheets(&path) {
            Ok(s) => FileEntry {
                path,
                sheets: s.into_iter().map(|m| { let on = m.kind.include_by_default(); (m, on) }).collect(),
                error: None,
            },
            Err(e) => FileEntry { path, sheets: vec![], error: Some(format!("{e:#}")) },
        };
        self.files.push(entry);
        self.result = None;
    }

    fn selected(&self) -> Vec<SheetRef> {
        self.files
            .iter()
            .flat_map(|f| {
                f.sheets
                    .iter()
                    .filter(|(_, on)| *on)
                    .map(|(m, _)| SheetRef { file: f.path.clone(), sheet: m.name.clone() })
            })
            .collect()
    }

    fn start(&mut self, ctx: &egui::Context) {
        let sheets = self.selected();
        let Some(out) = self.out_dir.clone() else { return };
        let opts = self.opts.clone();
        let pctx = self.ctx.clone();
        let job: Job = Arc::new(Mutex::new(None));
        let job2 = job.clone();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(|| run(&sheets, &opts, &pctx, &out))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Unexpected internal error while processing.")))
                .map_err(|e| format!("{e:#}"));
            *job2.lock().unwrap() = Some(r);
            ctx2.request_repaint();
        });
        self.job = Some(job);
        self.error = None;
        self.result = None;
    }

    fn toast(&mut self, ctx: &egui::Context, msg: &str) {
        self.toast = Some((msg.to_string(), ctx.input(|i| i.time) + 2.5));
    }
}

fn step(ui: &mut egui::Ui, n: &str, title: &str) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(n).strong().size(15.0).color(Color32::WHITE).background_color(ACCENT));
        ui.label(RichText::new(title).strong().size(16.0));
    });
}

fn open_in_explorer(path: &std::path::Path) {
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // drag & drop
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        for p in dropped {
            self.add_file(p);
        }

        // finished job?
        if let Some(job) = &self.job {
            let done = job.lock().unwrap().take();
            if let Some(r) = done {
                self.job = None;
                match r {
                    Ok(res) => {
                        self.result = Some(res);
                        self.preview_table = 0;
                    }
                    Err(e) => self.error = Some(e),
                }
            }
        }
        let busy = self.job.is_some();

        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("DataPrep for Power BI").size(22.0).strong().color(ACCENT));
                ui.label(RichText::new("Clean Excel → Parquet for Power BI → safe schema prompt for Claude").weak());
            });
            ui.add_space(4.0);
        });

        if let Some((msg, until)) = self.toast.clone() {
            if ctx.input(|i| i.time) < until {
                egui::TopBottomPanel::bottom("toast").show(ctx, |ui| {
                    ui.label(RichText::new(msg).color(OK).strong());
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            } else {
                self.toast = None;
            }
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_max_width(1100.0);

                // ---------------- Step 1
                step(ui, " 1 ", "Choose your Excel file(s)");
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy, egui::Button::new("📂  Add Excel files…")).clicked() {
                        if let Some(paths) = rfd::FileDialog::new()
                            .add_filter("Excel files", dataprep::SUPPORTED_EXTENSIONS)
                            .pick_files()
                        {
                            for p in paths {
                                self.add_file(p);
                            }
                        }
                    }
                    ui.label(RichText::new("…or drag & drop files onto this window").weak());
                    if !self.files.is_empty() && ui.add_enabled(!busy, egui::Button::new("Clear all")).clicked() {
                        self.files.clear();
                        self.result = None;
                    }
                });

                let mut remove = None;
                for (fi, f) in self.files.iter_mut().enumerate() {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("📄 {}", f.path.file_name().unwrap_or_default().to_string_lossy())).strong());
                            ui.label(RichText::new(f.path.parent().map(|p| p.display().to_string()).unwrap_or_default()).weak().small());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.add_enabled(!busy, egui::Button::new("✖ Remove")).clicked() {
                                    remove = Some(fi);
                                }
                            });
                        });
                        if let Some(e) = &f.error {
                            ui.colored_label(ERR, e);
                        }
                        ui.horizontal_wrapped(|ui| {
                            for (m, on) in f.sheets.iter_mut() {
                                let text = if m.rows == 0 {
                                    format!("{} (empty)", m.name)
                                } else {
                                    format!("{}  ({} rows · {})", m.name, m.rows, m.kind.label())
                                };
                                let hint = match m.kind {
                                    SheetKind::Notes => "Looks like notes / a README, so it's not treated as data. Tick it only if it really holds a table.",
                                    SheetKind::Report => "A report / pivot sheet. It will be unpivoted into its own long table and used to cross-check the totals.",
                                    _ => "A data table.",
                                };
                                ui.add_enabled(!busy && m.rows > 0, egui::Checkbox::new(on, text)).on_hover_text(hint);
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            for (m, _) in f.sheets.iter() {
                                if let Some(p) = &m.problem {
                                    ui.colored_label(ERR, format!("⚠ {}: {p}", m.name));
                                }
                            }
                        });
                    });
                }
                if let Some(i) = remove {
                    self.files.remove(i);
                    self.result = None;
                }

                // ---------------- Step 2
                step(ui, " 2 ", "Cleaning options");
                ui.add_enabled_ui(!busy, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Sheets:");
                        ui.radio_value(&mut self.opts.stack_similar, true, "Stack sheets that have the same columns (recommended)")
                            .on_hover_text("Jan, Feb, Mar with the same columns become one table with a Source_Sheet column. Sheets with different columns (Customers, Products…) always stay separate.");
                        ui.radio_value(&mut self.opts.stack_similar, false, "Keep every sheet separate");
                    });
                    egui::CollapsingHeader::new("More options (the defaults work for most files)")
                        .default_open(false)
                        .show(ui, |ui| {
                            egui::Grid::new("opts").num_columns(2).spacing([24.0, 4.0]).show(ui, |ui| {
                                ui.checkbox(&mut self.opts.auto_header, "Find the header row automatically")
                                    .on_hover_text("Skips report titles and blank rows above the real column headers.");
                                ui.checkbox(&mut self.opts.clean_column_names, "Clean column names (Amount ($) → Amount)");
                                ui.end_row();
                                ui.checkbox(&mut self.opts.blank_placeholders, "Treat N/A, -, #N/A, null as blank");
                                ui.checkbox(&mut self.opts.drop_total_rows, "Remove Total / Subtotal rows");
                                ui.end_row();
                                ui.checkbox(&mut self.opts.standardize_categories, "Standardize labels (APAC → Asia Pacific, Elec. → Electronics)")
                                    .on_hover_text("Every change is listed in value_mappings.csv.");
                                ui.checkbox(&mut self.opts.dedupe_on_key, "Remove rows with a duplicate ID (e.g. OrderID)");
                                ui.end_row();
                                ui.checkbox(&mut self.opts.apply_suggested_merges, "Also apply suggested merges (Proposal Sent → Proposal)")
                                    .on_hover_text("Off: merges that add or drop a word are only listed as SUGGESTED in value_mappings.csv. Turn on once you have checked them.");
                                ui.label("");
                                ui.end_row();
                                ui.checkbox(&mut self.opts.repair_from_reference, "Fill blanks from master sheets (ProductID → Category)")
                                    .on_hover_text("Uses sheets like Products / Customers and columns like Country → Region. Every fill is noted in the DQ_Issues column.");
                                ui.checkbox(&mut self.opts.validate, "Check formulas & flag bad values (DQ_Issues column)");
                                ui.end_row();
                                ui.checkbox(&mut self.opts.coerce_mostly_numeric, "Convert a column even if a few values don't fit")
                                    .on_hover_text("The values that don't fit are listed in rejected_values.csv, never silently lost.");
                                ui.checkbox(&mut self.opts.drop_duplicates, "Remove exact duplicate rows (tables without an ID)");
                                ui.end_row();
                                ui.checkbox(&mut self.opts.remove_near_duplicates, "Also remove near-duplicates (same ID, 1–2 values differ)")
                                    .on_hover_text("Off: they are kept and flagged so a person can decide. Removed rows always go to removed_rows.csv with their values.");
                                ui.checkbox(&mut self.opts.write_excel, "Also save an Excel workbook (.xlsx) with Summary and Exceptions sheets");
                                ui.end_row();
                                ui.checkbox(&mut self.opts.write_csv, "Also save a CSV copy (opens in Excel)");
                                ui.end_row();
                                ui.checkbox(&mut self.opts.write_zip, "Also put everything in one .zip file (to send or archive)");
                                ui.end_row();
                                ui.horizontal(|ui| {
                                    ui.label("Text dates like 03/04/2026 mean:");
                                    egui::ComboBox::from_id_salt("datefmt")
                                        .selected_text(match self.opts.date_order {
                                            dataprep::DateOrder::Auto => "Not sure (leave unprovable dates blank)",
                                            dataprep::DateOrder::MonthFirst => "March 4 (month first)",
                                            dataprep::DateOrder::DayFirst => "4 March (day first)",
                                        })
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(&mut self.opts.date_order, dataprep::DateOrder::Auto, "Not sure (leave unprovable dates blank)");
                                            ui.selectable_value(&mut self.opts.date_order, dataprep::DateOrder::MonthFirst, "March 4 (month first)");
                                            ui.selectable_value(&mut self.opts.date_order, dataprep::DateOrder::DayFirst, "4 March (day first)");
                                        });
                                });
                                ui.end_row();
                            });
                        });
                });

                // ---------------- Step 3
                step(ui, " 3 ", "Tell Claude about the data (optional)");
                ui.add_enabled_ui(!busy, |ui| {
                    egui::Grid::new("ctx").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                        ui.label("Department / domain:");
                        ui.add(egui::TextEdit::singleline(&mut self.ctx.domain).hint_text("e.g. Sales, HR, Finance, IT Operations").desired_width(500.0));
                        ui.end_row();
                        ui.label("Business goal:");
                        ui.add(egui::TextEdit::multiline(&mut self.ctx.goal).hint_text("e.g. Track monthly revenue growth, top regions and margins").desired_rows(2).desired_width(500.0));
                        ui.end_row();
                    });
                    ui.checkbox(&mut self.opts.strict_privacy, "🔒 Strict privacy: don't put ANY real values in the Claude prompt (patterns and rough ranges only)");
                    ui.checkbox(&mut self.opts.show_values, "Also show example values of other text columns in the prompt (off: only Region, Status, Category… columns show values)");
                    ui.label(RichText::new("Your data never leaves this computer. Only the prompt text you choose to copy is shared. By default it shows real values only for business categories; names, emails, phone numbers, IDs and free text appear as patterns like \"XXX-9999\".").weak().small());
                });

                // ---------------- Step 4
                step(ui, " 4 ", "Clean & export");
                ui.horizontal(|ui| {
                    ui.label("Save to:");
                    let shown = self.out_dir.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "(add a file first)".into());
                    ui.monospace(shown);
                    if ui.add_enabled(!busy, egui::Button::new("Change…")).clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_folder() {
                            self.out_dir = Some(p);
                        }
                    }
                });
                let n_sel = self.selected().len();
                ui.horizontal(|ui| {
                    let label = RichText::new(format!("✨  Clean {n_sel} sheet(s) & export")).size(17.0).strong().color(Color32::WHITE);
                    let btn = egui::Button::new(label).fill(ACCENT).min_size(egui::vec2(260.0, 40.0));
                    if ui.add_enabled(!busy && n_sel > 0 && self.out_dir.is_some(), btn).clicked() {
                        self.start(ctx);
                    }
                    if busy {
                        ui.spinner();
                        ui.label("Working…");
                    }
                });
                if let Some(e) = &self.error {
                    ui.colored_label(ERR, format!("❌ {e}"));
                }

                // ---------------- Results
                if let Some(res) = self.result.clone() {
                    ui.add_space(10.0);
                    ui.separator();
                    ui.label(RichText::new("✅ Done! Your Power BI-ready files are saved.").size(18.0).strong().color(OK));
                    let zip = res.files.iter().find(|f| f.extension().map(|e| e == "zip").unwrap_or(false)).cloned();
                    if let Some(z) = &zip {
                        ui.label(format!("📦 Everything is also in one file: {}", z.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
                    }
                    for t in &res.tables {
                        ui.label(format!("• {} — {}, {} rows, {} columns", t.file_name, t.role, t.rows, t.profiles.len()));
                    }
                    for w in &res.warnings {
                        ui.colored_label(WARN, format!("⚠ {w}"));
                    }
                    match res.verdict {
                        dataprep::Verdict::Ready => {
                            ui.colored_label(OK, RichText::new("✔ PRODUCTION-READY: the clean tables passed the final validation").strong());
                        }
                        dataprep::Verdict::ReadyWithWarnings => {
                            ui.colored_label(WARN, RichText::new("✔ PRODUCTION-READY WITH WARNINGS: safe to load — review the items marked ⚠ below").strong());
                        }
                        dataprep::Verdict::NotReady => {
                            ui.colored_label(ERR, RichText::new("✖ NOT PRODUCTION-READY yet — the blockers below would make totals wrong").strong());
                        }
                    }
                    ui.label(RichText::new(format!("{} row(s) modified · {} removed · {} quarantined (kept in *_quarantine tables) · {} flagged · {} value(s) couldn't be converted", res.modified_rows, res.removed_rows, res.quarantined_rows, res.flagged_rows, res.rejected)).strong());
                    ui.add_space(4.0);
                    ui.label(RichText::new("Quality checks").strong());
                    for c in &res.checks {
                        if c.ok {
                            ui.colored_label(OK, format!("✔ {}", c.text));
                        } else {
                            ui.colored_label(WARN, format!("⚠ {}", c.text));
                        }
                    }
                    ui.label(
                        RichText::new(format!(
                            "{} row(s) with problems (DQ_Status = Warning/Error) · {} row(s) repaired (DQ_Repairs) · {} value(s) couldn't be converted (rejected_values.csv) · {} label change(s) (value_mappings.csv)",
                            res.flagged_rows, res.repaired_rows, res.rejected, res.mappings.len()
                        ))
                        .weak(),
                    );

                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        let copy = egui::Button::new(RichText::new("📋  Copy prompt for Claude").strong().color(Color32::WHITE))
                            .fill(OK)
                            .min_size(egui::vec2(220.0, 34.0));
                        if ui.add(copy).clicked() {
                            ctx.copy_text(res.prompt.clone());
                            self.toast(ctx, "Prompt copied. Paste it into Claude (Ctrl+V).");
                        }
                        if ui.button("📁  Open output folder").clicked() {
                            open_in_explorer(&res.out_dir);
                        }
                        if let Some(z) = &zip {
                            if ui.button("📦  Show the .zip").clicked() {
                                let _ = std::process::Command::new("explorer").arg(format!("/select,{}", z.display())).spawn();
                            }
                        }
                        if let Some(x) = res.files.iter().find(|f| f.extension().map(|e| e == "xlsx").unwrap_or(false)) {
                            if ui.button("📊  Open Excel workbook").clicked() {
                                // explorer opens the file with its default app; no cmd.exe, so "&" or "^" in a
                                // file name can never be read as a command
                                let _ = std::process::Command::new("explorer").arg(x).spawn();
                            }
                        }
                        if ui.button("📋  Copy Parquet file path").clicked() {
                            let p = res.out_dir.join(&res.tables[0].file_name).display().to_string();
                            ctx.copy_text(p);
                            self.toast(ctx, "Path copied. In Power BI: Get Data → Parquet → paste.");
                        }
                    });
                    ui.label(RichText::new("Next: open Power BI Desktop → Get Data → Parquet → paste the file path. Then paste the copied prompt into Claude to get your dashboard design.").weak());

                    egui::CollapsingHeader::new(format!("What was cleaned ({} steps)", res.notes.len()))
                        .default_open(false)
                        .show(ui, |ui| {
                            for n in &res.notes {
                                ui.label(format!("• {n}"));
                            }
                        });

                    egui::CollapsingHeader::new(format!("Label changes to review ({})", res.mappings.len()))
                        .default_open(false)
                        .show(ui, |ui| {
                            ui.label(RichText::new("Every label DataPrep changed. To teach it a synonym it can't guess (e.g. Hotel → Lodging), put a custom_mappings.csv with columns Column,From,To in the output folder and run again.").weak());
                            egui::ScrollArea::vertical().id_salt("maps").max_height(240.0).show(ui, |ui| {
                                egui::Grid::new("maps_grid").striped(true).show(ui, |ui| {
                                    for h in ["Column", "Was", "Now", "Rows", "Rule"] {
                                        ui.label(RichText::new(h).strong());
                                    }
                                    ui.end_row();
                                    for m in res.mappings.iter().filter(|m| m.rule != "case / spacing / punctuation").chain(res.mappings.iter().filter(|m| m.rule == "case / spacing / punctuation")) {
                                        ui.label(format!("{}.{}", m.table, m.column));
                                        ui.label(&m.from);
                                        ui.label(if m.to.is_empty() { "(blank)" } else { m.to.as_str() });
                                        ui.label(m.rows.to_string());
                                        ui.label(RichText::new(&m.rule).weak());
                                        ui.end_row();
                                    }
                                });
                            });
                        });

                    egui::CollapsingHeader::new("Preview the cleaned data (first 50 rows)")
                        .default_open(true)
                        .show(ui, |ui| {
                            if res.tables.len() > 1 {
                                ui.horizontal_wrapped(|ui| {
                                    for (i, t) in res.tables.iter().enumerate() {
                                        ui.selectable_value(&mut self.preview_table, i, t.name.as_str());
                                    }
                                });
                            }
                            let t = &res.tables[self.preview_table.min(res.tables.len() - 1)];
                            egui::ScrollArea::both().id_salt("preview").max_height(320.0).show(ui, |ui| {
                                egui::Grid::new("preview_grid").striped(true).min_col_width(60.0).show(ui, |ui| {
                                    for (h, p) in t.preview_header.iter().zip(&t.profiles) {
                                        ui.label(RichText::new(h).strong()).on_hover_text(p.type_label.as_str());
                                    }
                                    ui.end_row();
                                    for (h, p) in t.preview_header.iter().zip(&t.profiles) {
                                        let _ = h;
                                        ui.label(RichText::new(&p.type_label).small().color(ACCENT));
                                    }
                                    ui.end_row();
                                    for row in &t.preview {
                                        for v in row {
                                            let shown: String = if v.chars().count() > 40 {
                                                v.chars().take(40).collect::<String>() + "…"
                                            } else {
                                                v.clone()
                                            };
                                            ui.label(shown);
                                        }
                                        ui.end_row();
                                    }
                                });
                            });
                        });

                    egui::CollapsingHeader::new("See the exact prompt that will be shared with Claude")
                        .default_open(false)
                        .show(ui, |ui| {
                            let mut p = res.prompt.clone();
                            egui::ScrollArea::vertical().id_salt("prompt").max_height(300.0).show(ui, |ui| {
                                ui.add(egui::TextEdit::multiline(&mut p).font(egui::TextStyle::Monospace).desired_width(f32::INFINITY).interactive(true));
                            });
                        });
                }
                ui.add_space(20.0);
            });
        });
    }
}

pub fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("DataPrep for Power BI")
            .with_inner_size([1000.0, 760.0])
            .with_min_inner_size([720.0, 500.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native("DataPrep for Power BI", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
