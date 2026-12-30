use filbert_core::config::{
    Action, ArchiveFormat, CollisionPolicy, Condition, ConditionGroup, ConditionNode,
    ConditionTarget, MatchMode, Operator, Rule, SizeUnit, TimeUnit,
};
use filbert_core::engine::evaluate_rule;
use filbert_core::metadata::{FileKind, FileMetadata};
use filbert_core::pattern::{expand_template, TemplateContext, ACTION_TOKENS, MATCH_TOKENS};
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

type RebuildFn = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// Opens the Hazel-inspired modal Rule Editor window with nested All/Any/None condition groups,
/// clickable pattern token chips, full action configuration, validation banners, and live preview.
pub fn open_rule_editor<F>(
    parent: &adw::ApplicationWindow,
    initial_rule: Rule,
    folder_path: PathBuf,
    folder_name: String,
    is_new: bool,
    on_save: F,
) where
    F: Fn(Rule) + 'static,
{
    let folder_files = Rc::new(RefCell::new(list_sorted_folder_files(&folder_path)));
    let initial_sample = pick_smart_sample_file(&folder_files.borrow(), &initial_rule);
    let rule_rc = Rc::new(RefCell::new(initial_rule));
    let on_save = Rc::new(on_save);
    let preview_file: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(initial_sample));

    let win = adw::Window::builder()
        .title(if is_new { "New Rule" } else { "Edit Rule" })
        .transient_for(parent)
        .modal(true)
        .default_width(860)
        .default_height(740)
        .build();

    // Allow Escape to cancel/close the modal cleanly.
    {
        let w = win.clone();
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if key == gtk4::gdk::Key::Escape {
                w.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        win.add_controller(key_ctrl);
    }

    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let header = adw::HeaderBar::new();
    header.set_show_end_title_buttons(false);
    header.set_show_start_title_buttons(false);

    let cancel_btn = gtk4::Button::with_label("Cancel");
    let save_btn = gtk4::Button::with_label("Save Rule");
    save_btn.add_css_class("suggested-action");
    header.pack_start(&cancel_btn);
    header.pack_end(&save_btn);
    outer.append(&header);

    let scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .build();
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    content.set_margin_top(16);
    content.set_margin_bottom(24);
    content.set_margin_start(20);
    content.set_margin_end(20);

    // Inline validation error banner (shown when clicking Save on an invalid rule).
    let error_banner = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    error_banner.add_css_class("error-banner");
    error_banner.set_visible(false);
    content.append(&error_banner);

    // Basics card: Name, Description, Enabled, and conditional Max Subfolder Depth.
    let basics_group = adw::PreferencesGroup::builder()
        .title("Rule Details")
        .build();
    let name_row = adw::EntryRow::builder()
        .title("Rule Name")
        .text(&rule_rc.borrow().name)
        .build();
    let desc_row = adw::EntryRow::builder()
        .title("Notes (optional)")
        .text(&rule_rc.borrow().description)
        .build();
    let enabled_row = adw::SwitchRow::builder()
        .title("Enabled")
        .subtitle("Run this rule automatically when watching this folder")
        .active(rule_rc.borrow().enabled)
        .build();
    let depth_row = adw::SpinRow::with_range(1.0, 10.0, 1.0);
    depth_row.set_title("Max Subfolder Depth");
    depth_row.set_subtitle("Limit when using \"Run rules on subfolder contents\"");
    depth_row.set_value(rule_rc.borrow().max_subfolder_depth as f64);
    depth_row.set_visible(
        rule_rc
            .borrow()
            .actions
            .iter()
            .any(|a| matches!(a, Action::DescendSubfolders)),
    );

    basics_group.add(&name_row);
    basics_group.add(&desc_row);
    basics_group.add(&enabled_row);
    basics_group.add(&depth_row);
    content.append(&basics_group);

    // Conditions section
    let cond_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cond_title = gtk4::Label::builder()
        .label("Conditions")
        .xalign(0.0)
        .hexpand(true)
        .build();
    cond_title.add_css_class("heading");
    cond_header.append(&cond_title);
    let cond_hint = gtk4::Label::builder()
        .label("Combine nested All / Any / None groups")
        .build();
    cond_hint.add_css_class("dim-label");
    cond_hint.add_css_class("caption");
    cond_header.append(&cond_hint);
    content.append(&cond_header);

    let conditions_host = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    content.append(&conditions_host);

    // Actions section
    let act_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let act_title = gtk4::Label::builder()
        .label("Do the following actions in order")
        .xalign(0.0)
        .hexpand(true)
        .build();
    act_title.add_css_class("heading");
    act_header.append(&act_title);

    let add_action_btn = gtk4::MenuButton::builder()
        .label("+ Add Action")
        .build();
    let action_popover = gtk4::Popover::new();
    let action_menu_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    action_menu_box.set_margin_top(6);
    action_menu_box.set_margin_bottom(6);
    action_menu_box.set_margin_start(6);
    action_menu_box.set_margin_end(6);
    let action_scroll = gtk4::ScrolledWindow::builder()
        .max_content_height(360)
        .propagate_natural_height(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&action_menu_box)
        .build();
    action_popover.set_child(Some(&action_scroll));
    add_action_btn.set_popover(Some(&action_popover));
    act_header.append(&add_action_btn);
    content.append(&act_header);

    let actions_host = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    content.append(&actions_host);

    // Live Preview Drawer
    let preview_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    preview_card.add_css_class("preview-card");

    let prev_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let prev_title = gtk4::Label::builder()
        .label("Live Rule Preview")
        .xalign(0.0)
        .build();
    prev_title.add_css_class("heading");
    prev_hdr.append(&prev_title);

    let folder_summary_badge = gtk4::Label::new(None);
    folder_summary_badge.add_css_class("count-badge");
    folder_summary_badge.set_valign(gtk4::Align::Center);
    folder_summary_badge.set_visible(false);
    prev_hdr.append(&folder_summary_badge);

    let prev_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    prev_spacer.set_hexpand(true);
    prev_hdr.append(&prev_spacer);

    let prev_file_btn = gtk4::Button::from_icon_name("go-previous-symbolic");
    prev_file_btn.set_tooltip_text(Some("Previous file in folder"));
    let next_file_btn = gtk4::Button::from_icon_name("go-next-symbolic");
    next_file_btn.set_tooltip_text(Some("Next file in folder"));
    let pick_file_btn = gtk4::Button::with_label("Choose File…");
    let refresh_prev_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    refresh_prev_btn.set_tooltip_text(Some("Re-evaluate preview"));
    prev_hdr.append(&prev_file_btn);
    prev_hdr.append(&next_file_btn);
    prev_hdr.append(&pick_file_btn);
    prev_hdr.append(&refresh_prev_btn);
    preview_card.append(&prev_hdr);

    let preview_results = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    preview_card.append(&preview_results);
    content.append(&preview_card);

    scroll.set_child(Some(&content));
    outer.append(&scroll);
    win.set_content(Some(&outer));

    // Shared rebuilders using Weak-safe Rc closures.
    let render_preview_fn: RebuildFn = Rc::new(RefCell::new(None));
    let render_conds_fn: RebuildFn = Rc::new(RefCell::new(None));
    let render_acts_fn: RebuildFn = Rc::new(RefCell::new(None));

    // Preview renderer
    {
        let rule_rc = Rc::clone(&rule_rc);
        let preview_file = Rc::clone(&preview_file);
        let folder_files_rc = Rc::clone(&folder_files);
        let preview_results = preview_results.clone();
        let folder_summary_badge = folder_summary_badge.clone();
        let prev_btn_ref = prev_file_btn.clone();
        let next_btn_ref = next_file_btn.clone();
        let folder_name = folder_name.clone();
        let f: Rc<dyn Fn()> = Rc::new(move || {
            clear_box(&preview_results);
            let rule = rule_rc.borrow().clone();
            let files_list = folder_files_rc.borrow();
            let total_files = files_list.len();
            prev_btn_ref.set_sensitive(total_files > 1);
            next_btn_ref.set_sensitive(total_files > 1);

            // Show live folder-wide match summary when rules don't invoke slow Contents/Shell
            // extraction on every keystroke; for Contents rules, show the folder file count.
            if total_files > 0 {
                if !rule_uses_expensive_checks(&rule) {
                    let sample_cap = total_files.min(100);
                    let mut hits = 0usize;
                    for p in files_list.iter().take(sample_cap) {
                        if let Ok(m) = FileMetadata::from_path(p) {
                            let mut tc = None;
                            if filbert_core::engine::evaluate_rule_safe(&rule, &m, None, &mut tc, false)
                                .matched
                            {
                                hits += 1;
                            }
                        }
                    }
                    let label = if total_files > sample_cap {
                        format!("Matches {hits} of first {sample_cap} files")
                    } else {
                        format!("Matches {hits} of {total_files} in {folder_name}")
                    };
                    folder_summary_badge.set_text(&label);
                    folder_summary_badge.remove_css_class("badge-match");
                    folder_summary_badge.remove_css_class("badge-error");
                    if hits > 0 {
                        folder_summary_badge.add_css_class("badge-match");
                    }
                    folder_summary_badge.set_visible(true);
                } else {
                    folder_summary_badge.set_text(&format!("{total_files} files in {folder_name}"));
                    folder_summary_badge.remove_css_class("badge-match");
                    folder_summary_badge.remove_css_class("badge-error");
                    folder_summary_badge.set_visible(true);
                }
            } else {
                folder_summary_badge.set_visible(false);
            }

            let Some(ref file_path) = *preview_file.borrow() else {
                let lbl = gtk4::Label::builder()
                    .label("No sample file selected. Click \"Choose File…\" to test this rule live.")
                    .xalign(0.0)
                    .wrap(true)
                    .build();
                lbl.add_css_class("dim-label");
                preview_results.append(&lbl);
                return;
            };
            let Ok(meta) = FileMetadata::from_path(file_path) else {
                let lbl = gtk4::Label::builder()
                    .label(format!("Cannot inspect {}", file_path.display()))
                    .xalign(0.0)
                    .build();
                lbl.add_css_class("dim-label");
                preview_results.append(&lbl);
                return;
            };

            let mut text_cache = None;
            let eval = evaluate_rule(&rule, &meta, None, &mut text_cache);

            let pos_hint = files_list
                .iter()
                .position(|p| p == file_path)
                .map(|i| format!("  ({}/{})", i + 1, total_files))
                .unwrap_or_default();

            let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let file_lbl = gtk4::Label::builder()
                .label(format!("Testing: {}{}", meta.full_name, pos_hint))
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk4::pango::EllipsizeMode::Middle)
                .build();
            file_lbl.add_css_class("monospace-dim");
            top.append(&file_lbl);

            let badge = gtk4::Label::new(Some(if eval.matched {
                "MATCHES RULE"
            } else {
                "NO MATCH"
            }));
            badge.add_css_class("count-badge");
            badge.set_valign(gtk4::Align::Center);
            badge.add_css_class(if eval.matched {
                "badge-match"
            } else {
                "badge-error"
            });
            top.append(&badge);
            preview_results.append(&top);

            for tr in &eval.traces {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let icon = gtk4::Label::new(Some(if tr.matched { "✓" } else { "✗" }));
                icon.add_css_class("trace-icon-badge");
                icon.add_css_class(if tr.matched { "badge-match" } else { "badge-error" });
                icon.set_valign(gtk4::Align::Start);
                icon.set_halign(gtk4::Align::Center);
                row.append(&icon);

                let text = if let Some(err) = &tr.error {
                    format!("{} — error: {err}", tr.description)
                } else if tr.actual.starts_with('(') && tr.actual.ends_with(')') && tr.actual.len() > 2 {
                    format!(
                        "{}  — {}",
                        tr.description,
                        &tr.actual[1..tr.actual.len() - 1]
                    )
                } else {
                    format!("{}  (actual: {})", tr.description, tr.actual)
                };
                let lbl = gtk4::Label::builder()
                    .label(text)
                    .xalign(0.0)
                    .hexpand(true)
                    .wrap(true)
                    .wrap_mode(gtk4::pango::WrapMode::WordChar)
                    .build();
                lbl.add_css_class("caption");
                lbl.set_valign(gtk4::Align::Center);
                row.append(&lbl);
                preview_results.append(&row);
            }

            if !eval.captures.is_empty() {
                let mut pairs: Vec<_> = eval.captures.iter().collect();
                pairs.sort_by_key(|(k, _)| *k);
                let cap_str = pairs
                    .iter()
                    .map(|(k, v)| format!("{{{k}}} = \"{v}\""))
                    .collect::<Vec<_>>()
                    .join("   ");
                let cap_lbl = gtk4::Label::builder()
                    .label(format!("Captured tokens: {cap_str}"))
                    .xalign(0.0)
                    .wrap(true)
                    .build();
                cap_lbl.add_css_class("monospace-dim");
                preview_results.append(&cap_lbl);
            }

            // Show live expanded filename / subfolder preview when matched!
            if eval.matched {
                let ctx = TemplateContext {
                    meta: &meta,
                    rule_name: &rule.name,
                    folder_name: &folder_name,
                    captures: &eval.captures,
                    counter: 1,
                    now: jiff::Timestamp::now(),
                };
                for act in &rule.actions {
                    let preview_line = match act {
                        Action::Rename { pattern, .. } => {
                            Some(format!("Would rename to: {}", expand_template(pattern, &ctx)))
                        }
                        Action::SortIntoSubfolder { pattern, .. } => Some(format!(
                            "Would sort into subfolder: {}/",
                            expand_template(pattern, &ctx)
                        )),
                        Action::Notify { title, body } => Some(format!(
                            "Notification: {} — {}",
                            expand_template(title, &ctx),
                            expand_template(body, &ctx)
                        )),
                        _ => None,
                    };
                    if let Some(line) = preview_line {
                        let lbl = gtk4::Label::builder()
                            .label(line)
                            .xalign(0.0)
                            .wrap(true)
                            .build();
                        lbl.add_css_class("caption");
                        preview_results.append(&lbl);
                    }
                }
            }
        });
        *render_preview_fn.borrow_mut() = Some(f);
    }

    // Condition tree renderer
    {
        let rule_rc = Rc::clone(&rule_rc);
        let conditions_host = conditions_host.clone();
        let render_conds_ref = Rc::clone(&render_conds_fn);
        let render_prev_ref = Rc::clone(&render_preview_fn);

        let f: Rc<dyn Fn()> = Rc::new(move || {
            clear_box(&conditions_host);
            let group_widget = build_group_widget(
                &rule_rc,
                vec![],
                true,
                Rc::clone(&render_conds_ref),
                Rc::clone(&render_prev_ref),
            );
            conditions_host.append(&group_widget);
        });
        *render_conds_fn.borrow_mut() = Some(f);
    }

    // Action list renderer (also toggles Max Subfolder Depth visibility)
    {
        let rule_rc = Rc::clone(&rule_rc);
        let actions_host = actions_host.clone();
        let depth_row_ref = depth_row.clone();
        let render_acts_ref = Rc::clone(&render_acts_fn);
        let render_prev_ref = Rc::clone(&render_preview_fn);
        let win_weak = win.downgrade();

        let f: Rc<dyn Fn()> = Rc::new(move || {
            clear_box(&actions_host);
            let (actions_len, has_descend) = {
                let r = rule_rc.borrow();
                (
                    r.actions.len(),
                    r.actions
                        .iter()
                        .any(|a| matches!(a, Action::DescendSubfolders)),
                )
            };
            depth_row_ref.set_visible(has_descend);
            if actions_len == 0 {
                let empty = gtk4::Label::builder()
                    .label("No actions yet. Click \"+ Add Action\" to choose what Filbert should do.")
                    .xalign(0.0)
                    .build();
                empty.add_css_class("dim-label");
                actions_host.append(&empty);
                return;
            }
            for idx in 0..actions_len {
                let card = build_action_card(
                    &rule_rc,
                    idx,
                    actions_len,
                    win_weak.clone(),
                    Rc::clone(&render_acts_ref),
                    Rc::clone(&render_prev_ref),
                );
                actions_host.append(&card);
            }
        });
        *render_acts_fn.borrow_mut() = Some(f);
    }

    // Populate "+ Add Action" popover
    for (key, label) in Action::KIND_KEYS {
        let btn = gtk4::Button::with_label(label);
        btn.add_css_class("flat");
        if let Some(child) = btn.child().and_then(|c| c.downcast::<gtk4::Label>().ok()) {
            child.set_xalign(0.0);
        }
        let key_s = key.to_string();
        let rule_rc = Rc::clone(&rule_rc);
        let render_acts_ref = Rc::clone(&render_acts_fn);
        let render_prev_ref = Rc::clone(&render_preview_fn);
        let pop = action_popover.clone();
        btn.connect_clicked(move |_| {
            rule_rc
                .borrow_mut()
                .actions
                .push(Action::default_for_kind(&key_s));
            pop.popdown();
            if let Some(f) = render_acts_ref.borrow().as_ref() {
                f();
            }
            if let Some(f) = render_prev_ref.borrow().as_ref() {
                f();
            }
        });
        action_menu_box.append(&btn);
    }

    // Bind basic field edits
    {
        let r = Rc::clone(&rule_rc);
        let prev = Rc::clone(&render_preview_fn);
        name_row.connect_changed(move |entry| {
            r.borrow_mut().name = entry.text().to_string();
            if let Some(f) = prev.borrow().as_ref() {
                f();
            }
        });
    }
    {
        let r = Rc::clone(&rule_rc);
        desc_row.connect_changed(move |entry| {
            r.borrow_mut().description = entry.text().to_string();
        });
    }
    {
        let r = Rc::clone(&rule_rc);
        enabled_row.connect_active_notify(move |sw| {
            r.borrow_mut().enabled = sw.is_active();
        });
    }
    {
        let r = Rc::clone(&rule_rc);
        depth_row.connect_value_notify(move |sp| {
            r.borrow_mut().max_subfolder_depth = sp.value().round() as u32;
        });
    }

    // Prev / Next sample file stepper in Live Preview
    {
        let preview_file = Rc::clone(&preview_file);
        let folder_files_rc = Rc::clone(&folder_files);
        let rp = Rc::clone(&render_preview_fn);
        prev_file_btn.connect_clicked(move |_| {
            let files = folder_files_rc.borrow();
            if files.is_empty() {
                return;
            }
            let next_path = {
                let cur = preview_file.borrow();
                let idx = cur
                    .as_ref()
                    .and_then(|p| files.iter().position(|f| f == p))
                    .unwrap_or(0);
                let prev_idx = if idx == 0 { files.len() - 1 } else { idx - 1 };
                files[prev_idx].clone()
            };
            drop(files);
            *preview_file.borrow_mut() = Some(next_path);
            if let Some(f) = rp.borrow().as_ref() {
                f();
            }
        });
    }
    {
        let preview_file = Rc::clone(&preview_file);
        let folder_files_rc = Rc::clone(&folder_files);
        let rp = Rc::clone(&render_preview_fn);
        next_file_btn.connect_clicked(move |_| {
            let files = folder_files_rc.borrow();
            if files.is_empty() {
                return;
            }
            let next_path = {
                let cur = preview_file.borrow();
                let idx = cur
                    .as_ref()
                    .and_then(|p| files.iter().position(|f| f == p))
                    .unwrap_or(0);
                let next_idx = (idx + 1) % files.len();
                files[next_idx].clone()
            };
            drop(files);
            *preview_file.borrow_mut() = Some(next_path);
            if let Some(f) = rp.borrow().as_ref() {
                f();
            }
        });
    }
    // Choose sample file for Live Preview
    {
        let win_c = win.clone();
        let preview_file = Rc::clone(&preview_file);
        let folder_path = folder_path.clone();
        let render_prev_ref = Rc::clone(&render_preview_fn);
        pick_file_btn.connect_clicked(move |_| {
            let dialog = gtk4::FileDialog::builder()
                .title("Choose Sample File for Preview")
                .initial_folder(&gtk4::gio::File::for_path(&folder_path))
                .build();
            let pf = Rc::clone(&preview_file);
            let rp = Rc::clone(&render_prev_ref);
            dialog.open(Some(&win_c), gtk4::gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res {
                    if let Some(path) = file.path() {
                        *pf.borrow_mut() = Some(path);
                        if let Some(f) = rp.borrow().as_ref() {
                            f();
                        }
                    }
                }
            });
        });
    }
    {
        let folder_files_rc = Rc::clone(&folder_files);
        let preview_file = Rc::clone(&preview_file);
        let rule_rc = Rc::clone(&rule_rc);
        let folder_path = folder_path.clone();
        let rp = Rc::clone(&render_preview_fn);
        refresh_prev_btn.connect_clicked(move |_| {
            let refreshed = list_sorted_folder_files(&folder_path);
            let keep_current = preview_file
                .borrow()
                .as_ref()
                .is_some_and(|p| p.exists());
            if !keep_current {
                let sample = pick_smart_sample_file(&refreshed, &rule_rc.borrow());
                *preview_file.borrow_mut() = sample;
            }
            *folder_files_rc.borrow_mut() = refreshed;
            if let Some(f) = rp.borrow().as_ref() {
                f();
            }
        });
    }

    // Cancel & Save
    {
        let win_c = win.clone();
        cancel_btn.connect_clicked(move |_| {
            win_c.close();
        });
    }
    {
        let win_c = win.clone();
        let rule_rc = Rc::clone(&rule_rc);
        let error_banner = error_banner.clone();
        save_btn.connect_clicked(move |_| {
            let rule = rule_rc.borrow().clone();
            let errs = rule.validate();
            if !errs.is_empty() {
                clear_box(&error_banner);
                let title = gtk4::Label::builder()
                    .label("Please fix these issues before saving:")
                    .xalign(0.0)
                    .build();
                title.add_css_class("heading");
                error_banner.append(&title);
                for err in errs {
                    let lbl = gtk4::Label::builder()
                        .label(format!("• {}", err.message))
                        .xalign(0.0)
                        .wrap(true)
                        .build();
                    error_banner.append(&lbl);
                }
                error_banner.set_visible(true);
                return;
            }
            error_banner.set_visible(false);
            on_save(rule);
            win_c.close();
        });
    }

    // Initial render
    if let Some(f) = render_conds_fn.borrow().as_ref() {
        f();
    }
    if let Some(f) = render_acts_fn.borrow().as_ref() {
        f();
    }
    if let Some(f) = render_preview_fn.borrow().as_ref() {
        f();
    }

    win.present();
}

struct RowSizeGroups {
    target: gtk4::SizeGroup,
    operator: gtk4::SizeGroup,
}

fn build_group_widget(
    rule_rc: &Rc<RefCell<Rule>>,
    path: Vec<usize>,
    is_root: bool,
    render_conds_ref: RebuildFn,
    render_prev_ref: RebuildFn,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    card.add_css_class("condition-group-card");
    if !is_root {
        card.add_css_class("condition-group-nested");
    }

    let group_snapshot = {
        let r = rule_rc.borrow();
        get_group_ref(&r.root_group, &path).cloned()
    };
    let Some(group) = group_snapshot else {
        return card;
    };

    // Group header row
    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let prefix = gtk4::Label::new(Some("If"));
    prefix.add_css_class("heading");
    hdr.append(&prefix);

    let modes = gtk4::StringList::new(&["All", "Any", "None"]);
    let mode_dd = gtk4::DropDown::new(Some(modes), gtk4::Expression::NONE);
    mode_dd.set_selected(match group.mode {
        MatchMode::All => 0,
        MatchMode::Any => 1,
        MatchMode::None => 2,
    });
    hdr.append(&mode_dd);

    let suffix = gtk4::Label::builder()
        .label("of the following conditions are met:")
        .xalign(0.0)
        .hexpand(true)
        .build();
    hdr.append(&suffix);

    let add_cond_btn = gtk4::Button::with_label("+ Condition");
    add_cond_btn.add_css_class("compact-btn");
    add_cond_btn.set_valign(gtk4::Align::Center);
    let add_group_btn = gtk4::Button::with_label("+ Group");
    add_group_btn.add_css_class("compact-btn");
    add_group_btn.set_valign(gtk4::Align::Center);
    hdr.append(&add_cond_btn);
    if path.len() < 3 {
        hdr.append(&add_group_btn);
    }

    if !is_root {
        let rm_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
        rm_btn.add_css_class("flat");
        rm_btn.set_tooltip_text(Some("Remove nested group"));
        let r_c = Rc::clone(rule_rc);
        let p_c = path.clone();
        let rc = Rc::clone(&render_conds_ref);
        let rp = Rc::clone(&render_prev_ref);
        rm_btn.connect_clicked(move |_| {
            remove_node_at(&mut r_c.borrow_mut().root_group, &p_c);
            trigger_rebuild(&rc, &rp);
        });
        hdr.append(&rm_btn);
    }

    card.append(&hdr);

    // Wire mode change
    {
        let r_c = Rc::clone(rule_rc);
        let p_c = path.clone();
        let rp = Rc::clone(&render_prev_ref);
        mode_dd.connect_selected_notify(move |dd| {
            let mode = match dd.selected() {
                0 => MatchMode::All,
                1 => MatchMode::Any,
                _ => MatchMode::None,
            };
            if let Some(g) = get_group_mut(&mut r_c.borrow_mut().root_group, &p_c) {
                g.mode = mode;
            }
            if let Some(f) = rp.borrow().as_ref() {
                f();
            }
        });
    }

    // Wire + Condition
    {
        let r_c = Rc::clone(rule_rc);
        let p_c = path.clone();
        let rc = Rc::clone(&render_conds_ref);
        let rp = Rc::clone(&render_prev_ref);
        add_cond_btn.connect_clicked(move |_| {
            if let Some(g) = get_group_mut(&mut r_c.borrow_mut().root_group, &p_c) {
                g.items.push(ConditionNode::Leaf(Condition::default()));
            }
            trigger_rebuild(&rc, &rp);
        });
    }

    // Wire + Group
    {
        let r_c = Rc::clone(rule_rc);
        let p_c = path.clone();
        let rc = Rc::clone(&render_conds_ref);
        let rp = Rc::clone(&render_prev_ref);
        add_group_btn.connect_clicked(move |_| {
            if let Some(g) = get_group_mut(&mut r_c.borrow_mut().root_group, &p_c) {
                g.items.push(ConditionNode::Group(ConditionGroup::default()));
            }
            trigger_rebuild(&rc, &rp);
        });
    }

    // Align Target and Operator columns across sibling condition rows
    let size_groups = RowSizeGroups {
        target: gtk4::SizeGroup::new(gtk4::SizeGroupMode::Horizontal),
        operator: gtk4::SizeGroup::new(gtk4::SizeGroupMode::Horizontal),
    };

    // Render child conditions & nested groups
    for (idx, item) in group.items.iter().enumerate() {
        let mut child_path = path.clone();
        child_path.push(idx);
        match item {
            ConditionNode::Leaf(cond) => {
                let row = build_condition_row(
                    rule_rc,
                    child_path,
                    cond.clone(),
                    &size_groups,
                    Rc::clone(&render_conds_ref),
                    Rc::clone(&render_prev_ref),
                );
                card.append(&row);
            }
            ConditionNode::Group(_) => {
                let sub = build_group_widget(
                    rule_rc,
                    child_path,
                    false,
                    Rc::clone(&render_conds_ref),
                    Rc::clone(&render_prev_ref),
                );
                card.append(&sub);
            }
        }
    }

    card
}

fn build_condition_row(
    rule_rc: &Rc<RefCell<Rule>>,
    path: Vec<usize>,
    cond: Condition,
    size_groups: &RowSizeGroups,
    render_conds_ref: RebuildFn,
    render_prev_ref: RebuildFn,
) -> gtk4::Box {
    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

    // Target dropdown
    let target_labels: Vec<&str> = ConditionTarget::ALL.iter().map(|t| t.label()).collect();
    let target_dd = gtk4::DropDown::new(
        Some(gtk4::StringList::new(&target_labels)),
        gtk4::Expression::NONE,
    );
    let t_idx = ConditionTarget::ALL
        .iter()
        .position(|t| *t == cond.target)
        .unwrap_or(0);
    target_dd.set_selected(t_idx as u32);
    size_groups.target.add_widget(&target_dd);
    row.append(&target_dd);

    // Operator dropdown
    let ops = cond.target.operators();
    let op_labels: Vec<&str> = ops.iter().map(|o| o.label()).collect();
    let op_dd = gtk4::DropDown::new(
        Some(gtk4::StringList::new(&op_labels)),
        gtk4::Expression::NONE,
    );
    let o_idx = ops.iter().position(|o| *o == cond.operator).unwrap_or(0);
    op_dd.set_selected(o_idx as u32);
    size_groups.operator.add_widget(&op_dd);
    row.append(&op_dd);

    // Value editor adapted to target & operator
    let mut pattern_entry_opt: Option<gtk4::Entry> = None;
    if cond.operator.needs_value() {
        if cond.target == ConditionTarget::Kind {
            let kind_labels: Vec<&str> = FileKind::ALL.iter().map(|k| k.label()).collect();
            let k_dd = gtk4::DropDown::new(
                Some(gtk4::StringList::new(&kind_labels)),
                gtk4::Expression::NONE,
            );
            k_dd.set_hexpand(true);
            let k_idx = FileKind::ALL
                .iter()
                .position(|k| k.key() == cond.value.to_lowercase() || k.label().eq_ignore_ascii_case(&cond.value))
                .unwrap_or(0);
            k_dd.set_selected(k_idx as u32);
            let r_c = Rc::clone(rule_rc);
            let p_c = path.clone();
            let rp = Rc::clone(&render_prev_ref);
            k_dd.connect_selected_notify(move |dd| {
                let key = FileKind::ALL[dd.selected() as usize].key().to_string();
                if let Some(c) = get_cond_mut(&mut r_c.borrow_mut().root_group, &p_c) {
                    c.value = key;
                }
                if let Some(f) = rp.borrow().as_ref() {
                    f();
                }
            });
            row.append(&k_dd);
        } else {
            let is_relative_date = cond.target.is_date()
                && matches!(
                    cond.operator,
                    Operator::OlderThan | Operator::NewerThan | Operator::InTheLast
                );
            let is_compact_num =
                cond.target.is_size() || cond.target == ConditionTarget::SubfileCount || is_relative_date;

            let entry = gtk4::Entry::builder()
                .text(&cond.value)
                .hexpand(!is_compact_num)
                .placeholder_text(match cond.target {
                    ConditionTarget::PassesShellScript => "e.g. grep -q invoice \"$FILBERT_FILE\"",
                    ConditionTarget::DateAdded
                    | ConditionTarget::DateModified
                    | ConditionTarget::DateAccessed
                    | ConditionTarget::DateLastMatched => {
                        if matches!(cond.operator, Operator::Before | Operator::After) {
                            "YYYY-MM-DD"
                        } else {
                            "7"
                        }
                    }
                    ConditionTarget::Size => "10",
                    _ if cond.operator.uses_pattern() => "{?vendor:word} Invoice {?inv_date:date}",
                    _ => "value…",
                })
                .build();
            if is_compact_num {
                entry.set_width_chars(6);
                entry.set_max_width_chars(10);
            }
            if cond.operator.uses_pattern() || cond.target == ConditionTarget::PassesShellScript {
                entry.add_css_class("monospace");
            }
            let r_c = Rc::clone(rule_rc);
            let p_c = path.clone();
            let rp = Rc::clone(&render_prev_ref);
            entry.connect_changed(move |e| {
                if let Some(c) = get_cond_mut(&mut r_c.borrow_mut().root_group, &p_c) {
                    c.value = e.text().to_string();
                }
                if let Some(f) = rp.borrow().as_ref() {
                    f();
                }
            });
            row.append(&entry);
            pattern_entry_opt = Some(entry);

            if cond.target.is_size() {
                let units: Vec<&str> = SizeUnit::ALL.iter().map(|u| u.label()).collect();
                let u_dd = gtk4::DropDown::new(
                    Some(gtk4::StringList::new(&units)),
                    gtk4::Expression::NONE,
                );
                let u_idx = SizeUnit::ALL
                    .iter()
                    .position(|u| *u == cond.size_unit)
                    .unwrap_or(2);
                u_dd.set_selected(u_idx as u32);
                let r_c = Rc::clone(rule_rc);
                let p_c = path.clone();
                let rp = Rc::clone(&render_prev_ref);
                u_dd.connect_selected_notify(move |dd| {
                    if let Some(c) = get_cond_mut(&mut r_c.borrow_mut().root_group, &p_c) {
                        c.size_unit = SizeUnit::ALL[dd.selected() as usize];
                    }
                    if let Some(f) = rp.borrow().as_ref() {
                        f();
                    }
                });
                row.append(&u_dd);
            } else if is_relative_date {
                let units: Vec<&str> = TimeUnit::ALL.iter().map(|u| u.label()).collect();
                let u_dd = gtk4::DropDown::new(
                    Some(gtk4::StringList::new(&units)),
                    gtk4::Expression::NONE,
                );
                let u_idx = TimeUnit::ALL
                    .iter()
                    .position(|u| *u == cond.time_unit)
                    .unwrap_or(2);
                u_dd.set_selected(u_idx as u32);
                let r_c = Rc::clone(rule_rc);
                let p_c = path.clone();
                let rp = Rc::clone(&render_prev_ref);
                u_dd.connect_selected_notify(move |dd| {
                    if let Some(c) = get_cond_mut(&mut r_c.borrow_mut().root_group, &p_c) {
                        c.time_unit = TimeUnit::ALL[dd.selected() as usize];
                    }
                    if let Some(f) = rp.borrow().as_ref() {
                        f();
                    }
                });
                row.append(&u_dd);
            }

            if is_compact_num {
                let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                spacer.set_hexpand(true);
                row.append(&spacer);
            }
        }
    } else {
        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        row.append(&spacer);
    }

    // Case-sensitive button for text targets
    if matches!(
        cond.target,
        ConditionTarget::Name
            | ConditionTarget::Extension
            | ConditionTarget::FullName
            | ConditionTarget::Comment
            | ConditionTarget::SourceUrl
            | ConditionTarget::Contents
            | ConditionTarget::Tags
    ) && cond.operator.needs_value()
    {
        let aa_btn = gtk4::ToggleButton::with_label("Aa");
        aa_btn.set_tooltip_text(Some("Match case"));
        aa_btn.set_active(cond.case_sensitive);
        aa_btn.add_css_class("case-toggle");
        aa_btn.set_valign(gtk4::Align::Center);
        let r_c = Rc::clone(rule_rc);
        let p_c = path.clone();
        let rp = Rc::clone(&render_prev_ref);
        aa_btn.connect_toggled(move |b| {
            if let Some(c) = get_cond_mut(&mut r_c.borrow_mut().root_group, &p_c) {
                c.case_sensitive = b.is_active();
            }
            if let Some(f) = rp.borrow().as_ref() {
                f();
            }
        });
        row.append(&aa_btn);
    }

    let del_btn = gtk4::Button::from_icon_name("list-remove-symbolic");
    del_btn.add_css_class("flat");
    del_btn.set_valign(gtk4::Align::Center);
    del_btn.set_tooltip_text(Some("Remove condition"));
    {
        let r_c = Rc::clone(rule_rc);
        let p_c = path.clone();
        let rc = Rc::clone(&render_conds_ref);
        let rp = Rc::clone(&render_prev_ref);
        del_btn.connect_clicked(move |_| {
            remove_node_at(&mut r_c.borrow_mut().root_group, &p_c);
            trigger_rebuild(&rc, &rp);
        });
    }
    row.append(&del_btn);
    outer.append(&row);

    // Pattern Token Chips bar when operator uses pattern matching!
    if cond.operator.uses_pattern() {
        if let Some(entry) = pattern_entry_opt {
            let chips = gtk4::FlowBox::builder()
                .selection_mode(gtk4::SelectionMode::None)
                .column_spacing(4)
                .row_spacing(4)
                .margin_start(4)
                .build();
            for (token, tip) in MATCH_TOKENS {
                let chip = gtk4::Button::with_label(token);
                chip.add_css_class("token-chip");
                chip.set_tooltip_text(Some(tip));
                let tok = token.to_string();
                let entry_c = entry.clone();
                chip.connect_clicked(move |_| {
                    let mut pos = entry_c.position();
                    entry_c.insert_text(&tok, &mut pos);
                    entry_c.set_position(pos);
                    entry_c.grab_focus();
                });
                chips.insert(&chip, -1);
            }
            outer.append(&chips);
        }
    }

    // Target changed -> reset operator to first valid op for that target and rebuild.
    {
        let r_c = Rc::clone(rule_rc);
        let p_c = path.clone();
        let rc = Rc::clone(&render_conds_ref);
        let rp = Rc::clone(&render_prev_ref);
        target_dd.connect_selected_notify(move |dd| {
            let new_target = ConditionTarget::ALL[dd.selected() as usize];
            if let Some(c) = get_cond_mut(&mut r_c.borrow_mut().root_group, &p_c) {
                if c.target != new_target {
                    c.target = new_target;
                    c.operator = new_target.operators()[0];
                    if new_target == ConditionTarget::Kind {
                        c.value = FileKind::Image.key().into();
                    } else if new_target.is_size() || new_target.is_date() {
                        c.value = "10".into();
                    } else if new_target == ConditionTarget::SubfileCount {
                        c.value = "5".into();
                    } else if new_target.is_bool() {
                        c.value = String::new();
                    }
                }
            }
            trigger_rebuild(&rc, &rp);
        });
    }

    // Operator changed -> rebuild row so value/unit/chips update dynamically.
    {
        let r_c = Rc::clone(rule_rc);
        let p_c = path;
        let rc = Rc::clone(&render_conds_ref);
        let rp = Rc::clone(&render_prev_ref);
        op_dd.connect_selected_notify(move |dd| {
            let idx = dd.selected() as usize;
            let changed = if let Some(c) = get_cond_mut(&mut r_c.borrow_mut().root_group, &p_c) {
                if let Some(&new_op) = c.target.operators().get(idx) {
                    if c.operator != new_op {
                        c.operator = new_op;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if changed {
                trigger_rebuild(&rc, &rp);
            }
        });
    }

    outer
}

fn build_action_card(
    rule_rc: &Rc<RefCell<Rule>>,
    idx: usize,
    total: usize,
    win_weak: glib::WeakRef<adw::Window>,
    render_acts_ref: RebuildFn,
    render_prev_ref: RebuildFn,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("action-card");

    let action = rule_rc.borrow().actions[idx].clone();
    let kind_label = Action::KIND_KEYS
        .iter()
        .find(|(k, _)| *k == action.kind_name())
        .map(|(_, l)| *l)
        .unwrap_or("Action");

    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let num_badge = gtk4::Label::new(Some(&format!("{}", idx + 1)));
    num_badge.add_css_class("step-badge");
    num_badge.add_css_class("badge-accent");
    num_badge.set_valign(gtk4::Align::Center);
    num_badge.set_halign(gtk4::Align::Center);
    hdr.append(&num_badge);

    let title = gtk4::Label::builder()
        .label(kind_label)
        .xalign(0.0)
        .hexpand(true)
        .build();
    title.add_css_class("heading");
    hdr.append(&title);

    let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
    up_btn.add_css_class("flat");
    up_btn.set_sensitive(idx > 0);
    {
        let r_c = Rc::clone(rule_rc);
        let ra = Rc::clone(&render_acts_ref);
        let rp = Rc::clone(&render_prev_ref);
        up_btn.connect_clicked(move |_| {
            r_c.borrow_mut().actions.swap(idx, idx - 1);
            trigger_rebuild(&ra, &rp);
        });
    }

    let down_btn = gtk4::Button::from_icon_name("go-down-symbolic");
    down_btn.add_css_class("flat");
    down_btn.set_sensitive(idx + 1 < total);
    {
        let r_c = Rc::clone(rule_rc);
        let ra = Rc::clone(&render_acts_ref);
        let rp = Rc::clone(&render_prev_ref);
        down_btn.connect_clicked(move |_| {
            r_c.borrow_mut().actions.swap(idx, idx + 1);
            trigger_rebuild(&ra, &rp);
        });
    }

    let del_btn = gtk4::Button::from_icon_name("list-remove-symbolic");
    del_btn.add_css_class("flat");
    {
        let r_c = Rc::clone(rule_rc);
        let ra = Rc::clone(&render_acts_ref);
        let rp = Rc::clone(&render_prev_ref);
        del_btn.connect_clicked(move |_| {
            let mut r = r_c.borrow_mut();
            if idx < r.actions.len() {
                r.actions.remove(idx);
            }
            drop(r);
            trigger_rebuild(&ra, &rp);
        });
    }

    hdr.append(&up_btn);
    hdr.append(&down_btn);
    hdr.append(&del_btn);
    card.append(&hdr);

    // Inline options per action variant
    match action {
        Action::Move {
            destination,
            collision,
        }
        | Action::Copy {
            destination,
            collision,
        } => {
            let is_move = matches!(rule_rc.borrow().actions[idx], Action::Move { .. });
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let entry = gtk4::Entry::builder()
                .text(destination.to_string_lossy())
                .hexpand(true)
                .placeholder_text("/home/user/Documents/Archive")
                .build();
            let pick = gtk4::Button::with_label("Choose…");
            {
                let r_c = Rc::clone(rule_rc);
                let rp = Rc::clone(&render_prev_ref);
                entry.connect_changed(move |e| {
                    let mut r = r_c.borrow_mut();
                    match r.actions.get_mut(idx) {
                        Some(Action::Move { destination, .. })
                        | Some(Action::Copy { destination, .. }) => {
                            *destination = PathBuf::from(e.text().to_string());
                        }
                        _ => {}
                    }
                    drop(r);
                    if let Some(f) = rp.borrow().as_ref() {
                        f();
                    }
                });
            }
            {
                let entry_c = entry.clone();
                let ww = win_weak;
                pick.connect_clicked(move |_| {
                    let dialog = gtk4::FileDialog::builder()
                        .title(if is_move {
                            "Choose Destination Folder"
                        } else {
                            "Choose Copy Destination"
                        })
                        .build();
                    let ec = entry_c.clone();
                    let parent = ww.upgrade();
                    dialog.select_folder(
                        parent.as_ref(),
                        gtk4::gio::Cancellable::NONE,
                        move |res| {
                            if let Ok(folder) = res {
                                if let Some(p) = folder.path() {
                                    ec.set_text(&p.to_string_lossy());
                                }
                            }
                        },
                    );
                });
            }
            row.append(&entry);
            row.append(&pick);
            card.append(&row);

            let col_row = build_collision_dropdown(collision, rule_rc, idx);
            card.append(&col_row);
        }
        Action::Rename { pattern, collision } | Action::SortIntoSubfolder { pattern, collision } => {
            let entry = gtk4::Entry::builder()
                .text(&pattern)
                .hexpand(true)
                .build();
            entry.add_css_class("monospace");
            {
                let r_c = Rc::clone(rule_rc);
                let rp = Rc::clone(&render_prev_ref);
                entry.connect_changed(move |e| {
                    let mut r = r_c.borrow_mut();
                    match r.actions.get_mut(idx) {
                        Some(Action::Rename { pattern, .. })
                        | Some(Action::SortIntoSubfolder { pattern, .. }) => {
                            *pattern = e.text().to_string();
                        }
                        _ => {}
                    }
                    drop(r);
                    if let Some(f) = rp.borrow().as_ref() {
                        f();
                    }
                });
            }
            card.append(&entry);
            card.append(&build_action_token_chips(&entry, rule_rc));
            card.append(&build_collision_dropdown(collision, rule_rc, idx));
        }
        Action::AddTags { tags } | Action::RemoveTags { tags } => {
            let entry = gtk4::Entry::builder()
                .text(tags.join(", "))
                .placeholder_text("Finance, Important, 2026")
                .hexpand(true)
                .build();
            let r_c = Rc::clone(rule_rc);
            entry.connect_changed(move |e| {
                let parsed: Vec<String> = e
                    .text()
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                let mut r = r_c.borrow_mut();
                match r.actions.get_mut(idx) {
                    Some(Action::AddTags { tags }) | Some(Action::RemoveTags { tags }) => {
                        *tags = parsed;
                    }
                    _ => {}
                }
            });
            card.append(&entry);
        }
        Action::SetComment { comment } => {
            let entry = gtk4::Entry::builder()
                .text(&comment)
                .hexpand(true)
                .build();
            let r_c = Rc::clone(rule_rc);
            entry.connect_changed(move |e| {
                if let Some(Action::SetComment { comment }) = r_c.borrow_mut().actions.get_mut(idx) {
                    *comment = e.text().to_string();
                }
            });
            card.append(&entry);
        }
        Action::Archive {
            format,
            remove_original,
        } => {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            let labels: Vec<&str> = ArchiveFormat::ALL.iter().map(|f| f.label()).collect();
            let dd = gtk4::DropDown::new(Some(gtk4::StringList::new(&labels)), gtk4::Expression::NONE);
            let sel = ArchiveFormat::ALL.iter().position(|f| *f == format).unwrap_or(0);
            dd.set_selected(sel as u32);
            let chk = gtk4::CheckButton::with_label("Move original to Trash after archiving");
            chk.set_active(remove_original);
            let r1 = Rc::clone(rule_rc);
            dd.connect_selected_notify(move |d| {
                if let Some(Action::Archive { format, .. }) = r1.borrow_mut().actions.get_mut(idx) {
                    *format = ArchiveFormat::ALL[d.selected() as usize];
                }
            });
            let r2 = Rc::clone(rule_rc);
            chk.connect_toggled(move |c| {
                if let Some(Action::Archive {
                    remove_original, ..
                }) = r2.borrow_mut().actions.get_mut(idx)
                {
                    *remove_original = c.is_active();
                }
            });
            row.append(&dd);
            row.append(&chk);
            card.append(&row);
        }
        Action::Unarchive { remove_archive } => {
            let chk = gtk4::CheckButton::with_label("Move archive file to Trash after extracting");
            chk.set_active(remove_archive);
            let r_c = Rc::clone(rule_rc);
            chk.connect_toggled(move |c| {
                if let Some(Action::Unarchive { remove_archive }) =
                    r_c.borrow_mut().actions.get_mut(idx)
                {
                    *remove_archive = c.is_active();
                }
            });
            card.append(&chk);
        }
        Action::SetLocked { locked } => {
            let chk = gtk4::CheckButton::with_label("Lock file (remove write permission)");
            chk.set_active(locked);
            let r_c = Rc::clone(rule_rc);
            chk.connect_toggled(move |c| {
                if let Some(Action::SetLocked { locked }) = r_c.borrow_mut().actions.get_mut(idx) {
                    *locked = c.is_active();
                }
            });
            card.append(&chk);
        }
        Action::RunShellScript { command } => {
            let entry = gtk4::Entry::builder()
                .text(&command)
                .placeholder_text("notify-send \"$FILBERT_NAME\"")
                .hexpand(true)
                .build();
            entry.add_css_class("monospace");
            let r_c = Rc::clone(rule_rc);
            entry.connect_changed(move |e| {
                if let Some(Action::RunShellScript { command }) =
                    r_c.borrow_mut().actions.get_mut(idx)
                {
                    *command = e.text().to_string();
                }
            });
            let hint = gtk4::Label::builder()
                .label("Env vars: $FILBERT_FILE, $FILBERT_NAME, $FILBERT_STEM, $FILBERT_EXT, $FILBERT_DIR, $FILBERT_RULE")
                .xalign(0.0)
                .wrap(true)
                .build();
            hint.add_css_class("caption");
            hint.add_css_class("dim-label");
            card.append(&entry);
            card.append(&hint);
        }
        Action::OpenWithApp { app } => {
            let entry = gtk4::Entry::builder()
                .text(&app)
                .placeholder_text("gimp / loupe / evince")
                .hexpand(true)
                .build();
            let r_c = Rc::clone(rule_rc);
            entry.connect_changed(move |e| {
                if let Some(Action::OpenWithApp { app }) = r_c.borrow_mut().actions.get_mut(idx) {
                    *app = e.text().to_string();
                }
            });
            card.append(&entry);
        }
        Action::Notify { title, body } => {
            let t_entry = gtk4::Entry::builder()
                .text(&title)
                .placeholder_text("Notification title")
                .hexpand(true)
                .build();
            let b_entry = gtk4::Entry::builder()
                .text(&body)
                .placeholder_text("Processed {fullname}")
                .hexpand(true)
                .build();
            let r1 = Rc::clone(rule_rc);
            let rp1 = Rc::clone(&render_prev_ref);
            t_entry.connect_changed(move |e| {
                if let Some(Action::Notify { title, .. }) = r1.borrow_mut().actions.get_mut(idx) {
                    *title = e.text().to_string();
                }
                if let Some(f) = rp1.borrow().as_ref() {
                    f();
                }
            });
            let r2 = Rc::clone(rule_rc);
            let rp2 = Rc::clone(&render_prev_ref);
            b_entry.connect_changed(move |e| {
                if let Some(Action::Notify { body, .. }) = r2.borrow_mut().actions.get_mut(idx) {
                    *body = e.text().to_string();
                }
                if let Some(f) = rp2.borrow().as_ref() {
                    f();
                }
            });
            card.append(&t_entry);
            card.append(&b_entry);
            card.append(&build_action_token_chips(&b_entry, rule_rc));
        }
        Action::Pause { millis } => {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.append(&gtk4::Label::new(Some("Delay (ms):")));
            let spin = gtk4::SpinButton::with_range(100.0, 30_000.0, 250.0);
            spin.set_value(millis as f64);
            let r_c = Rc::clone(rule_rc);
            spin.connect_value_changed(move |s| {
                if let Some(Action::Pause { millis }) = r_c.borrow_mut().actions.get_mut(idx) {
                    *millis = s.value().round() as u64;
                }
            });
            row.append(&spin);
            card.append(&row);
        }
        Action::MoveToTrash
        | Action::OpenWithDefault
        | Action::DescendSubfolders
        | Action::ContinueMatching
        | Action::Ignore => {
            let hint = match action {
                Action::MoveToTrash => "Moves item to XDG Trash (~/.local/share/Trash) — undoable from Activity Log.",
                Action::OpenWithDefault => "Opens item via xdg-open using the system default application.",
                Action::DescendSubfolders => "When this rule matches a folder, Filbert also runs rules on items inside it.",
                Action::ContinueMatching => "Allows subsequent rules in this folder to evaluate this file too.",
                Action::Ignore => "Stops evaluating subsequent rules for matching files (e.g. skip active downloads).",
                _ => "",
            };
            let lbl = gtk4::Label::builder()
                .label(hint)
                .xalign(0.0)
                .wrap(true)
                .build();
            lbl.add_css_class("caption");
            lbl.add_css_class("dim-label");
            card.append(&lbl);
        }
    }

    card
}

fn build_collision_dropdown(
    current: CollisionPolicy,
    rule_rc: &Rc<RefCell<Rule>>,
    idx: usize,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let lbl = gtk4::Label::new(Some("If file exists:"));
    lbl.add_css_class("caption");
    lbl.add_css_class("dim-label");
    row.append(&lbl);

    let labels: Vec<&str> = CollisionPolicy::ALL.iter().map(|p| p.label()).collect();
    let dd = gtk4::DropDown::new(Some(gtk4::StringList::new(&labels)), gtk4::Expression::NONE);
    let sel = CollisionPolicy::ALL
        .iter()
        .position(|p| *p == current)
        .unwrap_or(0);
    dd.set_selected(sel as u32);
    let r_c = Rc::clone(rule_rc);
    dd.connect_selected_notify(move |d| {
        let policy = CollisionPolicy::ALL[d.selected() as usize];
        let mut r = r_c.borrow_mut();
        match r.actions.get_mut(idx) {
            Some(Action::Move { collision, .. })
            | Some(Action::Copy { collision, .. })
            | Some(Action::Rename { collision, .. })
            | Some(Action::SortIntoSubfolder { collision, .. }) => *collision = policy,
            _ => {}
        }
    });
    row.append(&dd);
    row
}

fn build_action_token_chips(entry: &gtk4::Entry, rule_rc: &Rc<RefCell<Rule>>) -> gtk4::FlowBox {
    let chips = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(4)
        .row_spacing(4)
        .build();

    let mut tokens: Vec<(String, String)> = ACTION_TOKENS
        .iter()
        .map(|(t, d)| ((*t).to_string(), (*d).to_string()))
        .collect();

    // Auto-surface any custom capture tokens defined in this rule's conditions!
    let mut caps = Vec::new();
    collect_captures(&rule_rc.borrow().root_group, &mut caps);
    for cap in caps {
        let tok = format!("{{{cap}}}");
        if !tokens.iter().any(|(t, _)| t == &tok) {
            tokens.insert(0, (tok, format!("Captured '{cap}' from condition")));
        }
    }

    for (tok, tip) in tokens {
        let chip = gtk4::Button::with_label(&tok);
        chip.add_css_class("token-chip");
        chip.set_tooltip_text(Some(&tip));
        let entry_c = entry.clone();
        chip.connect_clicked(move |_| {
            let mut pos = entry_c.position();
            entry_c.insert_text(&tok, &mut pos);
            entry_c.set_position(pos);
            entry_c.grab_focus();
        });
        chips.insert(&chip, -1);
    }
    chips
}

fn collect_captures(group: &ConditionGroup, out: &mut Vec<String>) {
    for item in &group.items {
        match item {
            ConditionNode::Leaf(c) => {
                if c.operator.uses_pattern() {
                    if let Ok(compiled) = filbert_core::pattern::compile_match_pattern(&c.value) {
                        for name in compiled.capture_names {
                            if !out.contains(&name) {
                                out.push(name);
                            }
                        }
                    }
                }
            }
            ConditionNode::Group(sub) => collect_captures(sub, out),
        }
    }
}

fn get_group_ref<'a>(root: &'a ConditionGroup, path: &[usize]) -> Option<&'a ConditionGroup> {
    let mut cur = root;
    for &idx in path {
        match cur.items.get(idx)? {
            ConditionNode::Group(g) => cur = g,
            _ => return None,
        }
    }
    Some(cur)
}

fn get_group_mut<'a>(root: &'a mut ConditionGroup, path: &[usize]) -> Option<&'a mut ConditionGroup> {
    let mut cur = root;
    for &idx in path {
        match cur.items.get_mut(idx)? {
            ConditionNode::Group(g) => cur = g,
            _ => return None,
        }
    }
    Some(cur)
}

fn get_cond_mut<'a>(root: &'a mut ConditionGroup, path: &[usize]) -> Option<&'a mut Condition> {
    let (last, rest) = path.split_last()?;
    let parent = get_group_mut(root, rest)?;
    match parent.items.get_mut(*last)? {
        ConditionNode::Leaf(c) => Some(c),
        _ => None,
    }
}

fn remove_node_at(root: &mut ConditionGroup, path: &[usize]) {
    if let Some((last, rest)) = path.split_last() {
        if let Some(parent) = get_group_mut(root, rest) {
            if *last < parent.items.len() {
                parent.items.remove(*last);
            }
        }
    }
}

fn trigger_rebuild(
    primary: &RebuildFn,
    preview: &RebuildFn,
) {
    if let Some(f) = primary.borrow().as_ref() {
        f();
    }
    if let Some(f) = preview.borrow().as_ref() {
        f();
    }
}

fn clear_box(b: &gtk4::Box) {
    while let Some(child) = b.first_child() {
        b.remove(&child);
    }
}

fn list_sorted_folder_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort_by(|a, b| {
        let name_a = a.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let name_b = b.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let hidden_a = name_a.starts_with('.');
        let hidden_b = name_b.starts_with('.');
        hidden_a
            .cmp(&hidden_b)
            .then_with(|| name_a.to_lowercase().cmp(&name_b.to_lowercase()))
    });
    files
}

fn collect_kind_and_ext_hints(group: &ConditionGroup, kinds: &mut Vec<FileKind>, exts: &mut Vec<String>) {
    for item in &group.items {
        match item {
            ConditionNode::Leaf(c) => {
                if c.target == ConditionTarget::Kind && c.operator == Operator::Is {
                    if let Some(k) = FileKind::ALL
                        .iter()
                        .copied()
                        .find(|k| k.key().eq_ignore_ascii_case(&c.value) || k.label().eq_ignore_ascii_case(&c.value))
                    {
                        kinds.push(k);
                    }
                } else if c.target == ConditionTarget::Extension && c.operator == Operator::Is {
                    let ext = c.value.trim().trim_start_matches('.').to_lowercase();
                    if !ext.is_empty() {
                        exts.push(ext);
                    }
                }
            }
            ConditionNode::Group(sub) => collect_kind_and_ext_hints(sub, kinds, exts),
        }
    }
}

fn pick_smart_sample_file(files: &[PathBuf], rule: &Rule) -> Option<PathBuf> {
    if files.is_empty() {
        return None;
    }
    let mut kinds = Vec::new();
    let mut exts = Vec::new();
    collect_kind_and_ext_hints(&rule.root_group, &mut kinds, &mut exts);

    if !kinds.is_empty() || !exts.is_empty() {
        for p in files {
            let ext_match = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_lowercase())
                .is_some_and(|e| exts.iter().any(|want| want == &e));
            if ext_match {
                return Some(p.clone());
            }
            if !kinds.is_empty() {
                if let Ok(meta) = FileMetadata::from_path(p) {
                    if kinds.contains(&meta.kind) {
                        return Some(p.clone());
                    }
                }
            }
        }
    }
    files.first().cloned()
}

fn group_uses_expensive_checks(group: &ConditionGroup) -> bool {
    group.items.iter().any(|item| match item {
        ConditionNode::Leaf(c) => matches!(
            c.target,
            ConditionTarget::Contents | ConditionTarget::PassesShellScript
        ),
        ConditionNode::Group(sub) => group_uses_expensive_checks(sub),
    })
}

fn rule_uses_expensive_checks(rule: &Rule) -> bool {
    group_uses_expensive_checks(&rule.root_group)
}
