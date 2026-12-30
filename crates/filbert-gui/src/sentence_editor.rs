//! Natural-language sentence builder (Apple Shortcuts / Things 3 style) for Filbert v2.
//!
//! Renders any `Rule` as an airy wrapping sentence of clickable category-tinted pills:
//!   [Trash ▾] [PDFs ▾] matching [✦ eBay shipping label ▾] [older than 24 hours ▾] in [Downloads ▾] [+ Filter ▾]
//!
//! Every pill opens a compact popover that mutates `Rule` live and refreshes previews.

use filbert_core::config::{
    abbreviate_path, Action, ArchiveFormat, CollisionPolicy, Condition, ConditionNode,
    ConditionTarget, FolderWatch, Operator, Rule, RuleScope, SizeUnit, TimeUnit,
};
use filbert_core::metadata::FileKind;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

pub type AddFolderCallback = Rc<dyn Fn(PathBuf) -> String>;
pub type ChangedCallback = Rc<dyn Fn()>;

/// Pack inline pills/chips snugly into left-aligned horizontal rows without GTK FlowBox's
/// uniform-column grid stretching. Each item pairs its widget with an approximate character weight.
pub fn wrap_inline_items(
    items: Vec<(gtk4::Widget, usize)>,
    max_units: usize,
    col_gap: i32,
    row_gap: i32,
) -> gtk4::Box {
    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, row_gap);
    let mut current_row = gtk4::Box::new(gtk4::Orientation::Horizontal, col_gap);
    current_row.set_halign(gtk4::Align::Start);
    let mut used = 0usize;

    for (widget, weight) in items {
        let w = weight.max(3);
        if used > 0 && used + w > max_units {
            outer.append(&current_row);
            current_row = gtk4::Box::new(gtk4::Orientation::Horizontal, col_gap);
            current_row.set_halign(gtk4::Align::Start);
            used = 0;
        }
        widget.set_valign(gtk4::Align::Center);
        current_row.append(&widget);
        used += w + 2;
    }
    if used > 0 {
        outer.append(&current_row);
    }
    outer
}

fn primary_action(rule: &Rule) -> Option<&Action> {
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

/// Pick a crisp icon name and tinted CSS tile class for an automation card.
pub fn automation_icon_and_tile(rule: &Rule) -> (&'static str, &'static str) {
    if rule.uses_ai_smart_match() {
        return ("starred-symbolic", "tile-ai");
    }
    match primary_action(rule) {
        Some(Action::MoveToTrash) => ("user-trash-symbolic", "tile-trash"),
        Some(Action::Move { .. } | Action::SortIntoSubfolder { .. } | Action::Copy { .. }) => {
            ("folder-symbolic", "tile-move")
        }
        Some(Action::Rename { .. } | Action::AddTags { .. }) => {
            ("document-edit-symbolic", "tile-rename")
        }
        Some(Action::Archive { .. } | Action::Unarchive { .. }) => {
            ("package-x-generic-symbolic", "tile-move")
        }
        Some(Action::Ignore) => ("action-unavailable-symbolic", "tile-neutral"),
        _ => ("system-run-symbolic", "tile-neutral"),
    }
}

/// Produce compact plain-English summary chips for an automation card on the main canvas.
pub fn automation_summary_chips(rule: &Rule) -> Vec<(String, &'static str)> {
    let mut chips: Vec<(String, &'static str)> = Vec::new();

    // Primary action chip
    if let Some(act) = primary_action(rule) {
        let (lbl, cls) = short_action_label(act);
        let extra = if rule.actions.len() > 1 {
            format!("{lbl} (+{})", rule.actions.len() - 1)
        } else {
            lbl
        };
        chips.push((extra, cls));
    }

    // Key conditions (up to 3 crisp chips)
    for node in rule.root_group.items.iter().take(3) {
        match node {
            ConditionNode::Leaf(c) => {
                let (lbl, cls) = short_condition_chip(c, rule.ai_smart_match_allow_cloud);
                chips.push((lbl, cls));
            }
            ConditionNode::Group(g) => {
                chips.push((
                    format!("{} of {} checks", g.mode.label().to_lowercase(), g.items.len()),
                    "mini-neutral",
                ));
            }
        }
    }

    chips
}

fn short_action_label(action: &Action) -> (String, &'static str) {
    match action {
        Action::MoveToTrash => ("Trash".into(), "mini-trash"),
        Action::Move { destination, .. } => {
            let folder_name = destination
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| abbreviate_path(destination));
            (format!("→ {folder_name}"), "mini-move")
        }
        Action::Copy { destination, .. } => {
            let folder_name = destination
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| abbreviate_path(destination));
            (format!("Copy → {folder_name}"), "mini-move")
        }
        Action::SortIntoSubfolder { pattern, .. } => {
            (format!("Sort → {pattern}"), "mini-move")
        }
        Action::Rename { .. } => ("Rename".into(), "mini-rename"),
        Action::AddTags { tags } => (format!("Tag: {}", tags.join(", ")), "mini-rename"),
        Action::Archive { .. } => ("Zip archive".into(), "mini-move"),
        Action::Unarchive { .. } => ("Extract archive".into(), "mini-move"),
        Action::Ignore => ("Skip / Ignore".into(), "mini-neutral"),
        _ => (action.summary(), "mini-neutral"),
    }
}

fn short_condition_chip(c: &Condition, allow_cloud: bool) -> (String, &'static str) {
    match c.target {
        ConditionTarget::Kind => {
            let k = FileKind::ALL
                .iter()
                .find(|k| k.key().eq_ignore_ascii_case(&c.value))
                .map(|k| pluralize_kind(*k))
                .unwrap_or_else(|| c.value.clone());
            (k, "mini-neutral")
        }
        ConditionTarget::Extension => (format!(".{}", c.value.trim_start_matches('.')), "mini-neutral"),
        ConditionTarget::AiSmartMatch => {
            let suffix = if allow_cloud { " · Cloud" } else { "" };
            (format!("✦ {}{suffix}", truncate(&c.value, 28)), "mini-ai")
        }
        ConditionTarget::SourceUrl => (format!("from {}", truncate(&c.value, 22)), "mini-scope"),
        ConditionTarget::PdfMetadata => (format!("PDF: {}", truncate(&c.value, 22)), "mini-move"),
        ConditionTarget::Contents => (format!("text \"{}\"", truncate(&c.value, 20)), "mini-neutral"),
        ConditionTarget::DateModified | ConditionTarget::DateAdded | ConditionTarget::DateAccessed => {
            match c.operator {
                Operator::OlderThan => (format!("> {} {}", c.value.trim(), c.time_unit.label()), "mini-neutral"),
                Operator::NewerThan | Operator::InTheLast => {
                    (format!("< {} {}", c.value.trim(), c.time_unit.label()), "mini-neutral")
                }
                Operator::IsToday => ("today".into(), "mini-neutral"),
                _ => (format!("{} {}", c.operator.label(), c.value.trim()), "mini-neutral"),
            }
        }
        ConditionTarget::Size => {
            let sym = match c.operator {
                Operator::GreaterThan => ">",
                Operator::LessThan => "<",
                _ => "=",
            };
            (format!("{sym} {} {}", c.value.trim(), c.size_unit.label()), "mini-neutral")
        }
        _ => (
            format!("{} \"{}\"", c.operator.label(), truncate(&c.value, 18)),
            "mini-neutral",
        ),
    }
}

/// Build an interactive, wrapping natural-language sentence editor bound to `rule_rc`.
pub fn build_sentence_builder(
    rule_rc: Rc<RefCell<Rule>>,
    folders_rc: Rc<RefCell<Vec<FolderWatch>>>,
    parent_win: glib::WeakRef<gtk4::Window>,
    on_add_folder: AddFolderCallback,
    on_changed: ChangedCallback,
) -> gtk4::Box {
    let host = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    type RebuildSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let rebuild_slot: RebuildSlot = Rc::new(RefCell::new(None));

    {
        let host_c = host.clone();
        let rule_rc = Rc::clone(&rule_rc);
        let folders_rc = Rc::clone(&folders_rc);
        let parent_win = parent_win.clone();
        let on_add_folder = Rc::clone(&on_add_folder);
        let on_changed = Rc::clone(&on_changed);
        let rebuild_ref = Rc::clone(&rebuild_slot);

        let f: Rc<dyn Fn()> = Rc::new(move || {
            while let Some(child) = host_c.first_child() {
                host_c.remove(&child);
            }

            let mut items: Vec<(gtk4::Widget, usize)> = Vec::new();

            let rule_snap = rule_rc.borrow().clone();
            let folders_snap = folders_rc.borrow().clone();

            let trigger_all: Rc<dyn Fn()> = {
                let rr = Rc::clone(&rebuild_ref);
                let oc = Rc::clone(&on_changed);
                Rc::new(move || {
                    oc();
                    if let Some(f) = rr.borrow().as_ref() {
                        f();
                    }
                })
            };

            // 1. Primary Action Pill
            let action_pill = build_action_pill(
                &rule_snap,
                Rc::clone(&rule_rc),
                parent_win.clone(),
                Rc::clone(&trigger_all),
            );
            let act_w = action_pill.label().map(|s| s.chars().count()).unwrap_or(10) + 5;
            items.push((action_pill.upcast(), act_w));

            // 2. File Kind Pill (first top-level Kind condition, or "Any files")
            let kind_idx = rule_snap.root_group.items.iter().position(|n| {
                matches!(
                    n,
                    ConditionNode::Leaf(c)
                        if c.target == ConditionTarget::Kind && c.operator == Operator::Is
                )
            });
            let kind_pill = build_kind_pill(
                &rule_snap,
                kind_idx,
                Rc::clone(&rule_rc),
                Rc::clone(&trigger_all),
            );
            let kind_w = kind_pill.label().map(|s| s.chars().count()).unwrap_or(8) + 5;
            items.push((kind_pill.upcast(), kind_w));

            // 3. Remaining conditions as crisp inline pills
            let mut added_matching_word = false;
            for (idx, node) in rule_snap.root_group.items.iter().enumerate() {
                if Some(idx) == kind_idx {
                    continue;
                }
                match node {
                    ConditionNode::Leaf(cond) => {
                        if !added_matching_word
                            && !cond.target.is_date()
                            && !cond.target.is_size()
                        {
                            items.push((prose_label("that").upcast(), 4));
                            added_matching_word = true;
                        }
                        let pill = build_condition_pill(
                            cond,
                            idx,
                            rule_snap.ai_smart_match_allow_cloud,
                            Rc::clone(&rule_rc),
                            Rc::clone(&trigger_all),
                        );
                        let pw = pill.label().map(|s| s.chars().count()).unwrap_or(12) + 5;
                        items.push((pill.upcast(), pw));
                    }
                    ConditionNode::Group(sub) => {
                        let txt = format!(
                            "{} of {} rules",
                            sub.mode.label().to_lowercase(),
                            sub.items.len()
                        );
                        let w = txt.chars().count() + 4;
                        let lbl = gtk4::Button::with_label(&txt);
                        lbl.add_css_class("sentence-pill");
                        lbl.add_css_class("pill-neutral");
                        lbl.set_tooltip_text(Some("Edit nested condition group in Advanced below"));
                        items.push((lbl.upcast(), w));
                    }
                }
            }

            // 4. "in [Scope]" Pill
            items.push((prose_label("in").upcast(), 3));
            let scope_pill = build_scope_pill(
                &rule_snap.scope,
                &folders_snap,
                Rc::clone(&rule_rc),
                Rc::clone(&folders_rc),
                parent_win.clone(),
                Rc::clone(&on_add_folder),
                Rc::clone(&trigger_all),
            );
            let sw = scope_pill.label().map(|s| s.chars().count()).unwrap_or(10) + 5;
            items.push((scope_pill.upcast(), sw));

            // 5. "+ Filter" quick-add pill
            let add_pill = build_add_filter_pill(Rc::clone(&rule_rc), Rc::clone(&trigger_all));
            items.push((add_pill.upcast(), 12));

            let wrapped = wrap_inline_items(items, 72, 6, 8);
            host_c.append(&wrapped);
        });
        *rebuild_slot.borrow_mut() = Some(f);
    }

    if let Some(f) = rebuild_slot.borrow().as_ref() {
        f();
    }

    host
}

fn prose_label(text: &str) -> gtk4::Label {
    let lbl = gtk4::Label::new(Some(text));
    lbl.add_css_class("sentence-prose");
    lbl.set_valign(gtk4::Align::Center);
    lbl
}

fn build_action_pill(
    rule_snap: &Rule,
    rule_rc: Rc<RefCell<Rule>>,
    parent_win: glib::WeakRef<gtk4::Window>,
    trigger: Rc<dyn Fn()>,
) -> gtk4::MenuButton {
    let (label, pill_cls) = match rule_snap.actions.first() {
        Some(Action::MoveToTrash) => ("Trash".to_string(), "pill-trash"),
        Some(Action::Move { destination, .. }) => {
            let short = destination
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| abbreviate_path(destination));
            (format!("Move to {short}"), "pill-move")
        }
        Some(Action::Copy { destination, .. }) => {
            let short = destination
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| abbreviate_path(destination));
            (format!("Copy to {short}"), "pill-move")
        }
        Some(Action::SortIntoSubfolder { pattern, .. }) => {
            (format!("Sort into {pattern}"), "pill-move")
        }
        Some(Action::Rename { .. }) => ("Rename".to_string(), "pill-rename"),
        Some(Action::Archive { .. }) => ("Zip archive".to_string(), "pill-amber"),
        Some(Action::Unarchive { .. }) => ("Extract".to_string(), "pill-amber"),
        Some(Action::Ignore) => ("Ignore".to_string(), "pill-neutral"),
        Some(other) => (truncate(&other.summary(), 28), "pill-move"),
        None => ("Choose action…".to_string(), "pill-move"),
    };

    let mb = gtk4::MenuButton::builder().label(&label).build();
    mb.add_css_class("sentence-pill");
    mb.add_css_class(pill_cls);
    mb.set_valign(gtk4::Align::Center);

    let pop = gtk4::Popover::new();
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    vbox.set_margin_top(10);
    vbox.set_margin_bottom(10);
    vbox.set_margin_start(10);
    vbox.set_margin_end(10);
    vbox.set_width_request(270);

    let title = gtk4::Label::builder()
        .label("Action")
        .xalign(0.0)
        .build();
    title.add_css_class("section-heading");
    vbox.append(&title);

    let quick_actions: &[(&str, &str)] = &[
        ("move_to_trash", "Move to Trash"),
        ("move", "Move to folder…"),
        ("sort_into_subfolder", "Sort into subfolder"),
        ("rename", "Rename file"),
        ("archive", "Compress to Zip"),
        ("ignore", "Ignore (leave untouched)"),
    ];
    for &(kind, text) in quick_actions {
        let btn = gtk4::Button::with_label(text);
        btn.add_css_class("flat");
        if let Some(lbl) = btn.child().and_then(|c| c.downcast::<gtk4::Label>().ok()) {
            lbl.set_xalign(0.0);
        }
        let r_c = Rc::clone(&rule_rc);
        let tr = Rc::clone(&trigger);
        let pop_c = pop.clone();
        let ww = parent_win.clone();
        btn.connect_clicked(move |_| {
            if kind == "move" {
                pop_c.popdown();
                let dialog = gtk4::FileDialog::builder()
                    .title("Choose Destination Folder")
                    .build();
                let r2 = Rc::clone(&r_c);
                let tr2 = Rc::clone(&tr);
                let parent = ww.upgrade();
                dialog.select_folder(parent.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
                    if let Ok(folder) = res {
                        if let Some(path) = folder.path() {
                            set_primary_action(
                                &mut r2.borrow_mut(),
                                Action::Move {
                                    destination: path,
                                    collision: CollisionPolicy::Rename,
                                },
                            );
                            tr2();
                        }
                    }
                });
                return;
            }
            let act = match kind {
                "move_to_trash" => Action::MoveToTrash,
                "sort_into_subfolder" => Action::SortIntoSubfolder {
                    pattern: "{date_modified:%Y-%m}".into(),
                    collision: CollisionPolicy::Rename,
                },
                "rename" => Action::Rename {
                    pattern: "{date_modified:%Y-%m-%d}_{name}.{ext}".into(),
                    collision: CollisionPolicy::Rename,
                },
                "archive" => Action::Archive {
                    format: ArchiveFormat::Zip,
                    remove_original: false,
                },
                "ignore" => Action::Ignore,
                _ => Action::MoveToTrash,
            };
            set_primary_action(&mut r_c.borrow_mut(), act);
            pop_c.popdown();
            tr();
        });
        vbox.append(&btn);
    }

    // Inline pattern editor for SortIntoSubfolder / Rename
    if let Some(
        Action::SortIntoSubfolder { pattern, .. } | Action::Rename { pattern, .. },
    ) = rule_snap.actions.first()
    {
        vbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        let lbl = gtk4::Label::builder()
            .label("Pattern")
            .xalign(0.0)
            .build();
        lbl.add_css_class("muted-caption");
        vbox.append(&lbl);

        let entry = gtk4::Entry::builder().text(pattern).build();
        entry.add_css_class("monospace");
        let apply = gtk4::Button::with_label("Apply pattern");
        apply.add_css_class("secondary-pill");
        let r_c = Rc::clone(&rule_rc);
        let tr = Rc::clone(&trigger);
        let pop_c = pop.clone();
        let e_c = entry.clone();
        apply.connect_clicked(move |_| {
            let val = e_c.text().to_string();
            let mut r = r_c.borrow_mut();
            match r.actions.first_mut() {
                Some(Action::SortIntoSubfolder { pattern, .. })
                | Some(Action::Rename { pattern, .. }) => {
                    *pattern = val;
                }
                _ => {}
            }
            drop(r);
            pop_c.popdown();
            tr();
        });
        vbox.append(&entry);
        vbox.append(&apply);
    }

    pop.set_child(Some(&vbox));
    mb.set_popover(Some(&pop));
    mb
}

fn set_primary_action(rule: &mut Rule, action: Action) {
    if rule.actions.is_empty() {
        rule.actions.push(action);
    } else {
        rule.actions[0] = action;
    }
}

fn build_kind_pill(
    rule_snap: &Rule,
    kind_idx: Option<usize>,
    rule_rc: Rc<RefCell<Rule>>,
    trigger: Rc<dyn Fn()>,
) -> gtk4::MenuButton {
    let current_kind = kind_idx.and_then(|i| match rule_snap.root_group.items.get(i) {
        Some(ConditionNode::Leaf(c)) => FileKind::ALL
            .iter()
            .copied()
            .find(|k| k.key().eq_ignore_ascii_case(&c.value)),
        _ => None,
    });
    let label = current_kind
        .map(pluralize_kind)
        .unwrap_or_else(|| "any files".into());

    let mb = gtk4::MenuButton::builder().label(&label).build();
    mb.add_css_class("sentence-pill");
    mb.add_css_class("pill-neutral");
    mb.set_valign(gtk4::Align::Center);

    let pop = gtk4::Popover::new();
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    vbox.set_margin_top(8);
    vbox.set_margin_bottom(8);
    vbox.set_margin_start(8);
    vbox.set_margin_end(8);
    vbox.set_width_request(190);

    let any_btn = gtk4::Button::with_label("Any file");
    any_btn.add_css_class("flat");
    if let Some(l) = any_btn.child().and_then(|c| c.downcast::<gtk4::Label>().ok()) {
        l.set_xalign(0.0);
    }
    {
        let r_c = Rc::clone(&rule_rc);
        let tr = Rc::clone(&trigger);
        let pop_c = pop.clone();
        any_btn.connect_clicked(move |_| {
            let mut r = r_c.borrow_mut();
            if let Some(i) = kind_idx {
                if i < r.root_group.items.len() {
                    r.root_group.items.remove(i);
                }
            }
            drop(r);
            pop_c.popdown();
            tr();
        });
    }
    vbox.append(&any_btn);

    for &k in &[
        FileKind::Pdf,
        FileKind::Image,
        FileKind::Video,
        FileKind::Audio,
        FileKind::Document,
        FileKind::Archive,
        FileKind::Installer,
        FileKind::Spreadsheet,
        FileKind::Code,
    ] {
        let btn = gtk4::Button::with_label(&pluralize_kind(k));
        btn.add_css_class("flat");
        if let Some(l) = btn.child().and_then(|c| c.downcast::<gtk4::Label>().ok()) {
            l.set_xalign(0.0);
        }
        let r_c = Rc::clone(&rule_rc);
        let tr = Rc::clone(&trigger);
        let pop_c = pop.clone();
        btn.connect_clicked(move |_| {
            let mut r = r_c.borrow_mut();
            if let Some(i) = kind_idx {
                if let Some(ConditionNode::Leaf(c)) = r.root_group.items.get_mut(i) {
                    c.value = k.key().into();
                }
            } else {
                r.root_group.items.insert(
                    0,
                    ConditionNode::Leaf(Condition::new(
                        ConditionTarget::Kind,
                        Operator::Is,
                        k.key(),
                    )),
                );
            }
            drop(r);
            pop_c.popdown();
            tr();
        });
        vbox.append(&btn);
    }

    pop.set_child(Some(&vbox));
    mb.set_popover(Some(&pop));
    mb
}

fn build_condition_pill(
    cond: &Condition,
    idx: usize,
    allow_cloud: bool,
    rule_rc: Rc<RefCell<Rule>>,
    trigger: Rc<dyn Fn()>,
) -> gtk4::MenuButton {
    let (label, css_class) = match cond.target {
        ConditionTarget::AiSmartMatch => {
            let prefix = if cond.operator == Operator::DoesNotMatch {
                "✦ not "
            } else {
                "✦ "
            };
            let cloud_tag = if allow_cloud { " · Cloud" } else { "" };
            (
                format!("{prefix}\"{}\"{cloud_tag}", truncate(&cond.value, 32)),
                "pill-ai",
            )
        }
        ConditionTarget::SourceUrl => (
            format!("from {}", truncate(&cond.value, 26)),
            "pill-scope",
        ),
        ConditionTarget::PdfMetadata => (
            format!("PDF info: \"{}\"", truncate(&cond.value, 24)),
            "pill-move",
        ),
        ConditionTarget::DateModified
        | ConditionTarget::DateAdded
        | ConditionTarget::DateAccessed => {
            let text = match cond.operator {
                Operator::OlderThan => format!("older than {} {}", cond.value.trim(), cond.time_unit.label()),
                Operator::NewerThan => format!("newer than {} {}", cond.value.trim(), cond.time_unit.label()),
                Operator::InTheLast => format!("in last {} {}", cond.value.trim(), cond.time_unit.label()),
                Operator::IsToday => "modified today".into(),
                _ => format!("{} {}", cond.operator.label(), cond.value.trim()),
            };
            (text, "pill-amber")
        }
        ConditionTarget::Size => (
            format!(
                "{} {} {}",
                cond.operator.label(),
                cond.value.trim(),
                cond.size_unit.label()
            ),
            "pill-amber",
        ),
        ConditionTarget::Contents => (
            format!("contains \"{}\"", truncate(&cond.value, 24)),
            "pill-neutral",
        ),
        ConditionTarget::Name => (
            format!("name {} \"{}\"", cond.operator.label(), truncate(&cond.value, 22)),
            "pill-neutral",
        ),
        ConditionTarget::Extension => (
            format!("extension .{}", cond.value.trim_start_matches('.')),
            "pill-neutral",
        ),
        _ => (
            format!(
                "{} {} {}",
                cond.target.label(),
                cond.operator.label_for_target(cond.target),
                truncate(&cond.value, 20)
            ),
            "pill-neutral",
        ),
    };

    let mb = gtk4::MenuButton::builder().label(&label).build();
    mb.add_css_class("sentence-pill");
    mb.add_css_class(css_class);
    mb.set_valign(gtk4::Align::Center);

    let pop = gtk4::Popover::new();
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    vbox.set_margin_top(12);
    vbox.set_margin_bottom(12);
    vbox.set_margin_start(12);
    vbox.set_margin_end(12);
    vbox.set_width_request(290);

    let hdr = gtk4::Label::builder()
        .label(cond.target.label())
        .xalign(0.0)
        .build();
    hdr.add_css_class("section-heading");
    vbox.append(&hdr);

    if cond.target == ConditionTarget::AiSmartMatch {
        let desc_entry = gtk4::Entry::builder()
            .text(&cond.value)
            .placeholder_text("e.g. eBay shipping label, medical bill…")
            .build();
        vbox.append(&desc_entry);

        let cloud_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let cloud_text_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        cloud_text_box.set_hexpand(true);
        let c_title = gtk4::Label::builder()
            .label("Allow cloud AI for this rule")
            .xalign(0.0)
            .build();
        c_title.add_css_class("caption");
        let c_sub = gtk4::Label::builder()
            .label("Off = local Ollama + page-1 vision only. On = PII-scrubbed text only (never images).")
            .xalign(0.0)
            .wrap(true)
            .build();
        c_sub.add_css_class("muted-caption");
        cloud_text_box.append(&c_title);
        cloud_text_box.append(&c_sub);
        let cloud_sw = gtk4::Switch::new();
        cloud_sw.set_active(allow_cloud);
        cloud_sw.set_valign(gtk4::Align::Center);
        cloud_row.append(&cloud_text_box);
        cloud_row.append(&cloud_sw);
        vbox.append(&cloud_row);

        let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let rm_btn = gtk4::Button::with_label("Remove");
        rm_btn.add_css_class("flat");
        let save_btn = gtk4::Button::with_label("Update");
        save_btn.add_css_class("primary-pill");
        save_btn.set_hexpand(true);

        {
            let r_c = Rc::clone(&rule_rc);
            let tr = Rc::clone(&trigger);
            let pop_c = pop.clone();
            rm_btn.connect_clicked(move |_| {
                let mut r = r_c.borrow_mut();
                if idx < r.root_group.items.len() {
                    r.root_group.items.remove(idx);
                }
                drop(r);
                pop_c.popdown();
                tr();
            });
        }
        {
            let r_c = Rc::clone(&rule_rc);
            let tr = Rc::clone(&trigger);
            let pop_c = pop.clone();
            let de = desc_entry.clone();
            let sw = cloud_sw.clone();
            save_btn.connect_clicked(move |_| {
                let mut r = r_c.borrow_mut();
                if let Some(ConditionNode::Leaf(c)) = r.root_group.items.get_mut(idx) {
                    c.value = de.text().to_string();
                }
                r.ai_smart_match_allow_cloud = sw.is_active();
                drop(r);
                pop_c.popdown();
                tr();
            });
        }
        btn_row.append(&rm_btn);
        btn_row.append(&save_btn);
        vbox.append(&btn_row);
    } else if cond.target.is_date()
        && matches!(
            cond.operator,
            Operator::OlderThan | Operator::NewerThan | Operator::InTheLast
        )
    {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let num_entry = gtk4::Entry::builder()
            .text(&cond.value)
            .width_chars(6)
            .build();
        let unit_labels: Vec<&str> = TimeUnit::ALL.iter().map(|u| u.label()).collect();
        let unit_dd = gtk4::DropDown::new(
            Some(gtk4::StringList::new(&unit_labels)),
            gtk4::Expression::NONE,
        );
        let u_idx = TimeUnit::ALL
            .iter()
            .position(|u| *u == cond.time_unit)
            .unwrap_or(1);
        unit_dd.set_selected(u_idx as u32);
        unit_dd.set_hexpand(true);
        row.append(&num_entry);
        row.append(&unit_dd);
        vbox.append(&row);

        let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let rm_btn = gtk4::Button::with_label("Remove");
        rm_btn.add_css_class("flat");
        let save_btn = gtk4::Button::with_label("Update");
        save_btn.add_css_class("primary-pill");
        save_btn.set_hexpand(true);
        {
            let r_c = Rc::clone(&rule_rc);
            let tr = Rc::clone(&trigger);
            let pop_c = pop.clone();
            rm_btn.connect_clicked(move |_| {
                let mut r = r_c.borrow_mut();
                if idx < r.root_group.items.len() {
                    r.root_group.items.remove(idx);
                }
                drop(r);
                pop_c.popdown();
                tr();
            });
        }
        {
            let r_c = Rc::clone(&rule_rc);
            let tr = Rc::clone(&trigger);
            let pop_c = pop.clone();
            let ne = num_entry.clone();
            let udd = unit_dd.clone();
            save_btn.connect_clicked(move |_| {
                let mut r = r_c.borrow_mut();
                if let Some(ConditionNode::Leaf(c)) = r.root_group.items.get_mut(idx) {
                    c.value = ne.text().trim().to_string();
                    c.time_unit = TimeUnit::ALL[udd.selected() as usize];
                }
                drop(r);
                pop_c.popdown();
                tr();
            });
        }
        btn_row.append(&rm_btn);
        btn_row.append(&save_btn);
        vbox.append(&btn_row);
    } else if cond.target.is_size() {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let num_entry = gtk4::Entry::builder()
            .text(&cond.value)
            .width_chars(6)
            .build();
        let unit_labels: Vec<&str> = SizeUnit::ALL.iter().map(|u| u.label()).collect();
        let unit_dd = gtk4::DropDown::new(
            Some(gtk4::StringList::new(&unit_labels)),
            gtk4::Expression::NONE,
        );
        let u_idx = SizeUnit::ALL
            .iter()
            .position(|u| *u == cond.size_unit)
            .unwrap_or(2);
        unit_dd.set_selected(u_idx as u32);
        unit_dd.set_hexpand(true);
        row.append(&num_entry);
        row.append(&unit_dd);
        vbox.append(&row);

        let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let rm_btn = gtk4::Button::with_label("Remove");
        rm_btn.add_css_class("flat");
        let save_btn = gtk4::Button::with_label("Update");
        save_btn.add_css_class("primary-pill");
        save_btn.set_hexpand(true);
        {
            let r_c = Rc::clone(&rule_rc);
            let tr = Rc::clone(&trigger);
            let pop_c = pop.clone();
            rm_btn.connect_clicked(move |_| {
                let mut r = r_c.borrow_mut();
                if idx < r.root_group.items.len() {
                    r.root_group.items.remove(idx);
                }
                drop(r);
                pop_c.popdown();
                tr();
            });
        }
        {
            let r_c = Rc::clone(&rule_rc);
            let tr = Rc::clone(&trigger);
            let pop_c = pop.clone();
            let ne = num_entry.clone();
            let udd = unit_dd.clone();
            save_btn.connect_clicked(move |_| {
                let mut r = r_c.borrow_mut();
                if let Some(ConditionNode::Leaf(c)) = r.root_group.items.get_mut(idx) {
                    c.value = ne.text().trim().to_string();
                    c.size_unit = SizeUnit::ALL[udd.selected() as usize];
                }
                drop(r);
                pop_c.popdown();
                tr();
            });
        }
        btn_row.append(&rm_btn);
        btn_row.append(&save_btn);
        vbox.append(&btn_row);
    } else {
        let val_entry = gtk4::Entry::builder().text(&cond.value).build();
        vbox.append(&val_entry);
        let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let rm_btn = gtk4::Button::with_label("Remove");
        rm_btn.add_css_class("flat");
        let save_btn = gtk4::Button::with_label("Update");
        save_btn.add_css_class("primary-pill");
        save_btn.set_hexpand(true);
        {
            let r_c = Rc::clone(&rule_rc);
            let tr = Rc::clone(&trigger);
            let pop_c = pop.clone();
            rm_btn.connect_clicked(move |_| {
                let mut r = r_c.borrow_mut();
                if idx < r.root_group.items.len() {
                    r.root_group.items.remove(idx);
                }
                drop(r);
                pop_c.popdown();
                tr();
            });
        }
        {
            let r_c = Rc::clone(&rule_rc);
            let tr = Rc::clone(&trigger);
            let pop_c = pop.clone();
            let ve = val_entry.clone();
            save_btn.connect_clicked(move |_| {
                let mut r = r_c.borrow_mut();
                if let Some(ConditionNode::Leaf(c)) = r.root_group.items.get_mut(idx) {
                    c.value = ve.text().to_string();
                }
                drop(r);
                pop_c.popdown();
                tr();
            });
        }
        btn_row.append(&rm_btn);
        btn_row.append(&save_btn);
        vbox.append(&btn_row);
    }

    pop.set_child(Some(&vbox));
    mb.set_popover(Some(&pop));
    mb
}

fn build_scope_pill(
    scope: &RuleScope,
    folders: &[FolderWatch],
    rule_rc: Rc<RefCell<Rule>>,
    folders_rc: Rc<RefCell<Vec<FolderWatch>>>,
    parent_win: glib::WeakRef<gtk4::Window>,
    on_add_folder: AddFolderCallback,
    trigger: Rc<dyn Fn()>,
) -> gtk4::MenuButton {
    let label = {
        let r = rule_rc.borrow();
        r.scope_label(folders)
    };
    let mb = gtk4::MenuButton::builder().label(&label).build();
    mb.add_css_class("sentence-pill");
    mb.add_css_class("pill-scope");
    mb.set_valign(gtk4::Align::Center);

    let pop = gtk4::Popover::new();
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    vbox.set_margin_top(10);
    vbox.set_margin_bottom(10);
    vbox.set_margin_start(12);
    vbox.set_margin_end(12);
    vbox.set_width_request(250);

    let hdr = gtk4::Label::builder()
        .label("Watch folders")
        .xalign(0.0)
        .build();
    hdr.add_css_class("section-heading");
    vbox.append(&hdr);

    let all_chk = gtk4::CheckButton::with_label("All watched folders");
    all_chk.set_active(scope.is_all_watched());
    {
        let r_c = Rc::clone(&rule_rc);
        let f_rc = Rc::clone(&folders_rc);
        let tr = Rc::clone(&trigger);
        all_chk.connect_toggled(move |cb| {
            if cb.is_active() {
                r_c.borrow_mut().scope = RuleScope::AllWatched;
            } else {
                let first_id = f_rc.borrow().first().map(|f| f.id.clone());
                r_c.borrow_mut().scope = RuleScope::Folders {
                    folder_ids: first_id.into_iter().collect(),
                };
            }
            tr();
        });
    }
    vbox.append(&all_chk);
    vbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    for folder in folders {
        let cb = gtk4::CheckButton::with_label(&format!(
            "{}  ({})",
            folder.name,
            abbreviate_path(&folder.path)
        ));
        cb.set_active(!scope.is_all_watched() && scope.includes_folder(&folder.id));
        let fid = folder.id.clone();
        let r_c = Rc::clone(&rule_rc);
        let tr = Rc::clone(&trigger);
        cb.connect_toggled(move |b| {
            let mut r = r_c.borrow_mut();
            let mut ids: Vec<String> = match &r.scope {
                RuleScope::AllWatched => Vec::new(),
                RuleScope::Folders { folder_ids } => folder_ids.clone(),
            };
            if b.is_active() {
                if !ids.contains(&fid) {
                    ids.push(fid.clone());
                }
                r.scope = RuleScope::Folders { folder_ids: ids };
            } else {
                ids.retain(|x| x != &fid);
                if ids.is_empty() {
                    r.scope = RuleScope::AllWatched;
                } else {
                    r.scope = RuleScope::Folders { folder_ids: ids };
                }
            }
            drop(r);
            tr();
        });
        vbox.append(&cb);
    }

    vbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    let add_btn = gtk4::Button::with_label("+ Watch another folder…");
    add_btn.add_css_class("flat");
    {
        let r_c = Rc::clone(&rule_rc);
        let f_rc = Rc::clone(&folders_rc);
        let tr = Rc::clone(&trigger);
        let on_add = Rc::clone(&on_add_folder);
        let pop_c = pop.clone();
        let ww = parent_win;
        add_btn.connect_clicked(move |_| {
            pop_c.popdown();
            let dialog = gtk4::FileDialog::builder()
                .title("Choose Folder to Watch")
                .build();
            let r2 = Rc::clone(&r_c);
            let f2 = Rc::clone(&f_rc);
            let tr2 = Rc::clone(&tr);
            let on_add2 = Rc::clone(&on_add);
            let parent = ww.upgrade();
            dialog.select_folder(parent.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
                if let Ok(folder) = res {
                    if let Some(path) = folder.path() {
                        let new_id = on_add2(path.clone());
                        if !f2.borrow().iter().any(|f| f.id == new_id) {
                            let mut fw = FolderWatch::new(path);
                            fw.id = new_id.clone();
                            f2.borrow_mut().push(fw);
                        }
                        let mut r = r2.borrow_mut();
                        let mut ids = match &r.scope {
                            RuleScope::AllWatched => Vec::new(),
                            RuleScope::Folders { folder_ids } => folder_ids.clone(),
                        };
                        if !ids.contains(&new_id) {
                            ids.push(new_id);
                        }
                        r.scope = RuleScope::Folders { folder_ids: ids };
                        drop(r);
                        tr2();
                    }
                }
            });
        });
    }
    vbox.append(&add_btn);

    pop.set_child(Some(&vbox));
    mb.set_popover(Some(&pop));
    mb
}

fn build_add_filter_pill(rule_rc: Rc<RefCell<Rule>>, trigger: Rc<dyn Fn()>) -> gtk4::MenuButton {
    let mb = gtk4::MenuButton::builder().label("+ Filter").build();
    mb.add_css_class("sentence-pill");
    mb.add_css_class("pill-add");
    mb.set_valign(gtk4::Align::Center);

    let pop = gtk4::Popover::new();
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    vbox.set_margin_top(8);
    vbox.set_margin_bottom(8);
    vbox.set_margin_start(8);
    vbox.set_margin_end(8);
    vbox.set_width_request(240);

    type FilterPreset = (&'static str, fn() -> Condition);
    let presets: &[FilterPreset] = &[
        ("✦ AI Smart Match (plain English)", || {
            Condition::new(
                ConditionTarget::AiSmartMatch,
                Operator::Matches,
                "eBay shipping label",
            )
        }),
        ("Older than 24 hours", || {
            Condition::with_time(
                ConditionTarget::DateModified,
                Operator::OlderThan,
                "24",
                TimeUnit::Hours,
            )
        }),
        ("Downloaded from website…", || {
            Condition::new(ConditionTarget::SourceUrl, Operator::Contains, "ebay.com")
        }),
        ("PDF info (producer / 4×6)…", || {
            Condition::new(
                ConditionTarget::PdfMetadata,
                Operator::Contains,
                "4x6 shipping label",
            )
        }),
        ("Contents contain text…", || {
            Condition::new(ConditionTarget::Contents, Operator::Contains, "invoice")
        }),
        ("Filename starts with…", || {
            Condition::new(ConditionTarget::Name, Operator::StartsWith, "Screenshot")
        }),
        ("Larger than 10 MB", || {
            Condition::with_size(
                ConditionTarget::Size,
                Operator::GreaterThan,
                "10",
                SizeUnit::Megabytes,
            )
        }),
    ];

    for &(label, build_fn) in presets {
        let btn = gtk4::Button::with_label(label);
        btn.add_css_class("flat");
        if let Some(l) = btn.child().and_then(|c| c.downcast::<gtk4::Label>().ok()) {
            l.set_xalign(0.0);
        }
        let r_c = Rc::clone(&rule_rc);
        let tr = Rc::clone(&trigger);
        let pop_c = pop.clone();
        btn.connect_clicked(move |_| {
            r_c.borrow_mut()
                .root_group
                .items
                .push(ConditionNode::Leaf(build_fn()));
            pop_c.popdown();
            tr();
        });
        vbox.append(&btn);
    }

    pop.set_child(Some(&vbox));
    mb.set_popover(Some(&pop));
    mb
}

fn pluralize_kind(k: FileKind) -> String {
    match k {
        FileKind::Pdf => "PDFs".into(),
        FileKind::Image => "Images".into(),
        FileKind::Video => "Videos".into(),
        FileKind::Audio => "Audio files".into(),
        FileKind::Document => "Documents".into(),
        FileKind::Spreadsheet => "Spreadsheets".into(),
        FileKind::Presentation => "Presentations".into(),
        FileKind::Archive => "Archives".into(),
        FileKind::Installer => "Installers".into(),
        FileKind::DiskImage => "Disk images".into(),
        FileKind::Code => "Code files".into(),
        FileKind::Text => "Text files".into(),
        FileKind::Font => "Fonts".into(),
        FileKind::AppImage => "AppImages".into(),
        FileKind::Folder => "Folders".into(),
        FileKind::Other => "Files".into(),
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let head: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", head.trim_end())
    }
}
