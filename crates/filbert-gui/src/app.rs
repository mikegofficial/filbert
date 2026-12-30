//! Filbert v2 — Bespoke Native GTK4 Desktop UI (Things 3 / Apple Shortcuts aesthetic).
//!
//! Architecture:
//! - Single airy centered canvas (`adw::Clamp`) with a floating top segmented switcher:
//!   `Automations` · `Activity` · `Cleanup`
//! - Top-level Goal Composer + native drag-and-drop Example Dropzone
//! - Inline Draft Card with detected file clues, clickable natural-language sentence pills,
//!   live scope match preview, optional redacted AI refinement, and explicit confirmation
//! - Global-priority Automation Cards with drag-and-drop reordering and folder filter pills

use crate::ai_client::{
    build_request_payload, list_anthropic_models, list_local_models, send_request_payload,
    test_cloud_key, AiPromptKind, ANTHROPIC_PRESET_MODELS, GEMINI_PRESET_MODELS,
    OLLAMA_SUGGESTED_MODELS,
};
use crate::ai_dialog::{open_ai_assist_dialog, AiDialogCallbacks};
use crate::rule_editor::open_rule_editor;
use crate::secrets::{
    clear_api_key, is_anthropic_covered_model, load_api_key, save_api_key, validate_cloud_model_id,
    validate_loopback_url,
};
use crate::sentence_editor::{
    automation_icon_and_tile, automation_summary_chips, build_sentence_builder, wrap_inline_items,
};
use crate::state::AppController;
use filbert_core::ai_privacy::{generic_folder_label, parse_and_sanitize_rules};
use filbert_core::appsweep::AppSweepScanResult;
use filbert_core::config::{
    abbreviate_path, builtin_templates, AiProviderKind, FolderWatch, Rule, RuleOrigin, RuleScope,
    ThemePreference,
};
use filbert_core::fingerprint::{
    inspect_example_file, synthesize_draft_from_goal_and_examples, ClueKind, ExampleClue,
    ExampleInspection,
};
use filbert_core::metadata::format_bytes;
use filbert_core::store::ActivityStatus;
use gtk4::glib;
use gtk4::prelude::*;
use jiff::tz::TimeZone;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopTab {
    Automations,
    Activity,
    Cleanup,
}

#[derive(Debug, Clone)]
struct InlineDraft {
    goal_text: String,
    examples: Vec<ExampleInspection>,
    clues: Vec<ExampleClue>,
    explanation: String,
    rule_rc: Rc<RefCell<Rule>>,
}

struct UiContext {
    win: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    ctrl: Rc<AppController>,
    active_tab: RefCell<TopTab>,
    nav_auto_btn: gtk4::Button,
    nav_act_btn: gtk4::Button,
    nav_clean_btn: gtk4::Button,
    status_pill: gtk4::Button,
    content_host: gtk4::Box,
    /// `None` = All folders; `Some(folder_id)` = filter to automations touching that folder.
    folder_filter: RefCell<Option<String>>,
    search_query: RefCell<String>,
    /// Currently active inline draft card expanded below the Goal Bar.
    active_draft: RefCell<Option<InlineDraft>>,
    /// Persisted text in the Goal Bar across redraws.
    goal_input_text: RefCell<String>,
    activity_status_filter: RefCell<Option<ActivityStatus>>,
    last_app_sweep: RefCell<Option<AppSweepScanResult>>,
    selected_sweep_paths: RefCell<HashSet<PathBuf>>,
}

impl UiContext {
    fn toast(&self, msg: &str) {
        self.toast_overlay.add_toast(adw::Toast::new(msg));
    }
}

fn sync_app_window_dark_class(win: &impl IsA<gtk4::Widget>) {
    let sm = adw::StyleManager::default();
    if sm.is_dark() {
        win.add_css_class("dark-mode");
    } else {
        win.remove_css_class("dark-mode");
    }
    let w_weak = win.downgrade();
    sm.connect_dark_notify(move |mgr| {
        if let Some(w) = w_weak.upgrade() {
            if mgr.is_dark() {
                w.add_css_class("dark-mode");
            } else {
                w.remove_css_class("dark-mode");
            }
        }
    });
}

pub fn build_main_window(app: &adw::Application, initial_example: Option<PathBuf>) {
    let ctrl = Rc::new(AppController::new());
    ctrl.apply_theme();

    let win = adw::ApplicationWindow::builder()
        .application(app)
        .title("Filbert")
        .default_width(980)
        .default_height(780)
        .build();
    win.add_css_class("filbert-window");
    sync_app_window_dark_class(&win);

    let toast_overlay = adw::ToastOverlay::new();
    let toolbar_view = adw::ToolbarView::new();

    // ===== FLAT, CALM HEADER BAR =====
    let header = adw::HeaderBar::new();
    header.add_css_class("filbert-header");

    // Left: Filbert brand + live status pill
    let left_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    left_box.set_valign(gtk4::Align::Center);

    let icon_bytes = glib::Bytes::from_static(include_bytes!(
        "../../../data/icons/hicolor/128x128/apps/io.github.mikegofficial.Filbert.png"
    ));
    let brand_icon = match gtk4::gdk::Texture::from_bytes(&icon_bytes) {
        Ok(tex) => gtk4::Image::from_paintable(Some(&tex)),
        Err(_) => gtk4::Image::from_icon_name("io.github.mikegofficial.Filbert"),
    };
    brand_icon.set_pixel_size(24);

    let brand_lbl = gtk4::Label::new(Some("Filbert"));
    brand_lbl.add_css_class("filbert-brand");

    let status_pill = gtk4::Button::with_label("● Checking…");
    status_pill.add_css_class("status-dot-pill");
    status_pill.add_css_class("status-offline");
    status_pill.set_valign(gtk4::Align::Center);
    status_pill.set_tooltip_text(Some("Background watcher status — click to start or pause"));

    left_box.append(&brand_icon);
    left_box.append(&brand_lbl);
    left_box.append(&status_pill);
    header.pack_start(&left_box);

    // Center: Floating segmented top switcher (Automations · Activity · Cleanup)
    let switcher = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    switcher.add_css_class("nav-switcher");
    switcher.set_valign(gtk4::Align::Center);

    let nav_auto_btn = gtk4::Button::with_label("Automations");
    nav_auto_btn.add_css_class("nav-pill");
    nav_auto_btn.add_css_class("nav-pill-active");
    let nav_act_btn = gtk4::Button::with_label("Activity");
    nav_act_btn.add_css_class("nav-pill");
    let nav_clean_btn = gtk4::Button::with_label("Cleanup");
    nav_clean_btn.add_css_class("nav-pill");

    switcher.append(&nav_auto_btn);
    switcher.append(&nav_act_btn);
    switcher.append(&nav_clean_btn);
    header.set_title_widget(Some(&switcher));

    // Right: + New Automation & Preferences
    let new_btn = gtk4::Button::from_icon_name("list-add-symbolic");
    new_btn.add_css_class("flat");
    new_btn.set_tooltip_text(Some("New blank automation"));

    let prefs_btn = gtk4::Button::from_icon_name("emblem-system-symbolic");
    prefs_btn.add_css_class("flat");
    prefs_btn.set_tooltip_text(Some("Preferences & AI Setup"));

    header.pack_end(&prefs_btn);
    header.pack_end(&new_btn);
    toolbar_view.add_top_bar(&header);

    // ===== SINGLE CENTERED CANVAS =====
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .build();
    let clamp = adw::Clamp::builder()
        .maximum_size(840)
        .tightening_threshold(640)
        .build();
    let content_host = gtk4::Box::new(gtk4::Orientation::Vertical, 18);
    content_host.set_margin_top(14);
    content_host.set_margin_bottom(40);
    content_host.set_margin_start(20);
    content_host.set_margin_end(20);
    clamp.set_child(Some(&content_host));
    scroll.set_child(Some(&clamp));
    toolbar_view.set_content(Some(&scroll));

    toast_overlay.set_child(Some(&toolbar_view));
    win.set_content(Some(&toast_overlay));

    let ui = Rc::new(UiContext {
        win: win.clone(),
        toast_overlay,
        ctrl: Rc::clone(&ctrl),
        active_tab: RefCell::new(TopTab::Automations),
        nav_auto_btn: nav_auto_btn.clone(),
        nav_act_btn: nav_act_btn.clone(),
        nav_clean_btn: nav_clean_btn.clone(),
        status_pill: status_pill.clone(),
        content_host,
        folder_filter: RefCell::new(None),
        search_query: RefCell::new(String::new()),
        active_draft: RefCell::new(None),
        goal_input_text: RefCell::new(String::new()),
        activity_status_filter: RefCell::new(None),
        last_app_sweep: RefCell::new(None),
        selected_sweep_paths: RefCell::new(HashSet::new()),
    });

    // Wire top segmented navigation
    for (btn, tab) in [
        (&nav_auto_btn, TopTab::Automations),
        (&nav_act_btn, TopTab::Activity),
        (&nav_clean_btn, TopTab::Cleanup),
    ] {
        let u = Rc::clone(&ui);
        btn.connect_clicked(move |_| {
            *u.active_tab.borrow_mut() = tab;
            update_nav_pills(&u);
            render_content(&u);
        });
    }

    // Wire live status pill (start daemon if offline, toggle pause if running)
    {
        let u = Rc::clone(&ui);
        status_pill.connect_clicked(move |_| match u.ctrl.daemon_status() {
            None => match u.ctrl.start_daemon() {
                Ok(()) => {
                    u.toast("Background watcher started.");
                    let u2 = Rc::clone(&u);
                    glib::timeout_add_local_once(Duration::from_millis(600), move || {
                        refresh_status_pill(&u2);
                    });
                }
                Err(e) => u.toast(&e),
            },
            Some(st) => {
                u.ctrl.set_paused(!st.paused);
                u.toast(if !st.paused {
                    "Automations paused."
                } else {
                    "Automations resumed."
                });
                refresh_status_pill(&u);
            }
        });
    }

    // Wire + New Automation button
    {
        let u = Rc::clone(&ui);
        new_btn.connect_clicked(move |_| {
            let mut rule = Rule::new("New Automation");
            rule.scope = u.ctrl.config.borrow().default_scope();
            rule.actions = vec![filbert_core::Action::MoveToTrash];
            let u2 = Rc::clone(&u);
            open_rule_editor(&u.win, Rc::clone(&u.ctrl), rule, true, false, move |saved| {
                u2.ctrl.config.borrow_mut().automations.insert(0, saved);
                u2.ctrl.save_config();
                u2.toast("Automation created.");
                *u2.active_tab.borrow_mut() = TopTab::Automations;
                update_nav_pills(&u2);
                render_content(&u2);
            });
        });
    }

    // Wire Preferences button
    {
        let u = Rc::clone(&ui);
        prefs_btn.connect_clicked(move |_| {
            open_preferences_dialog(Rc::clone(&u));
        });
    }

    // Keyboard shortcuts (Ctrl+N, Ctrl+O, Ctrl+R, Ctrl+,)
    {
        let u = Rc::clone(&ui);
        let kc = gtk4::EventControllerKey::new();
        kc.connect_key_pressed(move |_, key, _, mods| {
            if !mods.contains(gtk4::gdk::ModifierType::CONTROL_MASK) {
                return glib::Propagation::Proceed;
            }
            match key {
                gtk4::gdk::Key::n | gtk4::gdk::Key::N => {
                    let mut rule = Rule::new("New Automation");
                    rule.scope = u.ctrl.config.borrow().default_scope();
                    rule.actions = vec![filbert_core::Action::MoveToTrash];
                    let u2 = Rc::clone(&u);
                    open_rule_editor(&u.win, Rc::clone(&u.ctrl), rule, true, false, move |saved| {
                        u2.ctrl.config.borrow_mut().automations.insert(0, saved);
                        u2.ctrl.save_config();
                        u2.toast("Automation created.");
                        *u2.active_tab.borrow_mut() = TopTab::Automations;
                        update_nav_pills(&u2);
                        render_content(&u2);
                    });
                    glib::Propagation::Stop
                }
                gtk4::gdk::Key::o | gtk4::gdk::Key::O => {
                    let dialog = gtk4::FileDialog::builder()
                        .title("Choose Folder to Watch")
                        .build();
                    let u2 = Rc::clone(&u);
                    dialog.select_folder(Some(&u.win), gtk4::gio::Cancellable::NONE, move |res| {
                        if let Ok(folder) = res {
                            if let Some(path) = folder.path() {
                                u2.ctrl.config.borrow_mut().ensure_folder_watched(path);
                                u2.ctrl.save_config();
                                render_content(&u2);
                            }
                        }
                    });
                    glib::Propagation::Stop
                }
                gtk4::gdk::Key::r | gtk4::gdk::Key::R => {
                    let folder_id = u.folder_filter.borrow().clone();
                    let reps = u.ctrl.run_now(folder_id.as_deref());
                    let total_acted: usize = reps.iter().map(|r| r.actions_executed).sum();
                    let total_scanned: usize = reps.iter().map(|r| r.scanned_files).sum();
                    u.toast(&format!(
                        "Scanned {total_scanned} files — {total_acted} action{} run.",
                        if total_acted == 1 { "" } else { "s" }
                    ));
                    render_content(&u);
                    refresh_status_pill(&u);
                    glib::Propagation::Stop
                }
                gtk4::gdk::Key::comma => {
                    open_preferences_dialog(Rc::clone(&u));
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        win.add_controller(kc);
    }

    // Initial render + optional example file fingerprinting + periodic daemon status poll
    update_nav_pills(&ui);
    if let Some(ex_path) = initial_example {
        if ex_path.is_file() {
            ingest_example_files(&ui, &[ex_path]);
        } else {
            render_content(&ui);
        }
    } else {
        render_content(&ui);
    }
    refresh_status_pill(&ui);

    {
        let u = Rc::clone(&ui);
        glib::timeout_add_local(Duration::from_secs(4), move || {
            refresh_status_pill(&u);
            glib::ControlFlow::Continue
        });
    }

    win.present();
}

fn update_nav_pills(ui: &UiContext) {
    let tab = *ui.active_tab.borrow();
    for (btn, target) in [
        (&ui.nav_auto_btn, TopTab::Automations),
        (&ui.nav_act_btn, TopTab::Activity),
        (&ui.nav_clean_btn, TopTab::Cleanup),
    ] {
        if tab == target {
            btn.add_css_class("nav-pill-active");
        } else {
            btn.remove_css_class("nav-pill-active");
        }
    }
}

fn refresh_status_pill(ui: &UiContext) {
    ui.status_pill.remove_css_class("status-active");
    ui.status_pill.remove_css_class("status-paused");
    ui.status_pill.remove_css_class("status-offline");

    match ui.ctrl.daemon_status() {
        Some(st) if st.paused => {
            ui.status_pill.set_label("● Paused");
            ui.status_pill.add_css_class("status-paused");
        }
        Some(st) => {
            ui.status_pill
                .set_label(&format!("● Watching {} active", st.active_rules));
            ui.status_pill.add_css_class("status-active");
        }
        None => {
            ui.status_pill.set_label("○ Watcher Off");
            ui.status_pill.add_css_class("status-offline");
        }
    }
}

fn clear_box(b: &gtk4::Box) {
    while let Some(child) = b.first_child() {
        b.remove(&child);
    }
}

fn render_content(ui: &Rc<UiContext>) {
    clear_box(&ui.content_host);
    match *ui.active_tab.borrow() {
        TopTab::Automations => render_automations_view(ui),
        TopTab::Activity => render_activity_view(ui),
        TopTab::Cleanup => render_cleanup_view(ui),
    }
}

// ============================================================================
// AUTOMATIONS VIEW (Goal Composer + Dropzone + Inline Draft + Priority Cards)
// ============================================================================

fn render_automations_view(ui: &Rc<UiContext>) {
    // 1. Hero Goal Composer + Example Dropzone
    let composer = build_goal_composer(ui);
    ui.content_host.append(&composer);

    // 2. Inline Draft Card (expanded directly below Goal Composer when active)
    if ui.active_draft.borrow().is_some() {
        let draft_card = build_inline_draft_card(ui);
        ui.content_host.append(&draft_card);
    }

    // 3. Folder Filter Pill Strip + Search + Run All + Templates
    let bar = build_filter_and_actions_bar(ui);
    ui.content_host.append(&bar);

    // 4. Airy Global-Priority Automation Cards
    let cfg = ui.ctrl.config.borrow().clone();
    let st = ui.ctrl.state.borrow().clone();
    let filter_folder = ui.folder_filter.borrow().clone();
    let query = ui.search_query.borrow().trim().to_lowercase();

    let matching_indices: Vec<usize> = cfg
        .automations
        .iter()
        .enumerate()
        .filter(|(_, rule)| {
            if let Some(ref fid) = filter_folder {
                if !rule.scope.includes_folder(fid) {
                    return false;
                }
            }
            if !query.is_empty() {
                let hay = format!(
                    "{} {} {}",
                    rule.name.to_lowercase(),
                    rule.description.to_lowercase(),
                    rule.scope_label(&cfg.folders).to_lowercase()
                );
                if !hay.contains(&query) {
                    return false;
                }
            }
            true
        })
        .map(|(i, _)| i)
        .collect();

    if matching_indices.is_empty() {
        let empty_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        empty_card.add_css_class("surface-card");
        empty_card.set_halign(gtk4::Align::Fill);

        let title = gtk4::Label::builder()
            .label(if cfg.automations.is_empty() {
                "No automations yet"
            } else {
                "No automations match this filter"
            })
            .xalign(0.0)
            .build();
        title.add_css_class("auto-title");
        let sub = gtk4::Label::builder()
            .label("Type what you want tidy in the bar above, or drop a sample file (like an eBay shipping label PDF) to get started.")
            .xalign(0.0)
            .wrap(true)
            .build();
        sub.add_css_class("muted-caption");
        empty_card.append(&title);
        empty_card.append(&sub);
        ui.content_host.append(&empty_card);
        return;
    }

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let total_rules = cfg.automations.len();
    for idx in matching_indices {
        let rule = &cfg.automations[idx];
        let handled = st.rule_match_counts.get(&rule.id).copied().unwrap_or(0);
        let card = build_automation_card(ui, rule, idx, total_rules, &cfg.folders, handled);
        list_box.append(&card);
    }
    ui.content_host.append(&list_box);
}

fn build_goal_composer(ui: &Rc<UiContext>) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    card.add_css_class("goal-composer");

    // Input row
    let input_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let goal_entry = gtk4::Entry::builder()
        .text(ui.goal_input_text.borrow().as_str())
        .placeholder_text("What should Filbert handle?  e.g. Trash eBay labels older than 24 hours…")
        .hexpand(true)
        .build();
    goal_entry.add_css_class("goal-input");

    let create_btn = gtk4::Button::with_label("Create");
    create_btn.add_css_class("primary-pill");
    create_btn.add_css_class("goal-create-btn");
    create_btn.set_valign(gtk4::Align::Center);

    input_row.append(&goal_entry);
    input_row.append(&create_btn);
    card.append(&input_row);

    // Track typed text
    {
        let u = Rc::clone(ui);
        goal_entry.connect_changed(move |e| {
            *u.goal_input_text.borrow_mut() = e.text().to_string();
        });
    }

    // Submit handler (Enter or Create)
    let submit_goal = {
        let u = Rc::clone(ui);
        let entry_c = goal_entry.clone();
        Rc::new(move || {
            let text = entry_c.text().trim().to_string();
            let existing_examples = u
                .active_draft
                .borrow()
                .as_ref()
                .map(|d| d.examples.clone())
                .unwrap_or_default();
            if text.is_empty() && existing_examples.is_empty() {
                u.toast("Describe a goal or drop an example file first.");
                return;
            }
            create_or_update_draft(&u, &text, existing_examples);
        })
    };
    {
        let s = Rc::clone(&submit_goal);
        create_btn.connect_clicked(move |_| s());
    }
    {
        let s = Rc::clone(&submit_goal);
        goal_entry.connect_activate(move |_| s());
    }

    // Integrated Example Dropzone (native GTK4 FileList drag-and-drop + file chooser)
    let dropzone = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    dropzone.add_css_class("example-dropzone");

    let dz_icon = gtk4::Image::from_icon_name("document-open-symbolic");
    dz_icon.set_pixel_size(18);
    dz_icon.set_opacity(0.65);

    let dz_label = gtk4::Label::builder()
        .label("Drop an example file here (like an eBay shipping label PDF) so Filbert learns how to spot it")
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .build();
    dz_label.add_css_class("muted-caption");

    let pick_ex_btn = gtk4::Button::with_label("Choose Example…");
    pick_ex_btn.add_css_class("secondary-pill");
    pick_ex_btn.set_valign(gtk4::Align::Center);

    dropzone.append(&dz_icon);
    dropzone.append(&dz_label);
    dropzone.append(&pick_ex_btn);

    // Wire native GTK4 DropTarget for gdk::FileList
    {
        let drop_target = gtk4::DropTarget::new(
            gtk4::gdk::FileList::static_type(),
            gtk4::gdk::DragAction::COPY,
        );
        let dz_enter = dropzone.clone();
        drop_target.connect_enter(move |_, _, _| {
            dz_enter.add_css_class("drop-active");
            gtk4::gdk::DragAction::COPY
        });
        let dz_leave = dropzone.clone();
        drop_target.connect_leave(move |_| {
            dz_leave.remove_css_class("drop-active");
        });
        let u = Rc::clone(ui);
        let dz_drop = dropzone.clone();
        drop_target.connect_drop(move |_, val, _, _| {
            dz_drop.remove_css_class("drop-active");
            if let Ok(file_list) = val.get::<gtk4::gdk::FileList>() {
                let paths: Vec<PathBuf> = file_list
                    .files()
                    .into_iter()
                    .filter_map(|f| f.path())
                    .filter(|p| p.is_file())
                    .take(3)
                    .collect();
                if !paths.is_empty() {
                    ingest_example_files(&u, &paths);
                    return true;
                }
            }
            false
        });
        dropzone.add_controller(drop_target);
    }

    // Wire Choose Example… button
    {
        let u = Rc::clone(ui);
        pick_ex_btn.connect_clicked(move |_| {
            let mut builder = gtk4::FileDialog::builder().title("Choose Example File(s)");
            if let Some(dl) = dirs::download_dir() {
                builder = builder.initial_folder(&gtk4::gio::File::for_path(&dl));
            }
            let dialog = builder.build();
            let u2 = Rc::clone(&u);
            dialog.open_multiple(Some(&u.win), gtk4::gio::Cancellable::NONE, move |res| {
                if let Ok(list) = res {
                    let mut paths = Vec::new();
                    for idx in 0..list.n_items().min(3) {
                        if let Some(obj) = list.item(idx) {
                            if let Ok(file) = obj.downcast::<gtk4::gio::File>() {
                                if let Some(p) = file.path() {
                                    if p.is_file() {
                                        paths.push(p);
                                    }
                                }
                            }
                        }
                    }
                    if !paths.is_empty() {
                        ingest_example_files(&u2, &paths);
                    }
                }
            });
        });
    }

    card.append(&dropzone);

    // Subtle 1-click starter ideas row
    let mut idea_items: Vec<(gtk4::Widget, usize)> = Vec::new();
    for &idea in &[
        "Trash eBay labels older than 24 hours",
        "Move invoice PDFs to Documents",
        "Clean up screenshots older than 14 days",
        "Sort photos into Pictures",
    ] {
        let chip = gtk4::Button::with_label(idea);
        chip.add_css_class("idea-chip");
        let u = Rc::clone(ui);
        let text = idea.to_string();
        chip.connect_clicked(move |_| {
            *u.goal_input_text.borrow_mut() = text.clone();
            create_or_update_draft(&u, &text, Vec::new());
        });
        idea_items.push((chip.upcast(), idea.chars().count() + 4));
    }
    card.append(&wrap_inline_items(idea_items, 82, 6, 6));

    card
}

fn ingest_example_files(ui: &Rc<UiContext>, paths: &[PathBuf]) {
    let mut inspections = Vec::new();
    for p in paths {
        if let Ok(insp) = inspect_example_file(p) {
            inspections.push(insp);
        }
    }
    if inspections.is_empty() {
        ui.toast("Could not read dropped file(s).");
        return;
    }
    // Automatically watch the parent directory of the dropped example if it's a valid folder!
    if let Some(parent_dir) = inspections[0].path.parent() {
        if parent_dir.is_dir() {
            let folder_id = ui
                .ctrl
                .config
                .borrow_mut()
                .ensure_folder_watched(parent_dir.to_path_buf());
            ui.ctrl.save_config();
            let goal = ui.goal_input_text.borrow().clone();
            let scope = RuleScope::Folders {
                folder_ids: vec![folder_id],
            };
            let synth = synthesize_draft_from_goal_and_examples(&goal, &inspections, scope);
            *ui.active_draft.borrow_mut() = Some(InlineDraft {
                goal_text: goal,
                examples: inspections,
                clues: synth.clues,
                explanation: synth.explanation,
                rule_rc: Rc::new(RefCell::new(synth.rule)),
            });
            render_content(ui);
            return;
        }
    }
    let goal = ui.goal_input_text.borrow().clone();
    create_or_update_draft(ui, &goal, inspections);
}

fn create_or_update_draft(
    ui: &Rc<UiContext>,
    goal_text: &str,
    examples: Vec<ExampleInspection>,
) {
    let scope = match ui.folder_filter.borrow().clone() {
        Some(fid) => RuleScope::Folders {
            folder_ids: vec![fid],
        },
        None => ui.ctrl.config.borrow().default_scope(),
    };
    let synth = synthesize_draft_from_goal_and_examples(goal_text, &examples, scope);
    *ui.active_draft.borrow_mut() = Some(InlineDraft {
        goal_text: goal_text.to_string(),
        examples,
        clues: synth.clues,
        explanation: synth.explanation,
        rule_rc: Rc::new(RefCell::new(synth.rule)),
    });
    render_content(ui);
}

fn build_inline_draft_card(ui: &Rc<UiContext>) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    card.add_css_class("draft-card");

    let draft_snap = ui.active_draft.borrow().clone();
    let Some(draft) = draft_snap else {
        return card;
    };

    // Header: Eyebrow + editable name + Discard button
    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let left_hdr = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    left_hdr.set_hexpand(true);

    let eyebrow = gtk4::Label::builder()
        .label("DRAFT AUTOMATION  ·  REVIEW BEFORE ENABLING")
        .xalign(0.0)
        .build();
    eyebrow.add_css_class("draft-eyebrow");

    let name_entry = gtk4::Entry::builder()
        .text(&draft.rule_rc.borrow().name)
        .placeholder_text("Automation name…")
        .build();
    {
        let r = Rc::clone(&draft.rule_rc);
        name_entry.connect_changed(move |e| {
            r.borrow_mut().name = e.text().to_string();
        });
    }

    left_hdr.append(&eyebrow);
    left_hdr.append(&name_entry);

    let discard_btn = gtk4::Button::from_icon_name("window-close-symbolic");
    discard_btn.add_css_class("flat");
    discard_btn.set_valign(gtk4::Align::Start);
    discard_btn.set_tooltip_text(Some("Discard draft"));
    {
        let u = Rc::clone(ui);
        discard_btn.connect_clicked(move |_| {
            *u.active_draft.borrow_mut() = None;
            render_content(&u);
        });
    }

    hdr.append(&left_hdr);
    hdr.append(&discard_btn);
    card.append(&hdr);

    // Detected Clues strip (from dropped example file(s) or local AI detection)
    if !draft.clues.is_empty() {
        let clue_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        let clue_hdr = gtk4::Label::builder()
            .label(if draft.examples.is_empty() {
                "Smart detection"
            } else {
                "Clues detected from your example file"
            })
            .xalign(0.0)
            .build();
        clue_hdr.add_css_class("muted-caption");
        clue_box.append(&clue_hdr);

        let mut clue_items: Vec<(gtk4::Widget, usize)> = Vec::new();
        for clue in &draft.clues {
            let lbl = gtk4::Label::new(Some(&clue.label));
            lbl.add_css_class("clue-chip");
            match clue.kind {
                ClueKind::Origin => lbl.add_css_class("clue-origin"),
                ClueKind::Pdf => lbl.add_css_class("clue-pdf"),
                ClueKind::AiFallback => lbl.add_css_class("clue-ai"),
                ClueKind::FileType | ClueKind::Text => {}
            }
            clue_items.push((lbl.upcast(), clue.label.chars().count() + 4));
        }
        clue_box.append(&wrap_inline_items(clue_items, 82, 6, 6));
        card.append(&clue_box);
    }

    if !draft.explanation.is_empty() {
        let exp_lbl = gtk4::Label::builder()
            .label(&draft.explanation)
            .xalign(0.0)
            .wrap(true)
            .build();
        exp_lbl.add_css_class("muted-caption");
        card.append(&exp_lbl);
    }

    // Interactive Natural-Language Sentence Builder
    let folders_rc = Rc::new(RefCell::new(ui.ctrl.config.borrow().folders.clone()));
    let preview_strip = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    preview_strip.add_css_class("draft-preview-strip");

    let refresh_preview_strip: Rc<dyn Fn()> = {
        let u = Rc::clone(ui);
        let r_rc = Rc::clone(&draft.rule_rc);
        let strip = preview_strip.clone();
        Rc::new(move || {
            clear_box(&strip);
            let rule = r_rc.borrow().clone();
            let scope_prev = u.ctrl.preview_rule_scope(&rule);
            let scope_name = rule.scope_label(&u.ctrl.config.borrow().folders);
            let hits = scope_prev.matched_files.len();

            let headline = if hits > 0 {
                format!(
                    "Matches {hits} file{} in {scope_name} right now",
                    if hits == 1 { "" } else { "s" }
                )
            } else if scope_prev.ai_pending_files > 0 {
                format!(
                    "{} candidate file{} in {scope_name} ready for local AI Smart Match",
                    scope_prev.ai_pending_files,
                    if scope_prev.ai_pending_files == 1 { "" } else { "s" }
                )
            } else {
                format!(
                    "0 files match in {scope_name} right now (scanned {}) — click any pill above to adjust",
                    scope_prev.scanned_files
                )
            };

            let h_lbl = gtk4::Label::builder()
                .label(headline)
                .xalign(0.0)
                .wrap(true)
                .build();
            h_lbl.add_css_class("caption");
            strip.append(&h_lbl);

            if hits > 0 {
                let sample_names: Vec<String> = scope_prev
                    .matched_files
                    .iter()
                    .take(4)
                    .filter_map(|(_, p)| p.file_name().map(|n| n.to_string_lossy().to_string()))
                    .collect();
                let mut joined = sample_names.join("  ·  ");
                if hits > 4 {
                    joined.push_str(&format!("  + {} more", hits - 4));
                }
                let names_lbl = gtk4::Label::builder()
                    .label(joined)
                    .xalign(0.0)
                    .wrap(true)
                    .build();
                names_lbl.add_css_class("monospace-dim");
                strip.append(&names_lbl);
            }

            if rule.has_trash_action() {
                let note = gtk4::Label::builder()
                    .label("Moves matching files to Trash — undoable anytime from Activity.")
                    .xalign(0.0)
                    .wrap(true)
                    .build();
                note.add_css_class("muted-caption");
                strip.append(&note);
            }
        })
    };

    let on_add_folder = {
        let u = Rc::clone(ui);
        Rc::new(move |path: PathBuf| {
            let id = u.ctrl.config.borrow_mut().ensure_folder_watched(path);
            u.ctrl.save_config();
            id
        })
    };

    let sent_widget = build_sentence_builder(
        Rc::clone(&draft.rule_rc),
        folders_rc,
        ui.win.upcast_ref::<gtk4::Window>().downgrade(),
        on_add_folder,
        Rc::clone(&refresh_preview_strip),
    );
    card.append(&sent_widget);

    refresh_preview_strip();
    card.append(&preview_strip);

    // Footer buttons: Advanced… | Refine with AI | Discard | Enable Automation
    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

    let adv_btn = gtk4::Button::with_label("Advanced…");
    adv_btn.add_css_class("secondary-pill");
    {
        let u = Rc::clone(ui);
        let r_rc = Rc::clone(&draft.rule_rc);
        adv_btn.connect_clicked(move |_| {
            let cur_rule = r_rc.borrow().clone();
            let u2 = Rc::clone(&u);
            open_rule_editor(&u.win, Rc::clone(&u.ctrl), cur_rule, true, true, move |saved| {
                u2.ctrl.config.borrow_mut().automations.insert(0, saved);
                u2.ctrl.save_config();
                *u2.active_draft.borrow_mut() = None;
                u2.toast("Automation saved.");
                render_content(&u2);
            });
        });
    }
    footer.append(&adv_btn);

    let ai_enabled = ui.ctrl.config.borrow().ai.enabled;
    if ai_enabled {
        let refine_btn = gtk4::Button::with_label("✦ Refine with AI");
        refine_btn.add_css_class("sentence-pill");
        refine_btn.add_css_class("pill-ai");
        refine_btn.set_tooltip_text(Some(
            "Ask your configured AI to refine this draft using strictly redacted structural clues",
        ));
        let u = Rc::clone(ui);
        let draft_for_ai = draft.clone();
        refine_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            btn.set_label("Refining…");
            refine_draft_with_ai(Rc::clone(&u), draft_for_ai.clone());
        });
        footer.append(&refine_btn);
    }

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    footer.append(&spacer);

    let enable_btn = gtk4::Button::with_label("Enable Automation");
    enable_btn.add_css_class("primary-pill");
    {
        let u = Rc::clone(ui);
        let r_rc = Rc::clone(&draft.rule_rc);
        enable_btn.connect_clicked(move |_| {
            let mut rule = r_rc.borrow().clone();
            let errs = rule.validate();
            if !errs.is_empty() {
                u.toast(&errs[0].message);
                return;
            }
            rule.enabled = true;
            rule.ai_confirmed = true;
            let name = rule.name.clone();
            u.ctrl.config.borrow_mut().automations.insert(0, rule);
            u.ctrl.save_config();
            *u.active_draft.borrow_mut() = None;
            u.goal_input_text.borrow_mut().clear();
            u.toast(&format!("Enabled \"{name}\""));
            render_content(&u);
            refresh_status_pill(&u);
        });
    }
    footer.append(&enable_btn);

    card.append(&footer);
    card
}

fn refine_draft_with_ai(ui: Rc<UiContext>, draft: InlineDraft) {
    let settings = ui.ctrl.config.borrow().ai.clone();
    let session_keys = ui.ctrl.session_keys.borrow().clone();
    let (api_key, _) = load_api_key(settings.provider, &session_keys);

    let first_folder_path = ui
        .ctrl
        .config
        .borrow()
        .folders_for_rule(&draft.rule_rc.borrow())
        .first()
        .map(|f| f.path.clone())
        .or_else(dirs::download_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    let folder_label = generic_folder_label(&first_folder_path);
    let ignore_patterns = ui.ctrl.config.borrow().settings.ignore_patterns.clone();

    let prompt_kind = if !draft.examples.is_empty() {
        let summaries = draft
            .examples
            .iter()
            .map(ExampleInspection::redacted_summary)
            .collect();
        AiPromptKind::RefineFromExamples {
            user_prompt: draft.goal_text.clone(),
            folder_label,
            examples: summaries,
        }
    } else {
        AiPromptKind::DescribeRule {
            user_prompt: draft.goal_text.clone(),
            folder_label,
        }
    };

    let payload = match build_request_payload(&settings, &prompt_kind) {
        Ok(p) => p,
        Err(e) => {
            ui.toast(&e);
            render_content(&ui);
            return;
        }
    };

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = send_request_payload(&payload, api_key.as_ref())
            .and_then(|raw| parse_and_sanitize_rules(&raw, &first_folder_path, &ignore_patterns));
        let _ = tx.send(res);
    });

    let u = Rc::clone(&ui);
    let prev_scope = draft.rule_rc.borrow().scope.clone();
    glib::timeout_add_local(Duration::from_millis(80), move || match rx.try_recv() {
        Ok(Ok(mut proposals)) => {
            if let Some(first) = proposals.drain(..).next() {
                let mut refined = first.rule;
                refined.scope = prev_scope.clone();
                if let Some(ref mut active) = *u.active_draft.borrow_mut() {
                    active.explanation = format!("Refined with AI: {}", first.rationale);
                    *active.rule_rc.borrow_mut() = refined;
                }
                u.toast("Draft refined using redacted clues.");
            } else {
                u.toast("AI returned no changes.");
            }
            render_content(&u);
            glib::ControlFlow::Break
        }
        Ok(Err(e)) => {
            u.toast(&format!("AI refine failed: {e}"));
            render_content(&u);
            glib::ControlFlow::Break
        }
        Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
        Err(mpsc::TryRecvError::Disconnected) => {
            render_content(&u);
            glib::ControlFlow::Break
        }
    });
}

fn build_filter_and_actions_bar(ui: &Rc<UiContext>) -> gtk4::Box {
    let outer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    outer.set_valign(gtk4::Align::Center);

    let cfg = ui.ctrl.config.borrow().clone();
    let active_filter = ui.folder_filter.borrow().clone();

    let pills_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    pills_box.set_hexpand(true);

    // "All (N)" filter pill
    let all_btn = gtk4::Button::with_label(&format!("All ({})", cfg.automations.len()));
    all_btn.add_css_class("filter-pill");
    if active_filter.is_none() {
        all_btn.add_css_class("filter-pill-active");
    }
    {
        let u = Rc::clone(ui);
        all_btn.connect_clicked(move |_| {
            *u.folder_filter.borrow_mut() = None;
            render_content(&u);
        });
    }
    pills_box.append(&all_btn);

    for folder in &cfg.folders {
        let count = cfg.rules_for_folder(&folder.id).len();
        let fbtn = gtk4::Button::with_label(&format!("{} ({count})", folder.name));
        fbtn.add_css_class("filter-pill");
        if active_filter.as_deref() == Some(folder.id.as_str()) {
            fbtn.add_css_class("filter-pill-active");
        }
        let u = Rc::clone(ui);
        let fid = folder.id.clone();
        fbtn.connect_clicked(move |_| {
            *u.folder_filter.borrow_mut() = Some(fid.clone());
            render_content(&u);
        });
        pills_box.append(&fbtn);
    }

    let add_folder_btn = gtk4::Button::with_label("+ Folder");
    add_folder_btn.add_css_class("filter-pill");
    add_folder_btn.set_tooltip_text(Some("Watch another folder"));
    {
        let u = Rc::clone(ui);
        add_folder_btn.connect_clicked(move |_| {
            let dialog = gtk4::FileDialog::builder()
                .title("Choose Folder to Watch")
                .build();
            let u2 = Rc::clone(&u);
            dialog.select_folder(Some(&u.win), gtk4::gio::Cancellable::NONE, move |res| {
                if let Ok(folder) = res {
                    if let Some(path) = folder.path() {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.to_string_lossy().to_string());
                        u2.ctrl.config.borrow_mut().ensure_folder_watched(path);
                        u2.ctrl.save_config();
                        u2.toast(&format!("Added folder \"{name}\""));
                        render_content(&u2);
                    }
                }
            });
        });
    }
    pills_box.append(&add_folder_btn);
    outer.append(&pills_box);

    // Subtle Search popover button (keeps the canvas calm while allowing instant filtering)
    let search_btn = gtk4::MenuButton::builder()
        .icon_name("system-search-symbolic")
        .tooltip_text("Filter automations")
        .build();
    search_btn.add_css_class("secondary-pill");
    if !ui.search_query.borrow().trim().is_empty() {
        search_btn.add_css_class("filter-pill-active");
    }
    let search_pop = gtk4::Popover::new();
    let search_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    search_box.set_margin_top(8);
    search_box.set_margin_bottom(8);
    search_box.set_margin_start(8);
    search_box.set_margin_end(8);
    let search_entry = gtk4::Entry::builder()
        .text(ui.search_query.borrow().as_str())
        .placeholder_text("Filter automations…")
        .width_chars(22)
        .build();
    let clear_search = gtk4::Button::from_icon_name("edit-clear-symbolic");
    clear_search.add_css_class("flat");
    clear_search.set_tooltip_text(Some("Clear filter"));
    {
        let u = Rc::clone(ui);
        let pop_c = search_pop.clone();
        search_entry.connect_activate(move |e| {
            *u.search_query.borrow_mut() = e.text().to_string();
            pop_c.popdown();
            render_content(&u);
        });
    }
    {
        let u = Rc::clone(ui);
        let se = search_entry.clone();
        let pop_c = search_pop.clone();
        clear_search.connect_clicked(move |_| {
            se.set_text("");
            u.search_query.borrow_mut().clear();
            pop_c.popdown();
            render_content(&u);
        });
    }
    search_box.append(&search_entry);
    search_box.append(&clear_search);
    search_pop.set_child(Some(&search_box));
    search_btn.set_popover(Some(&search_pop));
    outer.append(&search_btn);

    // Templates popover button
    let tpl_btn = gtk4::MenuButton::builder().label("Templates").build();
    tpl_btn.add_css_class("secondary-pill");
    let tpl_pop = gtk4::Popover::new();
    let tpl_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    tpl_box.set_margin_top(8);
    tpl_box.set_margin_bottom(8);
    tpl_box.set_margin_start(8);
    tpl_box.set_margin_end(8);
    tpl_box.set_width_request(290);
    for tpl in builtin_templates() {
        let row_btn = gtk4::Button::new();
        row_btn.add_css_class("flat");
        let b = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let t = gtk4::Label::builder().label(tpl.name).xalign(0.0).build();
        t.add_css_class("caption");
        let s = gtk4::Label::builder()
            .label(tpl.summary)
            .xalign(0.0)
            .wrap(true)
            .build();
        s.add_css_class("muted-caption");
        b.append(&t);
        b.append(&s);
        row_btn.set_child(Some(&b));
        let u = Rc::clone(ui);
        let build_fn = tpl.build;
        let pop_c = tpl_pop.clone();
        row_btn.connect_clicked(move |_| {
            pop_c.popdown();
            let mut r = build_fn();
            r.enabled = false;
            r.scope = u.ctrl.config.borrow().default_scope();
            *u.active_draft.borrow_mut() = Some(InlineDraft {
                goal_text: r.name.clone(),
                examples: Vec::new(),
                clues: Vec::new(),
                explanation: r.description.clone(),
                rule_rc: Rc::new(RefCell::new(r)),
            });
            render_content(&u);
        });
        tpl_box.append(&row_btn);
    }
    tpl_pop.set_child(Some(&tpl_box));
    tpl_btn.set_popover(Some(&tpl_pop));
    outer.append(&tpl_btn);

    // Run All Now icon button
    let run_all_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
    run_all_btn.add_css_class("secondary-pill");
    run_all_btn.set_tooltip_text(Some("Run active automations now"));
    {
        let u = Rc::clone(ui);
        run_all_btn.connect_clicked(move |_| {
            let folder_id = u.folder_filter.borrow().clone();
            let reps = u.ctrl.run_now(folder_id.as_deref());
            let total_acted: usize = reps.iter().map(|r| r.actions_executed).sum();
            let total_scanned: usize = reps.iter().map(|r| r.scanned_files).sum();
            u.toast(&format!(
                "Scanned {total_scanned} files — {total_acted} action{} run.",
                if total_acted == 1 { "" } else { "s" }
            ));
            render_content(&u);
            refresh_status_pill(&u);
        });
    }
    outer.append(&run_all_btn);

    outer
}

fn build_automation_card(
    ui: &Rc<UiContext>,
    rule: &Rule,
    idx: usize,
    total_rules: usize,
    folders: &[FolderWatch],
    handled_count: u64,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    card.add_css_class("automation-card");
    if !rule.enabled {
        card.add_css_class("automation-card-paused");
    }

    // Drag-and-drop global priority reordering
    {
        let drag_src = gtk4::DragSource::new();
        drag_src.set_actions(gtk4::gdk::DragAction::MOVE);
        let idx_str = idx.to_string();
        drag_src.connect_prepare(move |_, _, _| {
            Some(gtk4::gdk::ContentProvider::for_value(&idx_str.to_value()))
        });
        card.add_controller(drag_src);

        let drop_tgt = gtk4::DropTarget::new(String::static_type(), gtk4::gdk::DragAction::MOVE);
        let c_enter = card.clone();
        drop_tgt.connect_enter(move |_, _, _| {
            c_enter.add_css_class("drag-target-highlight");
            gtk4::gdk::DragAction::MOVE
        });
        let c_leave = card.clone();
        drop_tgt.connect_leave(move |_| {
            c_leave.remove_css_class("drag-target-highlight");
        });
        let u = Rc::clone(ui);
        let c_drop = card.clone();
        drop_tgt.connect_drop(move |_, val, _, _| {
            c_drop.remove_css_class("drag-target-highlight");
            if let Ok(src_str) = val.get::<String>() {
                if let Ok(from_idx) = src_str.parse::<usize>() {
                    if from_idx != idx {
                        let mut cfg = u.ctrl.config.borrow_mut();
                        if from_idx < cfg.automations.len() && idx < cfg.automations.len() {
                            let item = cfg.automations.remove(from_idx);
                            cfg.automations.insert(idx, item);
                            drop(cfg);
                            u.ctrl.save_config();
                            render_content(&u);
                            return true;
                        }
                    }
                }
            }
            false
        });
        card.add_controller(drop_tgt);
    }

    // Left: Tinted category icon tile (compact fixed square on left edge)
    let (icon_name, tile_cls) = automation_icon_and_tile(rule);
    let tile = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    tile.add_css_class("auto-icon-tile");
    tile.add_css_class(tile_cls);
    tile.set_size_request(40, 40);
    tile.set_hexpand(false);
    tile.set_vexpand(false);
    tile.set_valign(gtk4::Align::Center);
    tile.set_halign(gtk4::Align::Start);
    let icon = gtk4::Image::from_icon_name(icon_name);
    icon.set_pixel_size(18);
    icon.set_halign(gtk4::Align::Center);
    icon.set_valign(gtk4::Align::Center);
    icon.set_hexpand(true);
    tile.append(&icon);
    card.append(&tile);

    // Center: Title + summary chips + scope pill
    let mid = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    mid.set_hexpand(true);
    mid.set_valign(gtk4::Align::Center);

    let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title_lbl = gtk4::Label::builder()
        .label(&rule.name)
        .xalign(0.0)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .build();
    title_lbl.add_css_class("auto-title");
    title_row.append(&title_lbl);

    if rule.origin == RuleOrigin::Ai {
        let ai_badge = gtk4::Label::new(Some("AI"));
        ai_badge.add_css_class("mini-chip");
        ai_badge.add_css_class("mini-ai");
        ai_badge.set_valign(gtk4::Align::Center);
        title_row.append(&ai_badge);
    }
    if handled_count > 0 {
        let cnt = gtk4::Label::new(Some(&format!("{handled_count} handled")));
        cnt.add_css_class("muted-caption");
        cnt.set_valign(gtk4::Align::Center);
        title_row.append(&cnt);
    }
    mid.append(&title_row);

    // Compact summary pills row (tight inline wrap, never grid-stretched)
    let mut chip_items: Vec<(gtk4::Widget, usize)> = Vec::new();
    for (text, cls) in automation_summary_chips(rule) {
        let w = text.chars().count() + 3;
        let chip = gtk4::Label::new(Some(&text));
        chip.add_css_class("mini-chip");
        chip.add_css_class(cls);
        chip_items.push((chip.upcast(), w));
    }
    let scope_txt = format!("in {}", rule.scope_label(folders));
    let scope_w = scope_txt.chars().count() + 3;
    let scope_chip = gtk4::Label::new(Some(&scope_txt));
    scope_chip.add_css_class("mini-chip");
    scope_chip.add_css_class("mini-scope");
    chip_items.push((scope_chip.upcast(), scope_w));
    mid.append(&wrap_inline_items(chip_items, 64, 5, 5));

    card.append(&mid);

    // Right: Run, Edit, Overflow menu, Enable switch
    let controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    controls.set_valign(gtk4::Align::Center);

    let run_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
    run_btn.add_css_class("flat");
    run_btn.set_tooltip_text(Some("Run this automation now"));
    {
        let u = Rc::clone(ui);
        let rid = rule.id.clone();
        let rname = rule.name.clone();
        run_btn.connect_clicked(move |_| {
            let reps = u.ctrl.run_rule(&rid);
            let acted: usize = reps.iter().map(|r| r.actions_executed).sum();
            u.toast(&format!(
                "\"{rname}\" handled {acted} file{}.",
                if acted == 1 { "" } else { "s" }
            ));
            render_content(&u);
        });
    }

    let edit_btn = gtk4::Button::from_icon_name("document-edit-symbolic");
    edit_btn.add_css_class("flat");
    edit_btn.set_tooltip_text(Some("Edit automation"));
    {
        let u = Rc::clone(ui);
        let rule_clone = rule.clone();
        let rid = rule.id.clone();
        edit_btn.connect_clicked(move |_| {
            let u2 = Rc::clone(&u);
            let rid2 = rid.clone();
            open_rule_editor(&u.win, Rc::clone(&u.ctrl), rule_clone.clone(), false, false, move |saved| {
                let mut cfg = u2.ctrl.config.borrow_mut();
                if let Some(pos) = cfg.automations.iter().position(|r| r.id == rid2) {
                    cfg.automations[pos] = saved;
                }
                drop(cfg);
                u2.ctrl.save_config();
                u2.toast("Automation updated.");
                render_content(&u2);
                refresh_status_pill(&u2);
            });
        });
    }

    // Overflow menu (Move Up, Move Down, Duplicate, Delete)
    let more_btn = gtk4::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .build();
    more_btn.add_css_class("flat");
    let more_pop = gtk4::Popover::new();
    let more_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    more_box.set_margin_top(6);
    more_box.set_margin_bottom(6);
    more_box.set_margin_start(6);
    more_box.set_margin_end(6);

    let up_btn = make_menu_item("Move Up (Higher Priority)");
    up_btn.set_sensitive(idx > 0);
    {
        let u = Rc::clone(ui);
        let pop = more_pop.clone();
        up_btn.connect_clicked(move |_| {
            pop.popdown();
            if idx > 0 {
                u.ctrl.config.borrow_mut().automations.swap(idx, idx - 1);
                u.ctrl.save_config();
                render_content(&u);
            }
        });
    }
    let down_btn = make_menu_item("Move Down");
    down_btn.set_sensitive(idx + 1 < total_rules);
    {
        let u = Rc::clone(ui);
        let pop = more_pop.clone();
        down_btn.connect_clicked(move |_| {
            pop.popdown();
            if idx + 1 < u.ctrl.config.borrow().automations.len() {
                u.ctrl.config.borrow_mut().automations.swap(idx, idx + 1);
                u.ctrl.save_config();
                render_content(&u);
            }
        });
    }
    let dup_btn = make_menu_item("Duplicate");
    {
        let u = Rc::clone(ui);
        let pop = more_pop.clone();
        let orig = rule.clone();
        dup_btn.connect_clicked(move |_| {
            pop.popdown();
            let mut copy = orig.clone();
            copy.id = Uuid::new_v4().to_string();
            copy.name = format!("{} (Copy)", copy.name);
            copy.enabled = false;
            let insert_at = (idx + 1).min(u.ctrl.config.borrow().automations.len());
            u.ctrl
                .config
                .borrow_mut()
                .automations
                .insert(insert_at, copy);
            u.ctrl.save_config();
            render_content(&u);
        });
    }
    let del_btn = make_menu_item("Delete");
    del_btn.add_css_class("destructive-action");
    {
        let u = Rc::clone(ui);
        let pop = more_pop.clone();
        let rid = rule.id.clone();
        let rname = rule.name.clone();
        del_btn.connect_clicked(move |_| {
            pop.popdown();
            u.ctrl.config.borrow_mut().automations.retain(|r| r.id != rid);
            u.ctrl.save_config();
            u.toast(&format!("Deleted \"{rname}\""));
            render_content(&u);
            refresh_status_pill(&u);
        });
    }

    more_box.append(&up_btn);
    more_box.append(&down_btn);
    more_box.append(&dup_btn);
    more_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    more_box.append(&del_btn);
    more_pop.set_child(Some(&more_box));
    more_btn.set_popover(Some(&more_pop));

    // Active toggle switch (with AI-origin confirmation guard)
    let toggle = gtk4::Switch::new();
    toggle.set_active(rule.enabled);
    toggle.set_valign(gtk4::Align::Center);
    {
        let u = Rc::clone(ui);
        let rid = rule.id.clone();
        toggle.connect_state_set(move |sw, want_active| {
            let needs_confirm = {
                let cfg = u.ctrl.config.borrow();
                cfg.automations
                    .iter()
                    .find(|r| r.id == rid)
                    .is_some_and(|r| want_active && r.origin == RuleOrigin::Ai && !r.ai_confirmed)
            };
            if needs_confirm {
                let rule_name = u
                    .ctrl
                    .config
                    .borrow()
                    .automations
                    .iter()
                    .find(|r| r.id == rid)
                    .map(|r| r.name.clone())
                    .unwrap_or_default();
                let dlg = adw::MessageDialog::new(
                    Some(&u.win),
                    Some("Enable AI-Proposed Automation?"),
                    Some(&format!(
                        "\"{rule_name}\" was staged by AI. Confirm that you've reviewed its conditions and actions before letting it run automatically."
                    )),
                );
                dlg.add_response("cancel", "Keep Paused");
                dlg.add_response("enable", "Enable");
                dlg.set_response_appearance("enable", adw::ResponseAppearance::Suggested);
                let u2 = Rc::clone(&u);
                let rid2 = rid.clone();
                let sw_c = sw.clone();
                dlg.connect_response(None, move |_, resp| {
                    if resp == "enable" {
                        {
                            let mut cfg = u2.ctrl.config.borrow_mut();
                            if let Some(r) = cfg.automations.iter_mut().find(|r| r.id == rid2) {
                                r.enabled = true;
                                r.ai_confirmed = true;
                            }
                        }
                        u2.ctrl.save_config();
                        sw_c.set_state(true);
                        render_content(&u2);
                        refresh_status_pill(&u2);
                    } else {
                        sw_c.set_active(false);
                    }
                });
                dlg.present();
                return glib::Propagation::Stop;
            }
            {
                let mut cfg = u.ctrl.config.borrow_mut();
                if let Some(r) = cfg.automations.iter_mut().find(|r| r.id == rid) {
                    r.enabled = want_active;
                }
            }
            u.ctrl.save_config();
            sw.set_state(want_active);
            render_content(&u);
            refresh_status_pill(&u);
            glib::Propagation::Stop
        });
    }

    controls.append(&run_btn);
    controls.append(&edit_btn);
    controls.append(&more_btn);
    controls.append(&toggle);
    card.append(&controls);

    card
}

fn make_menu_item(label: &str) -> gtk4::Button {
    let b = gtk4::Button::with_label(label);
    b.add_css_class("flat");
    if let Some(l) = b.child().and_then(|c| c.downcast::<gtk4::Label>().ok()) {
        l.set_xalign(0.0);
    }
    b
}

// ============================================================================
// ACTIVITY VIEW
// ============================================================================

fn render_activity_view(ui: &Rc<UiContext>) {
    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title = gtk4::Label::builder()
        .label("Recent Activity")
        .xalign(0.0)
        .hexpand(true)
        .build();
    title.add_css_class("title-2");
    hdr.append(&title);

    let filter = *ui.activity_status_filter.borrow();
    for (lbl, st_opt) in [
        ("All", None),
        ("Done", Some(ActivityStatus::Success)),
        ("Errors", Some(ActivityStatus::Error)),
        ("Undone", Some(ActivityStatus::Undone)),
    ] {
        let pill = gtk4::Button::with_label(lbl);
        pill.add_css_class("filter-pill");
        if filter == st_opt {
            pill.add_css_class("filter-pill-active");
        }
        let u = Rc::clone(ui);
        pill.connect_clicked(move |_| {
            *u.activity_status_filter.borrow_mut() = st_opt;
            render_content(&u);
        });
        hdr.append(&pill);
    }

    let refresh_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    refresh_btn.add_css_class("secondary-pill");
    {
        let u = Rc::clone(ui);
        refresh_btn.connect_clicked(move |_| render_content(&u));
    }
    hdr.append(&refresh_btn);
    ui.content_host.append(&hdr);

    let entries: Vec<_> = ui
        .ctrl
        .get_activity(100)
        .into_iter()
        .filter(|e| filter.is_none_or(|want| e.status == want))
        .collect();

    if entries.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        empty.add_css_class("surface-card");
        let l1 = gtk4::Label::builder()
            .label("Nothing recorded yet")
            .xalign(0.0)
            .build();
        l1.add_css_class("auto-title");
        let l2 = gtk4::Label::builder()
            .label("Every file Filbert moves, renames, or trashes appears here with one-click Undo.")
            .xalign(0.0)
            .wrap(true)
            .build();
        l2.add_css_class("muted-caption");
        empty.append(&l1);
        empty.append(&l2);
        ui.content_host.append(&empty);
        return;
    }

    let tz = TimeZone::system();
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    for entry in entries {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        row.add_css_class("automation-card");

        let mid = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        mid.set_hexpand(true);

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let fname = entry
            .file_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| entry.file_path.to_string_lossy().to_string());
        let name_lbl = gtk4::Label::builder()
            .label(fname)
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::Middle)
            .build();
        name_lbl.add_css_class("auto-title");
        top.append(&name_lbl);

        let badge = gtk4::Label::new(Some(entry.status.label()));
        badge.add_css_class("count-badge");
        match entry.status {
            ActivityStatus::Success => badge.add_css_class("badge-match"),
            ActivityStatus::Error => badge.add_css_class("badge-error"),
            ActivityStatus::Undone => badge.add_css_class("badge-warn"),
            _ => {}
        }
        badge.set_valign(gtk4::Align::Center);
        top.append(&badge);

        let ts_str = entry
            .timestamp
            .to_zoned_datetime(tz.clone())
            .strftime("%b %d · %H:%M")
            .to_string();
        let ts_lbl = gtk4::Label::builder()
            .label(ts_str)
            .hexpand(true)
            .xalign(1.0)
            .build();
        ts_lbl.add_css_class("muted-caption");
        top.append(&ts_lbl);
        mid.append(&top);

        let detail = if let Some(ref err) = entry.error {
            format!("{} ({}) — Error: {err}", entry.rule_name, entry.folder_name)
        } else {
            format!("{} ({}) — {}", entry.rule_name, entry.folder_name, entry.summary)
        };
        let sub_lbl = gtk4::Label::builder()
            .label(detail)
            .xalign(0.0)
            .wrap(true)
            .build();
        sub_lbl.add_css_class("muted-caption");
        mid.append(&sub_lbl);
        row.append(&mid);

        if entry.can_undo() {
            let undo_btn = gtk4::Button::with_label("Undo");
            undo_btn.add_css_class("secondary-pill");
            undo_btn.set_valign(gtk4::Align::Center);
            let u = Rc::clone(ui);
            let eid = entry.id.clone();
            undo_btn.connect_clicked(move |_| match u.ctrl.undo_entry(&eid) {
                Ok(_) => {
                    u.toast("Action undone.");
                    render_content(&u);
                }
                Err(e) => u.toast(&e),
            });
            row.append(&undo_btn);
        }

        list.append(&row);
    }
    ui.content_host.append(&list);
}

// ============================================================================
// CLEANUP VIEW (Trash Auto-Cleanup + App Sweep in Two Calm Cards)
// ============================================================================

fn render_cleanup_view(ui: &Rc<UiContext>) {
    // Card 1: Trash Auto-Cleanup
    let trash_card = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    trash_card.add_css_class("surface-card");

    let stats = ui.ctrl.scan_trash();
    let trash_cfg = ui.ctrl.config.borrow().trash.clone();

    let t_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let t_titles = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    t_titles.set_hexpand(true);
    let t_title = gtk4::Label::builder()
        .label("Trash Auto-Cleanup")
        .xalign(0.0)
        .build();
    t_title.add_css_class("title-3");
    let t_sub = gtk4::Label::builder()
        .label(format!(
            "{} item{} currently in Trash ({})",
            stats.item_count,
            if stats.item_count == 1 { "" } else { "s" },
            format_bytes(stats.total_bytes)
        ))
        .xalign(0.0)
        .build();
    t_sub.add_css_class("muted-caption");
    t_titles.append(&t_title);
    t_titles.append(&t_sub);

    let t_sw = gtk4::Switch::new();
    t_sw.set_active(trash_cfg.enabled);
    t_sw.set_valign(gtk4::Align::Center);
    {
        let u = Rc::clone(ui);
        t_sw.connect_state_set(move |_, active| {
            u.ctrl.config.borrow_mut().trash.enabled = active;
            u.ctrl.save_config();
            glib::Propagation::Proceed
        });
    }
    t_hdr.append(&t_titles);
    t_hdr.append(&t_sw);
    trash_card.append(&t_hdr);

    // Compact policy controls
    let policy_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    let age_lbl = gtk4::Label::new(Some("Purge older than (days):"));
    age_lbl.add_css_class("caption");
    let age_spin = gtk4::SpinButton::with_range(1.0, 365.0, 1.0);
    age_spin.set_value(trash_cfg.max_age_days as f64);
    {
        let u = Rc::clone(ui);
        age_spin.connect_value_changed(move |sp| {
            u.ctrl.config.borrow_mut().trash.max_age_days = sp.value().round() as u32;
            u.ctrl.save_config();
        });
    }

    let size_lbl = gtk4::Label::new(Some("Max Trash size (MB):"));
    size_lbl.add_css_class("caption");
    let size_spin = gtk4::SpinButton::with_range(100.0, 100_000.0, 100.0);
    size_spin.set_value(trash_cfg.max_size_mb as f64);
    {
        let u = Rc::clone(ui);
        size_spin.connect_value_changed(move |sp| {
            u.ctrl.config.borrow_mut().trash.max_size_mb = sp.value().round() as u64;
            u.ctrl.save_config();
        });
    }

    policy_row.append(&age_lbl);
    policy_row.append(&age_spin);
    policy_row.append(&size_lbl);
    policy_row.append(&size_spin);
    trash_card.append(&policy_row);

    let t_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let preview_btn = gtk4::Button::with_label("Preview Sweep");
    preview_btn.add_css_class("secondary-pill");
    {
        let u = Rc::clone(ui);
        preview_btn.connect_clicked(move |_| {
            let rep = u.ctrl.run_trash_sweep(true);
            u.toast(&format!(
                "Would remove {} item(s), freeing {}.",
                rep.purged_count,
                format_bytes(rep.reclaimed_bytes)
            ));
        });
    }
    let clean_btn = gtk4::Button::with_label("Sweep Now");
    clean_btn.add_css_class("primary-pill");
    {
        let u = Rc::clone(ui);
        clean_btn.connect_clicked(move |_| {
            let rep = u.ctrl.run_trash_sweep(false);
            u.toast(&format!(
                "Removed {} item(s), freed {}.",
                rep.purged_count,
                format_bytes(rep.reclaimed_bytes)
            ));
            render_content(&u);
        });
    }
    let empty_btn = gtk4::Button::with_label("Empty Trash");
    empty_btn.add_css_class("secondary-pill");
    {
        let u = Rc::clone(ui);
        empty_btn.connect_clicked(move |_| {
            let rep = u.ctrl.empty_trash();
            u.toast(&format!(
                "Emptied {} item(s), freed {}.",
                rep.purged_count,
                format_bytes(rep.reclaimed_bytes)
            ));
            render_content(&u);
        });
    }
    t_actions.append(&preview_btn);
    t_actions.append(&clean_btn);
    t_actions.append(&empty_btn);
    trash_card.append(&t_actions);
    ui.content_host.append(&trash_card);

    // Card 2: App Sweep
    let sweep_card = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    sweep_card.add_css_class("surface-card");

    let s_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let s_titles = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    s_titles.set_hexpand(true);
    let s_title = gtk4::Label::builder().label("App Sweep").xalign(0.0).build();
    s_title.add_css_class("title-3");
    let s_sub = gtk4::Label::builder()
        .label("Finds leftover config and cache folders from uninstalled Flatpaks, RPMs, and AppImages. Never auto-deletes.")
        .xalign(0.0)
        .wrap(true)
        .build();
    s_sub.add_css_class("muted-caption");
    s_titles.append(&s_title);
    s_titles.append(&s_sub);

    let scan_btn = gtk4::Button::with_label("Scan Now");
    scan_btn.add_css_class("secondary-pill");
    scan_btn.set_valign(gtk4::Align::Center);
    {
        let u = Rc::clone(ui);
        scan_btn.connect_clicked(move |_| {
            let res = u.ctrl.scan_app_sweep();
            let count: usize = res.findings.iter().map(|f| f.paths.len()).sum();
            u.selected_sweep_paths.borrow_mut().clear();
            for finding in &res.findings {
                for item in &finding.paths {
                    u.selected_sweep_paths
                        .borrow_mut()
                        .insert(item.path.clone());
                }
            }
            *u.last_app_sweep.borrow_mut() = Some(res);
            u.toast(&format!("Found {count} leftover item(s)."));
            render_content(&u);
        });
    }
    s_hdr.append(&s_titles);
    s_hdr.append(&scan_btn);
    sweep_card.append(&s_hdr);

    if let Some(ref scan) = *ui.last_app_sweep.borrow() {
        if scan.findings.is_empty() {
            let ok = gtk4::Label::builder()
                .label("All clean — no orphaned app leftovers detected.")
                .xalign(0.0)
                .build();
            ok.add_css_class("muted-caption");
            sweep_card.append(&ok);
        } else {
            let list = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
            for finding in &scan.findings {
                let grp = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                let f_hdr = gtk4::Label::builder()
                    .label(format!(
                        "{} ({}) — {} · {}",
                        finding.app_id,
                        finding.source,
                        finding.reason,
                        format_bytes(finding.total_bytes)
                    ))
                    .xalign(0.0)
                    .wrap(true)
                    .build();
                f_hdr.add_css_class("caption");
                grp.append(&f_hdr);

                for item in &finding.paths {
                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    let cb = gtk4::CheckButton::new();
                    cb.set_active(ui.selected_sweep_paths.borrow().contains(&item.path));
                    let p_c = item.path.clone();
                    let sel_rc = Rc::clone(ui);
                    cb.connect_toggled(move |b| {
                        let mut set = sel_rc.selected_sweep_paths.borrow_mut();
                        if b.is_active() {
                            set.insert(p_c.clone());
                        } else {
                            set.remove(&p_c);
                        }
                    });
                    let lbl = gtk4::Label::builder()
                        .label(format!(
                            "{}  ({})",
                            abbreviate_path(&item.path),
                            format_bytes(item.size_bytes)
                        ))
                        .xalign(0.0)
                        .hexpand(true)
                        .ellipsize(gtk4::pango::EllipsizeMode::Middle)
                        .build();
                    lbl.add_css_class("muted-caption");
                    row.append(&cb);
                    row.append(&lbl);
                    grp.append(&row);
                }
                list.append(&grp);
            }
            sweep_card.append(&list);

            let trash_sel_btn = gtk4::Button::with_label("Move Selected to Trash");
            trash_sel_btn.add_css_class("primary-pill");
            trash_sel_btn.set_halign(gtk4::Align::Start);
            {
                let u = Rc::clone(ui);
                trash_sel_btn.connect_clicked(move |_| {
                    let paths: Vec<PathBuf> =
                        u.selected_sweep_paths.borrow().iter().cloned().collect();
                    if paths.is_empty() {
                        return;
                    }
                    let rep = u.ctrl.clean_app_sweep(&paths);
                    *u.last_app_sweep.borrow_mut() = None;
                    u.selected_sweep_paths.borrow_mut().clear();
                    u.toast(&format!(
                        "Moved {} leftover(s) to Trash, freed {}.",
                        rep.moved_to_trash.len(),
                        format_bytes(rep.reclaimed_bytes)
                    ));
                    render_content(&u);
                });
            }
            sweep_card.append(&trash_sel_btn);
        }
    }

    ui.content_host.append(&sweep_card);
}

// ============================================================================
// PREFERENCES MODAL (Theme, Watched Folders, Watcher, AI & Local Ollama, MCP)
// ============================================================================

fn open_preferences_dialog(ui: Rc<UiContext>) {
    let win = adw::Window::builder()
        .title("Preferences")
        .transient_for(&ui.win)
        .modal(true)
        .default_width(640)
        .default_height(680)
        .build();
    win.add_css_class("filbert-window");
    sync_app_window_dark_class(&win);

    // Escape closes Preferences
    {
        let w = win.clone();
        let kc = gtk4::EventControllerKey::new();
        kc.connect_key_pressed(move |_, key, _, _| {
            if key == gtk4::gdk::Key::Escape {
                w.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        win.add_controller(kc);
    }

    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let header = adw::HeaderBar::new();
    header.add_css_class("filbert-header");
    let done_btn = gtk4::Button::with_label("Done");
    done_btn.add_css_class("primary-pill");
    {
        let w = win.clone();
        done_btn.connect_clicked(move |_| w.close());
    }
    header.pack_end(&done_btn);
    outer.append(&header);

    let scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .build();
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    body.set_margin_top(12);
    body.set_margin_bottom(28);
    body.set_margin_start(20);
    body.set_margin_end(20);

    // 1. Appearance card
    {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        card.add_css_class("surface-card");
        let h = gtk4::Label::builder()
            .label("APPEARANCE")
            .xalign(0.0)
            .build();
        h.add_css_class("section-heading");
        card.append(&h);

        let theme_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let cur_theme = ui.ctrl.config.borrow().settings.theme;
        let buttons: Rc<RefCell<Vec<(ThemePreference, gtk4::Button)>>> =
            Rc::new(RefCell::new(Vec::new()));
        for &pref in ThemePreference::ALL {
            let b = gtk4::Button::with_label(pref.label());
            b.add_css_class("filter-pill");
            if pref == cur_theme {
                b.add_css_class("filter-pill-active");
            }
            theme_row.append(&b);
            buttons.borrow_mut().push((pref, b));
        }
        for (pref, btn) in buttons.borrow().iter() {
            let p = *pref;
            let u = Rc::clone(&ui);
            let btns = Rc::clone(&buttons);
            btn.connect_clicked(move |_| {
                u.ctrl.config.borrow_mut().settings.theme = p;
                u.ctrl.save_config();
                u.ctrl.apply_theme();
                for (tp, b) in btns.borrow().iter() {
                    if *tp == p {
                        b.add_css_class("filter-pill-active");
                    } else {
                        b.remove_css_class("filter-pill-active");
                    }
                }
            });
        }
        card.append(&theme_row);
        body.append(&card);
    }

    // Slot so AI & Smart Match appears immediately below Appearance on open
    let ai_card_slot = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    body.append(&ai_card_slot);

    // 1b. Watched Folders card
    {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        card.add_css_class("surface-card");
        let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let h = gtk4::Label::builder()
            .label("WATCHED FOLDERS")
            .xalign(0.0)
            .hexpand(true)
            .build();
        h.add_css_class("section-heading");
        let add_btn = gtk4::Button::with_label("+ Add Folder…");
        add_btn.add_css_class("secondary-pill");
        hdr.append(&h);
        hdr.append(&add_btn);
        card.append(&hdr);

        let folders_list_host = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.append(&folders_list_host);

        type RebuildSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
        let rebuild_folders: RebuildSlot = Rc::new(RefCell::new(None));
        {
            let host = folders_list_host.clone();
            let u = Rc::clone(&ui);
            let rf = Rc::clone(&rebuild_folders);
            let f: Rc<dyn Fn()> = Rc::new(move || {
                clear_box(&host);
                let folders = u.ctrl.config.borrow().folders.clone();
                if folders.is_empty() {
                    let empty = gtk4::Label::builder()
                        .label("No watched folders yet. Add Downloads or Desktop to begin.")
                        .xalign(0.0)
                        .build();
                    empty.add_css_class("muted-caption");
                    host.append(&empty);
                    return;
                }
                for folder in folders {
                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    let meta = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                    meta.set_hexpand(true);
                    let name_lbl = gtk4::Label::builder()
                        .label(&folder.name)
                        .xalign(0.0)
                        .build();
                    name_lbl.add_css_class("caption");
                    let path_lbl = gtk4::Label::builder()
                        .label(abbreviate_path(&folder.path))
                        .xalign(0.0)
                        .ellipsize(gtk4::pango::EllipsizeMode::Middle)
                        .build();
                    path_lbl.add_css_class("muted-caption");
                    meta.append(&name_lbl);
                    meta.append(&path_lbl);

                    let sw = gtk4::Switch::new();
                    sw.set_active(folder.enabled);
                    sw.set_valign(gtk4::Align::Center);
                    {
                        let u2 = Rc::clone(&u);
                        let fid = folder.id.clone();
                        sw.connect_state_set(move |_, active| {
                            if let Some(fl) = u2
                                .ctrl
                                .config
                                .borrow_mut()
                                .folders
                                .iter_mut()
                                .find(|x| x.id == fid)
                            {
                                fl.enabled = active;
                            }
                            u2.ctrl.save_config();
                            render_content(&u2);
                            glib::Propagation::Proceed
                        });
                    }

                    let rm_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
                    rm_btn.add_css_class("flat");
                    rm_btn.set_valign(gtk4::Align::Center);
                    rm_btn.set_tooltip_text(Some("Stop watching this folder"));
                    {
                        let u2 = Rc::clone(&u);
                        let fid = folder.id.clone();
                        let rf2 = Rc::clone(&rf);
                        rm_btn.connect_clicked(move |_| {
                            u2.ctrl
                                .config
                                .borrow_mut()
                                .folders
                                .retain(|x| x.id != fid);
                            if u2.folder_filter.borrow().as_deref() == Some(fid.as_str()) {
                                *u2.folder_filter.borrow_mut() = None;
                            }
                            u2.ctrl.save_config();
                            render_content(&u2);
                            if let Some(cb) = rf2.borrow().as_ref() {
                                cb();
                            }
                        });
                    }

                    row.append(&meta);
                    row.append(&sw);
                    row.append(&rm_btn);
                    host.append(&row);
                }
            });
            *rebuild_folders.borrow_mut() = Some(f);
        }
        if let Some(cb) = rebuild_folders.borrow().as_ref() {
            cb();
        }
        {
            let u = Rc::clone(&ui);
            let w_ref = win.clone();
            let rf = Rc::clone(&rebuild_folders);
            add_btn.connect_clicked(move |_| {
                let dialog = gtk4::FileDialog::builder()
                    .title("Choose Folder to Watch")
                    .build();
                let u2 = Rc::clone(&u);
                let rf2 = Rc::clone(&rf);
                dialog.select_folder(Some(&w_ref), gtk4::gio::Cancellable::NONE, move |res| {
                    if let Ok(folder) = res {
                        if let Some(path) = folder.path() {
                            u2.ctrl.config.borrow_mut().ensure_folder_watched(path);
                            u2.ctrl.save_config();
                            render_content(&u2);
                            if let Some(cb) = rf2.borrow().as_ref() {
                                cb();
                            }
                        }
                    }
                });
            });
        }
        body.append(&card);
    }

    // 2. Watcher & General card
    {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        card.add_css_class("surface-card");
        let h = gtk4::Label::builder()
            .label("BACKGROUND WATCHER")
            .xalign(0.0)
            .build();
        h.add_css_class("section-heading");
        card.append(&h);

        // Autostart toggle
        let auto_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let auto_lbl = gtk4::Label::builder()
            .label("Start automatically at login (systemd --user)")
            .xalign(0.0)
            .hexpand(true)
            .build();
        let auto_sw = gtk4::Switch::new();
        auto_sw.set_active(ui.ctrl.is_autostart_enabled());
        {
            let u = Rc::clone(&ui);
            auto_sw.connect_state_set(move |_, active| {
                if let Err(e) = u.ctrl.set_autostart_enabled(active) {
                    u.toast(&e);
                }
                refresh_status_pill(&u);
                glib::Propagation::Proceed
            });
        }
        auto_row.append(&auto_lbl);
        auto_row.append(&auto_sw);
        card.append(&auto_row);

        // Notifications toggle
        let notif_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let notif_lbl = gtk4::Label::builder()
            .label("Show desktop notifications")
            .xalign(0.0)
            .hexpand(true)
            .build();
        let notif_sw = gtk4::Switch::new();
        notif_sw.set_active(ui.ctrl.config.borrow().settings.notifications_enabled);
        {
            let u = Rc::clone(&ui);
            notif_sw.connect_state_set(move |_, active| {
                u.ctrl.config.borrow_mut().settings.notifications_enabled = active;
                u.ctrl.save_config();
                glib::Propagation::Proceed
            });
        }
        notif_row.append(&notif_lbl);
        notif_row.append(&notif_sw);
        card.append(&notif_row);

        // Background daemon start/stop controls
        let daemon_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let daemon_running = ui.ctrl.daemon_status().is_some();
        let daemon_lbl = gtk4::Label::builder()
            .label(if daemon_running {
                "Background watcher is running"
            } else {
                "Background watcher is stopped"
            })
            .xalign(0.0)
            .hexpand(true)
            .build();
        daemon_lbl.add_css_class("muted-caption");
        let daemon_btn = gtk4::Button::with_label(if daemon_running {
            "Stop Watcher"
        } else {
            "Start Watcher"
        });
        daemon_btn.add_css_class("secondary-pill");
        {
            let u = Rc::clone(&ui);
            let dl = daemon_lbl.clone();
            daemon_btn.connect_clicked(move |btn| {
                if u.ctrl.daemon_status().is_some() {
                    u.ctrl.stop_daemon();
                    btn.set_label("Start Watcher");
                    dl.set_text("Background watcher stopped");
                    u.toast("Background watcher stopped.");
                } else {
                    match u.ctrl.start_daemon() {
                        Ok(()) => {
                            btn.set_label("Stop Watcher");
                            dl.set_text("Background watcher started");
                            u.toast("Background watcher started.");
                        }
                        Err(e) => u.toast(&e),
                    }
                }
                refresh_status_pill(&u);
            });
        }
        daemon_row.append(&daemon_lbl);
        daemon_row.append(&daemon_btn);
        card.append(&daemon_row);

        body.append(&card);
    }

    // 3. AI & Smart Match card (Local Ollama default + optional Gemini / Claude)
    {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        card.add_css_class("surface-card");
        let h = gtk4::Label::builder()
            .label("AI & SMART MATCH")
            .xalign(0.0)
            .build();
        h.add_css_class("section-heading");
        card.append(&h);

        let privacy_note = gtk4::Label::builder()
            .label("Smart Match runs locally on Ollama by default (supporting page-1 PDF vision so shipping labels never leave your PC). Cloud APIs are strictly opt-in per automation with PII scrubbing and never receive raw images.")
            .xalign(0.0)
            .wrap(true)
            .build();
        privacy_note.add_css_class("muted-caption");
        card.append(&privacy_note);

        let ai_en_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let ai_en_lbl = gtk4::Label::builder()
            .label("Enable AI draft refinement")
            .xalign(0.0)
            .hexpand(true)
            .build();
        let ai_en_sw = gtk4::Switch::new();
        ai_en_sw.set_active(ui.ctrl.config.borrow().ai.enabled);
        {
            let u = Rc::clone(&ui);
            ai_en_sw.connect_state_set(move |_, active| {
                u.ctrl.config.borrow_mut().ai.enabled = active;
                u.ctrl.save_config();
                render_content(&u);
                glib::Propagation::Proceed
            });
        }
        ai_en_row.append(&ai_en_lbl);
        ai_en_row.append(&ai_en_sw);
        card.append(&ai_en_row);

        // Provider dropdown
        let prov_labels: Vec<&str> = AiProviderKind::ALL.iter().map(|p| p.label()).collect();
        let prov_dd = gtk4::DropDown::new(
            Some(gtk4::StringList::new(&prov_labels)),
            gtk4::Expression::NONE,
        );
        let cur_prov = ui.ctrl.config.borrow().ai.provider;
        let cur_idx = AiProviderKind::ALL
            .iter()
            .position(|p| *p == cur_prov)
            .unwrap_or(2);
        prov_dd.set_selected(cur_idx as u32);
        card.append(&prov_dd);

        let prov_config_host = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        card.append(&prov_config_host);

        let render_prov_fields = {
            let u = Rc::clone(&ui);
            let host = prov_config_host.clone();
            Rc::new(move |prov: AiProviderKind| {
                clear_box(&host);
                let ai_snap = u.ctrl.config.borrow().ai.clone();

                if !prov.is_cloud() {
                    let url_val = if prov == AiProviderKind::Ollama {
                        ai_snap.ollama_url
                    } else {
                        ai_snap.local_openai_url
                    };
                    let model_val = if prov == AiProviderKind::Ollama {
                        ai_snap.ollama_model
                    } else {
                        ai_snap.local_openai_model
                    };

                    let url_entry = gtk4::Entry::builder()
                        .text(&url_val)
                        .placeholder_text("http://127.0.0.1:11434")
                        .build();
                    let model_entry = gtk4::Entry::builder()
                        .text(&model_val)
                        .placeholder_text(if prov == AiProviderKind::Ollama {
                            OLLAMA_SUGGESTED_MODELS[0]
                        } else {
                            "local model id"
                        })
                        .build();

                    let status_lbl = gtk4::Label::builder().xalign(0.0).wrap(true).build();
                    status_lbl.add_css_class("muted-caption");

                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    let save_local = gtk4::Button::with_label("Save Local Server");
                    save_local.add_css_class("secondary-pill");
                    let test_local = gtk4::Button::with_label("Detect Models");
                    test_local.add_css_class("secondary-pill");

                    {
                        let u2 = Rc::clone(&u);
                        let ue = url_entry.clone();
                        let me = model_entry.clone();
                        let sl = status_lbl.clone();
                        save_local.connect_clicked(move |_| {
                            match validate_loopback_url(&ue.text()) {
                                Ok(clean) => {
                                    let mut cfg = u2.ctrl.config.borrow_mut();
                                    if prov == AiProviderKind::Ollama {
                                        cfg.ai.ollama_url = clean;
                                        cfg.ai.ollama_model = me.text().trim().to_string();
                                    } else {
                                        cfg.ai.local_openai_url = clean;
                                        cfg.ai.local_openai_model = me.text().trim().to_string();
                                    }
                                    drop(cfg);
                                    u2.ctrl.save_config();
                                    sl.set_text("Saved loopback server settings.");
                                }
                                Err(e) => sl.set_text(&e),
                            }
                        });
                    }
                    {
                        let ue = url_entry.clone();
                        let me = model_entry.clone();
                        let sl = status_lbl.clone();
                        test_local.connect_clicked(move |_| {
                            let url = ue.text().to_string();
                            match list_local_models(prov, &url) {
                                Ok(models) if !models.is_empty() => {
                                    if me.text().trim().is_empty() {
                                        me.set_text(&models[0]);
                                    }
                                    sl.set_text(&format!(
                                        "Connected! Found: {}",
                                        models.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
                                    ));
                                }
                                Ok(_) => sl.set_text("Connected, but no models reported."),
                                Err(e) => sl.set_text(&e),
                            }
                        });
                    }
                    row.append(&save_local);
                    row.append(&test_local);
                    host.append(&url_entry);
                    host.append(&model_entry);
                    host.append(&row);
                    host.append(&status_lbl);
                } else {
                    let presets = if prov == AiProviderKind::Gemini {
                        GEMINI_PRESET_MODELS
                    } else {
                        ANTHROPIC_PRESET_MODELS
                    };
                    let cur_model = if prov == AiProviderKind::Gemini {
                        ai_snap.gemini_model
                    } else {
                        ai_snap.anthropic_model
                    };

                    let model_entry = gtk4::Entry::builder()
                        .text(&cur_model)
                        .placeholder_text(presets[0])
                        .build();
                    let key_entry = gtk4::PasswordEntry::builder()
                        .placeholder_text("Paste API key (stored in Secret Service keyring)…")
                        .show_peek_icon(true)
                        .build();

                    let (_, backend) = load_api_key(prov, &u.ctrl.session_keys.borrow());
                    let key_status = gtk4::Label::builder()
                        .label(backend.description(prov))
                        .xalign(0.0)
                        .wrap(true)
                        .build();
                    key_status.add_css_class("muted-caption");

                    if prov == AiProviderKind::Anthropic && is_anthropic_covered_model(&cur_model) {
                        let note = gtk4::Label::builder()
                            .label("Claude structured outputs use native output_config.format.")
                            .xalign(0.0)
                            .build();
                        note.add_css_class("muted-caption");
                        host.append(&note);
                    }

                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    let save_btn = gtk4::Button::with_label("Save Key & Model");
                    save_btn.add_css_class("secondary-pill");
                    let test_btn = gtk4::Button::with_label("Test Key");
                    test_btn.add_css_class("secondary-pill");
                    let clear_btn = gtk4::Button::with_label("Clear Key");
                    clear_btn.add_css_class("flat");

                    {
                        let u2 = Rc::clone(&u);
                        let me = model_entry.clone();
                        let ke = key_entry.clone();
                        let ks = key_status.clone();
                        save_btn.connect_clicked(move |_| {
                            let m = me.text().trim().to_string();
                            if let Err(e) = validate_cloud_model_id(&m) {
                                ks.set_text(&e);
                                return;
                            }
                            {
                                let mut cfg = u2.ctrl.config.borrow_mut();
                                if prov == AiProviderKind::Gemini {
                                    cfg.ai.gemini_model = m;
                                } else {
                                    cfg.ai.anthropic_model = m;
                                }
                            }
                            u2.ctrl.save_config();
                            let raw_k = ke.text().to_string();
                            if !raw_k.trim().is_empty() {
                                match save_api_key(
                                    prov,
                                    &raw_k,
                                    &mut u2.ctrl.session_keys.borrow_mut(),
                                ) {
                                    Ok(b) => {
                                        ke.set_text("");
                                        ks.set_text(&b.description(prov));
                                    }
                                    Err(e) => ks.set_text(&e),
                                }
                            } else {
                                ks.set_text("Saved model selection.");
                            }
                        });
                    }
                    {
                        let u2 = Rc::clone(&u);
                        let ks = key_status.clone();
                        test_btn.connect_clicked(move |_| {
                            let (k_opt, _) = load_api_key(prov, &u2.ctrl.session_keys.borrow());
                            let Some(key) = k_opt else {
                                ks.set_text("Save an API key first.");
                                return;
                            };
                            let res = if prov == AiProviderKind::Anthropic {
                                list_anthropic_models(&key).map(|m| {
                                    format!("Key valid ({} models accessible).", m.len())
                                })
                            } else {
                                test_cloud_key(prov, &key)
                            };
                            match res {
                                Ok(msg) => ks.set_text(&msg),
                                Err(e) => ks.set_text(&e),
                            }
                        });
                    }
                    {
                        let u2 = Rc::clone(&u);
                        let ks = key_status.clone();
                        clear_btn.connect_clicked(move |_| {
                            clear_api_key(prov, &mut u2.ctrl.session_keys.borrow_mut());
                            ks.set_text("API key cleared.");
                        });
                    }

                    row.append(&save_btn);
                    row.append(&test_btn);
                    row.append(&clear_btn);
                    host.append(&model_entry);
                    host.append(&key_entry);
                    host.append(&row);
                    host.append(&key_status);
                }
            })
        };

        render_prov_fields(cur_prov);
        {
            let u = Rc::clone(&ui);
            let rpf = Rc::clone(&render_prov_fields);
            prov_dd.connect_selected_notify(move |dd| {
                let p = AiProviderKind::ALL[dd.selected() as usize];
                u.ctrl.config.borrow_mut().ai.provider = p;
                u.ctrl.save_config();
                rpf(p);
            });
        }

        // Privacy Explainer + Full Audited AI Assistant (with Payload Preview gate)
        let ai_tools_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let explainer_btn = gtk4::Button::with_label("How AI Privacy Works…");
        explainer_btn.add_css_class("secondary-pill");
        let full_ai_btn = gtk4::Button::with_label("✦ Folder Suggestions & Payload Preview…");
        full_ai_btn.add_css_class("sentence-pill");
        full_ai_btn.add_css_class("pill-ai");

        let open_assistant = {
            let u = Rc::clone(&ui);
            let prefs_win = win.clone();
            Rc::new(move |force_explainer: bool| {
                prefs_win.close();
                let cfg = u.ctrl.config.borrow().clone();
                let (folder_path, folder_name, target_fid) = cfg
                    .folders
                    .first()
                    .map(|f| (f.path.clone(), f.name.clone(), Some(f.id.clone())))
                    .unwrap_or_else(|| {
                        (
                            dirs::download_dir().unwrap_or_else(|| PathBuf::from(".")),
                            "Downloads".into(),
                            None,
                        )
                    });
                let u_add = Rc::clone(&u);
                let u_prefs = Rc::clone(&u);
                let u_set = Rc::clone(&u);
                open_ai_assist_dialog(
                    &u.win,
                    Rc::clone(&u.ctrl),
                    folder_path,
                    folder_name,
                    force_explainer,
                    AiDialogCallbacks {
                        on_add_rule: Rc::new(move |mut rule| {
                            if let Some(ref fid) = target_fid {
                                rule.scope = RuleScope::Folders {
                                    folder_ids: vec![fid.clone()],
                                };
                            }
                            rule.enabled = false;
                            u_add.ctrl.config.borrow_mut().automations.insert(0, rule);
                            u_add.ctrl.save_config();
                            u_add.toast("Added disabled AI automation — toggle on when ready.");
                            render_content(&u_add);
                        }),
                        on_open_preferences: Rc::new(move || {
                            open_preferences_dialog(Rc::clone(&u_prefs));
                        }),
                        on_settings_changed: Rc::new(move || {
                            render_content(&u_set);
                        }),
                    },
                );
            })
        };
        {
            let oa = Rc::clone(&open_assistant);
            explainer_btn.connect_clicked(move |_| oa(true));
        }
        {
            let oa = Rc::clone(&open_assistant);
            full_ai_btn.connect_clicked(move |_| oa(false));
        }
        ai_tools_row.append(&explainer_btn);
        ai_tools_row.append(&full_ai_btn);
        card.append(&ai_tools_row);

        ai_card_slot.append(&card);
    }

    // 4. MCP Server quick info card
    {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        card.add_css_class("surface-card");
        let h = gtk4::Label::builder()
            .label("AGENTIC IDE INTEGRATION (MCP)")
            .xalign(0.0)
            .build();
        h.add_css_class("section-heading");
        let info = gtk4::Label::builder()
            .label("Point Antigravity, Claude Code, or Cursor at the offline `filbert-mcp` stdio server to stage disabled automations safely.")
            .xalign(0.0)
            .wrap(true)
            .build();
        info.add_css_class("muted-caption");
        let cmd_lbl = gtk4::Label::builder()
            .label("Command: ~/.local/bin/filbert-mcp")
            .xalign(0.0)
            .selectable(true)
            .build();
        cmd_lbl.add_css_class("monospace-dim");
        card.append(&h);
        card.append(&info);
        card.append(&cmd_lbl);
        body.append(&card);
    }

    scroll.set_child(Some(&body));
    outer.append(&scroll);
    win.set_content(Some(&outer));
    win.present();
}
