//! Privacy-first AI Rule Assistant modal (`adw::Window`) for Filbert.
//!
//! Includes:
//! - First-click Safety & Privacy Explainer (re-openable anytime via header info button)
//! - Describe a Rule (plain English) and Suggest for Folder (redacted structural metadata only)
//! - Mandatory exact JSON Payload Preview gate for Cloud providers (Gemini / Claude)
//! - Collapsible "Inspect payload (stays on this PC)" expander for Local providers (Ollama / OpenAI-local)
//! - Review Proposals cards with local dry-run match badges, plain-text Pango-safe rendering,
//!   "Edit in Rule Editor…", and explicit Move-to-Trash confirmation before adding (always disabled).

use crate::ai_client::{
    build_request_payload, fetch_ollama_version, send_request_payload, AiPromptKind,
    AiRequestPayload,
};
use crate::rule_editor::open_rule_editor;
use crate::secrets::{load_api_key, KeyStorageBackend};
use crate::state::AppController;
use filbert_core::ai_privacy::{
    build_folder_summary, generic_folder_label, parse_and_sanitize_rules, FolderSummary,
    SanitizedProposal,
};
use filbert_core::config::ConditionNode;
use filbert_core::{AiProviderKind, Rule};
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const CLOUD_COOLDOWN_SECS: u64 = 3;
const CLOUD_SOFT_CAP_PER_SESSION: u32 = 30;

pub struct AiDialogCallbacks {
    pub on_add_rule: Rc<dyn Fn(Rule)>,
    pub on_open_preferences: Rc<dyn Fn()>,
    pub on_settings_changed: Rc<dyn Fn()>,
}

/// Open the AI Rule Assistant modal for a specific watched folder.
/// If `force_explainer` is true (or `config.ai.enabled == false`), opens directly to the
/// Safety & Privacy Explainer screen first.
pub fn open_ai_assist_dialog(
    parent: &adw::ApplicationWindow,
    ctrl: Rc<AppController>,
    folder_path: PathBuf,
    folder_name: String,
    force_explainer: bool,
    callbacks: AiDialogCallbacks,
) {
    let win = adw::Window::builder()
        .title("AI Rule Assistant")
        .transient_for(parent)
        .modal(true)
        .default_width(760)
        .default_height(680)
        .build();

    // Escape always cancels/closes (R7).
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

    // HeaderBar
    let header = adw::HeaderBar::new();
    header.set_show_start_title_buttons(false);
    header.set_show_end_title_buttons(false);

    let cancel_btn = gtk4::Button::with_label("Close");
    {
        let w = win.clone();
        cancel_btn.connect_clicked(move |_| w.close());
    }

    let title_widget = adw::WindowTitle::builder()
        .title("AI Rule Assistant")
        .subtitle(format!("Folder: {folder_name}"))
        .build();
    header.set_title_widget(Some(&title_widget));
    header.pack_start(&cancel_btn);

    let info_btn = gtk4::Button::from_icon_name("dialog-information-symbolic");
    info_btn.add_css_class("flat");
    info_btn.set_tooltip_text(Some("How Filbert keeps AI safe & private"));

    let prefs_btn = gtk4::Button::from_icon_name("emblem-system-symbolic");
    prefs_btn.add_css_class("flat");
    prefs_btn.set_tooltip_text(Some("Configure AI provider & API keys in Preferences"));
    {
        let cb = Rc::clone(&callbacks.on_open_preferences);
        let w = win.clone();
        prefs_btn.connect_clicked(move |_| {
            w.close();
            cb();
        });
    }

    let provider_pill = gtk4::Label::new(None);
    provider_pill.add_css_class("status-pill");
    provider_pill.set_valign(gtk4::Align::Center);

    header.pack_end(&provider_pill);
    header.pack_end(&prefs_btn);
    header.pack_end(&info_btn);
    outer.append(&header);

    // Inline error banner (hidden unless needed)
    let err_banner = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    err_banner.add_css_class("error-banner");
    err_banner.set_margin_top(10);
    err_banner.set_margin_start(18);
    err_banner.set_margin_end(18);
    err_banner.set_visible(false);
    let err_label = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .hexpand(true)
        .use_markup(false)
        .build();
    err_banner.append(&err_label);
    outer.append(&err_banner);

    let show_error: Rc<dyn Fn(&str)> = {
        let eb = err_banner.clone();
        let el = err_label.clone();
        Rc::new(move |msg: &str| {
            if msg.is_empty() {
                eb.set_visible(false);
            } else {
                el.set_text(msg);
                eb.set_visible(true);
            }
        })
    };

    // Main stack: "explainer" | "compose" | "preview" | "review"
    let main_stack = gtk4::Stack::builder()
        .transition_type(gtk4::StackTransitionType::Crossfade)
        .vexpand(true)
        .build();
    outer.append(&main_stack);

    let refresh_provider_pill: Rc<dyn Fn()> = {
        let ctrl = Rc::clone(&ctrl);
        let pill = provider_pill.clone();
        Rc::new(move || {
            let ai = ctrl.config.borrow().ai.clone();
            pill.remove_css_class("status-pill-active");
            pill.remove_css_class("status-pill-cloud");
            pill.remove_css_class("status-pill-offline");
            if ai.provider.is_cloud() {
                pill.add_css_class("status-pill-cloud");
                pill.set_text(ai.provider.short_label());
            } else {
                pill.add_css_class("status-pill-active");
                pill.set_text(ai.provider.short_label());
            }
        })
    };
    refresh_provider_pill();

    // Optional lightweight check for Ollama version badge when Ollama is active & enabled (R10).
    {
        let ai = ctrl.config.borrow().ai.clone();
        if ai.enabled && ai.provider == AiProviderKind::Ollama {
            let url = ai.ollama_url.clone();
            let pill = provider_pill.clone();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(fetch_ollama_version(&url));
            });
            glib::timeout_add_local(Duration::from_millis(80), move || match rx.try_recv() {
                Ok(Some(ver)) => {
                    pill.set_text(&format!("Local • Ollama {ver}"));
                    glib::ControlFlow::Break
                }
                Ok(None) | Err(mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            });
        }
    }

    // Shared dialog state
    let folder_summary_rc: Rc<RefCell<Option<FolderSummary>>> = Rc::new(RefCell::new(None));
    let pending_payload_rc: Rc<RefCell<Option<AiRequestPayload>>> = Rc::new(RefCell::new(None));
    let in_flight: Rc<Cell<bool>> = Rc::new(Cell::new(false));

    // =========================================================================
    // 1. SAFETY & PRIVACY EXPLAINER PAGE
    // =========================================================================
    let explainer_page = build_explainer_page(
        &win,
        Rc::clone(&ctrl),
        &main_stack,
        Rc::clone(&refresh_provider_pill),
        Rc::clone(&callbacks.on_settings_changed),
    );
    main_stack.add_named(&explainer_page, Some("explainer"));

    // =========================================================================
    // 3. PAYLOAD PREVIEW GATE PAGE (mandatory for Cloud)
    // =========================================================================
    let preview_scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .build();
    let preview_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    preview_box.set_margin_top(16);
    preview_box.set_margin_bottom(18);
    preview_box.set_margin_start(20);
    preview_box.set_margin_end(20);

    let preview_heading = gtk4::Label::builder()
        .label("Review Exact Outgoing Payload")
        .xalign(0.0)
        .build();
    preview_heading.add_css_class("title-3");
    preview_box.append(&preview_heading);

    let preview_meta_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let preview_host_label = gtk4::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .use_markup(false)
        .build();
    preview_host_label.add_css_class("rule-summary");
    let preview_privacy_pill = gtk4::Label::new(Some(
        "0 file contents • 0 real filenames • home paths scrubbed",
    ));
    preview_privacy_pill.add_css_class("count-badge");
    preview_privacy_pill.add_css_class("badge-match");
    preview_meta_row.append(&preview_host_label);
    preview_meta_row.append(&preview_privacy_pill);
    preview_box.append(&preview_meta_row);

    let preview_json_view = gtk4::TextView::builder()
        .editable(false)
        .cursor_visible(true)
        .monospace(true)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .top_margin(10)
        .bottom_margin(10)
        .left_margin(12)
        .right_margin(12)
        .build();
    let preview_json_scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .min_content_height(340)
        .child(&preview_json_view)
        .build();
    preview_json_scroll.add_css_class("preview-card");
    preview_box.append(&preview_json_scroll);

    let preview_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let preview_back_btn = gtk4::Button::with_label("Back / Edit");
    let preview_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    preview_spacer.set_hexpand(true);
    let preview_send_btn = gtk4::Button::with_label("Send to Cloud");
    preview_send_btn.add_css_class("suggested-action");
    // R7: Never allow Enter to accidentally trigger Send!
    preview_send_btn.set_receives_default(false);
    preview_actions.append(&preview_back_btn);
    preview_actions.append(&preview_spacer);
    preview_actions.append(&preview_send_btn);
    preview_box.append(&preview_actions);

    preview_scroll.set_child(Some(&preview_box));
    main_stack.add_named(&preview_scroll, Some("preview"));

    // =========================================================================
    // 4. REVIEW PROPOSALS PAGE
    // =========================================================================
    let review_outer = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    review_outer.set_margin_top(16);
    review_outer.set_margin_bottom(18);
    review_outer.set_margin_start(20);
    review_outer.set_margin_end(20);

    let review_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let review_back_btn = gtk4::Button::with_label("← Back to Prompt");
    let review_status_lbl = gtk4::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .use_markup(false)
        .build();
    review_status_lbl.add_css_class("rule-summary");
    let review_spinner = gtk4::Spinner::new();
    review_top.append(&review_back_btn);
    review_top.append(&review_status_lbl);
    review_top.append(&review_spinner);
    review_outer.append(&review_top);

    let review_scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .build();
    let review_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    review_scroll.set_child(Some(&review_list_box));
    review_outer.append(&review_scroll);
    main_stack.add_named(&review_outer, Some("review"));

    // Shared send execution closure (handles R6 in-flight lock, cooldown, soft cap, worker thread)
    let execute_payload: Rc<dyn Fn(AiRequestPayload, bool)> = {
        let ctrl_outer = Rc::clone(&ctrl);
        let in_flight_outer = Rc::clone(&in_flight);
        let ctrl = Rc::clone(&ctrl);
        let win_ref = win.clone();
        let parent_ref = parent.clone();
        let fpath = folder_path.clone();
        let fname = folder_name.clone();
        let in_flight = Rc::clone(&in_flight);
        let stack = main_stack.clone();
        let spinner = review_spinner.clone();
        let status_lbl = review_status_lbl.clone();
        let list_box = review_list_box.clone();
        let send_btn = preview_send_btn.clone();
        let show_err = Rc::clone(&show_error);
        let on_add_rule = Rc::clone(&callbacks.on_add_rule);

        let run_worker = Rc::new(move |payload: AiRequestPayload| {
            if in_flight.get() {
                return;
            }
            let api_key = if payload.is_cloud {
                let session = ctrl.session_keys.borrow();
                let (k, _) = load_api_key(payload.provider, &session);
                if k.is_none() {
                    show_err(
                        "No API key configured for this cloud provider. Open Preferences → AI Assistant to add one.",
                    );
                    return;
                }
                k
            } else {
                None
            };

            if payload.is_cloud {
                *ctrl.last_cloud_send.borrow_mut() = Some(Instant::now());
                ctrl.cloud_requests_session
                    .set(ctrl.cloud_requests_session.get().saturating_add(1));
            }

            show_err("");
            in_flight.set(true);
            send_btn.set_sensitive(false);
            clear_box(&list_box);
            status_lbl.set_text(&format!(
                "Contacting {} ({})…",
                payload.endpoint_host_display, payload.model
            ));
            spinner.set_spinning(true);
            spinner.set_visible(true);
            stack.set_visible_child_name("review");

            let ignore_patterns = ctrl.config.borrow().settings.ignore_patterns.clone();
            let fpath_bg = fpath.clone();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let res = send_request_payload(&payload, api_key.as_ref()).and_then(|raw| {
                    parse_and_sanitize_rules(&raw, &fpath_bg, &ignore_patterns)
                });
                let _ = tx.send(res);
            });

            let in_flight2 = Rc::clone(&in_flight);
            let send_btn2 = send_btn.clone();
            let spinner2 = spinner.clone();
            let status_lbl2 = status_lbl.clone();
            let list_box2 = list_box.clone();
            let show_err2 = Rc::clone(&show_err);
            let on_add2 = Rc::clone(&on_add_rule);
            let win2 = win_ref.clone();
            let parent2 = parent_ref.clone();
            let fpath2 = fpath.clone();
            let fname2 = fname.clone();

            glib::timeout_add_local(Duration::from_millis(60), move || match rx.try_recv() {
                Ok(Ok(proposals)) => {
                    in_flight2.set(false);
                    send_btn2.set_sensitive(true);
                    spinner2.set_spinning(false);
                    spinner2.set_visible(false);
                    status_lbl2.set_text(&format!(
                        "{} safe rule proposal(s) ready — all start disabled for your review.",
                        proposals.len()
                    ));
                    render_proposals_list(
                        &win2,
                        &parent2,
                        &list_box2,
                        proposals,
                        &fpath2,
                        &fname2,
                        Rc::clone(&on_add2),
                    );
                    glib::ControlFlow::Break
                }
                Ok(Err(err_msg)) => {
                    in_flight2.set(false);
                    send_btn2.set_sensitive(true);
                    spinner2.set_spinning(false);
                    spinner2.set_visible(false);
                    status_lbl2.set_text("Request did not produce usable rules.");
                    show_err2(&err_msg);
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    in_flight2.set(false);
                    send_btn2.set_sensitive(true);
                    spinner2.set_spinning(false);
                    spinner2.set_visible(false);
                    show_err2("Worker thread terminated unexpectedly.");
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            });
        });

        let win_outer = win.clone();
        let show_err_outer = Rc::clone(&show_error);

        Rc::new(move |payload: AiRequestPayload, bypass_soft_cap: bool| {
            if in_flight_outer.get() {
                return;
            }
            if payload.is_cloud {
                // R6: 3-second cooldown against accidental double-clicks.
                if let Some(last) = *ctrl_outer.last_cloud_send.borrow() {
                    if last.elapsed() < Duration::from_secs(CLOUD_COOLDOWN_SECS) {
                        show_err_outer("Please wait a moment before sending another cloud request.");
                        return;
                    }
                }
                // R6: Soft cap at 30 cloud requests per session.
                let count = ctrl_outer.cloud_requests_session.get();
                if !bypass_soft_cap && count >= CLOUD_SOFT_CAP_PER_SESSION {
                    let dlg = adw::MessageDialog::new(
                        Some(&win_outer),
                        Some("Cloud Request Limit Reached"),
                        Some(&format!(
                            "You have sent {count} cloud AI requests this session. Continue sending?"
                        )),
                    );
                    dlg.add_response("cancel", "Cancel");
                    dlg.add_response("send", "Send Anyway");
                    dlg.set_default_response(Some("cancel"));
                    let rw = Rc::clone(&run_worker);
                    let p_clone = payload.clone();
                    dlg.connect_response(None, move |_, resp| {
                        if resp == "send" {
                            rw(p_clone.clone());
                        }
                    });
                    dlg.present();
                    return;
                }
            }
            run_worker(payload);
        })
    };

    // =========================================================================
    // 2. COMPOSE PAGE (Describe a Rule + Suggest for Folder)
    // =========================================================================
    let compose_outer = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    compose_outer.set_margin_top(14);
    compose_outer.set_margin_bottom(18);
    compose_outer.set_margin_start(20);
    compose_outer.set_margin_end(20);

    // Linked mode tabs
    let mode_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    mode_bar.add_css_class("linked");
    mode_bar.set_halign(gtk4::Align::Center);
    let tab_describe = gtk4::ToggleButton::with_label("Describe a Rule");
    tab_describe.set_active(true);
    let tab_suggest = gtk4::ToggleButton::with_label("Suggest for Folder");
    tab_suggest.set_group(Some(&tab_describe));
    mode_bar.append(&tab_describe);
    mode_bar.append(&tab_suggest);
    compose_outer.append(&mode_bar);

    // Missing API key hint banner (only shown for cloud providers with no key)
    let key_banner = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    key_banner.add_css_class("preview-card");
    let key_banner_lbl = gtk4::Label::builder()
        .label("Add a cloud API key in Preferences → AI Assistant (or switch to local Ollama).")
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .use_markup(false)
        .build();
    let key_banner_btn = gtk4::Button::with_label("Open Preferences…");
    {
        let cb = Rc::clone(&callbacks.on_open_preferences);
        let w = win.clone();
        key_banner_btn.connect_clicked(move |_| {
            w.close();
            cb();
        });
    }
    key_banner.append(&key_banner_lbl);
    key_banner.append(&key_banner_btn);
    compose_outer.append(&key_banner);

    let mode_stack = gtk4::Stack::builder()
        .transition_type(gtk4::StackTransitionType::Crossfade)
        .vexpand(true)
        .build();

    // --- Tab A: Describe a Rule ---
    let describe_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let prompt_lbl = gtk4::Label::builder()
        .label("Describe the rule you want in plain English:")
        .xalign(0.0)
        .build();
    prompt_lbl.add_css_class("heading");
    describe_box.append(&prompt_lbl);

    let prompt_view = gtk4::TextView::builder()
        .wrap_mode(gtk4::WrapMode::WordChar)
        .top_margin(10)
        .bottom_margin(10)
        .left_margin(12)
        .right_margin(12)
        .build();
    let prompt_scroll = gtk4::ScrolledWindow::builder()
        .min_content_height(120)
        .vexpand(true)
        .child(&prompt_view)
        .build();
    prompt_scroll.add_css_class("preview-card");
    describe_box.append(&prompt_scroll);

    // Example prompt chips
    let chips_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .build();
    for ex in [
        "Move invoice PDFs older than 7 days to ~/Documents/Finance",
        "Sort PNG screenshots into ~/Pictures by year and month",
        "Move .rpm and .AppImage installers older than 14 days to Trash",
    ] {
        let chip = gtk4::Button::with_label(ex);
        chip.add_css_class("token-chip");
        let buf = prompt_view.buffer();
        let text = ex.to_string();
        chip.connect_clicked(move |_| buf.set_text(&text));
        chips_flow.insert(&chip, -1);
    }
    describe_box.append(&chips_flow);

    let scrub_hint = gtk4::Label::builder()
        .label("Privacy: home paths, usernames, email addresses, and long digit IDs are scrubbed automatically before preview.")
        .xalign(0.0)
        .wrap(true)
        .build();
    scrub_hint.add_css_class("rule-summary");
    describe_box.append(&scrub_hint);

    mode_stack.add_named(&describe_box, Some("describe"));

    // --- Tab B: Suggest for Folder ---
    let suggest_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let suggest_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let suggest_desc = gtk4::Label::builder()
        .label("Scan this folder locally to gather structural metadata only (zero file contents, zero real names, zero xattrs).")
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .build();
    suggest_desc.add_css_class("rule-summary");
    let build_summary_btn = gtk4::Button::with_label("Build Redacted Summary");
    suggest_header.append(&suggest_desc);
    suggest_header.append(&build_summary_btn);
    suggest_box.append(&suggest_header);

    let summary_scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .min_content_height(180)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .build();
    let summary_preview_lbl = gtk4::Label::builder()
        .label("Click \"Build Redacted Summary\" to inspect the anonymized folder metadata gathered on your PC.")
        .xalign(0.0)
        .yalign(0.0)
        .wrap(true)
        .selectable(true)
        .use_markup(false)
        .build();
    summary_preview_lbl.add_css_class("monospace-dim");
    summary_preview_lbl.set_margin_top(10);
    summary_preview_lbl.set_margin_bottom(10);
    summary_preview_lbl.set_margin_start(12);
    summary_preview_lbl.set_margin_end(12);
    summary_scroll.set_child(Some(&summary_preview_lbl));
    summary_scroll.add_css_class("preview-card");
    suggest_box.append(&summary_scroll);

    mode_stack.add_named(&suggest_box, Some("suggest"));
    compose_outer.append(&mode_stack);

    // Local-only collapsible payload inspector (shown when active provider is Local)
    let local_expander = gtk4::Expander::builder()
        .label("Inspect outgoing payload (stays on this PC)")
        .build();
    let local_json_view = gtk4::TextView::builder()
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(10)
        .right_margin(10)
        .build();
    let local_json_scroll = gtk4::ScrolledWindow::builder()
        .min_content_height(130)
        .max_content_height(180)
        .child(&local_json_view)
        .build();
    local_json_scroll.add_css_class("preview-card");
    local_expander.set_child(Some(&local_json_scroll));
    compose_outer.append(&local_expander);

    // Compose primary action bar
    let compose_footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let compose_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    compose_spacer.set_hexpand(true);
    let primary_action_btn = gtk4::Button::with_label("Preview Exact Payload…");
    primary_action_btn.add_css_class("suggested-action");
    compose_footer.append(&compose_spacer);
    compose_footer.append(&primary_action_btn);
    compose_outer.append(&compose_footer);

    main_stack.add_named(&compose_outer, Some("compose"));

    // Helper: update compose footer & banners based on active provider
    let refresh_compose_ui: Rc<dyn Fn()> = {
        let ctrl = Rc::clone(&ctrl);
        let key_banner = key_banner.clone();
        let local_exp = local_expander.clone();
        let primary_btn = primary_action_btn.clone();
        Rc::new(move || {
            let ai = ctrl.config.borrow().ai.clone();
            if ai.provider.is_cloud() {
                let session = ctrl.session_keys.borrow();
                let (_, backend) = load_api_key(ai.provider, &session);
                key_banner.set_visible(backend == KeyStorageBackend::None);
                local_exp.set_visible(false);
                primary_btn.set_label("Preview Exact Payload…");
            } else {
                key_banner.set_visible(false);
                local_exp.set_visible(true);
                primary_btn.set_label("Generate Locally");
            }
        })
    };
    refresh_compose_ui();

    // Helper: build current AiPromptKind from active tab
    let build_current_prompt_kind: Rc<dyn Fn() -> Result<AiPromptKind, String>> = {
        let mstack = mode_stack.clone();
        let pview = prompt_view.clone();
        let fpath = folder_path.clone();
        let summary_rc = Rc::clone(&folder_summary_rc);
        let ctrl = Rc::clone(&ctrl);
        let sum_lbl = summary_preview_lbl.clone();
        Rc::new(move || {
            if mstack.visible_child_name().as_deref() == Some("suggest") {
                let summary = if let Some(existing) = summary_rc.borrow().clone() {
                    existing
                } else {
                    let ignores = ctrl.config.borrow().settings.ignore_patterns.clone();
                    let s = build_folder_summary(&fpath, &ignores);
                    sum_lbl.set_text(&format_summary_preview(&s));
                    *summary_rc.borrow_mut() = Some(s.clone());
                    s
                };
                Ok(AiPromptKind::SuggestForFolder { summary })
            } else {
                let buf = pview.buffer();
                let txt = buf
                    .text(&buf.start_iter(), &buf.end_iter(), false)
                    .trim()
                    .to_string();
                if txt.is_empty() {
                    return Err("Type a short description of the rule you want first.".into());
                }
                Ok(AiPromptKind::DescribeRule {
                    user_prompt: txt,
                    folder_label: generic_folder_label(&fpath),
                })
            }
        })
    };

    // Wire mode tabs
    {
        let mstack = mode_stack.clone();
        let show_err = Rc::clone(&show_error);
        tab_describe.connect_toggled(move |b| {
            if b.is_active() {
                show_err("");
                mstack.set_visible_child_name("describe");
            }
        });
    }
    {
        let mstack = mode_stack.clone();
        let show_err = Rc::clone(&show_error);
        tab_suggest.connect_toggled(move |b| {
            if b.is_active() {
                show_err("");
                mstack.set_visible_child_name("suggest");
            }
        });
    }

    // Wire "Build Redacted Summary"
    {
        let ctrl = Rc::clone(&ctrl);
        let fpath = folder_path.clone();
        let summary_rc = Rc::clone(&folder_summary_rc);
        let sum_lbl = summary_preview_lbl.clone();
        let show_err = Rc::clone(&show_error);
        build_summary_btn.connect_clicked(move |_| {
            show_err("");
            let ignores = ctrl.config.borrow().settings.ignore_patterns.clone();
            let s = build_folder_summary(&fpath, &ignores);
            sum_lbl.set_text(&format_summary_preview(&s));
            *summary_rc.borrow_mut() = Some(s);
        });
    }

    // Wire local expander live JSON inspection
    {
        let ctrl = Rc::clone(&ctrl);
        let build_kind = Rc::clone(&build_current_prompt_kind);
        let view = local_json_view.clone();
        local_expander.connect_expanded_notify(move |exp| {
            if exp.is_expanded() {
                let ai = ctrl.config.borrow().ai.clone();
                match build_kind().and_then(|k| build_request_payload(&ai, &k)) {
                    Ok(p) => view.buffer().set_text(&p.body_json_string),
                    Err(e) => view.buffer().set_text(&format!("({e})")),
                }
            }
        });
    }

    // Wire primary Compose button ("Preview Exact Payload…" for cloud, "Generate Locally" for local)
    {
        let ctrl = Rc::clone(&ctrl);
        let build_kind = Rc::clone(&build_current_prompt_kind);
        let pending_rc = Rc::clone(&pending_payload_rc);
        let stack = main_stack.clone();
        let p_host = preview_host_label.clone();
        let p_view = preview_json_view.clone();
        let p_send = preview_send_btn.clone();
        let p_back = preview_back_btn.clone();
        let show_err = Rc::clone(&show_error);
        let exec = Rc::clone(&execute_payload);

        primary_action_btn.connect_clicked(move |_| {
            show_err("");
            let ai = ctrl.config.borrow().ai.clone();
            let kind = match build_kind() {
                Ok(k) => k,
                Err(e) => {
                    show_err(&e);
                    return;
                }
            };
            let payload = match build_request_payload(&ai, &kind) {
                Ok(p) => p,
                Err(e) => {
                    show_err(&e);
                    return;
                }
            };

            if payload.is_cloud {
                let proxy_note = payload
                    .proxy_display
                    .as_ref()
                    .map(|h| format!(" • via proxy {h}"))
                    .unwrap_or_default();
                p_host.set_text(&format!(
                    "Target: {}  •  Model: {}  •  {} bytes (~{} tokens){}",
                    payload.endpoint_host_display,
                    payload.model,
                    payload.byte_len(),
                    payload.estimated_tokens(),
                    proxy_note
                ));
                p_view.buffer().set_text(&payload.body_json_string);
                p_send.set_label(match payload.provider {
                    AiProviderKind::Gemini => "Send to Gemini",
                    AiProviderKind::Anthropic => "Send to Claude",
                    _ => "Send",
                });
                *pending_rc.borrow_mut() = Some(payload);
                stack.set_visible_child_name("preview");
                // R7: Put focus on Back button (never on Send) so Enter can't accidentally transmit.
                p_back.grab_focus();
            } else {
                exec(payload, false);
            }
        });
    }

    // Wire Preview Back & Send buttons
    {
        let stack = main_stack.clone();
        let show_err = Rc::clone(&show_error);
        preview_back_btn.connect_clicked(move |_| {
            show_err("");
            stack.set_visible_child_name("compose");
        });
    }
    {
        let pending_rc = Rc::clone(&pending_payload_rc);
        let exec = Rc::clone(&execute_payload);
        preview_send_btn.connect_clicked(move |_| {
            if let Some(payload) = pending_rc.borrow().clone() {
                exec(payload, false);
            }
        });
    }

    // Wire Review Back button
    {
        let stack = main_stack.clone();
        let show_err = Rc::clone(&show_error);
        review_back_btn.connect_clicked(move |_| {
            show_err("");
            stack.set_visible_child_name("compose");
        });
    }

    // Wire header Info `(i)` button to toggle Safety & Privacy Explainer anytime
    {
        let stack = main_stack.clone();
        let show_err = Rc::clone(&show_error);
        info_btn.connect_clicked(move |_| {
            show_err("");
            if stack.visible_child_name().as_deref() == Some("explainer") {
                stack.set_visible_child_name("compose");
            } else {
                stack.set_visible_child_name("explainer");
            }
        });
    }

    // Refresh compose banners when returning from explainer
    {
        let refresh_c = Rc::clone(&refresh_compose_ui);
        let refresh_p = Rc::clone(&refresh_provider_pill);
        main_stack.connect_visible_child_name_notify(move |st| {
            if st.visible_child_name().as_deref() == Some("compose") {
                refresh_p();
                refresh_c();
            }
        });
    }

    // Initial screen: show Safety Explainer on first click (or when requested), otherwise Compose.
    let ai_enabled = ctrl.config.borrow().ai.enabled;
    if force_explainer || !ai_enabled {
        main_stack.set_visible_child_name("explainer");
    } else {
        main_stack.set_visible_child_name("compose");
    }

    win.set_content(Some(&outer));
    win.present();
}

fn build_explainer_page(
    win: &adw::Window,
    ctrl: Rc<AppController>,
    main_stack: &gtk4::Stack,
    refresh_pill: Rc<dyn Fn()>,
    on_settings_changed: Rc<dyn Fn()>,
) -> gtk4::ScrolledWindow {
    let scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .build();
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    body.set_margin_top(20);
    body.set_margin_bottom(22);
    body.set_margin_start(24);
    body.set_margin_end(24);

    let title = gtk4::Label::builder()
        .label("How Filbert Keeps AI Rule Generation Safe & Private")
        .xalign(0.0)
        .wrap(true)
        .build();
    title.add_css_class("title-2");
    body.append(&title);

    let intro = gtk4::Label::builder()
        .label("AI assistance is completely optional and only runs when you explicitly request it. Here is how your files and privacy are protected by construction:")
        .xalign(0.0)
        .wrap(true)
        .build();
    intro.add_css_class("rule-summary");
    body.append(&intro);

    let grp = adw::PreferencesGroup::new();
    for (icon, head, sub) in [
        (
            "network-offline-symbolic",
            "100% Offline Background Daemon",
            "filbert-daemon has zero HTTP, TLS, or keyring code — automated watching never contacts any AI service.",
        ),
        (
            "security-high-symbolic",
            "No File Contents or Real Filenames Sent",
            "Folder suggestions scan structural metadata only: redacted filename shapes (word_####-##-##.pdf), counts, and size/age buckets. Never contents, xattrs, or existing rules.",
        ),
        (
            "document-properties-symbolic",
            "Inspect Exact JSON Before Cloud Calls",
            "Every Gemini or Claude request displays the exact literal JSON payload before anything leaves your PC. Local Ollama and OpenAI-compatible servers stay 100% on 127.0.0.1.",
        ),
        (
            "emblem-ok-symbolic",
            "Safe Guardrails & Disabled by Default",
            "Generated rules always start disabled with local dry-run match counts. Shell scripts, app launches, archive extraction, and overwrites are forbidden. Move to Trash requires explicit review & confirmation.",
        ),
    ] {
        let row = adw::ActionRow::builder()
            .title(head)
            .subtitle(sub)
            .use_markup(false)
            .build();
        let img = gtk4::Image::from_icon_name(icon);
        img.set_valign(gtk4::Align::Center);
        row.add_prefix(&img);
        grp.add(&row);
    }
    body.append(&grp);

    // Quick provider selector right on the explainer
    let prov_grp = adw::PreferencesGroup::builder()
        .title("Choose Your Provider")
        .description("You can change this anytime in Preferences → AI Assistant.")
        .build();

    let providers = [
        AiProviderKind::Ollama,
        AiProviderKind::OpenAiLocal,
        AiProviderKind::Gemini,
        AiProviderKind::Anthropic,
    ];
    let labels = gtk4::StringList::new(&[
        "Ollama (Local — Recommended, 100% Offline)",
        "OpenAI-Compatible Local Server (llama.cpp / LM Studio / Jan)",
        "Google Gemini API (Cloud — Payload Preview Required)",
        "Anthropic Claude API (Cloud — Payload Preview Required)",
    ]);
    let current = ctrl.config.borrow().ai.provider;
    let init_idx = providers.iter().position(|p| *p == current).unwrap_or(0) as u32;
    let prov_row = adw::ComboRow::builder()
        .title("AI Provider")
        .model(&labels)
        .selected(init_idx)
        .build();
    {
        let c = Rc::clone(&ctrl);
        let rp = Rc::clone(&refresh_pill);
        prov_row.connect_selected_notify(move |r| {
            let idx = r.selected() as usize;
            if let Some(&kind) = providers.get(idx) {
                c.config.borrow_mut().ai.provider = kind;
                c.save_config();
                rp();
            }
        });
    }
    prov_grp.add(&prov_row);
    body.append(&prov_grp);

    // Footer buttons
    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let hide_btn = gtk4::Button::with_label("Hide AI Button");
    hide_btn.add_css_class("flat");
    hide_btn.set_tooltip_text(Some(
        "Hides the AI Assist button from the toolbar (re-enable anytime in Preferences)",
    ));
    {
        let c = Rc::clone(&ctrl);
        let w = win.clone();
        let cb = Rc::clone(&on_settings_changed);
        hide_btn.connect_clicked(move |_| {
            {
                let mut cfg = c.config.borrow_mut();
                cfg.ai.hidden = true;
                cfg.ai.enabled = false;
            }
            c.save_config();
            cb();
            w.close();
        });
    }

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);

    let already_enabled = ctrl.config.borrow().ai.enabled;
    let continue_btn = gtk4::Button::with_label(if already_enabled {
        "Back to Assistant"
    } else {
        "Enable & Continue"
    });
    continue_btn.add_css_class("suggested-action");
    {
        let c = Rc::clone(&ctrl);
        let st = main_stack.clone();
        let rp = Rc::clone(&refresh_pill);
        let cb = Rc::clone(&on_settings_changed);
        continue_btn.connect_clicked(move |_| {
            c.config.borrow_mut().ai.enabled = true;
            c.save_config();
            rp();
            cb();
            st.set_visible_child_name("compose");
        });
    }

    footer.append(&hide_btn);
    footer.append(&spacer);
    footer.append(&continue_btn);
    body.append(&footer);

    scroll.set_child(Some(&body));
    scroll
}

fn render_proposals_list(
    dlg_win: &adw::Window,
    parent_win: &adw::ApplicationWindow,
    host: &gtk4::Box,
    proposals: Vec<SanitizedProposal>,
    folder_path: &std::path::Path,
    folder_name: &str,
    on_add_rule: Rc<dyn Fn(Rule)>,
) {
    clear_box(host);

    for prop in proposals {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        card.add_css_class("preview-card");

        // Top line: Rule Name (plain text, use_markup = false — R1) + Match count badge
        let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let name_lbl = gtk4::Label::builder()
            .label(&prop.rule.name)
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .use_markup(false)
            .build();
        name_lbl.add_css_class("heading");
        head.append(&name_lbl);

        let match_badge = gtk4::Label::new(Some(&format!(
            "Matches {} file{} now",
            prop.dry_run_matches,
            if prop.dry_run_matches == 1 { "" } else { "s" }
        )));
        match_badge.add_css_class("count-badge");
        if prop.dry_run_matches > 0 {
            match_badge.add_css_class("badge-match");
        }
        match_badge.set_valign(gtk4::Align::Center);
        head.append(&match_badge);
        card.append(&head);

        if !prop.rationale.is_empty() {
            let rat_lbl = gtk4::Label::builder()
                .label(&prop.rationale)
                .xalign(0.0)
                .wrap(true)
                .use_markup(false)
                .build();
            rat_lbl.add_css_class("rule-summary");
            card.append(&rat_lbl);
        }

        // Conditions & Actions summary (plain text)
        let cond_summary = summarize_conditions(&prop.rule);
        let act_summary = prop
            .rule
            .actions
            .iter()
            .map(|a| a.summary())
            .collect::<Vec<_>>()
            .join("  •  ");
        let detail_lbl = gtk4::Label::builder()
            .label(format!("If {cond_summary}\nThen: {act_summary}"))
            .xalign(0.0)
            .wrap(true)
            .use_markup(false)
            .build();
        detail_lbl.add_css_class("monospace-dim");
        card.append(&detail_lbl);

        // Safety & provenance badges
        let badges = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .row_spacing(4)
            .column_spacing(6)
            .build();
        let dis_pill = gtk4::Label::new(Some("Disabled by default • Review before enabling"));
        dis_pill.add_css_class("count-badge");
        dis_pill.add_css_class("badge-accent");
        badges.insert(&dis_pill, -1);

        if prop.requires_trash_confirmation {
            let trash_pill = gtk4::Label::new(Some("Move to Trash — Review & Confirm Required"));
            trash_pill.add_css_class("count-badge");
            trash_pill.add_css_class("badge-amber");
            badges.insert(&trash_pill, -1);
        }
        for note in &prop.safety_notes {
            let n_pill = gtk4::Label::builder()
                .label(note)
                .use_markup(false)
                .build();
            n_pill.add_css_class("count-badge");
            n_pill.add_css_class("badge-amber");
            badges.insert(&n_pill, -1);
        }
        card.append(&badges);

        // Action buttons
        let btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);

        let edit_btn = gtk4::Button::with_label("Edit in Rule Editor…");
        let add_btn = gtk4::Button::with_label(if prop.requires_trash_confirmation {
            "Review & Add (Disabled)…"
        } else {
            "Add (Disabled)"
        });
        add_btn.add_css_class("suggested-action");

        {
            let pwin = parent_win.clone();
            let rule_clone = prop.rule.clone();
            let fpath = folder_path.to_path_buf();
            let fname = folder_name.to_string();
            let on_add = Rc::clone(&on_add_rule);
            let add_btn_ref = add_btn.clone();
            edit_btn.connect_clicked(move |_| {
                let on_add2 = Rc::clone(&on_add);
                let add_btn_ref2 = add_btn_ref.clone();
                open_rule_editor(
                    &pwin,
                    rule_clone.clone(),
                    fpath.clone(),
                    fname.clone(),
                    true,
                    move |saved| {
                        on_add2(saved);
                        add_btn_ref2.set_label("Added");
                        add_btn_ref2.set_sensitive(false);
                    },
                );
            });
        }

        {
            let dw = dlg_win.clone();
            let rule_clone = prop.rule.clone();
            let needs_trash_confirm = prop.requires_trash_confirmation;
            let dry_hits = prop.dry_run_matches;
            let cond_txt = cond_summary.clone();
            let on_add = Rc::clone(&on_add_rule);
            add_btn.connect_clicked(move |btn| {
                if needs_trash_confirm {
                    let confirm = adw::MessageDialog::new(
                        Some(&dw),
                        Some("Confirm Move to Trash Rule"),
                        Some(&format!(
                            "Rule \"{}\" will move matching files to Trash once enabled.\n\n\
                             Conditions: {}\n\
                             Current dry-run matches in this folder: {} file(s).\n\n\
                             The rule will be added DISABLED so you can inspect or edit it before turning it on.",
                            rule_clone.name, cond_txt, dry_hits
                        )),
                    );
                    confirm.add_response("cancel", "Cancel");
                    confirm.add_response("confirm", "Confirm & Add (Disabled)");
                    confirm.set_response_appearance(
                        "confirm",
                        adw::ResponseAppearance::Destructive,
                    );
                    confirm.set_default_response(Some("cancel"));
                    let on_add2 = Rc::clone(&on_add);
                    let r2 = rule_clone.clone();
                    let btn2 = btn.clone();
                    confirm.connect_response(None, move |_, resp| {
                        if resp == "confirm" {
                            on_add2(r2.clone());
                            btn2.set_label("Added (Disabled)");
                            btn2.set_sensitive(false);
                        }
                    });
                    confirm.present();
                } else {
                    on_add(rule_clone.clone());
                    btn.set_label("Added (Disabled)");
                    btn.set_sensitive(false);
                }
            });
        }

        btns.append(&spacer);
        btns.append(&edit_btn);
        btns.append(&add_btn);
        card.append(&btns);
        host.append(&card);
    }
}

fn summarize_conditions(rule: &Rule) -> String {
    let parts: Vec<String> = rule
        .root_group
        .items
        .iter()
        .map(|node| match node {
            ConditionNode::Leaf(c) => {
                if c.operator.needs_value() {
                    let unit = if c.target.is_size() {
                        format!(" {}", c.size_unit.label())
                    } else if c.target.is_date()
                        && matches!(
                            c.operator,
                            filbert_core::Operator::OlderThan
                                | filbert_core::Operator::NewerThan
                                | filbert_core::Operator::InTheLast
                        )
                    {
                        format!(" {}", c.time_unit.label())
                    } else {
                        String::new()
                    };
                    format!("{} {} \"{}\"{}", c.target.label(), c.operator.label(), c.value, unit)
                } else {
                    format!("{} {}", c.target.label(), c.operator.label())
                }
            }
            ConditionNode::Group(g) => format!("({} of {} items)", g.mode.label(), g.items.len()),
        })
        .collect();
    format!("{} of: {}", rule.root_group.mode.label(), parts.join(", "))
}

fn format_summary_preview(s: &FolderSummary) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Folder: {}  |  Entries scanned: {}{}  |  0 file contents  |  0 real filenames",
        s.folder_label,
        s.total_entries_scanned,
        if s.truncated { " (capped at 500)" } else { "" }
    ));
    if !s.counts_by_kind.is_empty() {
        let kinds: Vec<String> = s
            .counts_by_kind
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect();
        lines.push(format!("Kinds: {}", kinds.join(", ")));
    }
    if !s.counts_by_extension.is_empty() {
        let exts: Vec<String> = s
            .counts_by_extension
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect();
        lines.push(format!("Extensions: {}", exts.join(", ")));
    }
    if !s.counts_by_age_bucket.is_empty() {
        let ages: Vec<String> = s
            .counts_by_age_bucket
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect();
        lines.push(format!("Ages: {}", ages.join(", ")));
    }
    if !s.top_filename_shapes.is_empty() {
        lines.push("Redacted filename shapes (top 25):".into());
        for sc in &s.top_filename_shapes {
            lines.push(format!("  {} × {}", sc.count, sc.shape));
        }
    }
    lines.join("\n")
}

fn clear_box(b: &gtk4::Box) {
    while let Some(child) = b.first_child() {
        b.remove(&child);
    }
}
