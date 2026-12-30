//! Right-hand Inspector panel for Filbert v3 (`Inspector` · `Preview` · `Advanced`).
//!
//! Features:
//! - Connected vertical `When -> Scope -> Then` step timeline with understated interactive chips
//! - Detected Clues strip + optional `Refine with AI` for dropped-example Drafts
//! - Live File Match card with smart matching sample selection, `<`/`>` stepper, native file picker,
//!   and asynchronous live `Test AI` execution
//! - Full Multi-Folder `Preview` tab and Hazel-style `Advanced` nested condition/action editor

use crate::icons::{draw_icon, icon_widget, Icon};
use crate::state::AppController;
use crate::theme::{font_bold, font_medium, font_mono, font_regular, font_semibold, Palette};
use crate::widgets::{
    danger_subtle_button, icon_button, icon_subtle_button, primary_button, quiet_badge,
    section_heading, seg_tab_button, slim_toggle, subtle_button, token_chip,
};
use egui::{Align2, CornerRadius, CursorIcon, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};
use filbert_core::config::{
    abbreviate_path, Action, ArchiveFormat, CollisionPolicy, Condition, ConditionGroup,
    ConditionNode, ConditionTarget, FolderWatch, MatchMode, Operator, Rule, RuleScope, SizeUnit,
    TimeUnit,
};
use filbert_core::engine::{EvaluationResult, RuleScopePreview};
use filbert_core::fingerprint::{ExampleClue, ExampleInspection};
use filbert_core::metadata::FileKind;
use filbert_core::pattern::{ACTION_TOKENS, MATCH_TOKENS};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectorTab {
    Inspector,
    Preview,
    Advanced,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveInlineEditor {
    None,
    Condition(usize),
    AddCondition,
    Scope,
    Action,
}

#[derive(Debug, Clone)]
pub struct DraftAutomation {
    pub goal_text: String,
    pub examples: Vec<ExampleInspection>,
    pub clues: Vec<ExampleClue>,
    pub explanation: String,
    pub rule: Rule,
}

pub struct InspectorState {
    pub tab: InspectorTab,
    pub inline_editor: ActiveInlineEditor,
    /// Cached scoped file list + smart-picked sample index for Live Preview.
    pub preview_cache_key: String,
    pub scoped_files: Vec<PathBuf>,
    pub sample_idx: usize,
    pub custom_sample: Option<PathBuf>,
    pub cached_eval: Option<EvaluationResult>,
    pub cached_scope_preview: Option<RuleScopePreview>,
    pub ai_test_busy: bool,
    pub ai_refine_busy: bool,
}

impl Default for InspectorState {
    fn default() -> Self {
        Self {
            tab: InspectorTab::Inspector,
            inline_editor: ActiveInlineEditor::None,
            preview_cache_key: String::new(),
            scoped_files: Vec::new(),
            sample_idx: 0,
            custom_sample: None,
            cached_eval: None,
            cached_scope_preview: None,
            ai_test_busy: false,
            ai_refine_busy: false,
        }
    }
}

impl InspectorState {
    pub fn invalidate_preview(&mut self) {
        self.preview_cache_key.clear();
        self.cached_eval = None;
        self.cached_scope_preview = None;
    }

    pub fn current_sample_path(&self) -> Option<&PathBuf> {
        self.custom_sample
            .as_ref()
            .or_else(|| self.scoped_files.get(self.sample_idx))
    }

    pub fn ensure_preview_fresh(&mut self, rule: &Rule, ctrl: &AppController) {
        let key = format!(
            "{}:{}:{}:{}",
            rule.id,
            serde_json::to_string(&rule.scope).unwrap_or_default(),
            serde_json::to_string(&rule.root_group).unwrap_or_default(),
            self.custom_sample
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default()
        );
        if self.preview_cache_key == key && self.cached_eval.is_some() {
            return;
        }

        let mut files = Vec::new();
        for folder in ctrl.config.folders_for_rule(rule) {
            files.extend(list_sorted_files(&folder.path));
        }

        let selection_changed = self.preview_cache_key != key;
        self.scoped_files = files;

        if selection_changed && self.custom_sample.is_none() {
            self.sample_idx = pick_smart_sample_index(&self.scoped_files, rule, ctrl);
        } else if self.sample_idx >= self.scoped_files.len() {
            self.sample_idx = 0;
        }

        self.cached_eval = self
            .current_sample_path()
            .and_then(|p| ctrl.evaluate_rule_fast(rule, p));
        self.cached_scope_preview = Some(ctrl.preview_rule_scope(rule));
        self.preview_cache_key = key;
    }
}

/// Actions emitted by the Inspector back to the parent `FilbertApp`.
#[derive(Debug)]
pub enum InspectorOutcome {
    None,
    ModifiedRule,
    EnableDraft,
    DiscardDraft,
    RefineDraftWithAi,
    RunRuleNow(String),
    DuplicateRule(String),
    DeleteRule(String),
    RequestLiveAiTest { rule: Rule, file: PathBuf },
    AddWatchedFolder(PathBuf),
}

/// Choose a crisp monochrome Lucide icon for any automation.
pub fn rule_icon(rule: &Rule) -> Icon {
    if rule.uses_ai_smart_match() {
        return Icon::Sparkles;
    }
    match primary_action(rule) {
        Some(Action::MoveToTrash) => Icon::Trash,
        Some(Action::Move { .. } | Action::SortIntoSubfolder { .. } | Action::Copy { .. }) => {
            if rule_targets_images(rule) {
                Icon::Image
            } else {
                Icon::Folder
            }
        }
        Some(Action::Rename { .. }) => Icon::FileText,
        _ => {
            if rule_targets_images(rule) {
                Icon::Image
            } else {
                Icon::Zap
            }
        }
    }
}

fn rule_targets_images(rule: &Rule) -> bool {
    rule.root_group.items.iter().any(|n| {
        matches!(
            n,
            ConditionNode::Leaf(c)
                if c.target == ConditionTarget::Kind && c.value.eq_ignore_ascii_case("image")
        )
    })
}

pub fn primary_action(rule: &Rule) -> Option<&Action> {
    rule.actions
        .iter()
        .find(|a| {
            matches!(
                a,
                Action::MoveToTrash
                    | Action::Move { .. }
                    | Action::Copy { .. }
                    | Action::SortIntoSubfolder { .. }
                    | Action::Rename { .. }
                    | Action::Archive { .. }
                    | Action::Unarchive { .. }
                    | Action::Ignore
            )
        })
        .or_else(|| rule.actions.first())
}

/// Calm, clean 1-line human summary for the center automation list (replaces rainbow pill-soup!).
pub fn rule_one_line_summary(rule: &Rule, folders: &[FolderWatch]) -> String {
    let when = summarize_when(rule);
    let then = primary_action(rule)
        .map(short_action_phrase)
        .unwrap_or_else(|| "No action".into());
    let scope = rule.scope_label(folders);
    format!("{when} → {then}  ·  {scope}")
}

pub fn summarize_when(rule: &Rule) -> String {
    let mut parts: Vec<String> = Vec::new();
    for node in rule.root_group.items.iter().take(3) {
        match node {
            ConditionNode::Leaf(c) => parts.push(short_condition_phrase(c)),
            ConditionNode::Group(g) => parts.push(format!(
                "{} of {} checks",
                g.mode.label().to_lowercase(),
                g.items.len()
            )),
        }
    }
    if parts.is_empty() {
        "Any file".into()
    } else {
        parts.join(" · ")
    }
}

pub fn short_action_phrase(action: &Action) -> String {
    match action {
        Action::MoveToTrash => "Trash".into(),
        Action::Move { destination, .. } => {
            let name = destination
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| abbreviate_path(destination));
            name
        }
        Action::Copy { destination, .. } => {
            let name = destination
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| abbreviate_path(destination));
            format!("Copy to {name}")
        }
        Action::SortIntoSubfolder { pattern, .. } => format!("Sort/{pattern}"),
        Action::Rename { pattern, .. } => format!("Rename ({})", truncate(pattern, 20)),
        Action::AddTags { tags } => format!("Tag {}", tags.join(", ")),
        Action::Archive { .. } => "Archive".into(),
        Action::Unarchive { .. } => "Extract".into(),
        Action::Ignore => "Ignore".into(),
        other => other.summary(),
    }
}

fn short_condition_phrase(c: &Condition) -> String {
    match c.target {
        ConditionTarget::Kind => pluralize_kind_key(&c.value),
        ConditionTarget::Extension => format!(".{}", c.value.trim_start_matches('.')),
        ConditionTarget::AiSmartMatch => format!("AI: {}", truncate(&c.value, 28)),
        ConditionTarget::SourceUrl => format!("from {}", truncate(&c.value, 22)),
        ConditionTarget::PdfMetadata => format!("PDF \"{}\"", truncate(&c.value, 20)),
        ConditionTarget::Contents => format!("text \"{}\"", truncate(&c.value, 18)),
        ConditionTarget::Name | ConditionTarget::FullName => match c.operator {
            Operator::StartsWith => format!("starts with \"{}\"", truncate(&c.value, 16)),
            Operator::Contains => format!("named \"{}\"", truncate(&c.value, 16)),
            _ => format!("{} \"{}\"", c.operator.label(), truncate(&c.value, 16)),
        },
        ConditionTarget::DateAdded | ConditionTarget::DateModified | ConditionTarget::DateAccessed => {
            match c.operator {
                Operator::OlderThan => format!("> {}{}", c.value.trim(), short_unit(c.time_unit)),
                Operator::NewerThan | Operator::InTheLast => {
                    format!("< {}{}", c.value.trim(), short_unit(c.time_unit))
                }
                Operator::IsToday => "today".into(),
                _ => format!("{} {}", c.operator.label(), c.value.trim()),
            }
        }
        ConditionTarget::Size => {
            let op = match c.operator {
                Operator::GreaterThan => ">",
                Operator::LessThan => "<",
                _ => "=",
            };
            format!("{op} {} {}", c.value.trim(), c.size_unit.label())
        }
        _ => format!("{} {}", c.target.label(), truncate(&c.value, 16)),
    }
}

fn short_unit(u: TimeUnit) -> &'static str {
    match u {
        TimeUnit::Minutes => "m",
        TimeUnit::Hours => "h",
        TimeUnit::Days => "d",
        TimeUnit::Weeks => "w",
        TimeUnit::Months => "mo",
    }
}

fn pluralize_kind_key(key: &str) -> String {
    FileKind::ALL
        .iter()
        .find(|k| k.key().eq_ignore_ascii_case(key))
        .map(|k| match k {
            FileKind::Pdf => "PDFs",
            FileKind::Image => "Images",
            FileKind::Video => "Videos",
            FileKind::Audio => "Audio",
            FileKind::Document => "Documents",
            FileKind::Spreadsheet => "Spreadsheets",
            FileKind::Presentation => "Presentations",
            FileKind::Archive => "Archives",
            FileKind::Installer => "Installers",
            FileKind::DiskImage => "Disk images",
            FileKind::Code => "Code",
            FileKind::Text => "Text files",
            FileKind::Font => "Fonts",
            FileKind::AppImage => "AppImages",
            FileKind::Folder => "Folders",
            FileKind::Other => "Files",
        })
        .unwrap_or(key)
        .to_string()
}

/// Render the entire Right-Hand Inspector Panel (`Inspector` · `Preview` · `Advanced`).
#[allow(clippy::too_many_arguments)]
pub fn render_inspector_panel(
    ui: &mut Ui,
    rule: &mut Rule,
    draft_meta: Option<(&[ExampleClue], &str)>,
    folders: &[FolderWatch],
    ai_enabled: bool,
    ctrl: &AppController,
    state: &mut InspectorState,
    p: &Palette,
) -> InspectorOutcome {
    let mut outcome = InspectorOutcome::None;
    let is_draft = draft_meta.is_some();

    state.ensure_preview_fresh(rule, ctrl);

    // Top segmented pill switcher (Spotifast Queue / Inspector header style)
    let avail_w = ui.available_width();
    let capsule_rect = ui.allocate_exact_size(Vec2::new(avail_w, 32.0), egui::Sense::hover()).0;
    ui.painter()
        .rect_filled(capsule_rect, CornerRadius::same(9), p.surface);
    ui.painter().rect_stroke(
        capsule_rect,
        CornerRadius::same(9),
        Stroke::new(1.0, p.border_subtle),
        StrokeKind::Inside,
    );
    let seg_w = (capsule_rect.width() - 8.0) / 3.0;
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(capsule_rect.shrink2(Vec2::new(4.0, 3.0))),
        |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if seg_tab_button(ui, "Inspector", state.tab == InspectorTab::Inspector, seg_w, p)
                    .clicked()
                {
                    state.tab = InspectorTab::Inspector;
                }
                if seg_tab_button(ui, "Preview", state.tab == InspectorTab::Preview, seg_w, p)
                    .clicked()
                {
                    state.tab = InspectorTab::Preview;
                }
                if seg_tab_button(ui, "Advanced", state.tab == InspectorTab::Advanced, seg_w, p)
                    .clicked()
                {
                    state.tab = InspectorTab::Advanced;
                }
            });
        },
    );

    ui.add_space(12.0);

    // Editable Automation Header (icon square + inline title + status line)
    ui.horizontal(|ui| {
        let (icon_box, _) = ui.allocate_exact_size(Vec2::splat(34.0), egui::Sense::hover());
        ui.painter().rect_filled(
            icon_box,
            CornerRadius::same(9),
            if is_draft { p.accent_soft } else { p.surface },
        );
        draw_icon(
            ui.painter(),
            Rect::from_center_size(icon_box.center(), Vec2::splat(16.0)),
            rule_icon(rule),
            if is_draft { p.accent } else { p.text_primary },
        );
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let name_edit = egui::TextEdit::singleline(&mut rule.name)
                .font(font_semibold(14.5))
                .frame(egui::Frame::NONE)
                .desired_width(ui.available_width())
                .hint_text("Automation name…");
            if ui.add(name_edit).changed() {
                outcome = InspectorOutcome::ModifiedRule;
            }
            let status_txt = if is_draft {
                "Draft — review before enabling".to_string()
            } else if rule.enabled {
                format!("Active  ·  {}", rule.scope_label(folders))
            } else {
                format!("Paused  ·  {}", rule.scope_label(folders))
            };
            ui.label(
                egui::RichText::new(status_txt)
                    .font(font_regular(11.5))
                    .color(if is_draft { p.accent } else { p.text_muted }),
            );
        });
    });

    ui.add_space(8.0);
    draw_hairline(ui, p);
    ui.add_space(8.0);

    // Scrollable main inspector body (reserves bottom space for pinned footer)
    let footer_h = if is_draft {
        if rule.has_trash_action() { 64.0 } else { 46.0 }
    } else {
        46.0
    };
    let body_h = (ui.available_height() - footer_h).max(160.0);

    egui::ScrollArea::vertical()
        .id_salt("inspector_body_scroll")
        .max_height(body_h)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Draft clues banner (if created from dropped example file(s))
            if let Some((clues, explanation)) = draft_meta {
                if !clues.is_empty() {
                    section_heading(ui, "DETECTED CLUES", p);
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        for clue in clues.iter().take(4) {
                            let short_lbl = if clue.label.contains("shipping label") {
                                "4×6 label".to_string()
                            } else {
                                truncate(&clue.label, 30)
                            };
                            quiet_badge(ui, &short_lbl, p.text_primary, p.surface);
                        }
                    });
                    if !explanation.is_empty() {
                        ui.add_space(3.0);
                        ui.label(
                            egui::RichText::new(explanation)
                                .font(font_regular(11.0))
                                .color(p.text_muted),
                        );
                    }
                    ui.add_space(7.0);
                    draw_hairline(ui, p);
                    ui.add_space(7.0);
                }
            }

            match state.tab {
                InspectorTab::Inspector => {
                    let step_out =
                        render_vertical_timeline(ui, rule, folders, state, p);
                    if !matches!(step_out, InspectorOutcome::None) {
                        outcome = step_out;
                    }

                    ui.add_space(if is_draft { 10.0 } else { 14.0 });

                    let live_out = render_live_match_card(ui, rule, ctrl, state, p);
                    if !matches!(live_out, InspectorOutcome::None) {
                        outcome = live_out;
                    }
                }
                InspectorTab::Preview => {
                    render_multi_folder_preview_tab(ui, rule, folders, state, p);
                }
                InspectorTab::Advanced => {
                    let adv_out = render_advanced_tab(ui, rule, p);
                    if !matches!(adv_out, InspectorOutcome::None) {
                        outcome = adv_out;
                    }
                }
            }
        });

    // Validation warning (if any)
    let errs = rule.validate();
    if let Some(first_err) = errs.first() {
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(&first_err.message)
                .font(font_medium(11.5))
                .color(p.danger),
        );
    }

    // Bottom Pinned Footer
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
        ui.add_space(1.0);
        if is_draft {
            ui.horizontal(|ui| {
                let enable_resp = primary_button(ui, "Enable Automation", p);
                if enable_resp.clicked() && errs.is_empty() {
                    outcome = InspectorOutcome::EnableDraft;
                }
                if ai_enabled {
                    let lbl = if state.ai_refine_busy {
                        "Refining…"
                    } else {
                        "Refine"
                    };
                    if icon_subtle_button(ui, Icon::Sparkles, lbl, p).clicked()
                        && !state.ai_refine_busy
                    {
                        outcome = InspectorOutcome::RefineDraftWithAi;
                    }
                }
                if danger_subtle_button(ui, "Discard", p).clicked() {
                    outcome = InspectorOutcome::DiscardDraft;
                }
            });
            if rule.has_trash_action() {
                ui.add_space(3.0);
                ui.label(
                    egui::RichText::new("Moves matching files to Trash (undoable from Activity).")
                        .font(font_regular(11.0))
                        .color(p.text_muted),
                );
            }
        } else {
            ui.horizontal(|ui| {
                if subtle_button(ui, "Run Now", p).clicked() {
                    outcome = InspectorOutcome::RunRuleNow(rule.id.clone());
                }
                if icon_button(ui, Icon::Copy, 29.0, 14.0, "Duplicate automation", p).clicked() {
                    outcome = InspectorOutcome::DuplicateRule(rule.id.clone());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if danger_subtle_button(ui, "Delete", p).clicked() {
                        outcome = InspectorOutcome::DeleteRule(rule.id.clone());
                    }
                });
            });
        }
        ui.add_space(6.0);
        draw_hairline(ui, p);
    });

    outcome
}

/// Connected vertical `When -> Scope -> Then` timeline (Option B signature layout with Studio Blue).
fn render_vertical_timeline(
    ui: &mut Ui,
    rule: &mut Rule,
    folders: &[FolderWatch],
    state: &mut InspectorState,
    p: &Palette,
) -> InspectorOutcome {
    let mut outcome = InspectorOutcome::None;
    let mut node_centers: Vec<Pos2> = Vec::with_capacity(3);

    // Reserve space for the connector line by rendering 3 structured timeline rows,
    // then painting vertical connector segments behind them cleanly using exact positions.
    // Step 1: WHEN
    let when_center = render_timeline_step(ui, Icon::FileText, "When", p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
            let mut remove_idx: Option<usize> = None;

            for (idx, node) in rule.root_group.items.iter().enumerate() {
                match node {
                    ConditionNode::Leaf(c) => {
                        let txt = short_condition_phrase(c);
                        let is_open = state.inline_editor == ActiveInlineEditor::Condition(idx);
                        let is_ai = c.target == ConditionTarget::AiSmartMatch;
                        if token_chip(ui, &txt, is_open || is_ai, p).clicked() {
                            state.inline_editor = if is_open {
                                ActiveInlineEditor::None
                            } else {
                                ActiveInlineEditor::Condition(idx)
                            };
                        }
                    }
                    ConditionNode::Group(g) => {
                        let txt = format!(
                            "{} of {} checks",
                            g.mode.label().to_lowercase(),
                            g.items.len()
                        );
                        if token_chip(ui, &txt, false, p).clicked() {
                            state.tab = InspectorTab::Advanced;
                        }
                    }
                }
            }

            let add_open = state.inline_editor == ActiveInlineEditor::AddCondition;
            if token_chip(ui, "+ Filter", add_open, p).clicked() {
                state.inline_editor = if add_open {
                    ActiveInlineEditor::None
                } else {
                    ActiveInlineEditor::AddCondition
                };
            }

            // Inline Condition Editor (expands cleanly right below the chips)
            if let ActiveInlineEditor::Condition(c_idx) = state.inline_editor {
                let can_remove = rule.root_group.items.len() > 1;
                if let Some(ConditionNode::Leaf(cond)) = rule.root_group.items.get_mut(c_idx) {
                    ui.end_row();
                    let changed = render_inline_condition_card(
                        ui,
                        cond,
                        &mut rule.ai_smart_match_allow_cloud,
                        can_remove,
                        &mut remove_idx,
                        c_idx,
                        p,
                    );
                    if changed {
                        state.invalidate_preview();
                        outcome = InspectorOutcome::ModifiedRule;
                    }
                }
            } else if state.inline_editor == ActiveInlineEditor::AddCondition {
                ui.end_row();
                if let Some(new_cond) = render_add_condition_picker(ui, p) {
                    rule.root_group.items.push(ConditionNode::Leaf(new_cond));
                    let new_idx = rule.root_group.items.len() - 1;
                    state.inline_editor = ActiveInlineEditor::Condition(new_idx);
                    state.invalidate_preview();
                    outcome = InspectorOutcome::ModifiedRule;
                }
            }

            if let Some(rm) = remove_idx {
                if rule.root_group.items.len() > 1 {
                    rule.root_group.items.remove(rm);
                    state.inline_editor = ActiveInlineEditor::None;
                    state.invalidate_preview();
                    outcome = InspectorOutcome::ModifiedRule;
                }
            }
        });
    });
    node_centers.push(when_center);

    ui.add_space(10.0);

    // Step 2: SCOPE
    let scope_center = render_timeline_step(ui, Icon::Folder, "Scope", p, |ui| {
        let scope_open = state.inline_editor == ActiveInlineEditor::Scope;
        let lbl = rule.scope_label(folders);
        if token_chip(ui, &lbl, scope_open, p).clicked() {
            state.inline_editor = if scope_open {
                ActiveInlineEditor::None
            } else {
                ActiveInlineEditor::Scope
            };
        }

        if state.inline_editor == ActiveInlineEditor::Scope {
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.border_subtle))
                .corner_radius(CornerRadius::same(9))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    let mut all_watched = matches!(rule.scope, RuleScope::AllWatched);
                    if ui
                        .checkbox(&mut all_watched, "All watched folders")
                        .changed()
                    {
                        if all_watched {
                            rule.scope = RuleScope::AllWatched;
                        } else {
                            let first = folders.first().map(|f| vec![f.id.clone()]).unwrap_or_default();
                            rule.scope = RuleScope::Folders { folder_ids: first };
                        }
                        state.invalidate_preview();
                        outcome = InspectorOutcome::ModifiedRule;
                    }

                    if !all_watched {
                        ui.add_space(4.0);
                        for f in folders {
                            let mut checked = rule.scope.includes_folder(&f.id);
                            if ui.checkbox(&mut checked, &f.name).changed() {
                                let mut ids = match &rule.scope {
                                    RuleScope::Folders { folder_ids } => folder_ids.clone(),
                                    RuleScope::AllWatched => {
                                        folders.iter().map(|x| x.id.clone()).collect()
                                    }
                                };
                                if checked {
                                    if !ids.contains(&f.id) {
                                        ids.push(f.id.clone());
                                    }
                                } else if ids.len() > 1 {
                                    ids.retain(|id| id != &f.id);
                                }
                                rule.scope = RuleScope::Folders { folder_ids: ids };
                                state.invalidate_preview();
                                outcome = InspectorOutcome::ModifiedRule;
                            }
                        }
                    }

                    ui.add_space(6.0);
                    if subtle_button(ui, "+ Watch Folder…", p).clicked() {
                        if let Some(dir) = rfd::FileDialog::new()
                            .set_title("Choose Folder to Watch")
                            .pick_folder()
                        {
                            outcome = InspectorOutcome::AddWatchedFolder(dir);
                        }
                    }
                });
        }
    });
    node_centers.push(scope_center);

    ui.add_space(10.0);

    // Step 3: THEN
    let then_center = render_timeline_step(ui, Icon::ArrowRight, "Then", p, |ui| {
        let act_open = state.inline_editor == ActiveInlineEditor::Action;
        let act_label = primary_action(rule)
            .map(|a| {
                if rule.actions.len() > 1 {
                    format!("{} (+{})", short_action_phrase(a), rule.actions.len() - 1)
                } else {
                    short_action_phrase(a)
                }
            })
            .unwrap_or_else(|| "Choose action".into());
        if token_chip(ui, &act_label, true, p).clicked() {
            state.inline_editor = if act_open {
                ActiveInlineEditor::None
            } else {
                ActiveInlineEditor::Action
            };
        }

        if state.inline_editor == ActiveInlineEditor::Action {
            ui.add_space(6.0);
            if render_inline_action_card(ui, rule, p) {
                outcome = InspectorOutcome::ModifiedRule;
            }
        }
    });
    node_centers.push(then_center);

    // Draw crisp vertical timeline connector segments between node icons
    for pair in node_centers.windows(2) {
        let a = pair[0];
        let b = pair[1];
        if b.y > a.y + 30.0 {
            ui.painter().line_segment(
                [Pos2::new(a.x, a.y + 15.0), Pos2::new(b.x, b.y - 15.0)],
                Stroke::new(1.2, p.border_strong),
            );
        }
    }

    outcome
}

fn render_timeline_step(
    ui: &mut Ui,
    icon: Icon,
    heading: &str,
    p: &Palette,
    content: impl FnOnce(&mut Ui),
) -> Pos2 {
    let mut node_center = Pos2::ZERO;
    ui.horizontal_top(|ui| {
        let (box_rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), egui::Sense::hover());
        node_center = box_rect.center();
        ui.painter()
            .rect_filled(box_rect, CornerRadius::same(7), p.surface);
        ui.painter().rect_stroke(
            box_rect,
            CornerRadius::same(7),
            Stroke::new(1.0, p.border_subtle),
            StrokeKind::Inside,
        );
        draw_icon(
            ui.painter(),
            Rect::from_center_size(box_rect.center(), Vec2::splat(13.5)),
            icon,
            p.text_secondary,
        );

        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(
                egui::RichText::new(heading)
                    .font(font_semibold(12.5))
                    .color(p.text_primary),
            );
            content(ui);
        });
    });
    node_center
}

fn render_inline_condition_card(
    ui: &mut Ui,
    cond: &mut Condition,
    allow_cloud: &mut bool,
    can_remove: bool,
    remove_idx: &mut Option<usize>,
    c_idx: usize,
    p: &Palette,
) -> bool {
    let mut changed = false;
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border_strong))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 4.0).max(200.0));
            // Target dropdown
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt(("cond_target", c_idx))
                    .selected_text(cond.target.label())
                    .width(118.0)
                    .show_ui(ui, |ui| {
                        for &t in ConditionTarget::ALL {
                            if ui.selectable_value(&mut cond.target, t, t.label()).changed() {
                                cond.operator = t.operators()[0];
                                if t == ConditionTarget::Kind && cond.value.is_empty() {
                                    cond.value = "pdf".into();
                                }
                                changed = true;
                            }
                        }
                    });

                let ops = cond.target.operators();
                if !ops.contains(&cond.operator) {
                    cond.operator = ops[0];
                }
                egui::ComboBox::from_id_salt(("cond_op", c_idx))
                    .selected_text(cond.operator.label_for_target(cond.target))
                    .width(118.0)
                    .show_ui(ui, |ui| {
                        for &op in ops {
                            if ui
                                .selectable_value(
                                    &mut cond.operator,
                                    op,
                                    op.label_for_target(cond.target),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
            });

            // Value editor tailored to ConditionTarget
            if cond.target == ConditionTarget::Kind {
                ui.add_space(4.0);
                egui::ComboBox::from_id_salt(("cond_kind", c_idx))
                    .selected_text(pluralize_kind_key(&cond.value))
                    .width(244.0)
                    .show_ui(ui, |ui| {
                        for &k in FileKind::ALL {
                            if ui
                                .selectable_value(
                                    &mut cond.value,
                                    k.key().to_string(),
                                    pluralize_kind_key(k.key()),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
            } else if cond.operator.needs_value() {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let hint = match cond.target {
                        ConditionTarget::AiSmartMatch => "e.g. eBay USPS shipping label",
                        ConditionTarget::PdfMetadata => "e.g. eBay or 4x6 shipping label",
                        ConditionTarget::SourceUrl => "e.g. ebay.com",
                        ConditionTarget::DateAdded
                        | ConditionTarget::DateModified
                        | ConditionTarget::DateAccessed => "24",
                        ConditionTarget::Size => "50",
                        _ => "Value…",
                    };
                    let val_w = if cond.target.is_date() || cond.target.is_size() {
                        90.0
                    } else {
                        236.0
                    };
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut cond.value)
                                .desired_width(val_w)
                                .hint_text(hint),
                        )
                        .changed()
                    {
                        changed = true;
                    }

                    if cond.target.is_date()
                        && matches!(
                            cond.operator,
                            Operator::OlderThan | Operator::NewerThan | Operator::InTheLast
                        )
                    {
                        egui::ComboBox::from_id_salt(("cond_tu", c_idx))
                            .selected_text(cond.time_unit.label())
                            .width(96.0)
                            .show_ui(ui, |ui| {
                                for &tu in TimeUnit::ALL {
                                    if ui
                                        .selectable_value(&mut cond.time_unit, tu, tu.label())
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                }
                            });
                    } else if cond.target.is_size() {
                        egui::ComboBox::from_id_salt(("cond_su", c_idx))
                            .selected_text(cond.size_unit.label())
                            .width(80.0)
                            .show_ui(ui, |ui| {
                                for &su in SizeUnit::ALL {
                                    if ui
                                        .selectable_value(&mut cond.size_unit, su, su.label())
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                }
                            });
                    }
                });
            }

            // Explicit per-rule privacy opt-in toggle for AI Smart Match
            if cond.target == ConditionTarget::AiSmartMatch {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if slim_toggle(ui, allow_cloud, p).changed() {
                        changed = true;
                    }
                    ui.label(
                        egui::RichText::new("Allow cloud AI (PII-scrubbed text only, no images)")
                            .font(font_regular(11.0))
                            .color(p.text_secondary),
                    );
                });
                ui.label(
                    egui::RichText::new(if *allow_cloud {
                        "Uses configured cloud API with PII scrubbing (never raw images)."
                    } else {
                        "Runs strictly locally on Ollama (supports page-1 PDF vision)."
                    })
                    .font(font_regular(10.5))
                    .color(p.text_muted),
                );
            }

            if can_remove {
                ui.add_space(6.0);
                if danger_subtle_button(ui, "Remove Filter", p).clicked() {
                    *remove_idx = Some(c_idx);
                }
            }
        });
    changed
}

fn render_add_condition_picker(ui: &mut Ui, p: &Palette) -> Option<Condition> {
    let mut picked = None;
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border_strong))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            type Preset = (&'static str, fn() -> Condition);
            let presets: &[Preset] = &[
                ("AI Smart Match (plain English)", || {
                    Condition::new(
                        ConditionTarget::AiSmartMatch,
                        Operator::Matches,
                        "shipping label or invoice",
                    )
                }),
                ("PDF Info (4×6 label, producer, title)", || {
                    Condition::new(ConditionTarget::PdfMetadata, Operator::Contains, "eBay")
                }),
                ("Download Source URL (origin domain)", || {
                    Condition::new(ConditionTarget::SourceUrl, Operator::Contains, "ebay.com")
                }),
                ("Older than (age threshold)", || {
                    let mut c = Condition::new(ConditionTarget::DateModified, Operator::OlderThan, "24");
                    c.time_unit = TimeUnit::Hours;
                    c
                }),
                ("Name contains / starts with", || {
                    Condition::new(ConditionTarget::Name, Operator::Contains, "")
                }),
                ("PDF / Text Contents", || {
                    Condition::new(ConditionTarget::Contents, Operator::Contains, "")
                }),
                ("File Size greater than", || {
                    let mut c = Condition::new(ConditionTarget::Size, Operator::GreaterThan, "100");
                    c.size_unit = SizeUnit::Megabytes;
                    c
                }),
            ];
            for &(label, builder) in presets {
                let (rect, resp) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), egui::Sense::click());
                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                if ui.is_rect_visible(rect) {
                    if resp.hovered() {
                        ui.painter()
                            .rect_filled(rect, CornerRadius::same(6), p.surface_hover);
                    }
                    ui.painter().text(
                        Pos2::new(rect.left() + 8.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        label,
                        font_regular(12.0),
                        p.text_primary,
                    );
                }
                if resp.clicked() {
                    picked = Some(builder());
                }
            }
        });
    picked
}

fn render_inline_action_card(ui: &mut Ui, rule: &mut Rule, p: &Palette) -> bool {
    let mut changed = false;
    if rule.actions.is_empty() {
        rule.actions.push(Action::MoveToTrash);
    }
    let idx = rule
        .actions
        .iter()
        .position(|a| {
            matches!(
                a,
                Action::MoveToTrash
                    | Action::Move { .. }
                    | Action::Copy { .. }
                    | Action::SortIntoSubfolder { .. }
                    | Action::Rename { .. }
                    | Action::Archive { .. }
                    | Action::Unarchive { .. }
                    | Action::Ignore
            )
        })
        .unwrap_or(0);

    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border_strong))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            let cur_kind = action_kind_index(&rule.actions[idx]);
            let mut next_kind = cur_kind;
            let labels = [
                "Move to Trash",
                "Move to Folder…",
                "Copy to Folder…",
                "Sort into Subfolder",
                "Rename",
                "Archive (.zip)",
                "Extract Archive",
                "Ignore / Skip",
            ];
            egui::ComboBox::from_id_salt("primary_action_kind")
                .selected_text(labels[cur_kind])
                .width(236.0)
                .show_ui(ui, |ui| {
                    for (i, lbl) in labels.iter().enumerate() {
                        ui.selectable_value(&mut next_kind, i, *lbl);
                    }
                });
            if next_kind != cur_kind {
                let default_dir = dirs::document_dir().unwrap_or_else(|| PathBuf::from("."));
                rule.actions[idx] = match next_kind {
                    0 => Action::MoveToTrash,
                    1 => Action::Move {
                        destination: default_dir,
                        collision: CollisionPolicy::Rename,
                    },
                    2 => Action::Copy {
                        destination: default_dir,
                        collision: CollisionPolicy::Rename,
                    },
                    3 => Action::SortIntoSubfolder {
                        pattern: "{date_modified:%Y}/{date_modified:%m}".into(),
                        collision: CollisionPolicy::Rename,
                    },
                    4 => Action::Rename {
                        pattern: "{date_now:%Y-%m-%d}-{name}.{ext}".into(),
                        collision: CollisionPolicy::Rename,
                    },
                    5 => Action::Archive {
                        format: ArchiveFormat::Zip,
                        remove_original: false,
                    },
                    6 => Action::Unarchive {
                        remove_archive: false,
                    },
                    _ => Action::Ignore,
                };
                changed = true;
            }

            // Secondary parameters for Move/Copy/Rename/Sort
            match &mut rule.actions[idx] {
                Action::Move { destination, .. } | Action::Copy { destination, .. } => {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let mut s = destination.to_string_lossy().to_string();
                        if ui
                            .add(egui::TextEdit::singleline(&mut s).desired_width(166.0))
                            .changed()
                        {
                            *destination = PathBuf::from(s);
                            changed = true;
                        }
                        if subtle_button(ui, "Browse", p).clicked() {
                            if let Some(dir) = rfd::FileDialog::new()
                                .set_title("Choose Destination Folder")
                                .pick_folder()
                            {
                                *destination = dir;
                                changed = true;
                            }
                        }
                    });
                }
                Action::SortIntoSubfolder { pattern, .. } | Action::Rename { pattern, .. } => {
                    ui.add_space(6.0);
                    if ui
                        .add(
                            egui::TextEdit::singleline(pattern)
                                .desired_width(236.0)
                                .hint_text("{date_modified:%Y}/{date_modified:%m}"),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                }
                _ => {}
            }
        });
    changed
}

fn action_kind_index(a: &Action) -> usize {
    match a {
        Action::MoveToTrash => 0,
        Action::Move { .. } => 1,
        Action::Copy { .. } => 2,
        Action::SortIntoSubfolder { .. } => 3,
        Action::Rename { .. } => 4,
        Action::Archive { .. } => 5,
        Action::Unarchive { .. } => 6,
        Action::Ignore => 7,
        _ => 0,
    }
}

/// Live File Match card matching Option B's sleek right-rail live verification block.
fn render_live_match_card(
    ui: &mut Ui,
    rule: &Rule,
    ctrl: &AppController,
    state: &mut InspectorState,
    p: &Palette,
) -> InspectorOutcome {
    let mut outcome = InspectorOutcome::None;

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Live File Match")
                .font(font_semibold(12.5))
                .color(p.text_primary),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(ui, Icon::Paperclip, 24.0, 13.0, "Choose sample file…", p).clicked() {
                if let Some(file) = rfd::FileDialog::new()
                    .set_title("Choose File to Preview Against")
                    .pick_file()
                {
                    state.custom_sample = Some(file);
                    state.invalidate_preview();
                    state.ensure_preview_fresh(rule, ctrl);
                }
            }
            if state.scoped_files.len() > 1 {
                if icon_button(ui, Icon::ChevronRight, 24.0, 13.0, "Next file", p).clicked() {
                    state.custom_sample = None;
                    state.sample_idx = (state.sample_idx + 1) % state.scoped_files.len();
                    state.cached_eval = state
                        .current_sample_path()
                        .and_then(|fp| ctrl.evaluate_rule_fast(rule, fp));
                }
                if icon_button(ui, Icon::ChevronLeft, 24.0, 13.0, "Previous file", p).clicked() {
                    state.custom_sample = None;
                    state.sample_idx = if state.sample_idx == 0 {
                        state.scoped_files.len() - 1
                    } else {
                        state.sample_idx - 1
                    };
                    state.cached_eval = state
                        .current_sample_path()
                        .and_then(|fp| ctrl.evaluate_rule_fast(rule, fp));
                }
            }
        });
    });

    ui.add_space(6.0);

    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width((ui.available_width()).max(180.0));
            let Some(sample_path) = state.current_sample_path().cloned() else {
                ui.label(
                    egui::RichText::new("No files in selected folder(s) yet. Click the paperclip icon to test any file.")
                        .font(font_regular(12.0))
                        .color(p.text_muted),
                );
                return;
            };

            let fname = sample_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| sample_path.to_string_lossy().to_string());

            ui.label(
                egui::RichText::new(&fname)
                    .font(font_semibold(12.5))
                    .color(p.text_primary),
            );

            if let Some(ref eval) = state.cached_eval {
                ui.add_space(3.0);
                ui.horizontal(|ui| {
                    let (dot_col, txt) = if eval.matched {
                        (p.ok, "Matches")
                    } else {
                        (p.text_muted, "No match")
                    };
                    let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot_r.center(), 3.5, dot_col);
                    ui.label(
                        egui::RichText::new(txt)
                            .font(font_semibold(11.5))
                            .color(dot_col),
                    );
                    if !state.scoped_files.is_empty() && state.custom_sample.is_none() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{}/{}",
                                    state.sample_idx + 1,
                                    state.scoped_files.len()
                                ))
                                .font(font_regular(11.0))
                                .color(p.text_muted),
                            );
                        });
                    }
                });

                ui.add_space(8.0);
                for tr in &eval.traces {
                    ui.horizontal_top(|ui| {
                        let (icon, col) = if tr.matched {
                            (Icon::Check, p.ok)
                        } else {
                            (Icon::X, p.danger)
                        };
                        icon_widget(ui, icon, 12.5, col);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.label(
                                egui::RichText::new(&tr.description)
                                    .font(font_regular(11.5))
                                    .color(p.text_primary),
                            );
                            if !tr.actual.is_empty() {
                                ui.label(
                                    egui::RichText::new(truncate(&tr.actual, 44))
                                        .font(font_regular(10.5))
                                        .color(p.text_muted),
                                );
                            }
                        });
                    });
                    ui.add_space(3.0);
                }
            }

            if rule.uses_ai_smart_match() {
                ui.add_space(6.0);
                let lbl = if state.ai_test_busy {
                    "Testing with AI…"
                } else {
                    "Test AI on this file"
                };
                if icon_subtle_button(ui, Icon::Sparkles, lbl, p).clicked() && !state.ai_test_busy {
                    outcome = InspectorOutcome::RequestLiveAiTest {
                        rule: rule.clone(),
                        file: sample_path,
                    };
                }
            }
        });

    outcome
}

fn render_multi_folder_preview_tab(
    ui: &mut Ui,
    rule: &Rule,
    folders: &[FolderWatch],
    state: &InspectorState,
    p: &Palette,
) {
    let Some(ref prev) = state.cached_scope_preview else {
        return;
    };
    let hits = prev.matched_files.len();
    let scope = rule.scope_label(folders);
    ui.label(
        egui::RichText::new(format!(
            "{hits} matching file{} across {scope}",
            if hits == 1 { "" } else { "s" }
        ))
        .font(font_semibold(13.0))
        .color(p.text_primary),
    );
    ui.label(
        egui::RichText::new(format!(
            "Scanned {} file{} total{}",
            prev.scanned_files,
            if prev.scanned_files == 1 { "" } else { "s" },
            if prev.ai_pending_files > 0 {
                format!(" · {} queued for AI Smart Match", prev.ai_pending_files)
            } else {
                String::new()
            }
        ))
        .font(font_regular(11.5))
        .color(p.text_muted),
    );

    ui.add_space(10.0);

    if prev.matched_files.is_empty() {
        egui::Frame::new()
            .fill(p.surface)
            .corner_radius(CornerRadius::same(9))
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new("No files currently match all deterministic conditions.")
                        .font(font_regular(12.0))
                        .color(p.text_muted),
                );
            });
        return;
    }

    for (folder_name, path) in prev.matched_files.iter().take(40) {
        let fname = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        egui::Frame::new()
            .fill(p.surface)
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    icon_widget(ui, Icon::Check, 12.5, p.ok);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(
                            egui::RichText::new(fname)
                                .font(font_medium(12.0))
                                .color(p.text_primary),
                        );
                        ui.label(
                            egui::RichText::new(folder_name)
                                .font(font_regular(10.5))
                                .color(p.text_muted),
                        );
                    });
                });
            });
        ui.add_space(4.0);
    }
}

fn render_advanced_tab(ui: &mut Ui, rule: &mut Rule, p: &Palette) -> InspectorOutcome {
    let mut changed = false;

    section_heading(ui, "DESCRIPTION", p);
    ui.add_space(4.0);
    if ui
        .add(
            egui::TextEdit::singleline(&mut rule.description)
                .desired_width(ui.available_width())
                .hint_text("Optional note…"),
        )
        .changed()
    {
        changed = true;
    }

    ui.add_space(12.0);
    section_heading(ui, "CONDITION TREE", p);
    ui.add_space(4.0);
    if render_condition_group_advanced(ui, &mut rule.root_group, 0, p) {
        changed = true;
    }

    ui.add_space(12.0);
    section_heading(ui, "ACTION STACK", p);
    ui.add_space(4.0);

    let mut remove_act: Option<usize> = None;
    let mut move_up: Option<usize> = None;
    let act_len = rule.actions.len();
    for (idx, act) in rule.actions.iter_mut().enumerate() {
        egui::Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border_subtle))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!("{}.", idx + 1))
                            .font(font_bold(11.5))
                            .color(p.text_muted),
                    );
                    ui.label(
                        egui::RichText::new(act.summary())
                            .font(font_medium(12.0))
                            .color(p.text_primary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if act_len > 1 && icon_button(ui, Icon::X, 22.0, 12.0, "Remove action", p).clicked() {
                            remove_act = Some(idx);
                        }
                        if idx > 0 && icon_button(ui, Icon::ArrowDown, 22.0, 12.0, "Move up", p).clicked() {
                            move_up = Some(idx);
                        }
                    });
                });

                match act {
                    Action::Rename { pattern, .. } | Action::SortIntoSubfolder { pattern, .. } => {
                        if ui
                            .add(egui::TextEdit::singleline(pattern).desired_width(ui.available_width()))
                            .changed()
                        {
                            changed = true;
                        }
                    }
                    Action::RunShellScript { command } => {
                        if ui
                            .add(
                                egui::TextEdit::singleline(command)
                                    .font(font_mono(11.5))
                                    .desired_width(ui.available_width())
                                    .hint_text("Shell command ($FILBERT_FILE)…"),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                    }
                    Action::Notify { title, body } => {
                        if ui
                            .add(egui::TextEdit::singleline(title).desired_width(ui.available_width()).hint_text("Title"))
                            .changed()
                        {
                            changed = true;
                        }
                        if ui
                            .add(egui::TextEdit::singleline(body).desired_width(ui.available_width()).hint_text("Message"))
                            .changed()
                        {
                            changed = true;
                        }
                    }
                    _ => {}
                }
            });
        ui.add_space(4.0);
    }

    if let Some(rm) = remove_act {
        rule.actions.remove(rm);
        changed = true;
    }
    if let Some(up) = move_up {
        rule.actions.swap(up, up - 1);
        changed = true;
    }

    ui.horizontal_wrapped(|ui| {
        if subtle_button(ui, "+ Trash", p).clicked() {
            rule.actions.push(Action::MoveToTrash);
            changed = true;
        }
        if subtle_button(ui, "+ Move", p).clicked() {
            rule.actions.push(Action::Move {
                destination: dirs::document_dir().unwrap_or_else(|| PathBuf::from(".")),
                collision: CollisionPolicy::Rename,
            });
            changed = true;
        }
        if subtle_button(ui, "+ Rename", p).clicked() {
            rule.actions.push(Action::Rename {
                pattern: "{date_now:%Y-%m-%d}-{name}.{ext}".into(),
                collision: CollisionPolicy::Rename,
            });
            changed = true;
        }
        if subtle_button(ui, "+ Notify", p).clicked() {
            rule.actions.push(Action::Notify {
                title: "Filbert".into(),
                body: "Organized {fullname}".into(),
            });
            changed = true;
        }
        if subtle_button(ui, "+ Shell", p).clicked() {
            rule.actions.push(Action::RunShellScript {
                command: String::new(),
            });
            changed = true;
        }
    });

    ui.add_space(10.0);
    section_heading(ui, "PATTERN TOKENS", p);
    ui.add_space(4.0);
    let mut match_toks = String::new();
    for (tok, _) in MATCH_TOKENS.iter().take(6) {
        if !match_toks.is_empty() {
            match_toks.push_str("  ");
        }
        match_toks.push_str(tok);
    }
    ui.label(
        egui::RichText::new(format!("Match: {match_toks}"))
            .font(font_mono(10.5))
            .color(p.text_muted),
    );
    let mut act_toks = String::new();
    for (tok, _) in ACTION_TOKENS.iter().take(6) {
        if !act_toks.is_empty() {
            act_toks.push_str("  ");
        }
        act_toks.push_str(tok);
    }
    ui.label(
        egui::RichText::new(format!("Action: {act_toks}"))
            .font(font_mono(10.5))
            .color(p.text_muted),
    );

    if changed {
        InspectorOutcome::ModifiedRule
    } else {
        InspectorOutcome::None
    }
}

fn render_condition_group_advanced(
    ui: &mut Ui,
    group: &mut ConditionGroup,
    depth: usize,
    p: &Palette,
) -> bool {
    let mut changed = false;
    egui::Frame::new()
        .fill(if depth == 0 { p.surface } else { p.canvas_bg })
        .stroke(Stroke::new(
            1.0,
            if depth == 0 { p.border_subtle } else { p.accent_soft },
        ))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Match")
                        .font(font_regular(11.5))
                        .color(p.text_secondary),
                );
                egui::ComboBox::from_id_salt(("grp_mode", &group.id))
                    .selected_text(group.mode.label())
                    .width(68.0)
                    .show_ui(ui, |ui| {
                        for m in [MatchMode::All, MatchMode::Any, MatchMode::None] {
                            if ui.selectable_value(&mut group.mode, m, m.label()).changed() {
                                changed = true;
                            }
                        }
                    });
                ui.label(
                    egui::RichText::new("of:")
                        .font(font_regular(11.5))
                        .color(p.text_secondary),
                );
            });

            ui.add_space(4.0);
            let mut rm_idx: Option<usize> = None;
            let len = group.items.len();
            for (idx, item) in group.items.iter_mut().enumerate() {
                match item {
                    ConditionNode::Leaf(c) => {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} {} {}",
                                    c.target.label(),
                                    c.operator.label_for_target(c.target),
                                    truncate(&c.value, 18)
                                ))
                                .font(font_regular(11.5))
                                .color(p.text_primary),
                            );
                            if len > 1 {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if icon_button(ui, Icon::X, 20.0, 11.0, "Remove", p).clicked() {
                                        rm_idx = Some(idx);
                                    }
                                });
                            }
                        });
                    }
                    ConditionNode::Group(sub) => {
                        if render_condition_group_advanced(ui, sub, depth + 1, p) {
                            changed = true;
                        }
                    }
                }
            }
            if let Some(i) = rm_idx {
                group.items.remove(i);
                changed = true;
            }

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if subtle_button(ui, "+ Condition", p).clicked() {
                    group.items.push(ConditionNode::Leaf(Condition::default()));
                    changed = true;
                }
                if depth < 2 && subtle_button(ui, "+ Group", p).clicked() {
                    group.items.push(ConditionNode::Group(ConditionGroup {
                        id: Uuid::new_v4().to_string(),
                        mode: MatchMode::Any,
                        items: vec![ConditionNode::Leaf(Condition::default())],
                    }));
                    changed = true;
                }
            });
        });
    changed
}

fn list_sorted_files(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| !n.starts_with('.'))
                .unwrap_or(false)
        })
        .collect();
    files.sort();
    files
}

fn pick_smart_sample_index(files: &[PathBuf], rule: &Rule, ctrl: &AppController) -> usize {
    if files.is_empty() {
        return 0;
    }
    for (i, p) in files.iter().take(24).enumerate() {
        if let Some(eval) = ctrl.evaluate_rule_fast(rule, p) {
            if eval.matched {
                return i;
            }
        }
    }
    0
}

pub fn draw_hairline(ui: &mut Ui, p: &Palette) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), egui::Sense::hover());
    ui.painter().line_segment(
        [
            Pos2::new(rect.left(), rect.center().y),
            Pos2::new(rect.right(), rect.center().y),
        ],
        Stroke::new(1.0, p.border_subtle),
    );
}

pub fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let head: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", head.trim_end())
    }
}
