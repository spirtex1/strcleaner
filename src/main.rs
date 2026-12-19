// В релизной сборке под Windows не показываем консольное окно.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod categories;
mod scanner;
mod winapi;

use categories::{Category, Env, Group};
use eframe::egui::{self, Align, Color32, Layout, RichText};
use rayon::prelude::*;
use scanner::{clean_category, scan_category, Stats};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

/// Размер в удобном виде: «1.5 ГБ».
fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["Б", "КБ", "МБ", "ГБ", "ТБ"];
    if bytes < 1024 {
        return format!("{bytes} Б");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

enum Msg {
    Scanned(usize, Stats),
    Cleaned(usize, Stats),
    Done,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Phase {
    Idle,
    Scanning,
    ConfirmClean,
    Cleaning,
}

struct Row {
    cat: Arc<Category>,
    selected: bool,
    /// Категории, требующие админа, недоступны без прав администратора.
    enabled: bool,
    scan: Option<Stats>,
    busy: bool,
}

impl Row {
    fn active(&self) -> bool {
        self.selected && self.enabled
    }
}

struct JunkClean {
    rows: Vec<Row>,
    phase: Phase,
    rx: Option<Receiver<Msg>>,
    is_admin: bool,
    notice: Option<String>,
    /// Что освободили за текущую очистку.
    freed: Stats,
    summary: Option<String>,
}

impl JunkClean {
    fn new(ctx: &egui::Context) -> Self {
        let is_admin = winapi::is_admin();
        let rows = categories::all(&Env::from_system())
            .into_iter()
            .filter(Category::present)
            .map(|c| {
                let enabled = is_admin || !c.needs_admin;
                Row {
                    selected: c.default_on && enabled,
                    enabled,
                    cat: Arc::new(c),
                    scan: None,
                    busy: false,
                }
            })
            .collect();
        let mut app = JunkClean {
            rows,
            phase: Phase::Idle,
            rx: None,
            is_admin,
            notice: None,
            freed: Stats::default(),
            summary: None,
        };
        app.start_scan(ctx);
        app
    }

    fn selected_bytes(&self) -> u64 {
        self.rows
            .iter()
            .filter(|r| r.active())
            .filter_map(|r| r.scan)
            .map(|s| s.bytes)
            .sum()
    }

    fn selected_count(&self) -> usize {
        self.rows.iter().filter(|r| r.active()).count()
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        let items: Vec<(usize, Arc<Category>)> = self
            .rows
            .iter_mut()
            .enumerate()
            .map(|(i, r)| {
                r.busy = true;
                (i, r.cat.clone())
            })
            .collect();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.phase = Phase::Scanning;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            items.par_iter().for_each_with(tx.clone(), |tx, (i, cat)| {
                let _ = tx.send(Msg::Scanned(*i, scan_category(cat)));
                ctx.request_repaint();
            });
            let _ = tx.send(Msg::Done);
            ctx.request_repaint();
        });
    }

    fn start_clean(&mut self, ctx: &egui::Context) {
        let items: Vec<(usize, Arc<Category>)> = self
            .rows
            .iter_mut()
            .enumerate()
            .filter(|(_, r)| r.active())
            .map(|(i, r)| {
                r.busy = true;
                (i, r.cat.clone())
            })
            .collect();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.phase = Phase::Cleaning;
        self.freed = Stats::default();
        self.summary = None;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            items.par_iter().for_each_with(tx.clone(), |tx, (i, cat)| {
                let _ = tx.send(Msg::Cleaned(*i, clean_category(cat)));
                ctx.request_repaint();
            });
            let _ = tx.send(Msg::Done);
            ctx.request_repaint();
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.rx else { return };
        let msgs: Vec<Msg> = rx.try_iter().collect();
        let mut finished = false;
        for msg in msgs {
            match msg {
                Msg::Scanned(i, stats) => {
                    self.rows[i].scan = Some(stats);
                    self.rows[i].busy = false;
                }
                Msg::Cleaned(i, stats) => {
                    self.freed.add(stats);
                    self.rows[i].busy = false;
                }
                Msg::Done => finished = true,
            }
        }
        if !finished {
            return;
        }
        self.rx = None;
        match self.phase {
            Phase::Cleaning => {
                let mut text = format!("Освобождено: {}", human(self.freed.bytes));
                if self.freed.failed > 0 {
                    text.push_str(&format!(
                        " · пропущено файлов: {} (заняты программами или нет прав)",
                        self.freed.failed
                    ));
                }
                self.summary = Some(text);
                // Обновляем цифры после очистки.
                self.start_scan(ctx);
            }
            _ => self.phase = Phase::Idle,
        }
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.heading("JunkClean");
            ui.label(RichText::new("очистка кеша и временных файлов").weak());
        });
        if !self.is_admin {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    Color32::from_rgb(230, 170, 40),
                    "Запущено без прав администратора — системные категории недоступны.",
                );
                if ui.button("Перезапустить от администратора").clicked() {
                    if winapi::relaunch_as_admin() {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    } else {
                        self.notice = Some("Запрос прав администратора отклонён или недоступен.".into());
                    }
                }
            });
        }
        if let Some(n) = &self.notice {
            ui.colored_label(Color32::from_rgb(220, 90, 90), n);
        }
        ui.add_space(6.0);
    }

    fn footer(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.add_space(6.0);
        let busy = matches!(self.phase, Phase::Scanning | Phase::Cleaning);
        ui.horizontal(|ui| {
            if busy {
                ui.add(egui::Spinner::new());
                ui.label(if self.phase == Phase::Scanning { "Анализ…" } else { "Очистка…" });
            } else {
                ui.label(format!(
                    "К очистке: {} ({} {})",
                    human(self.selected_bytes()),
                    self.selected_count(),
                    plural_categories(self.selected_count()),
                ));
            }
        });
        if let Some(s) = &self.summary {
            ui.colored_label(Color32::from_rgb(70, 170, 90), s);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| match self.phase {
            Phase::ConfirmClean => {
                ui.colored_label(
                    Color32::from_rgb(230, 170, 40),
                    format!("Удалить {}? Это нельзя отменить.", human(self.selected_bytes())),
                );
                let yes = egui::Button::new(RichText::new("Да, очистить").strong())
                    .fill(Color32::from_rgb(190, 60, 60));
                if ui.add(yes).clicked() {
                    self.start_clean(&ctx);
                }
                if ui.button("Отмена").clicked() {
                    self.phase = Phase::Idle;
                }
            }
            _ => {
                if ui.add_enabled(!busy, egui::Button::new("Анализ")).clicked() {
                    self.summary = None;
                    self.start_scan(&ctx);
                }
                let can_clean = !busy && self.selected_count() > 0 && self.selected_bytes() > 0;
                let clean = egui::Button::new(RichText::new("Очистить").strong())
                    .fill(Color32::from_rgb(46, 150, 80));
                if ui.add_enabled(can_clean, clean).clicked() {
                    self.phase = Phase::ConfirmClean;
                }
            }
        });
        ui.add_space(6.0);
    }

    fn list(&mut self, ui: &mut egui::Ui) {
        // Изменение выбора во время подтверждения отменяет подтверждение.
        let confirming = self.phase == Phase::ConfirmClean;
        let mut changed = false;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for group in Group::ALL {
                if !self.rows.iter().any(|r| r.cat.group == group) {
                    continue;
                }
                ui.add_space(8.0);
                ui.label(RichText::new(group.title()).strong().size(15.0));
                ui.separator();
                for row in self.rows.iter_mut().filter(|r| r.cat.group == group) {
                    let id = row.cat.id;
                    ui.push_id(id, |ui| ui.horizontal(|ui| {
                        let name = row.cat.name;
                        let hint = row.cat.hint;
                        let resp = ui
                            .add_enabled(row.enabled, egui::Checkbox::new(&mut row.selected, name))
                            .on_hover_text(hint)
                            .on_disabled_hover_text(hint);
                        changed |= resp.changed();
                        if !row.enabled {
                            ui.label(RichText::new("нужны права администратора").weak().small());
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if row.busy {
                                ui.add(egui::Spinner::new());
                            } else if let Some(s) = row.scan {
                                let text = if s.bytes == 0 && s.files == 0 {
                                    RichText::new("чисто").weak()
                                } else {
                                    RichText::new(human(s.bytes)).monospace()
                                };
                                ui.label(text);
                            }
                        });
                    }));
                }
            }
            ui.add_space(8.0);
        });
        if changed && confirming {
            self.phase = Phase::Idle;
        }
    }
}

fn plural_categories(n: usize) -> &'static str {
    match (n % 10, n % 100) {
        (_, 11..=14) => "категорий",
        (1, _) => "категория",
        (2..=4, _) => "категории",
        _ => "категорий",
    }
}

impl eframe::App for JunkClean {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("header").show(ui, |ui| self.header(ui));
        egui::Panel::bottom("footer").show(ui, |ui| self.footer(ui));
        egui::CentralPanel::default().show(ui, |ui| self.list(ui));
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("JunkClean — очистка Windows")
            .with_inner_size([720.0, 640.0])
            .with_min_inner_size([560.0, 420.0]),
        ..Default::default()
    };
    eframe::run_native(
        "JunkClean",
        options,
        Box::new(|cc| Ok(Box::new(JunkClean::new(&cc.egui_ctx)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_sizes() {
        assert_eq!(human(0), "0 Б");
        assert_eq!(human(1023), "1023 Б");
        assert_eq!(human(1024), "1.0 КБ");
        assert_eq!(human(1536 * 1024), "1.5 МБ");
        assert_eq!(human(5 * 1024 * 1024 * 1024), "5.0 ГБ");
        assert_eq!(human(u64::MAX), "16777216.0 ТБ");
    }

    #[test]
    fn russian_plurals() {
        assert_eq!(plural_categories(1), "категория");
        assert_eq!(plural_categories(2), "категории");
        assert_eq!(plural_categories(5), "категорий");
        assert_eq!(plural_categories(11), "категорий");
        assert_eq!(plural_categories(21), "категория");
        assert_eq!(plural_categories(0), "категорий");
    }
}
