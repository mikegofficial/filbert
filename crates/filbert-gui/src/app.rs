use crate::ai_client::{
    list_anthropic_models, list_local_models, test_cloud_key, ANTHROPIC_PRESET_MODELS,
    GEMINI_PRESET_MODELS, OLLAMA_SUGGESTED_MODELS,
};
use crate::ai_dialog::{open_ai_assist_dialog, AiDialogCallbacks};
use crate::rule_editor::open_rule_editor;
use crate::secrets::{
    clear_api_key, is_anthropic_covered_model, load_api_key, save_api_key, validate_cloud_model_id,
    validate_loopback_url,
};
use crate::state::AppController;
use jiff::tz::TimeZone;
use filbert_core::appsweep::AppSweepScanResult;
use filbert_core::config::{
    abbreviate_path, builtin_templates, AiProviderKind, FolderWatch, Rule, RuleOrigin,
};
use filbert_core::metadata::format_bytes;
use filbert_core::store::ActivityStatus;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ActiveView {
    Folder(String),
    Trash,
    AppSweep,
    Activity,
}

struct UiContext {
    win: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    ctrl: Rc<AppController>,
    active_view: RefCell<ActiveView>,
    sidebar_folders_box: gtk4::ListBox,
    nav_trash_btn: gtk4::Button,
    nav_sweep_btn: gtk4::Button,
    nav_activity_btn: gtk4::Button,
    content_host: gtk4::Box,
    status_pill: gtk4::Button,
    pause_btn: gtk4::Button,
    rule_search_query: RefCell<String>,
    activity_search_query: RefCell<String>,
    activity_status_filter: RefCell<Option<ActivityStatus>>,
    last_app_sweep: RefCell<Option<AppSweepScanResult>>,
    selected_sweep_paths: RefCell<HashSet<PathBuf>>,
    pathbar_host: gtk4::Box,
}

impl UiContext {
    fn toast(&self, msg: &str) {
        self.toast_overlay.add_toast(adw::Toast::new(msg));
    }
}

pub fn build_main_window(app: &adw::Application) {
    let ctrl = Rc::new(AppController::new());

    let win = adw::ApplicationWindow::builder()
        .application(app)
        .title("Filbert")
        .default_width(1140)
        .default_height(740)
        .build();

    let toast_overlay = adw::ToastOverlay::new();
    let split = adw::NavigationSplitView::new();
    split.set_min_sidebar_width(240.0);
    split.set_max_sidebar_width(300.0);

    // ===== SIDEBAR =====
    let sidebar_toolbar = adw::ToolbarView::new();
    let sb_header = adw::HeaderBar::new();
    let brand_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_bytes = glib::Bytes::from_static(include_bytes!(
        "../../../data/icons/hicolor/128x128/apps/io.github.mikegofficial.Filbert.png"
    ));
    let brand_icon = match gtk4::gdk::Texture::from_bytes(&icon_bytes) {
        Ok(tex) => gtk4::Image::from_paintable(Some(&tex)),
        Err(_) => gtk4::Image::from_icon_name("io.github.mikegofficial.Filbert"),
    };
    brand_icon.set_pixel_size(22);
    let brand_lbl = gtk4::Label::new(Some("Filbert"));
    brand_lbl.add_css_class("filbert-brand");
    brand_box.append(&brand_icon);
    brand_box.append(&brand_lbl);
    sb_header.set_title_widget(Some(&brand_box));

    let add_folder_btn = gtk4::Button::from_icon_name("folder-new-symbolic");
    add_folder_btn.set_tooltip_text(Some("Watch a new folder (Ctrl+O)"));
    sb_header.pack_end(&add_folder_btn);
    sidebar_toolbar.add_top_bar(&sb_header);

    let sb_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .build();
    let sb_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    sb_box.set_margin_start(8);
    sb_box.set_margin_end(8);
    sb_box.set_margin_bottom(12);

    let watched_lbl = gtk4::Label::builder()
        .label("Watched Folders")
        .xalign(0.0)
        .build();
    watched_lbl.add_css_class("sidebar-section-label");
    sb_box.append(&watched_lbl);

    let sidebar_folders_box = gtk4::ListBox::new();
    sidebar_folders_box.add_css_class("navigation-sidebar");
    sidebar_folders_box.set_selection_mode(gtk4::SelectionMode::None);
    sb_box.append(&sidebar_folders_box);

    let sys_lbl = gtk4::Label::builder().label("System").xalign(0.0).build();
    sys_lbl.add_css_class("sidebar-section-label");
    sb_box.append(&sys_lbl);

    let sys_list = gtk4::ListBox::new();
    sys_list.add_css_class("navigation-sidebar");
    sys_list.set_selection_mode(gtk4::SelectionMode::None);

    let nav_trash_btn = make_sidebar_nav_button("user-trash-symbolic", "Trash");
    let nav_sweep_btn = make_sidebar_nav_button("edit-clear-all-symbolic", "App Sweep");
    let nav_activity_btn = make_sidebar_nav_button("document-open-recent-symbolic", "Activity Log");
    sys_list.append(&nav_trash_btn);
    sys_list.append(&nav_sweep_btn);
    sys_list.append(&nav_activity_btn);
    sb_box.append(&sys_list);

    sb_scroll.set_child(Some(&sb_box));
    sidebar_toolbar.set_content(Some(&sb_scroll));

    let sidebar_page = adw::NavigationPage::builder()
        .title("Filbert")
        .child(&sidebar_toolbar)
        .build();

    // ===== CONTENT =====
    let content_toolbar = adw::ToolbarView::new();
    let content_header = adw::HeaderBar::new();
    let pathbar_host = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    pathbar_host.add_css_class("nautilus-pathbar");
    pathbar_host.set_valign(gtk4::Align::Center);
    content_header.set_title_widget(Some(&pathbar_host));

    let status_pill = gtk4::Button::with_label("● Checking…");
    status_pill.add_css_class("flat");
    status_pill.add_css_class("status-pill");
    status_pill.add_css_class("status-pill-offline");
    status_pill.set_tooltip_text(Some("Background watcher status — click to start/toggle"));
    content_header.pack_start(&status_pill);

    let pause_btn = gtk4::Button::from_icon_name("media-playback-pause-symbolic");
    pause_btn.set_tooltip_text(Some("Pause / Resume watching"));
    let run_now_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
    run_now_btn.set_tooltip_text(Some("Run rules now (Ctrl+R)"));

    let menu_model = gtk4::gio::Menu::new();
    menu_model.append(Some("Import Rules…"), Some("win.import-rules"));
    menu_model.append(Some("Export Folder Rules…"), Some("win.export-rules"));
    menu_model.append(Some("Preferences"), Some("win.preferences"));
    menu_model.append(Some("About Filbert"), Some("win.about"));
    let menu_btn = gtk4::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&menu_model)
        .build();

    content_header.pack_end(&menu_btn);
    content_header.pack_end(&run_now_btn);
    content_header.pack_end(&pause_btn);
    content_toolbar.add_top_bar(&content_header);

    let content_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .build();
    let content_clamp = adw::Clamp::builder()
        .maximum_size(940)
        .tightening_threshold(700)
        .build();
    let content_host = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    content_host.set_margin_top(20);
    content_host.set_margin_bottom(28);
    content_host.set_margin_start(20);
    content_host.set_margin_end(20);
    content_clamp.set_child(Some(&content_host));
    content_scroll.set_child(Some(&content_clamp));
    content_toolbar.set_content(Some(&content_scroll));

    let content_page = adw::NavigationPage::builder()
        .title("Rules")
        .child(&content_toolbar)
        .build();

    split.set_sidebar(Some(&sidebar_page));
    split.set_content(Some(&content_page));
    toast_overlay.set_child(Some(&split));
    win.set_content(Some(&toast_overlay));

    let initial_view = ctrl
        .config
        .borrow()
        .folders
        .first()
        .map(|f| ActiveView::Folder(f.id.clone()))
        .unwrap_or(ActiveView::Trash);

    let ctx = Rc::new(UiContext {
        win: win.clone(),
        toast_overlay,
        ctrl,
        active_view: RefCell::new(initial_view),
        sidebar_folders_box: sidebar_folders_box.clone(),
        nav_trash_btn: nav_trash_btn.clone(),
        nav_sweep_btn: nav_sweep_btn.clone(),
        nav_activity_btn: nav_activity_btn.clone(),
        content_host,
        status_pill: status_pill.clone(),
        pause_btn: pause_btn.clone(),
        rule_search_query: RefCell::new(String::new()),
        activity_search_query: RefCell::new(String::new()),
        activity_status_filter: RefCell::new(None),
        last_app_sweep: RefCell::new(None),
        selected_sweep_paths: RefCell::new(HashSet::new()),
        pathbar_host,
    });

    // Drag-and-drop folders onto the sidebar to add them as watched folders!
    {
        let drop_target = gtk4::DropTarget::new(
            gtk4::gio::File::static_type(),
            gtk4::gdk::DragAction::COPY,
        );
        let ctx_c = Rc::clone(&ctx);
        let sb_c = sidebar_folders_box.clone();
        drop_target.connect_enter(move |_, _, _| {
            sb_c.add_css_class("drop-highlight");
            gtk4::gdk::DragAction::COPY
        });
        let sb_leave = sidebar_folders_box.clone();
        drop_target.connect_leave(move |_| {
            sb_leave.remove_css_class("drop-highlight");
        });
        let sb_drop = sidebar_folders_box;
        drop_target.connect_drop(move |_, value, _, _| {
            sb_drop.remove_css_class("drop-highlight");
            if let Ok(file) = value.get::<gtk4::gio::File>() {
                if let Some(path) = file.path() {
                    if path.is_dir() {
                        add_watched_folder(&ctx_c, path);
                        return true;
                    }
                }
            }
            false
        });
        sb_box.add_controller(drop_target);
    }

    // Wire sidebar buttons
    {
        let ctx_c = Rc::clone(&ctx);
        add_folder_btn.connect_clicked(move |_| prompt_add_folder(&ctx_c));
    }
    {
        let ctx_c = Rc::clone(&ctx);
        nav_trash_btn.connect_clicked(move |_| {
            *ctx_c.active_view.borrow_mut() = ActiveView::Trash;
            render_all(&ctx_c);
        });
    }
    {
        let ctx_c = Rc::clone(&ctx);
        nav_sweep_btn.connect_clicked(move |_| {
            *ctx_c.active_view.borrow_mut() = ActiveView::AppSweep;
            render_all(&ctx_c);
        });
    }
    {
        let ctx_c = Rc::clone(&ctx);
        nav_activity_btn.connect_clicked(move |_| {
            *ctx_c.active_view.borrow_mut() = ActiveView::Activity;
            render_all(&ctx_c);
        });
    }

    // Wire header actions
    {
        let ctx_c = Rc::clone(&ctx);
        status_pill.connect_clicked(move |_| {
            if ctx_c.ctrl.daemon_status().is_none() {
                match ctx_c.ctrl.start_daemon() {
                    Ok(()) => ctx_c.toast("Started Filbert background watcher."),
                    Err(e) => ctx_c.toast(&e),
                }
                refresh_daemon_pill(&ctx_c);
            } else {
                let paused = ctx_c.ctrl.config.borrow().settings.paused;
                ctx_c.ctrl.set_paused(!paused);
                refresh_daemon_pill(&ctx_c);
                ctx_c.toast(if !paused {
                    "Paused background watching."
                } else {
                    "Resumed background watching."
                });
            }
        });
    }
    {
        let ctx_c = Rc::clone(&ctx);
        pause_btn.connect_clicked(move |_| {
            let next = !ctx_c.ctrl.config.borrow().settings.paused;
            ctx_c.ctrl.set_paused(next);
            refresh_daemon_pill(&ctx_c);
            ctx_c.toast(if next {
                "Filbert paused."
            } else {
                "Filbert resumed."
            });
        });
    }
    {
        let ctx_c = Rc::clone(&ctx);
        run_now_btn.connect_clicked(move |_| trigger_run_now(&ctx_c, None));
    }

    // Window actions (menu & keyboard shortcuts)
    install_window_actions(&ctx);
    app.set_accels_for_action("win.add-folder", &["<Primary>o"]);
    app.set_accels_for_action("win.run-now", &["<Primary>r"]);
    app.set_accels_for_action("win.preferences", &["<Primary>comma"]);
    app.set_accels_for_action("win.new-rule", &["<Primary>n"]);

    render_all(&ctx);
    refresh_daemon_pill(&ctx);

    // Lightweight periodic daemon status refresh every 3s.
    let ctx_timer = Rc::clone(&ctx);
    glib::timeout_add_seconds_local(3, move || {
        if !ctx_timer.win.is_visible() {
            return glib::ControlFlow::Continue;
        }
        refresh_daemon_pill(&ctx_timer);
        glib::ControlFlow::Continue
    });

    win.present();
}

fn install_window_actions(ctx: &Rc<UiContext>) {
    let win = &ctx.win;

    let act_prefs = gtk4::gio::SimpleAction::new("preferences", None);
    {
        let c = Rc::clone(ctx);
        act_prefs.connect_activate(move |_, _| open_preferences_dialog(&c));
    }
    win.add_action(&act_prefs);

    let act_about = gtk4::gio::SimpleAction::new("about", None);
    {
        let w = win.clone();
        act_about.connect_activate(move |_, _| {
            let about = adw::AboutWindow::builder()
                .transient_for(&w)
                .application_name("Filbert")
                .application_icon("io.github.mikegofficial.Filbert")
                .version(env!("CARGO_PKG_VERSION"))
                .developer_name("Michael W. Gnagy")
                .license_type(gtk4::License::MitX11)
                .website("https://github.com/mikegofficial/filbert")
                .issue_url("https://github.com/mikegofficial/filbert/issues")
                .comments("Fast native Fedora/Linux (Wayland / GTK4 / Libadwaita) automated file organizer inspired by Noodlesoft Hazel.")
                .build();
            about.present();
        });
    }
    win.add_action(&act_about);

    let act_add_folder = gtk4::gio::SimpleAction::new("add-folder", None);
    {
        let c = Rc::clone(ctx);
        act_add_folder.connect_activate(move |_, _| prompt_add_folder(&c));
    }
    win.add_action(&act_add_folder);

    let act_run = gtk4::gio::SimpleAction::new("run-now", None);
    {
        let c = Rc::clone(ctx);
        act_run.connect_activate(move |_, _| trigger_run_now(&c, None));
    }
    win.add_action(&act_run);

    let act_new_rule = gtk4::gio::SimpleAction::new("new-rule", None);
    {
        let c = Rc::clone(ctx);
        act_new_rule.connect_activate(move |_, _| {
            let folder_id = match c.active_view.borrow().clone() {
                ActiveView::Folder(id) => Some(id),
                _ => c.ctrl.config.borrow().folders.first().map(|f| f.id.clone()),
            };
            if let Some(id) = folder_id {
                open_new_rule_for_folder(&c, &id);
            }
        });
    }
    win.add_action(&act_new_rule);

    let act_export = gtk4::gio::SimpleAction::new("export-rules", None);
    {
        let c = Rc::clone(ctx);
        act_export.connect_activate(move |_, _| export_active_folder_rules(&c));
    }
    win.add_action(&act_export);

    let act_import = gtk4::gio::SimpleAction::new("import-rules", None);
    {
        let c = Rc::clone(ctx);
        act_import.connect_activate(move |_, _| import_rules_into_active_folder(&c));
    }
    win.add_action(&act_import);
}

fn make_sidebar_nav_button(icon_name: &str, label: &str) -> gtk4::Button {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let icon = gtk4::Image::from_icon_name(icon_name);
    let lbl = gtk4::Label::builder()
        .label(label)
        .xalign(0.0)
        .hexpand(true)
        .build();
    row.append(&icon);
    row.append(&lbl);
    let btn = gtk4::Button::builder().child(&row).build();
    btn.add_css_class("flat");
    btn.add_css_class("nav-row");
    btn
}

fn folder_symbolic_icon(name: &str, enabled: bool) -> &'static str {
    if !enabled {
        return "action-unavailable-symbolic";
    }
    match name.to_lowercase().as_str() {
        "downloads" => "folder-download-symbolic",
        "desktop" => "user-desktop-symbolic",
        "documents" => "folder-documents-symbolic",
        "pictures" | "photos" => "folder-pictures-symbolic",
        "videos" | "movies" => "folder-videos-symbolic",
        "music" => "folder-music-symbolic",
        _ => "folder-symbolic",
    }
}

fn set_pathbar_title(ctx: &UiContext, icon_name: &str, title: &str) {
    clear_box(&ctx.pathbar_host);
    let icon = gtk4::Image::from_icon_name(icon_name);
    icon.set_pixel_size(15);
    let lbl = gtk4::Label::new(Some(title));
    lbl.add_css_class("nautilus-path-current");
    ctx.pathbar_host.append(&icon);
    ctx.pathbar_host.append(&lbl);
}

fn set_pathbar_folder(ctx: &UiContext, folder: &FolderWatch) {
    clear_box(&ctx.pathbar_host);
    let icon = gtk4::Image::from_icon_name(folder_symbolic_icon(&folder.name, folder.enabled));
    icon.set_pixel_size(15);
    ctx.pathbar_host.append(&icon);

    let display = abbreviate_path(&folder.path);
    let raw_parts: Vec<&str> = display.split('/').filter(|s| !s.is_empty()).collect();
    if raw_parts.is_empty() {
        let lbl = gtk4::Label::new(Some(&folder.name));
        lbl.add_css_class("nautilus-path-current");
        ctx.pathbar_host.append(&lbl);
        return;
    }

    // Show at most the last 3 segments (like Nautilus breadcrumb bar).
    let start = raw_parts.len().saturating_sub(3);
    for (i, part) in raw_parts[start..].iter().enumerate() {
        if i > 0 {
            let sep = gtk4::Label::new(Some("/"));
            sep.add_css_class("nautilus-path-sep");
            ctx.pathbar_host.append(&sep);
        }
        let label_text = if *part == "~" { "Home" } else { *part };
        let seg = gtk4::Label::new(Some(label_text));
        if i + 1 == raw_parts[start..].len() {
            seg.add_css_class("nautilus-path-current");
        } else {
            seg.add_css_class("nautilus-path-seg");
        }
        ctx.pathbar_host.append(&seg);
    }
}

fn refresh_daemon_pill(ctx: &Rc<UiContext>) {
    let pill = &ctx.status_pill;
    pill.remove_css_class("status-pill-active");
    pill.remove_css_class("status-pill-paused");
    pill.remove_css_class("status-pill-offline");

    match ctx.ctrl.daemon_status() {
        Some(status) if status.paused => {
            pill.set_label("● Paused");
            pill.add_css_class("status-pill-paused");
            ctx.pause_btn.set_icon_name("media-playback-start-symbolic");
            ctx.pause_btn.set_tooltip_text(Some("Resume watching"));
        }
        Some(status) => {
            pill.set_label(&format!("● Watching ({})", status.watched_folders));
            pill.add_css_class("status-pill-active");
            ctx.pause_btn.set_icon_name("media-playback-pause-symbolic");
            ctx.pause_btn.set_tooltip_text(Some("Pause watching"));
        }
        None => {
            pill.set_label("○ Watcher Offline — Start");
            pill.add_css_class("status-pill-offline");
        }
    }
}

fn render_all(ctx: &Rc<UiContext>) {
    render_sidebar_folders(ctx);
    let view = ctx.active_view.borrow().clone();
    match view {
        ActiveView::Folder(id) => render_folder_view(ctx, &id),
        ActiveView::Trash => render_trash_view(ctx),
        ActiveView::AppSweep => render_app_sweep_view(ctx),
        ActiveView::Activity => render_activity_view(ctx),
    }
}

fn render_sidebar_folders(ctx: &Rc<UiContext>) {
    while let Some(child) = ctx.sidebar_folders_box.first_child() {
        ctx.sidebar_folders_box.remove(&child);
    }

    let folders = ctx.ctrl.config.borrow().folders.clone();
    let active = ctx.active_view.borrow().clone();

    // Update active state on system sidebar rows (Nautilus neutral pill highlight).
    for (btn, target) in [
        (&ctx.nav_trash_btn, ActiveView::Trash),
        (&ctx.nav_sweep_btn, ActiveView::AppSweep),
        (&ctx.nav_activity_btn, ActiveView::Activity),
    ] {
        if active == target {
            btn.add_css_class("nav-row-active");
        } else {
            btn.remove_css_class("nav-row-active");
        }
    }

    if folders.is_empty() {
        let lbl = gtk4::Label::builder()
            .label("Drop a folder here\nor click + above")
            .justify(gtk4::Justification::Center)
            .margin_top(12)
            .margin_bottom(12)
            .build();
        lbl.add_css_class("dim-label");
        lbl.add_css_class("caption");
        ctx.sidebar_folders_box.append(&lbl);
        return;
    }

    for folder in folders {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let icon = gtk4::Image::from_icon_name(folder_symbolic_icon(&folder.name, folder.enabled));
        let name = gtk4::Label::builder()
            .label(&folder.name)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        let active_cnt = folder.rules.iter().filter(|r| r.enabled).count();
        let badge = gtk4::Label::new(Some(&format!("{active_cnt}/{}", folder.rules.len())));
        badge.add_css_class("count-badge");
        row.append(&icon);
        row.append(&name);
        row.append(&badge);

        let btn = gtk4::Button::builder().child(&row).build();
        btn.add_css_class("flat");
        btn.add_css_class("nav-row");
        if active == ActiveView::Folder(folder.id.clone()) {
            btn.add_css_class("nav-row-active");
        }
        let c = Rc::clone(ctx);
        let fid = folder.id.clone();
        btn.connect_clicked(move |_| {
            *c.active_view.borrow_mut() = ActiveView::Folder(fid.clone());
            render_all(&c);
        });
        ctx.sidebar_folders_box.append(&btn);
    }
}

fn render_folder_view(ctx: &Rc<UiContext>, folder_id: &str) {
    clear_box(&ctx.content_host);
    ctx.ctrl.reload_state();

    let folder_opt = ctx
        .ctrl
        .config
        .borrow()
        .folders
        .iter()
        .find(|f| f.id == folder_id)
        .cloned();
    let Some(folder) = folder_opt else {
        set_pathbar_title(ctx, "folder-symbolic", "Filbert");
        let empty = adw::StatusPage::builder()
            .icon_name("folder-symbolic")
            .title("No Watched Folders")
            .description("Click + in the sidebar or drag any folder in from Files to start automating.")
            .build();
        let btn = gtk4::Button::with_label("Watch a Folder…");
        btn.add_css_class("suggested-action");
        btn.add_css_class("pill");
        let c = Rc::clone(ctx);
        btn.connect_clicked(move |_| prompt_add_folder(&c));
        empty.set_child(Some(&btn));
        ctx.content_host.append(&empty);
        return;
    };

    set_pathbar_folder(ctx, &folder);

    // Folder header card
    let folder_group = adw::PreferencesGroup::new();
    let header_row = adw::ActionRow::builder()
        .title(&folder.name)
        .subtitle(abbreviate_path(&folder.path))
        .use_markup(false)
        .build();
    header_row.add_prefix(&gtk4::Image::from_icon_name(folder_symbolic_icon(
        &folder.name,
        folder.enabled,
    )));

    let sw = gtk4::Switch::builder()
        .active(folder.enabled)
        .valign(gtk4::Align::Center)
        .build();
    {
        let c = Rc::clone(ctx);
        let fid = folder.id.clone();
        sw.connect_state_set(move |_, active| {
            if let Some(f) = c
                .ctrl
                .config
                .borrow_mut()
                .folders
                .iter_mut()
                .find(|f| f.id == fid)
            {
                f.enabled = active;
            }
            c.ctrl.save_config();
            render_sidebar_folders(&c);
            refresh_daemon_pill(&c);
            glib::Propagation::Proceed
        });
    }

    let preview_btn = gtk4::Button::from_icon_name("view-reveal-symbolic");
    preview_btn.set_tooltip_text(Some("Preview (dry-run) all rules on this folder"));
    preview_btn.set_valign(gtk4::Align::Center);
    preview_btn.add_css_class("flat");
    {
        let c = Rc::clone(ctx);
        let fid = folder.id.clone();
        preview_btn.connect_clicked(move |_| open_folder_preview_dialog(&c, &fid));
    }

    let run_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
    run_btn.set_tooltip_text(Some("Run rules on this folder now"));
    run_btn.set_valign(gtk4::Align::Center);
    run_btn.add_css_class("flat");
    {
        let c = Rc::clone(ctx);
        let fid = folder.id.clone();
        run_btn.connect_clicked(move |_| trigger_run_now(&c, Some(&fid)));
    }

    let open_btn = gtk4::Button::from_icon_name("folder-open-symbolic");
    open_btn.set_tooltip_text(Some("Open folder in Files"));
    open_btn.set_valign(gtk4::Align::Center);
    open_btn.add_css_class("flat");
    {
        let p = folder.path.clone();
        open_btn.connect_clicked(move |_| {
            let mut cmd = std::process::Command::new("xdg-open");
            cmd.arg(&p);
            let _ = filbert_core::metadata::spawn_and_reap(cmd);
        });
    }

    let remove_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
    remove_btn.set_tooltip_text(Some("Stop watching this folder"));
    remove_btn.set_valign(gtk4::Align::Center);
    remove_btn.add_css_class("flat");
    {
        let c = Rc::clone(ctx);
        let fid = folder.id.clone();
        let fname = folder.name.clone();
        remove_btn.connect_clicked(move |_| {
            let dlg = adw::MessageDialog::builder()
                .transient_for(&c.win)
                .heading(format!("Stop watching \"{fname}\"?"))
                .body("Your files on disk will not be deleted. Only this folder's Filbert rules will be removed.")
                .build();
            dlg.add_response("cancel", "Cancel");
            dlg.add_response("remove", "Remove");
            dlg.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
            let c2 = Rc::clone(&c);
            let fid2 = fid.clone();
            dlg.connect_response(None, move |_, resp| {
                if resp == "remove" {
                    c2.ctrl.config.borrow_mut().folders.retain(|f| f.id != fid2);
                    c2.ctrl.save_config();
                    let next = c2
                        .ctrl
                        .config
                        .borrow()
                        .folders
                        .first()
                        .map(|f| ActiveView::Folder(f.id.clone()))
                        .unwrap_or(ActiveView::Trash);
                    *c2.active_view.borrow_mut() = next;
                    render_all(&c2);
                    refresh_daemon_pill(&c2);
                }
            });
            dlg.present();
        });
    }

    header_row.add_suffix(&preview_btn);
    header_row.add_suffix(&run_btn);
    header_row.add_suffix(&open_btn);
    header_row.add_suffix(&remove_btn);
    header_row.add_suffix(&sw);
    folder_group.add(&header_row);
    ctx.content_host.append(&folder_group);

    // Rules toolbar (Search + Add Rule + From Template)
    let tools = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let search = gtk4::SearchEntry::builder()
        .placeholder_text("Filter rules…")
        .hexpand(true)
        .text(&*ctx.rule_search_query.borrow())
        .build();
    let tpl_btn = gtk4::MenuButton::builder().label("From Template").build();
    let tpl_pop = gtk4::Popover::new();
    let tpl_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    tpl_box.set_margin_top(6);
    tpl_box.set_margin_bottom(6);
    tpl_box.set_margin_start(6);
    tpl_box.set_margin_end(6);
    for tpl in builtin_templates() {
        let b = gtk4::Button::with_label(tpl.name);
        b.add_css_class("flat");
        b.set_tooltip_text(Some(tpl.summary));
        if let Some(l) = b.child().and_then(|w| w.downcast::<gtk4::Label>().ok()) {
            l.set_xalign(0.0);
        }
        let c = Rc::clone(ctx);
        let fid = folder.id.clone();
        let pop = tpl_pop.clone();
        let builder_fn = tpl.build;
        b.connect_clicked(move |_| {
            pop.popdown();
            let rule = builder_fn();
            if let Some(f) = c
                .ctrl
                .config
                .borrow_mut()
                .folders
                .iter_mut()
                .find(|f| f.id == fid)
            {
                f.rules.push(rule);
            }
            c.ctrl.save_config();
            render_all(&c);
            c.toast("Added rule from template.");
        });
        tpl_box.append(&b);
    }
    tpl_pop.set_child(Some(&tpl_box));
    tpl_btn.set_popover(Some(&tpl_pop));

    let add_rule_btn = gtk4::Button::with_label("+ Add Rule");
    add_rule_btn.add_css_class("suggested-action");
    {
        let c = Rc::clone(ctx);
        let fid = folder.id.clone();
        add_rule_btn.connect_clicked(move |_| open_new_rule_for_folder(&c, &fid));
    }

    tools.append(&search);

    // Optional AI Assist button (hidden if user toggled Preferences → Hide AI Assistant button)
    let ai_hidden = ctx.ctrl.config.borrow().ai.hidden;
    if !ai_hidden {
        let ai_btn = gtk4::Button::new();
        let ai_btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let ai_icon = gtk4::Image::from_icon_name("starred-symbolic");
        ai_icon.set_pixel_size(14);
        ai_btn_box.append(&ai_icon);
        ai_btn_box.append(&gtk4::Label::new(Some("AI Assist…")));
        ai_btn.set_child(Some(&ai_btn_box));
        ai_btn.set_tooltip_text(Some(
            "Generate rules in plain English or get privacy-redacted folder suggestions",
        ));
        {
            let c = Rc::clone(ctx);
            let fid = folder.id.clone();
            let fpath = folder.path.clone();
            let fname = folder.name.clone();
            ai_btn.connect_clicked(move |_| {
                open_ai_assist_for_folder(&c, &fid, fpath.clone(), fname.clone(), false);
            });
        }
        tools.append(&ai_btn);
    }

    tools.append(&tpl_btn);
    tools.append(&add_rule_btn);
    ctx.content_host.append(&tools);

    // Rules list container (kept separate from SearchEntry so typing never loses focus)
    let rules_list_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    ctx.content_host.append(&rules_list_host);

    let populate_rules = {
        let c_host = rules_list_host.clone();
        let ctx_owned = Rc::clone(ctx);
        let folder = folder.clone();
        Rc::new(move || {
            let ctx = &ctx_owned;
            clear_box(&c_host);
            let rules_group = adw::PreferencesGroup::builder()
                .title("Rules")
                .description("Evaluated top to bottom — first match stops unless \"Continue matching\" is set")
                .build();
            c_host.append(&rules_group);

            let query = ctx.rule_search_query.borrow().to_lowercase();
            let match_counts = ctx.ctrl.state.borrow().rule_match_counts.clone();
            let rules_len = folder.rules.len();
            let mut visible_count = 0usize;

            for (idx, rule) in folder.rules.iter().enumerate() {
                if !query.is_empty() && !rule.name.to_lowercase().contains(&query) {
                    continue;
                }
        visible_count += 1;
        let action_desc = if rule.actions.is_empty() {
            "No actions".into()
        } else {
            rule.actions
                .iter()
                .map(|a| a.summary())
                .collect::<Vec<_>>()
                .join("  •  ")
        };
        let row = adw::ActionRow::builder()
            .title(&rule.name)
            .subtitle(&action_desc)
            .use_markup(false)
            .build();

        if rule.origin == RuleOrigin::Ai {
            let ai_badge = gtk4::Label::new(Some("AI"));
            ai_badge.add_css_class("count-badge");
            ai_badge.add_css_class("badge-accent");
            ai_badge.set_valign(gtk4::Align::Center);
            ai_badge.set_tooltip_text(Some("Generated with AI Rule Assistant"));
            row.add_suffix(&ai_badge);
        }

        let hits = match_counts.get(&rule.id).copied().unwrap_or(0);
        if hits > 0 {
            let hit_badge = gtk4::Label::new(Some(&format!("{hits}")));
            hit_badge.add_css_class("count-badge");
            hit_badge.add_css_class("badge-match");
            hit_badge.set_valign(gtk4::Align::Center);
            hit_badge.set_tooltip_text(Some("Total matches"));
            row.add_suffix(&hit_badge);
        }

        let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
        up_btn.add_css_class("flat");
        up_btn.set_valign(gtk4::Align::Center);
        up_btn.set_sensitive(idx > 0);
        {
            let c = Rc::clone(ctx);
            let fid = folder.id.clone();
            up_btn.connect_clicked(move |_| {
                if let Some(f) = c
                    .ctrl
                    .config
                    .borrow_mut()
                    .folders
                    .iter_mut()
                    .find(|f| f.id == fid)
                {
                    if idx > 0 && idx < f.rules.len() {
                        f.rules.swap(idx, idx - 1);
                    }
                }
                c.ctrl.save_config();
                render_all(&c);
            });
        }

        let down_btn = gtk4::Button::from_icon_name("go-down-symbolic");
        down_btn.add_css_class("flat");
        down_btn.set_valign(gtk4::Align::Center);
        down_btn.set_sensitive(idx + 1 < rules_len);
        {
            let c = Rc::clone(ctx);
            let fid = folder.id.clone();
            down_btn.connect_clicked(move |_| {
                if let Some(f) = c
                    .ctrl
                    .config
                    .borrow_mut()
                    .folders
                    .iter_mut()
                    .find(|f| f.id == fid)
                {
                    if idx + 1 < f.rules.len() {
                        f.rules.swap(idx, idx + 1);
                    }
                }
                c.ctrl.save_config();
                render_all(&c);
            });
        }

        let edit_btn = gtk4::Button::from_icon_name("document-edit-symbolic");
        edit_btn.add_css_class("flat");
        edit_btn.set_valign(gtk4::Align::Center);
        edit_btn.set_tooltip_text(Some("Edit rule"));
        {
            let c = Rc::clone(ctx);
            let fid = folder.id.clone();
            let fpath = folder.path.clone();
            let fname = folder.name.clone();
            let r_clone = rule.clone();
            edit_btn.connect_clicked(move |_| {
                let c2 = Rc::clone(&c);
                let fid2 = fid.clone();
                open_rule_editor(
                    &c.win,
                    r_clone.clone(),
                    fpath.clone(),
                    fname.clone(),
                    false,
                    move |updated| {
                        if let Some(f) = c2
                            .ctrl
                            .config
                            .borrow_mut()
                            .folders
                            .iter_mut()
                            .find(|f| f.id == fid2)
                        {
                            if let Some(pos) = f.rules.iter().position(|x| x.id == updated.id) {
                                f.rules[pos] = updated;
                            }
                        }
                        c2.ctrl.save_config();
                        render_all(&c2);
                        c2.toast("Rule saved.");
                    },
                );
            });
        }

        let dup_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
        dup_btn.add_css_class("flat");
        dup_btn.set_valign(gtk4::Align::Center);
        dup_btn.set_tooltip_text(Some("Duplicate rule"));
        {
            let c = Rc::clone(ctx);
            let fid = folder.id.clone();
            let mut copy = rule.clone();
            copy.id = Uuid::new_v4().to_string();
            copy.name = format!("{} (Copy)", copy.name);
            dup_btn.connect_clicked(move |_| {
                if let Some(f) = c
                    .ctrl
                    .config
                    .borrow_mut()
                    .folders
                    .iter_mut()
                    .find(|f| f.id == fid)
                {
                    f.rules.insert((idx + 1).min(f.rules.len()), copy.clone());
                }
                c.ctrl.save_config();
                render_all(&c);
            });
        }

        let del_btn = gtk4::Button::from_icon_name("list-remove-symbolic");
        del_btn.add_css_class("flat");
        del_btn.set_valign(gtk4::Align::Center);
        del_btn.set_tooltip_text(Some("Delete rule"));
        {
            let c = Rc::clone(ctx);
            let fid = folder.id.clone();
            let rid = rule.id.clone();
            del_btn.connect_clicked(move |_| {
                if let Some(f) = c
                    .ctrl
                    .config
                    .borrow_mut()
                    .folders
                    .iter_mut()
                    .find(|f| f.id == fid)
                {
                    f.rules.retain(|r| r.id != rid);
                }
                c.ctrl.save_config();
                render_all(&c);
            });
        }

        let r_sw = gtk4::Switch::builder()
            .active(rule.enabled)
            .valign(gtk4::Align::Center)
            .build();
        {
            let c = Rc::clone(ctx);
            let fid = folder.id.clone();
            let rid = rule.id.clone();
            r_sw.connect_state_set(move |sw, active| {
                // R11: First-time enable confirmation for AI-origin rules (especially MoveToTrash).
                if active {
                    let needs_confirm = c
                        .ctrl
                        .config
                        .borrow()
                        .folders
                        .iter()
                        .find(|f| f.id == fid)
                        .and_then(|f| f.rules.iter().find(|r| r.id == rid))
                        .filter(|r| r.origin == RuleOrigin::Ai && !r.ai_confirmed)
                        .map(|r| {
                            let acts = r
                                .actions
                                .iter()
                                .map(|a| a.summary())
                                .collect::<Vec<_>>()
                                .join(" • ");
                            (r.name.clone(), acts, r.has_trash_action())
                        });

                    if let Some((rname, acts, has_trash)) = needs_confirm {
                        let heading = if has_trash {
                            "Enable AI Rule (Moves Files to Trash)?"
                        } else {
                            "Enable AI-Generated Rule?"
                        };
                        let body = if has_trash {
                            format!(
                                "This AI-generated rule (\"{}\") will automatically move matching files to Trash.\n\nActions: {}\n\nEnable this rule now?",
                                rname, acts
                            )
                        } else {
                            format!(
                                "Review actions for AI-generated rule \"{}\":\n\n{}\n\nEnable this rule now?",
                                rname, acts
                            )
                        };
                        let dlg = adw::MessageDialog::new(
                            Some(&c.win),
                            Some(heading),
                            Some(&body),
                        );
                        dlg.add_response("cancel", "Keep Disabled");
                        dlg.add_response("enable", "Enable Rule");
                        if has_trash {
                            dlg.set_response_appearance(
                                "enable",
                                adw::ResponseAppearance::Destructive,
                            );
                        } else {
                            dlg.set_response_appearance(
                                "enable",
                                adw::ResponseAppearance::Suggested,
                            );
                        }
                        dlg.set_default_response(Some("cancel"));

                        let c2 = Rc::clone(&c);
                        let fid2 = fid.clone();
                        let rid2 = rid.clone();
                        let sw2 = sw.clone();
                        dlg.connect_response(None, move |_, resp| {
                            if resp == "enable" {
                                if let Some(f) = c2
                                    .ctrl
                                    .config
                                    .borrow_mut()
                                    .folders
                                    .iter_mut()
                                    .find(|f| f.id == fid2)
                                {
                                    if let Some(r) = f.rules.iter_mut().find(|r| r.id == rid2) {
                                        r.enabled = true;
                                        r.ai_confirmed = true;
                                    }
                                }
                                c2.ctrl.save_config();
                                sw2.set_state(true);
                                sw2.set_active(true);
                                render_sidebar_folders(&c2);
                                refresh_daemon_pill(&c2);
                                c2.toast("AI rule enabled.");
                            } else {
                                sw2.set_active(false);
                                sw2.set_state(false);
                            }
                        });
                        dlg.present();
                        return glib::Propagation::Stop;
                    }
                }

                if let Some(f) = c
                    .ctrl
                    .config
                    .borrow_mut()
                    .folders
                    .iter_mut()
                    .find(|f| f.id == fid)
                {
                    if let Some(r) = f.rules.iter_mut().find(|r| r.id == rid) {
                        r.enabled = active;
                    }
                }
                c.ctrl.save_config();
                render_sidebar_folders(&c);
                refresh_daemon_pill(&c);
                glib::Propagation::Proceed
            });
        }

        row.add_suffix(&up_btn);
        row.add_suffix(&down_btn);
        row.add_suffix(&edit_btn);
        row.add_suffix(&dup_btn);
        row.add_suffix(&del_btn);
        row.add_suffix(&r_sw);
        rules_group.add(&row);
    }

            if visible_count == 0 {
                let empty = adw::ActionRow::builder()
                    .title(if query.is_empty() {
                        "No rules configured yet"
                    } else {
                        "No rules match your filter"
                    })
                    .subtitle("Click \"+ Add Rule\" or pick a starter from \"From Template\".")
                    .build();
                rules_group.add(&empty);
            }
        })
    };

    populate_rules();

    // Wire search entry to refresh only the list host so focus stays crisp.
    {
        let c = Rc::clone(ctx);
        let pop = Rc::clone(&populate_rules);
        search.connect_search_changed(move |se| {
            *c.rule_search_query.borrow_mut() = se.text().to_string();
            pop();
        });
    }
}

fn render_trash_view(ctx: &Rc<UiContext>) {
    clear_box(&ctx.content_host);
    set_pathbar_title(ctx, "user-trash-symbolic", "Trash");

    let stats = ctx.ctrl.scan_trash();
    let cfg = ctx.ctrl.config.borrow().trash.clone();

    // Summary stats bar
    let stats_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    stats_row.set_homogeneous(true);
    stats_row.append(&make_stat_card("Items in Trash", &stats.item_count.to_string()));
    stats_row.append(&make_stat_card("Total Size", &format_bytes(stats.total_bytes)));
    let oldest_str = stats
        .oldest_deleted_at
        .map(|dt| dt.to_zoned_datetime(TimeZone::system()).strftime("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "—".into());
    stats_row.append(&make_stat_card("Oldest Deleted", &oldest_str));
    ctx.content_host.append(&stats_row);

    // Rules group
    let group = adw::PreferencesGroup::builder()
        .title("Automatic Cleanup Rules")
        .description("Runs on schedule via filbert-daemon when enabled.")
        .build();

    let enabled_row = adw::SwitchRow::builder()
        .title("Enable automatic Trash management")
        .subtitle("Periodically purge items matching age or size limits")
        .active(cfg.enabled)
        .build();
    let age_sw = adw::SwitchRow::builder()
        .title("Delete items sitting in Trash longer than")
        .active(cfg.max_age_enabled)
        .build();
    let age_spin = adw::SpinRow::with_range(1.0, 365.0, 1.0);
    age_spin.set_title("Max Age (days)");
    age_spin.set_value(cfg.max_age_days as f64);

    let size_sw = adw::SwitchRow::builder()
        .title("Keep Trash size below limit (oldest evicted first)")
        .active(cfg.max_size_enabled)
        .build();
    let size_spin = adw::SpinRow::with_range(100.0, 102400.0, 250.0);
    size_spin.set_title("Max Trash Size (MB)");
    size_spin.set_value(cfg.max_size_mb as f64);

    let notify_sw = adw::SwitchRow::builder()
        .title("Notify when items are purged")
        .active(cfg.notify_on_purge)
        .build();

    {
        let c = Rc::clone(ctx);
        enabled_row.connect_active_notify(move |r| {
            c.ctrl.config.borrow_mut().trash.enabled = r.is_active();
            c.ctrl.save_config();
        });
    }
    {
        let c = Rc::clone(ctx);
        age_sw.connect_active_notify(move |r| {
            c.ctrl.config.borrow_mut().trash.max_age_enabled = r.is_active();
            c.ctrl.save_config();
        });
    }
    {
        let c = Rc::clone(ctx);
        age_spin.connect_value_notify(move |r| {
            c.ctrl.config.borrow_mut().trash.max_age_days = r.value().round() as u32;
            c.ctrl.save_config();
        });
    }
    {
        let c = Rc::clone(ctx);
        size_sw.connect_active_notify(move |r| {
            c.ctrl.config.borrow_mut().trash.max_size_enabled = r.is_active();
            c.ctrl.save_config();
        });
    }
    {
        let c = Rc::clone(ctx);
        size_spin.connect_value_notify(move |r| {
            c.ctrl.config.borrow_mut().trash.max_size_mb = r.value().round() as u64;
            c.ctrl.save_config();
        });
    }
    {
        let c = Rc::clone(ctx);
        notify_sw.connect_active_notify(move |r| {
            c.ctrl.config.borrow_mut().trash.notify_on_purge = r.is_active();
            c.ctrl.save_config();
        });
    }

    group.add(&enabled_row);
    group.add(&age_sw);
    group.add(&age_spin);
    group.add(&size_sw);
    group.add(&size_spin);
    group.add(&notify_sw);
    ctx.content_host.append(&group);

    // Action buttons
    let btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let preview_btn = gtk4::Button::with_label("Preview Cleanup");
    let clean_btn = gtk4::Button::with_label("Run Cleanup Now");
    clean_btn.add_css_class("suggested-action");
    let empty_btn = gtk4::Button::with_label("Empty Trash…");
    empty_btn.add_css_class("destructive-action");

    let preview_area = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    {
        let c = Rc::clone(ctx);
        let area = preview_area.clone();
        preview_btn.connect_clicked(move |_| {
            let rep = c.ctrl.run_trash_sweep(true);
            clear_box(&area);
            let card = adw::PreferencesGroup::builder()
                .title(format!(
                    "Dry-Run Preview: {} item(s) would be permanently removed ({})",
                    rep.purged_count,
                    format_bytes(rep.reclaimed_bytes)
                ))
                .build();
            if rep.purged_items.is_empty() {
                card.add(
                    &adw::ActionRow::builder()
                        .title("Nothing matches your current cleanup limits.")
                        .build(),
                );
            } else {
                for it in rep.purged_items.iter().take(50) {
                    card.add(
                        &adw::ActionRow::builder()
                            .title(glib::markup_escape_text(&it.name))
                            .subtitle(format!(
                                "{}  •  {}",
                                format_bytes(it.size_bytes),
                                it.reason.as_deref().unwrap_or("")
                            ))
                            .build(),
                    );
                }
            }
            area.append(&card);
        });
    }
    {
        let c = Rc::clone(ctx);
        clean_btn.connect_clicked(move |_| {
            let rep = c.ctrl.run_trash_sweep(false);
            c.toast(&format!(
                "Cleaned {} item(s), freed {}.",
                rep.purged_count,
                format_bytes(rep.reclaimed_bytes)
            ));
            render_trash_view(&c);
        });
    }
    {
        let c = Rc::clone(ctx);
        empty_btn.connect_clicked(move |_| {
            let dlg = adw::MessageDialog::builder()
                .transient_for(&c.win)
                .heading("Empty Trash Permanently?")
                .body("All items in ~/.local/share/Trash will be permanently deleted. This cannot be undone.")
                .build();
            dlg.add_response("cancel", "Cancel");
            dlg.add_response("empty", "Empty Trash");
            dlg.set_response_appearance("empty", adw::ResponseAppearance::Destructive);
            let c2 = Rc::clone(&c);
            dlg.connect_response(None, move |_, resp| {
                if resp == "empty" {
                    let rep = c2.ctrl.empty_trash();
                    c2.toast(&format!(
                        "Emptied {} item(s), freed {}.",
                        rep.purged_count,
                        format_bytes(rep.reclaimed_bytes)
                    ));
                    render_trash_view(&c2);
                }
            });
            dlg.present();
        });
    }

    btns.append(&preview_btn);
    btns.append(&clean_btn);
    btns.append(&empty_btn);
    ctx.content_host.append(&btns);
    ctx.content_host.append(&preview_area);
}

fn render_app_sweep_view(ctx: &Rc<UiContext>) {
    clear_box(&ctx.content_host);
    set_pathbar_title(ctx, "edit-clear-all-symbolic", "App Sweep");

    let cfg = ctx.ctrl.config.borrow().app_sweep.clone();
    let settings = adw::PreferencesGroup::builder()
        .title("Detection Settings")
        .description("App Sweep never deletes files automatically — leftovers are always reviewed and moved to Trash.")
        .build();
    let en = adw::SwitchRow::builder()
        .title("Monitor uninstalled apps in the background")
        .active(cfg.enabled)
        .build();
    let fp = adw::SwitchRow::builder()
        .title("Scan Flatpak (~/.var/app)")
        .active(cfg.scan_flatpak)
        .build();
    let rpm = adw::SwitchRow::builder()
        .title("Track RPM packages")
        .active(cfg.scan_rpm)
        .build();
    let ai = adw::SwitchRow::builder()
        .title("Track AppImages & broken .desktop launchers")
        .active(cfg.scan_appimage)
        .build();
    let notif = adw::SwitchRow::builder()
        .title("Notify when a removed app leaves data behind")
        .active(cfg.notify_on_detect)
        .build();

    {
        let c = Rc::clone(ctx);
        en.connect_active_notify(move |r| {
            c.ctrl.config.borrow_mut().app_sweep.enabled = r.is_active();
            c.ctrl.save_config();
        });
    }
    {
        let c = Rc::clone(ctx);
        fp.connect_active_notify(move |r| {
            c.ctrl.config.borrow_mut().app_sweep.scan_flatpak = r.is_active();
            c.ctrl.save_config();
        });
    }
    {
        let c = Rc::clone(ctx);
        rpm.connect_active_notify(move |r| {
            c.ctrl.config.borrow_mut().app_sweep.scan_rpm = r.is_active();
            c.ctrl.save_config();
        });
    }
    {
        let c = Rc::clone(ctx);
        ai.connect_active_notify(move |r| {
            c.ctrl.config.borrow_mut().app_sweep.scan_appimage = r.is_active();
            c.ctrl.save_config();
        });
    }
    {
        let c = Rc::clone(ctx);
        notif.connect_active_notify(move |r| {
            c.ctrl.config.borrow_mut().app_sweep.notify_on_detect = r.is_active();
            c.ctrl.save_config();
        });
    }

    settings.add(&en);
    settings.add(&fp);
    settings.add(&rpm);
    settings.add(&ai);
    settings.add(&notif);
    ctx.content_host.append(&settings);

    let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let scan_btn = gtk4::Button::with_label("Scan for Leftovers");
    scan_btn.add_css_class("suggested-action");
    let trash_btn = gtk4::Button::with_label("Move Selected to Trash");
    trash_btn.add_css_class("destructive-action");
    let sel_count = ctx.selected_sweep_paths.borrow().len();
    trash_btn.set_sensitive(sel_count > 0);
    bar.append(&scan_btn);
    bar.append(&trash_btn);
    ctx.content_host.append(&bar);

    {
        let c = Rc::clone(ctx);
        scan_btn.connect_clicked(move |_| {
            let res = c.ctrl.scan_app_sweep();
            c.selected_sweep_paths.borrow_mut().clear();
            let msg = format!(
                "Scan complete: {} finding(s), {} total.",
                res.findings.len(),
                format_bytes(res.total_bytes)
            );
            *c.last_app_sweep.borrow_mut() = Some(res);
            c.toast(&msg);
            render_app_sweep_view(&c);
        });
    }
    {
        let c = Rc::clone(ctx);
        trash_btn.connect_clicked(move |_| {
            let paths: Vec<PathBuf> = c.selected_sweep_paths.borrow().iter().cloned().collect();
            let rep = c.ctrl.clean_app_sweep(&paths);
            c.selected_sweep_paths.borrow_mut().clear();
            c.toast(&format!(
                "Moved {} item(s) ({}) to Trash.",
                rep.moved_to_trash.len(),
                format_bytes(rep.reclaimed_bytes)
            ));
            let res = c.ctrl.scan_app_sweep();
            *c.last_app_sweep.borrow_mut() = Some(res);
            render_app_sweep_view(&c);
        });
    }

    let scan_opt = ctx.last_app_sweep.borrow().clone();
    match scan_opt {
        None => {
            let empty = adw::StatusPage::builder()
                .icon_name("edit-clear-all-symbolic")
                .title("Ready to Scan")
                .description("Click \"Scan for Leftovers\" to check orphaned Flatpak sandboxes, broken AppImage launchers, and removed apps.")
                .build();
            ctx.content_host.append(&empty);
        }
        Some(res) if res.findings.is_empty() => {
            let empty = adw::StatusPage::builder()
                .icon_name("emblem-ok-symbolic")
                .title("All Clean!")
                .description("No orphaned app leftovers detected. A fresh baseline snapshot was saved for future uninstalls.")
                .build();
            ctx.content_host.append(&empty);
        }
        Some(res) => {
            for finding in res.findings {
                let grp = adw::PreferencesGroup::builder()
                    .title(format!(
                        "{}  ({}, {})",
                        finding.app_id,
                        finding.source,
                        format_bytes(finding.total_bytes)
                    ))
                    .description(&finding.reason)
                    .build();

                let ignore_btn = gtk4::Button::with_label("Ignore");
                ignore_btn.add_css_class("flat");
                {
                    let c = Rc::clone(ctx);
                    let id = finding.app_id.clone();
                    ignore_btn.connect_clicked(move |_| {
                        c.ctrl.config.borrow_mut().app_sweep.ignored_ids.push(id.clone());
                        c.ctrl.save_config();
                        let updated = c.ctrl.scan_app_sweep();
                        *c.last_app_sweep.borrow_mut() = Some(updated);
                        render_app_sweep_view(&c);
                    });
                }
                grp.set_header_suffix(Some(&ignore_btn));

                for left in finding.paths {
                    let row = adw::ActionRow::builder()
                        .title(glib::markup_escape_text(&left.label))
                        .subtitle(glib::markup_escape_text(&abbreviate_path(&left.path)))
                        .build();
                    let chk = gtk4::CheckButton::new();
                    chk.set_active(ctx.selected_sweep_paths.borrow().contains(&left.path));
                    let p_clone = left.path.clone();
                    let c = Rc::clone(ctx);
                    let tb = trash_btn.clone();
                    chk.connect_toggled(move |b| {
                        let mut set = c.selected_sweep_paths.borrow_mut();
                        if b.is_active() {
                            set.insert(p_clone.clone());
                        } else {
                            set.remove(&p_clone);
                        }
                        tb.set_sensitive(!set.is_empty());
                    });
                    let sz = gtk4::Label::new(Some(&format_bytes(left.size_bytes)));
                    sz.add_css_class("count-badge");
                    sz.set_valign(gtk4::Align::Center);
                    row.add_prefix(&chk);
                    row.add_suffix(&sz);
                    grp.add(&row);
                }
                ctx.content_host.append(&grp);
            }
        }
    }
}

fn render_activity_view(ctx: &Rc<UiContext>) {
    clear_box(&ctx.content_host);
    set_pathbar_title(ctx, "document-open-recent-symbolic", "Activity Log");

    let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let search = gtk4::SearchEntry::builder()
        .placeholder_text("Search files, rules, or actions…")
        .hexpand(true)
        .text(&*ctx.activity_search_query.borrow())
        .build();
    let filter_dd = gtk4::DropDown::new(
        Some(gtk4::StringList::new(&[
            "All", "Done", "Skipped", "Error", "Undone",
        ])),
        gtk4::Expression::NONE,
    );
    let cur_filter = *ctx.activity_status_filter.borrow();
    filter_dd.set_selected(match cur_filter {
        None => 0,
        Some(ActivityStatus::Success) => 1,
        Some(ActivityStatus::Skipped) => 2,
        Some(ActivityStatus::Error) => 3,
        Some(ActivityStatus::Undone) => 4,
        Some(ActivityStatus::Ignored) => 0,
    });
    let refresh_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    refresh_btn.set_tooltip_text(Some("Refresh activity log"));
    bar.append(&search);
    bar.append(&filter_dd);
    bar.append(&refresh_btn);
    ctx.content_host.append(&bar);

    let activity_list_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    ctx.content_host.append(&activity_list_host);

    let populate_activity = {
        let host = activity_list_host.clone();
        let ctx = Rc::clone(ctx);
        Rc::new(move || {
            clear_box(&host);
            let cur_filter = *ctx.activity_status_filter.borrow();
            let entries = ctx.ctrl.get_activity(200);
            let q = ctx.activity_search_query.borrow().to_lowercase();
            let filtered: Vec<_> = entries
                .into_iter()
                .filter(|e| {
                    if let Some(st) = cur_filter {
                        if e.status != st {
                            return false;
                        }
                    }
                    if q.is_empty() {
                        return true;
                    }
                    e.rule_name.to_lowercase().contains(&q)
                        || e.file_path.to_string_lossy().to_lowercase().contains(&q)
                        || e.summary.to_lowercase().contains(&q)
                })
                .collect();

            if filtered.is_empty() {
                let empty = adw::StatusPage::builder()
                    .icon_name("document-open-recent-symbolic")
                    .title("No Activity Yet")
                    .description("When Filbert matches and processes files, every action will appear here with an Undo button.")
                    .build();
                host.append(&empty);
            } else {
                let group = adw::PreferencesGroup::new();
                for entry in filtered {
                    let fname = entry
                        .file_path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    let ts = entry
                        .timestamp
                        .to_zoned_datetime(TimeZone::system())
                        .strftime("%Y-%m-%d %H:%M:%S")
                        .to_string();
                    let title = format!("{fname}  —  {} → {}", entry.folder_name, entry.rule_name);
                    let sub = if let Some(err) = &entry.error {
                        format!("{ts}  •  Error: {err}")
                    } else {
                        format!("{ts}  •  {}", entry.summary)
                    };
                    let row = adw::ActionRow::builder()
                        .title(glib::markup_escape_text(&title))
                        .subtitle(glib::markup_escape_text(&sub))
                        .build();

                    let badge = gtk4::Label::new(Some(entry.status.label()));
                    badge.add_css_class("count-badge");
                    badge.set_valign(gtk4::Align::Center);
                    match entry.status {
                        ActivityStatus::Success => badge.add_css_class("badge-match"),
                        ActivityStatus::Error => badge.add_css_class("badge-error"),
                        ActivityStatus::Undone | ActivityStatus::Skipped => {
                            badge.add_css_class("badge-amber")
                        }
                        _ => {}
                    }
                    row.add_suffix(&badge);

                    if entry.can_undo() {
                        let undo_btn = gtk4::Button::with_label("Undo");
                        undo_btn.set_valign(gtk4::Align::Center);
                        let c = Rc::clone(&ctx);
                        let eid = entry.id.clone();
                        undo_btn.connect_clicked(move |_| match c.ctrl.undo_entry(&eid) {
                            Ok(rep) => {
                                if rep.warnings.is_empty() {
                                    c.toast("Reverted file changes.");
                                } else {
                                    c.toast(&format!("Reverted with warnings: {}", rep.warnings.join("; ")));
                                }
                                render_activity_view(&c);
                            }
                            Err(e) => c.toast(&format!("Undo failed: {e}")),
                        });
                        row.add_suffix(&undo_btn);
                    }
                    group.add(&row);
                }
                host.append(&group);
            }
        })
    };

    populate_activity();

    {
        let c = Rc::clone(ctx);
        let pop = Rc::clone(&populate_activity);
        search.connect_search_changed(move |se| {
            *c.activity_search_query.borrow_mut() = se.text().to_string();
            pop();
        });
    }
    {
        let c = Rc::clone(ctx);
        let pop = Rc::clone(&populate_activity);
        filter_dd.connect_selected_notify(move |dd| {
            let next = match dd.selected() {
                1 => Some(ActivityStatus::Success),
                2 => Some(ActivityStatus::Skipped),
                3 => Some(ActivityStatus::Error),
                4 => Some(ActivityStatus::Undone),
                _ => None,
            };
            *c.activity_status_filter.borrow_mut() = next;
            pop();
        });
    }
    {
        let pop = Rc::clone(&populate_activity);
        refresh_btn.connect_clicked(move |_| pop());
    }
}

fn open_folder_preview_dialog(ctx: &Rc<UiContext>, folder_id: &str) {
    let Some(prev) = ctx.ctrl.preview_folder(folder_id) else {
        return;
    };
    let dlg = adw::Window::builder()
        .title(format!("Preview — {}", prev.folder_name))
        .transient_for(&ctx.win)
        .modal(true)
        .default_width(720)
        .default_height(560)
        .build();
    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let hdr = adw::HeaderBar::new();
    outer.append(&hdr);

    let scroll = gtk4::ScrolledWindow::builder().vexpand(true).build();
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    body.set_margin_top(16);
    body.set_margin_bottom(20);
    body.set_margin_start(20);
    body.set_margin_end(20);

    let summary = adw::PreferencesGroup::builder()
        .title(format!(
            "{} file(s) scanned • {} would match • {} globally ignored",
            prev.files.len(),
            prev.matched_count,
            prev.skipped_ignored_count
        ))
        .description("Dry-run only — no files have been modified.")
        .build();

    if prev.files.is_empty() {
        summary.add(
            &adw::ActionRow::builder()
                .title("Folder is empty.")
                .build(),
        );
    } else {
        for f in prev.files {
            let sub = if f.ignored {
                format!("Ignored by rule: {}", f.matched_rule_name.as_deref().unwrap_or(""))
            } else if let Some(ref rn) = f.matched_rule_name {
                let acts = f
                    .rules
                    .iter()
                    .find(|rt| rt.rule_name == *rn)
                    .map(|rt| rt.action_summaries.join(" • "))
                    .unwrap_or_default();
                format!("Matches \"{rn}\" → {acts}")
            } else {
                "No rule matches".into()
            };
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&f.file_name))
                .subtitle(glib::markup_escape_text(&sub))
                .build();
            let badge = gtk4::Label::new(Some(if f.ignored {
                "Ignore"
            } else if f.matched_rule_name.is_some() {
                "Match"
            } else {
                "—"
            }));
            badge.add_css_class("count-badge");
            badge.set_valign(gtk4::Align::Center);
            if f.ignored {
                badge.add_css_class("badge-amber");
            } else if f.matched_rule_name.is_some() {
                badge.add_css_class("badge-match");
            }
            row.add_suffix(&badge);
            summary.add(&row);
        }
    }

    body.append(&summary);
    scroll.set_child(Some(&body));
    outer.append(&scroll);
    dlg.set_content(Some(&outer));
    dlg.present();
}

fn open_ai_assist_for_folder(
    ctx: &Rc<UiContext>,
    folder_id: &str,
    folder_path: PathBuf,
    folder_name: String,
    force_explainer: bool,
) {
    let c_add = Rc::clone(ctx);
    let fid = folder_id.to_string();
    let on_add_rule: Rc<dyn Fn(Rule)> = Rc::new(move |mut rule: Rule| {
        // Enforce disabled by default when added from AI Assistant.
        rule.enabled = false;
        rule.origin = RuleOrigin::Ai;
        if let Some(f) = c_add
            .ctrl
            .config
            .borrow_mut()
            .folders
            .iter_mut()
            .find(|f| f.id == fid)
        {
            f.rules.push(rule);
        }
        c_add.ctrl.save_config();
        render_all(&c_add);
        c_add.toast("Added AI rule (disabled — review before enabling).");
    });

    let c_prefs = Rc::clone(ctx);
    let on_open_preferences: Rc<dyn Fn()> = Rc::new(move || {
        open_preferences_dialog_on_page(&c_prefs, Some("ai"));
    });

    let c_chg = Rc::clone(ctx);
    let on_settings_changed: Rc<dyn Fn()> = Rc::new(move || {
        render_all(&c_chg);
    });

    open_ai_assist_dialog(
        &ctx.win,
        Rc::clone(&ctx.ctrl),
        folder_path,
        folder_name,
        force_explainer,
        AiDialogCallbacks {
            on_add_rule,
            on_open_preferences,
            on_settings_changed,
        },
    );
}

fn open_preferences_dialog(ctx: &Rc<UiContext>) {
    open_preferences_dialog_on_page(ctx, None);
}

fn open_preferences_dialog_on_page(ctx: &Rc<UiContext>, initial_page: Option<&str>) {
    let win = adw::PreferencesWindow::builder()
        .transient_for(&ctx.win)
        .modal(true)
        .title("Preferences")
        .default_width(680)
        .default_height(640)
        .build();

    let page = adw::PreferencesPage::builder()
        .name("general")
        .title("General")
        .icon_name("preferences-system-symbolic")
        .build();
    let daemon_grp = adw::PreferencesGroup::builder()
        .title("Background Watcher")
        .build();

    let autostart_sw = adw::SwitchRow::builder()
        .title("Start watcher automatically at login")
        .subtitle("Enables systemd --user filbert.service")
        .active(ctx.ctrl.is_autostart_enabled())
        .build();
    {
        let c = Rc::clone(ctx);
        autostart_sw.connect_active_notify(move |r| {
            if let Err(e) = c.ctrl.set_autostart_enabled(r.is_active()) {
                c.toast(&format!("Could not toggle systemd service: {e}"));
            }
            refresh_daemon_pill(&c);
        });
    }

    let cfg = ctx.ctrl.config.borrow().settings.clone();
    let notif_sw = adw::SwitchRow::builder()
        .title("Desktop notifications")
        .subtitle("Show Wayland/GNOME notifications from Notify actions & App Sweep")
        .active(cfg.notifications_enabled)
        .build();
    let sweep_spin = adw::SpinRow::with_range(15.0, 3600.0, 15.0);
    sweep_spin.set_title("Periodic sweep interval (seconds)");
    sweep_spin.set_subtitle("How often age & size conditions are re-checked");
    sweep_spin.set_value(cfg.sweep_interval_secs as f64);
    let deb_spin = adw::SpinRow::with_range(200.0, 5000.0, 100.0);
    deb_spin.set_title("File-change debounce (ms)");
    deb_spin.set_subtitle("Wait time after a write burst before running rules");
    deb_spin.set_value(cfg.debounce_ms as f64);
    let ignore_row = adw::EntryRow::builder()
        .title("Global ignore globs (comma-separated)")
        .text(cfg.ignore_patterns.join(", "))
        .build();

    {
        let c = Rc::clone(ctx);
        notif_sw.connect_active_notify(move |r| {
            c.ctrl.config.borrow_mut().settings.notifications_enabled = r.is_active();
            c.ctrl.save_config();
        });
    }
    {
        let c = Rc::clone(ctx);
        sweep_spin.connect_value_notify(move |r| {
            c.ctrl.config.borrow_mut().settings.sweep_interval_secs = r.value().round() as u64;
            c.ctrl.save_config();
        });
    }
    {
        let c = Rc::clone(ctx);
        deb_spin.connect_value_notify(move |r| {
            c.ctrl.config.borrow_mut().settings.debounce_ms = r.value().round() as u64;
            c.ctrl.save_config();
        });
    }
    {
        let c = Rc::clone(ctx);
        ignore_row.connect_changed(move |e| {
            let list: Vec<String> = e
                .text()
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            c.ctrl.config.borrow_mut().settings.ignore_patterns = list;
            c.ctrl.save_config();
        });
    }

    let daemon_ctrl_row = adw::ActionRow::builder()
        .title("Watcher Daemon")
        .subtitle("Manage the headless filbert-daemon process")
        .build();
    let stop_btn = gtk4::Button::with_label("Stop");
    stop_btn.set_valign(gtk4::Align::Center);
    let restart_btn = gtk4::Button::with_label("Start / Restart");
    restart_btn.set_valign(gtk4::Align::Center);
    {
        let c = Rc::clone(ctx);
        stop_btn.connect_clicked(move |_| {
            c.ctrl.stop_daemon();
            refresh_daemon_pill(&c);
            c.toast("Stopped Filbert background watcher.");
        });
    }
    {
        let c = Rc::clone(ctx);
        restart_btn.connect_clicked(move |_| {
            c.ctrl.stop_daemon();
            std::thread::sleep(std::time::Duration::from_millis(150));
            match c.ctrl.start_daemon() {
                Ok(()) => c.toast("Started Filbert background watcher."),
                Err(e) => c.toast(&e),
            }
            refresh_daemon_pill(&c);
        });
    }
    daemon_ctrl_row.add_suffix(&stop_btn);
    daemon_ctrl_row.add_suffix(&restart_btn);

    daemon_grp.add(&autostart_sw);
    daemon_grp.add(&daemon_ctrl_row);
    daemon_grp.add(&notif_sw);
    daemon_grp.add(&sweep_spin);
    daemon_grp.add(&deb_spin);
    daemon_grp.add(&ignore_row);
    page.add(&daemon_grp);
    win.add(&page);

    // =========================================================================
    // AI Assistant Preferences Page
    // =========================================================================
    let ai_page = build_ai_preferences_page(ctx, &win);
    win.add(&ai_page);

    if let Some(name) = initial_page {
        win.set_visible_page_name(name);
    }
    win.present();
}

fn build_ai_preferences_page(
    ctx: &Rc<UiContext>,
    prefs_win: &adw::PreferencesWindow,
) -> adw::PreferencesPage {
    let ai_page = adw::PreferencesPage::builder()
        .name("ai")
        .title("AI Assistant")
        .icon_name("starred-symbolic")
        .build();

    let ai_cfg = ctx.ctrl.config.borrow().ai.clone();

    // 1. Visibility & Safety group
    let vis_grp = adw::PreferencesGroup::builder()
        .title("AI Rule Assistant (Optional)")
        .description("Only runs in the desktop UI when you click AI Assist. filbert-daemon stays 100% offline.")
        .build();

    let hide_sw = adw::SwitchRow::builder()
        .title("Hide \"AI Assist…\" button")
        .subtitle("Removes AI controls from the folder toolbar completely")
        .active(ai_cfg.hidden)
        .build();
    {
        let c = Rc::clone(ctx);
        hide_sw.connect_active_notify(move |r| {
            c.ctrl.config.borrow_mut().ai.hidden = r.is_active();
            c.ctrl.save_config();
            render_all(&c);
        });
    }

    let explainer_row = adw::ActionRow::builder()
        .title("Safety & Privacy Explainer")
        .subtitle("Review how Filbert redacts metadata, previews payloads, and guards rules")
        .use_markup(false)
        .build();
    let show_exp_btn = gtk4::Button::with_label("Show Explainer…");
    show_exp_btn.set_valign(gtk4::Align::Center);
    {
        let c = Rc::clone(ctx);
        let pw = prefs_win.clone();
        show_exp_btn.connect_clicked(move |_| {
            let folder_opt = c.ctrl.config.borrow().folders.first().cloned();
            if let Some(f) = folder_opt {
                pw.close();
                open_ai_assist_for_folder(&c, &f.id, f.path, f.name, true);
            } else {
                c.toast("Add a watched folder first.");
            }
        });
    }
    explainer_row.add_suffix(&show_exp_btn);

    vis_grp.add(&hide_sw);
    vis_grp.add(&explainer_row);
    ai_page.add(&vis_grp);

    // 2. Provider selector group
    let prov_grp = adw::PreferencesGroup::builder()
        .title("AI Provider")
        .build();
    let provider_list = [
        AiProviderKind::Ollama,
        AiProviderKind::OpenAiLocal,
        AiProviderKind::Gemini,
        AiProviderKind::Anthropic,
    ];
    let provider_labels = gtk4::StringList::new(&[
        "Ollama (Local)",
        "OpenAI-Compatible Server (Local)",
        "Gemini API (Cloud)",
        "Anthropic Claude API (Cloud)",
    ]);
    let init_prov_idx = provider_list
        .iter()
        .position(|p| *p == ai_cfg.provider)
        .unwrap_or(0) as u32;
    let provider_row = adw::ComboRow::builder()
        .title("Active Provider")
        .model(&provider_labels)
        .selected(init_prov_idx)
        .build();
    prov_grp.add(&provider_row);
    ai_page.add(&prov_grp);

    // 3A. Gemini Cloud Group
    let gemini_grp = adw::PreferencesGroup::builder()
        .title("Google Gemini API (Cloud)")
        .description("Mandatory exact JSON payload preview before every request. Host pinned to generativelanguage.googleapis.com.")
        .build();

    let gemini_key_row = adw::PasswordEntryRow::builder()
        .title("Gemini API Key")
        .show_apply_button(true)
        .build();
    let gemini_status_row = adw::ActionRow::builder()
        .title("Key Storage")
        .use_markup(false)
        .build();
    let update_gemini_status = {
        let c = Rc::clone(ctx);
        let row = gemini_status_row.clone();
        Rc::new(move || {
            let session = c.ctrl.session_keys.borrow();
            let (_, backend) = load_api_key(AiProviderKind::Gemini, &session);
            row.set_subtitle(&backend.description(AiProviderKind::Gemini));
        })
    };
    update_gemini_status();

    {
        let c = Rc::clone(ctx);
        let upd = Rc::clone(&update_gemini_status);
        let pw = prefs_win.clone();
        gemini_key_row.connect_apply(move |entry| {
            let txt = entry.text().to_string();
            let mut session = c.ctrl.session_keys.borrow_mut();
            match save_api_key(AiProviderKind::Gemini, &txt, &mut session) {
                Ok(backend) => {
                    drop(session);
                    entry.set_text("");
                    upd();
                    pw.add_toast(adw::Toast::new(&format!(
                        "Gemini key saved ({}).",
                        backend.description(AiProviderKind::Gemini)
                    )));
                }
                Err(e) => pw.add_toast(adw::Toast::new(&e)),
            }
        });
    }

    let gemini_test_btn = gtk4::Button::with_label("Test Key");
    gemini_test_btn.set_valign(gtk4::Align::Center);
    let gemini_clear_btn = gtk4::Button::with_label("Clear Key");
    gemini_clear_btn.set_valign(gtk4::Align::Center);
    {
        let c = Rc::clone(ctx);
        let pw = prefs_win.clone();
        gemini_test_btn.connect_clicked(move |btn| {
            let session = c.ctrl.session_keys.borrow();
            let (key_opt, _) = load_api_key(AiProviderKind::Gemini, &session);
            drop(session);
            let Some(key) = key_opt else {
                pw.add_toast(adw::Toast::new("Enter and apply a Gemini API key first."));
                return;
            };
            btn.set_sensitive(false);
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(test_cloud_key(AiProviderKind::Gemini, &key));
            });
            let btn2 = btn.clone();
            let pw2 = pw.clone();
            glib::timeout_add_local(Duration::from_millis(60), move || match rx.try_recv() {
                Ok(Ok(msg)) => {
                    btn2.set_sensitive(true);
                    pw2.add_toast(adw::Toast::new(&msg));
                    glib::ControlFlow::Break
                }
                Ok(Err(err)) => {
                    btn2.set_sensitive(true);
                    pw2.add_toast(adw::Toast::new(&err));
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    btn2.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            });
        });
    }
    {
        let c = Rc::clone(ctx);
        let upd = Rc::clone(&update_gemini_status);
        let pw = prefs_win.clone();
        gemini_clear_btn.connect_clicked(move |_| {
            let mut session = c.ctrl.session_keys.borrow_mut();
            clear_api_key(AiProviderKind::Gemini, &mut session);
            drop(session);
            upd();
            pw.add_toast(adw::Toast::new("Cleared Gemini API key."));
        });
    }
    gemini_status_row.add_suffix(&gemini_test_btn);
    gemini_status_row.add_suffix(&gemini_clear_btn);

    let mut gemini_model_items: Vec<&str> = GEMINI_PRESET_MODELS.to_vec();
    gemini_model_items.push("Custom…");
    let gemini_model_sl = gtk4::StringList::new(&gemini_model_items);
    let init_gem_idx = GEMINI_PRESET_MODELS
        .iter()
        .position(|m| *m == ai_cfg.gemini_model)
        .unwrap_or(GEMINI_PRESET_MODELS.len()) as u32;
    let gemini_model_combo = adw::ComboRow::builder()
        .title("Gemini Model")
        .model(&gemini_model_sl)
        .selected(init_gem_idx)
        .build();
    let gemini_custom_row = adw::EntryRow::builder()
        .title("Custom Gemini Model ID")
        .text(&ai_cfg.gemini_model)
        .visible(init_gem_idx as usize == GEMINI_PRESET_MODELS.len())
        .build();
    {
        let c = Rc::clone(ctx);
        let custom_r = gemini_custom_row.clone();
        gemini_model_combo.connect_selected_notify(move |r| {
            let idx = r.selected() as usize;
            if let Some(&preset) = GEMINI_PRESET_MODELS.get(idx) {
                custom_r.set_visible(false);
                c.ctrl.config.borrow_mut().ai.gemini_model = preset.to_string();
                c.ctrl.save_config();
            } else {
                custom_r.set_visible(true);
            }
        });
    }
    {
        let c = Rc::clone(ctx);
        gemini_custom_row.connect_changed(move |e| {
            let txt = e.text().to_string();
            if validate_cloud_model_id(&txt).is_ok() {
                e.remove_css_class("error");
                c.ctrl.config.borrow_mut().ai.gemini_model = txt.trim().to_string();
                c.ctrl.save_config();
            } else {
                e.add_css_class("error");
            }
        });
    }

    let gemini_privacy_row = adw::ActionRow::builder()
        .title("Gemini Tier & Keyring Notice")
        .subtitle(
            "Free Tier prompts may be used to improve Google products (outside EEA/UK/CH). Paid Tier does not train on prompts (abuse logs apply). Use a key restricted to the Generative Language API; note any app in the same unlocked desktop session can read Secret Service items.",
        )
        .use_markup(false)
        .build();

    gemini_grp.add(&gemini_key_row);
    gemini_grp.add(&gemini_status_row);
    gemini_grp.add(&gemini_model_combo);
    gemini_grp.add(&gemini_custom_row);
    gemini_grp.add(&gemini_privacy_row);
    ai_page.add(&gemini_grp);

    // 3B. Anthropic Claude Cloud Group
    let claude_grp = adw::PreferencesGroup::builder()
        .title("Anthropic Claude API (Cloud)")
        .description("Mandatory exact JSON payload preview before every request. Host pinned to api.anthropic.com.")
        .build();

    let claude_key_row = adw::PasswordEntryRow::builder()
        .title("Anthropic API Key")
        .show_apply_button(true)
        .build();
    let claude_status_row = adw::ActionRow::builder()
        .title("Key Storage")
        .use_markup(false)
        .build();
    let update_claude_status = {
        let c = Rc::clone(ctx);
        let row = claude_status_row.clone();
        Rc::new(move || {
            let session = c.ctrl.session_keys.borrow();
            let (_, backend) = load_api_key(AiProviderKind::Anthropic, &session);
            row.set_subtitle(&backend.description(AiProviderKind::Anthropic));
        })
    };
    update_claude_status();

    {
        let c = Rc::clone(ctx);
        let upd = Rc::clone(&update_claude_status);
        let pw = prefs_win.clone();
        claude_key_row.connect_apply(move |entry| {
            let txt = entry.text().to_string();
            let mut session = c.ctrl.session_keys.borrow_mut();
            match save_api_key(AiProviderKind::Anthropic, &txt, &mut session) {
                Ok(backend) => {
                    drop(session);
                    entry.set_text("");
                    upd();
                    pw.add_toast(adw::Toast::new(&format!(
                        "Anthropic key saved ({}).",
                        backend.description(AiProviderKind::Anthropic)
                    )));
                }
                Err(e) => pw.add_toast(adw::Toast::new(&e)),
            }
        });
    }

    let claude_test_btn = gtk4::Button::with_label("Test Key");
    claude_test_btn.set_valign(gtk4::Align::Center);
    let claude_clear_btn = gtk4::Button::with_label("Clear Key");
    claude_clear_btn.set_valign(gtk4::Align::Center);
    {
        let c = Rc::clone(ctx);
        let pw = prefs_win.clone();
        claude_test_btn.connect_clicked(move |btn| {
            let session = c.ctrl.session_keys.borrow();
            let (key_opt, _) = load_api_key(AiProviderKind::Anthropic, &session);
            drop(session);
            let Some(key) = key_opt else {
                pw.add_toast(adw::Toast::new("Enter and apply an Anthropic API key first."));
                return;
            };
            btn.set_sensitive(false);
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(test_cloud_key(AiProviderKind::Anthropic, &key));
            });
            let btn2 = btn.clone();
            let pw2 = pw.clone();
            glib::timeout_add_local(Duration::from_millis(60), move || match rx.try_recv() {
                Ok(Ok(msg)) => {
                    btn2.set_sensitive(true);
                    pw2.add_toast(adw::Toast::new(&msg));
                    glib::ControlFlow::Break
                }
                Ok(Err(err)) => {
                    btn2.set_sensitive(true);
                    pw2.add_toast(adw::Toast::new(&err));
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    btn2.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            });
        });
    }
    {
        let c = Rc::clone(ctx);
        let upd = Rc::clone(&update_claude_status);
        let pw = prefs_win.clone();
        claude_clear_btn.connect_clicked(move |_| {
            let mut session = c.ctrl.session_keys.borrow_mut();
            clear_api_key(AiProviderKind::Anthropic, &mut session);
            drop(session);
            upd();
            pw.add_toast(adw::Toast::new("Cleared Anthropic API key."));
        });
    }
    claude_status_row.add_suffix(&claude_test_btn);
    claude_status_row.add_suffix(&claude_clear_btn);

    let mut claude_model_items: Vec<&str> = ANTHROPIC_PRESET_MODELS.to_vec();
    claude_model_items.push("Custom…");
    let claude_model_sl = gtk4::StringList::new(&claude_model_items);
    let init_cl_idx = ANTHROPIC_PRESET_MODELS
        .iter()
        .position(|m| *m == ai_cfg.anthropic_model)
        .unwrap_or(ANTHROPIC_PRESET_MODELS.len()) as u32;
    let claude_model_combo = adw::ComboRow::builder()
        .title("Claude Model")
        .subtitle("Haiku 5.5 is fastest & lowest cost (~$0.10 / $0.50 per MTok)")
        .use_markup(false)
        .model(&claude_model_sl)
        .selected(init_cl_idx)
        .build();
    let claude_refresh_btn = gtk4::Button::with_label("Refresh Models");
    claude_refresh_btn.set_valign(gtk4::Align::Center);
    let claude_custom_row = adw::EntryRow::builder()
        .title("Custom Claude Model ID")
        .text(&ai_cfg.anthropic_model)
        .visible(init_cl_idx as usize == ANTHROPIC_PRESET_MODELS.len())
        .build();
    let claude_covered_warn = adw::ActionRow::builder()
        .title("Covered Model Retention Warning")
        .subtitle("Fable / Mythos models carry mandatory 30-day retention under Anthropic's Covered Model policy.")
        .visible(is_anthropic_covered_model(&ai_cfg.anthropic_model))
        .use_markup(false)
        .build();

    {
        let c = Rc::clone(ctx);
        let custom_r = claude_custom_row.clone();
        let warn_r = claude_covered_warn.clone();
        claude_model_combo.connect_selected_notify(move |r| {
            let idx = r.selected() as usize;
            if let Some(&preset) = ANTHROPIC_PRESET_MODELS.get(idx) {
                custom_r.set_visible(false);
                warn_r.set_visible(false);
                c.ctrl.config.borrow_mut().ai.anthropic_model = preset.to_string();
                c.ctrl.save_config();
            } else {
                custom_r.set_visible(true);
                warn_r.set_visible(is_anthropic_covered_model(&custom_r.text()));
            }
        });
    }
    {
        let c = Rc::clone(ctx);
        let warn_r = claude_covered_warn.clone();
        claude_custom_row.connect_changed(move |e| {
            let txt = e.text().to_string();
            warn_r.set_visible(is_anthropic_covered_model(&txt));
            if validate_cloud_model_id(&txt).is_ok() {
                e.remove_css_class("error");
                c.ctrl.config.borrow_mut().ai.anthropic_model = txt.trim().to_string();
                c.ctrl.save_config();
            } else {
                e.add_css_class("error");
            }
        });
    }
    {
        let c = Rc::clone(ctx);
        let pw = prefs_win.clone();
        let custom_r = claude_custom_row.clone();
        claude_refresh_btn.connect_clicked(move |btn| {
            let session = c.ctrl.session_keys.borrow();
            let (key_opt, _) = load_api_key(AiProviderKind::Anthropic, &session);
            drop(session);
            let Some(key) = key_opt else {
                pw.add_toast(adw::Toast::new("Configure an Anthropic API key first."));
                return;
            };
            btn.set_sensitive(false);
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(list_anthropic_models(&key));
            });
            let btn2 = btn.clone();
            let pw2 = pw.clone();
            let cr2 = custom_r.clone();
            glib::timeout_add_local(Duration::from_millis(60), move || match rx.try_recv() {
                Ok(Ok(models)) => {
                    btn2.set_sensitive(true);
                    if let Some(first) = models.first() {
                        if cr2.is_visible() && cr2.text().trim().is_empty() {
                            cr2.set_text(first);
                        }
                    }
                    pw2.add_toast(adw::Toast::new(&format!(
                        "Found {} standard Claude model(s): {}",
                        models.len(),
                        models.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
                    )));
                    glib::ControlFlow::Break
                }
                Ok(Err(err)) => {
                    btn2.set_sensitive(true);
                    pw2.add_toast(adw::Toast::new(&err));
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    btn2.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            });
        });
    }
    claude_model_combo.add_suffix(&claude_refresh_btn);

    let claude_privacy_row = adw::ActionRow::builder()
        .title("Anthropic Commercial API Notice")
        .subtitle(
            "Anthropic does not train on API inputs/outputs by default. Standard backend retention is up to 30 days (longer if flagged for policy enforcement). Set a workspace spend limit in Console; note any app in the same unlocked desktop session can read Secret Service items.",
        )
        .use_markup(false)
        .build();

    claude_grp.add(&claude_key_row);
    claude_grp.add(&claude_status_row);
    claude_grp.add(&claude_model_combo);
    claude_grp.add(&claude_custom_row);
    claude_grp.add(&claude_covered_warn);
    claude_grp.add(&claude_privacy_row);
    ai_page.add(&claude_grp);

    // 3C. Ollama Local Group
    let ollama_grp = adw::PreferencesGroup::builder()
        .title("Ollama (100% Local)")
        .description("Restricted to loopback (127.0.0.1 / [::1] / localhost) and ignores HTTP_PROXY. Suggested models: gemma4:12b, gemma4:26b-a4b, qwen3.5:2b, qwen3:8b.")
        .build();

    let ollama_url_row = adw::EntryRow::builder()
        .title("Ollama Server URL (Loopback Only)")
        .text(&ai_cfg.ollama_url)
        .build();
    {
        let c = Rc::clone(ctx);
        ollama_url_row.connect_changed(move |e| {
            let txt = e.text().to_string();
            match validate_loopback_url(&txt) {
                Ok(norm) => {
                    e.remove_css_class("error");
                    c.ctrl.config.borrow_mut().ai.ollama_url = norm;
                    c.ctrl.save_config();
                }
                Err(_) => e.add_css_class("error"),
            }
        });
    }

    let ollama_model_row = adw::EntryRow::builder()
        .title("Ollama Model")
        .text(&ai_cfg.ollama_model)
        .build();
    {
        let c = Rc::clone(ctx);
        ollama_model_row.connect_changed(move |e| {
            c.ctrl.config.borrow_mut().ai.ollama_model = e.text().trim().to_string();
            c.ctrl.save_config();
        });
    }

    let ollama_detected_row = adw::ActionRow::builder()
        .title("Discover Installed Models")
        .subtitle(format!(
            "Suggested: {}",
            OLLAMA_SUGGESTED_MODELS.join(", ")
        ))
        .use_markup(false)
        .build();
    let ollama_refresh_btn = gtk4::Button::with_label("Refresh Models");
    ollama_refresh_btn.set_valign(gtk4::Align::Center);
    {
        let c = Rc::clone(ctx);
        let pw = prefs_win.clone();
        let det_row = ollama_detected_row.clone();
        let mod_row = ollama_model_row.clone();
        ollama_refresh_btn.connect_clicked(move |btn| {
            let url = c.ctrl.config.borrow().ai.ollama_url.clone();
            btn.set_sensitive(false);
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(list_local_models(AiProviderKind::Ollama, &url));
            });
            let btn2 = btn.clone();
            let pw2 = pw.clone();
            let det2 = det_row.clone();
            let mod2 = mod_row.clone();
            glib::timeout_add_local(Duration::from_millis(60), move || match rx.try_recv() {
                Ok(Ok(models)) => {
                    btn2.set_sensitive(true);
                    if models.is_empty() {
                        det2.set_subtitle("No models installed yet — run `ollama pull gemma4:12b`");
                    } else {
                        det2.set_subtitle(&format!("Installed: {}", models.join(", ")));
                        if mod2.text().trim().is_empty() {
                            mod2.set_text(&models[0]);
                        }
                    }
                    pw2.add_toast(adw::Toast::new(&format!(
                        "Detected {} Ollama model(s).",
                        models.len()
                    )));
                    glib::ControlFlow::Break
                }
                Ok(Err(err)) => {
                    btn2.set_sensitive(true);
                    det2.set_subtitle(&err);
                    pw2.add_toast(adw::Toast::new(&err));
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    btn2.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            });
        });
    }
    ollama_detected_row.add_suffix(&ollama_refresh_btn);

    ollama_grp.add(&ollama_url_row);
    ollama_grp.add(&ollama_model_row);
    ollama_grp.add(&ollama_detected_row);
    ai_page.add(&ollama_grp);

    // 3D. OpenAI-Compatible Local Server Group
    let oai_grp = adw::PreferencesGroup::builder()
        .title("OpenAI-Compatible Local Server")
        .description("Works with llama.cpp (llama-server), LM Studio, or Jan. Strictly restricted to loopback (127.0.0.1 / [::1] / localhost) and ignores HTTP_PROXY.")
        .build();

    let oai_url_row = adw::EntryRow::builder()
        .title("Local Server Base URL (Loopback Only)")
        .text(&ai_cfg.local_openai_url)
        .build();
    {
        let c = Rc::clone(ctx);
        oai_url_row.connect_changed(move |e| {
            let txt = e.text().to_string();
            match validate_loopback_url(&txt) {
                Ok(norm) => {
                    e.remove_css_class("error");
                    c.ctrl.config.borrow_mut().ai.local_openai_url = norm;
                    c.ctrl.save_config();
                }
                Err(_) => e.add_css_class("error"),
            }
        });
    }

    let oai_model_row = adw::EntryRow::builder()
        .title("Model ID")
        .text(&ai_cfg.local_openai_model)
        .build();
    {
        let c = Rc::clone(ctx);
        oai_model_row.connect_changed(move |e| {
            c.ctrl.config.borrow_mut().ai.local_openai_model = e.text().trim().to_string();
            c.ctrl.save_config();
        });
    }

    let oai_detected_row = adw::ActionRow::builder()
        .title("Discover Server Models (/v1/models)")
        .subtitle("Click Refresh to auto-detect loaded local models")
        .use_markup(false)
        .build();
    let oai_refresh_btn = gtk4::Button::with_label("Refresh Models");
    oai_refresh_btn.set_valign(gtk4::Align::Center);
    {
        let c = Rc::clone(ctx);
        let pw = prefs_win.clone();
        let det_row = oai_detected_row.clone();
        let mod_row = oai_model_row.clone();
        oai_refresh_btn.connect_clicked(move |btn| {
            let url = c.ctrl.config.borrow().ai.local_openai_url.clone();
            btn.set_sensitive(false);
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(list_local_models(AiProviderKind::OpenAiLocal, &url));
            });
            let btn2 = btn.clone();
            let pw2 = pw.clone();
            let det2 = det_row.clone();
            let mod2 = mod_row.clone();
            glib::timeout_add_local(Duration::from_millis(60), move || match rx.try_recv() {
                Ok(Ok(models)) => {
                    btn2.set_sensitive(true);
                    if models.is_empty() {
                        det2.set_subtitle("Server responded with 0 models.");
                    } else {
                        det2.set_subtitle(&format!("Available: {}", models.join(", ")));
                        if mod2.text().trim().is_empty() {
                            mod2.set_text(&models[0]);
                        }
                    }
                    pw2.add_toast(adw::Toast::new(&format!(
                        "Detected {} local server model(s).",
                        models.len()
                    )));
                    glib::ControlFlow::Break
                }
                Ok(Err(err)) => {
                    btn2.set_sensitive(true);
                    det2.set_subtitle(&err);
                    pw2.add_toast(adw::Toast::new(&err));
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    btn2.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            });
        });
    }
    oai_detected_row.add_suffix(&oai_refresh_btn);

    oai_grp.add(&oai_url_row);
    oai_grp.add(&oai_model_row);
    oai_grp.add(&oai_detected_row);
    ai_page.add(&oai_grp);

    // Sync visible provider config group
    let sync_groups = {
        let g = gemini_grp.clone();
        let cl = claude_grp.clone();
        let o = ollama_grp.clone();
        let oa = oai_grp.clone();
        Rc::new(move |kind: AiProviderKind| {
            g.set_visible(kind == AiProviderKind::Gemini);
            cl.set_visible(kind == AiProviderKind::Anthropic);
            o.set_visible(kind == AiProviderKind::Ollama);
            oa.set_visible(kind == AiProviderKind::OpenAiLocal);
        })
    };
    sync_groups(ai_cfg.provider);
    {
        let c = Rc::clone(ctx);
        let sync = Rc::clone(&sync_groups);
        provider_row.connect_selected_notify(move |r| {
            let idx = r.selected() as usize;
            if let Some(&kind) = provider_list.get(idx) {
                c.ctrl.config.borrow_mut().ai.provider = kind;
                c.ctrl.save_config();
                sync(kind);
            }
        });
    }

    // 4. Privacy Guarantees summary group
    let guar_grp = adw::PreferencesGroup::builder()
        .title("Privacy Guarantees")
        .build();
    let guar_row = adw::ActionRow::builder()
        .title("Never Sent by Filbert")
        .subtitle(
            "File contents • Real filenames • Usernames / $HOME paths • Extended attributes (origin URLs, tags, comments) • Existing rules in config.json • Zero network code in filbert-daemon.",
        )
        .use_markup(false)
        .build();
    guar_grp.add(&guar_row);
    ai_page.add(&guar_grp);

    ai_page
}

fn prompt_add_folder(ctx: &Rc<UiContext>) {
    let dialog = gtk4::FileDialog::builder()
        .title("Select Folder to Watch")
        .build();
    let c = Rc::clone(ctx);
    dialog.select_folder(Some(&ctx.win), gtk4::gio::Cancellable::NONE, move |res| {
        if let Ok(file) = res {
            if let Some(path) = file.path() {
                add_watched_folder(&c, path);
            }
        }
    });
}

fn add_watched_folder(ctx: &Rc<UiContext>, path: PathBuf) {
    let existing = ctx
        .ctrl
        .config
        .borrow()
        .folders
        .iter()
        .find(|f| f.path == path)
        .map(|f| f.id.clone());
    if let Some(id) = existing {
        *ctx.active_view.borrow_mut() = ActiveView::Folder(id);
        render_all(ctx);
        ctx.toast("That folder is already watched.");
        return;
    }
    let folder = FolderWatch::new(path);
    let fid = folder.id.clone();
    ctx.ctrl.config.borrow_mut().folders.push(folder);
    ctx.ctrl.save_config();
    *ctx.active_view.borrow_mut() = ActiveView::Folder(fid);
    render_all(ctx);
    refresh_daemon_pill(ctx);
    ctx.toast("Folder added to watch list.");
}

fn open_new_rule_for_folder(ctx: &Rc<UiContext>, folder_id: &str) {
    let Some((fpath, fname)) = ctx
        .ctrl
        .config
        .borrow()
        .folders
        .iter()
        .find(|f| f.id == folder_id)
        .map(|f| (f.path.clone(), f.name.clone()))
    else {
        return;
    };
    let rule = Rule::new("New Rule");
    let c2 = Rc::clone(ctx);
    let fid2 = folder_id.to_string();
    open_rule_editor(&ctx.win, rule, fpath, fname, true, move |saved| {
        if let Some(f) = c2
            .ctrl
            .config
            .borrow_mut()
            .folders
            .iter_mut()
            .find(|f| f.id == fid2)
        {
            f.rules.push(saved);
        }
        c2.ctrl.save_config();
        render_all(&c2);
        c2.toast("Rule created.");
    });
}

fn trigger_run_now(ctx: &Rc<UiContext>, folder_id: Option<&str>) {
    let reps = ctx.ctrl.run_now(folder_id);
    let matched: usize = reps.iter().map(|r| r.matched_files).sum();
    let acted: usize = reps.iter().map(|r| r.actions_executed).sum();
    let errors: usize = reps.iter().map(|r| r.errors).sum();
    if errors > 0 {
        ctx.toast(&format!(
            "Run complete: {acted} processed, {errors} error(s) — check Activity Log."
        ));
    } else {
        ctx.toast(&format!("Run complete: {matched} matched, {acted} processed."));
    }
    render_all(ctx);
    refresh_daemon_pill(ctx);
}

fn export_active_folder_rules(ctx: &Rc<UiContext>) {
    let ActiveView::Folder(ref fid) = *ctx.active_view.borrow() else {
        ctx.toast("Select a watched folder first.");
        return;
    };
    let Some(rules) = ctx
        .ctrl
        .config
        .borrow()
        .folders
        .iter()
        .find(|f| f.id == *fid)
        .map(|f| f.rules.clone())
    else {
        return;
    };
    let dlg = gtk4::FileDialog::builder()
        .title("Export Rules as JSON")
        .initial_name("filbert-rules.json")
        .build();
    let c = Rc::clone(ctx);
    dlg.save(Some(&ctx.win), gtk4::gio::Cancellable::NONE, move |res| {
        if let Ok(file) = res {
            if let Some(path) = file.path() {
                match serde_json::to_string_pretty(&rules)
                    .map_err(|e| e.to_string())
                    .and_then(|s| std::fs::write(&path, s).map_err(|e| e.to_string()))
                {
                    Ok(()) => c.toast("Exported rules."),
                    Err(e) => c.toast(&format!("Export failed: {e}")),
                }
            }
        }
    });
}

fn import_rules_into_active_folder(ctx: &Rc<UiContext>) {
    let fid_opt = match *ctx.active_view.borrow() {
        ActiveView::Folder(ref fid) => Some(fid.clone()),
        _ => ctx.ctrl.config.borrow().folders.first().map(|f| f.id.clone()),
    };
    let Some(fid) = fid_opt else {
        ctx.toast("Add a watched folder before importing rules.");
        return;
    };
    let dlg = gtk4::FileDialog::builder()
        .title("Import Rules JSON")
        .build();
    let c = Rc::clone(ctx);
    dlg.open(Some(&ctx.win), gtk4::gio::Cancellable::NONE, move |res| {
        if let Ok(file) = res {
            if let Some(path) = file.path() {
                let parsed = std::fs::read_to_string(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|raw| {
                        serde_json::from_str::<Vec<Rule>>(&raw).map_err(|e| e.to_string())
                    });
                match parsed {
                    Ok(mut rules) => {
                        for r in &mut rules {
                            r.id = Uuid::new_v4().to_string();
                        }
                        let count = rules.len();
                        if let Some(f) = c
                            .ctrl
                            .config
                            .borrow_mut()
                            .folders
                            .iter_mut()
                            .find(|f| f.id == fid)
                        {
                            f.rules.extend(rules);
                        }
                        c.ctrl.save_config();
                        render_all(&c);
                        c.toast(&format!("Imported {count} rule(s)."));
                    }
                    Err(e) => c.toast(&format!("Import failed: {e}")),
                }
            }
        }
    });
}

fn make_stat_card(label: &str, value: &str) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.add_css_class("preview-card");
    let v = gtk4::Label::builder().label(value).xalign(0.0).build();
    v.add_css_class("stat-value");
    let l = gtk4::Label::builder().label(label).xalign(0.0).build();
    l.add_css_class("stat-label");
    card.append(&v);
    card.append(&l);
    card
}

fn clear_box(b: &gtk4::Box) {
    while let Some(child) = b.first_child() {
        b.remove(&child);
    }
}
