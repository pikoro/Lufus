//! Native GTK4 + libadwaita UI for Lufus (enabled via `--features gtk4`),
//! fully internationalized across all 38 bundled Rufus 4.16 languages with
//! automatic system locale detection, RTL layout support, and live language switching.

#![cfg(feature = "gtk4")]

use crate::i18n::{detect_system_locale, find_locale, SUPPORTED_LOCALES};
use crate::state::{run_privileged_helper, GuiState};
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use lufus_core::{
    FileSystem, LinuxDistroPreset, LinuxImageOption, PartitionScheme, WindowsImageOption,
};
use lufus_ipc::{HelperMessage, HelperRequest};
use lufus_net::{
    build_secure_client, default_catalog_families, download_to_file, CatalogCategory,
    IsoCatalogEntry,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

const APP_ID: &str = "org.lufus.Lufus";

#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    pub lang_override: Option<String>,
    pub open_lang_dialog: bool,
    pub screenshot_path: Option<String>,
}

pub fn run(opts: LaunchOptions) {
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let opts_rc = Rc::new(opts);
    app.connect_activate(move |app| {
        let state = Rc::new(RefCell::new(GuiState::default()));
        if let Some(lang) = &opts_rc.lang_override {
            state.borrow_mut().set_language(Some(lang.clone()), false);
        }
        state.borrow_mut().refresh_drives();
        build_main_window(app, state, (*opts_rc).clone());
    });
    // Pass empty args to GTK so our custom `--lang`/`--screenshot` flags aren't rejected
    app.run_with_args::<&str>(&[]);
}

enum UiEvent {
    Progress { fraction: f64, text: String },
    DownloadFinished(PathBuf),
    FormatCompleted(String),
    Error(String),
}

fn build_main_window(
    app: &adw::Application,
    state: Rc<RefCell<GuiState>>,
    launch_opts: LaunchOptions,
) {
    // Apply LTR/RTL layout direction for the active locale (Arabic, Hebrew, Persian -> RTL)
    let is_rtl = state.borrow().catalog.is_rtl;
    gtk4::Widget::set_default_direction(if is_rtl {
        gtk4::TextDirection::Rtl
    } else {
        gtk4::TextDirection::Ltr
    });

    // Snapshot commonly used localized strings
    let t = |key: &str| -> String { state.borrow().tr(key).to_string() };

    let (ev_tx, ev_rx) = mpsc::channel::<UiEvent>();
    let cancel_flag = Arc::new(AtomicBool::new(false));

    let header = adw::HeaderBar::new();
    let refresh_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    refresh_btn.set_tooltip_text(Some(&t("Device")));
    header.pack_start(&refresh_btn);

    let active_loc = find_locale(&state.borrow().catalog.locale_code)
        .unwrap_or(&SUPPORTED_LOCALES[0]);
    let lang_btn = gtk4::Button::with_label(active_loc.flag);
    lang_btn.set_tooltip_text(Some(&format!("{} — {}", t("Language"), active_loc.display_name)));
    header.pack_end(&lang_btn);

    let about_btn = gtk4::Button::from_icon_name("help-about-symbolic");
    about_btn.set_tooltip_text(Some(&t("About Rufus").replace("Rufus", "Lufus")));
    header.pack_end(&about_btn);

    // Drive Properties group
    let drive_group = adw::PreferencesGroup::builder()
        .title(&t("Drive Properties"))
        .build();

    let device_model = gtk4::StringList::new(&[]);
    let device_row = adw::ComboRow::builder()
        .title(&t("Device"))
        .model(&device_model)
        .build();
    drive_group.add(&device_row);

    let iso_subtitle = state
        .borrow()
        .selected_iso
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| t("No image selected"));
    let iso_row = adw::ActionRow::builder()
        .title(&t("Boot selection"))
        .subtitle(&iso_subtitle)
        .build();
    let iso_btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    iso_btn_box.set_valign(gtk4::Align::Center);
    let select_iso_btn = gtk4::Button::with_label(&t("Select"));
    let download_iso_btn = gtk4::Button::builder()
        .label(&t("Download"))
        .tooltip_text(&t("Download ISO Image"))
        .build();
    iso_btn_box.append(&select_iso_btn);
    iso_btn_box.append(&download_iso_btn);
    iso_row.add_suffix(&iso_btn_box);
    drive_group.add(&iso_row);

    let no_iso_txt = t("No image selected");
    let image_opt_model = gtk4::StringList::new(&[no_iso_txt.as_str()]);
    let image_opt_row = adw::ComboRow::builder()
        .title(&t("Image Option"))
        .model(&image_opt_model)
        .sensitive(false)
        .build();
    drive_group.add(&image_opt_row);

    let gpt_label = format!("GPT ({})", t("UEFI (non CSM)"));
    let mbr_label = format!("MBR ({})", t("BIOS or UEFI"));
    let scheme_model = gtk4::StringList::new(&[gpt_label.as_str(), mbr_label.as_str()]);
    let scheme_row = adw::ComboRow::builder()
        .title(&t("Partition scheme"))
        .model(&scheme_model)
        .build();
    drive_group.add(&scheme_row);

    let adv_drive = adw::ExpanderRow::builder()
        .title(&t("advanced drive properties"))
        .build();
    let show_hdds = adw::SwitchRow::builder()
        .title(&t("List USB Hard Drives"))
        .subtitle("Alt+F")
        .active(state.borrow().settings.enable_usb_hdds)
        .build();
    adv_drive.add_row(&show_hdds);
    drive_group.add(&adv_drive);

    // Format Options group
    let fmt_group = adw::PreferencesGroup::builder()
        .title(&t("Format Options"))
        .build();

    let label_row = adw::EntryRow::builder()
        .title(&t("Volume label"))
        .text(&state.borrow().volume_label)
        .build();
    fmt_group.add(&label_row);

    let fs_model = gtk4::StringList::new(&["NTFS", "Large FAT32", "exFAT", "ext4", "ext3", "UDF"]);
    let fs_row = adw::ComboRow::builder()
        .title(&t("File system"))
        .model(&fs_model)
        .build();
    fmt_group.add(&fs_row);

    let quick_row = adw::SwitchRow::builder()
        .title(&t("Quick format"))
        .active(state.borrow().quick_format)
        .build();
    fmt_group.add(&quick_row);

    let dry_run_row = adw::SwitchRow::builder()
        .title("Dry run")
        .subtitle("Preview planned commands without writing to disk")
        .active(state.borrow().dry_run)
        .build();
    fmt_group.add(&dry_run_row);

    // Status & Start button
    let progress = gtk4::ProgressBar::new();
    progress.set_show_text(true);
    progress.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    progress.set_text(Some(&t("READY")));

    let start_btn = gtk4::Button::builder()
        .label(&t("Start"))
        .css_classes(["suggested-action", "pill"])
        .build();

    let page = adw::PreferencesPage::new();
    page.add(&drive_group);
    page.add(&fmt_group);

    let bottom_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    bottom_box.set_margin_start(16);
    bottom_box.set_margin_end(16);
    bottom_box.set_margin_bottom(16);
    bottom_box.append(&progress);
    bottom_box.append(&start_btn);

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root.append(&header);
    root.append(&page);
    root.append(&bottom_box);

    let title_str = format!("Lufus {} [{}]", env!("CARGO_PKG_VERSION"), state.borrow().catalog.locale_code);
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title(&title_str)
        .default_width(520)
        .default_height(720)
        .content(&root)
        .build();

    // Populate initial drive dropdown & sync ISO controls if already selected
    populate_devices(&state, &device_model);
    if state.borrow().iso_report.is_some() {
        sync_ui_for_selected_iso(&state, &label_row, &image_opt_model, &image_opt_row, &fs_row);
    }

    // Poll background worker events on the GTK main loop
    {
        let st = Rc::clone(&state);
        let prog = progress.clone();
        let irow = iso_row.clone();
        let lrow = label_row.clone();
        let sbtn = start_btn.clone();
        let im_model = image_opt_model.clone();
        let im_row = image_opt_row.clone();
        let f_row = fs_row.clone();
        glib::timeout_add_local(Duration::from_millis(100), move || {
            while let Ok(ev) = ev_rx.try_recv() {
                match ev {
                    UiEvent::Progress { fraction, text } => {
                        let clamped = fraction.clamp(0.0, 1.0);
                        prog.set_fraction(clamped);
                        prog.set_text(Some(&format!("{:.0}% — {text}", clamped * 100.0)));
                    }
                    UiEvent::DownloadFinished(path) => {
                        let ready_txt = {
                            let mut s = st.borrow_mut();
                            s.select_iso(path.clone());
                            s.tr("READY").to_string()
                        };
                        irow.set_subtitle(&path.display().to_string());
                        sync_ui_for_selected_iso(&st, &lrow, &im_model, &im_row, &f_row);
                        prog.set_fraction(1.0);
                        prog.set_text(Some(&ready_txt));
                        sbtn.set_sensitive(true);
                    }
                    UiEvent::FormatCompleted(msg) => {
                        prog.set_fraction(1.0);
                        prog.set_text(Some(&msg));
                        sbtn.set_sensitive(true);
                    }
                    UiEvent::Error(err) => {
                        prog.set_fraction(0.0);
                        prog.set_text(Some(&format!("ERROR: {err}")));
                        sbtn.set_sensitive(true);
                    }
                }
            }
            glib::ControlFlow::Continue
        });
    }

    // Wire device selection
    let st_dev = Rc::clone(&state);
    device_row.connect_selected_notify(move |r| {
        let idx = r.selected() as usize;
        let mut s = st_dev.borrow_mut();
        s.selected_drive_idx = if idx < s.drives.len() { Some(idx) } else { None };
    });

    // Wire "List USB Hard Drives" toggle
    let st_hdd = Rc::clone(&state);
    let dm_hdd = device_model.clone();
    show_hdds.connect_active_notify(move |sw| {
        {
            let mut s = st_hdd.borrow_mut();
            s.settings.enable_usb_hdds = sw.is_active();
            s.refresh_drives();
        }
        populate_devices(&st_hdd, &dm_hdd);
    });

    // Wire Language Selection button
    {
        let app_c = app.clone();
        let win_c = window.clone();
        let st_c = Rc::clone(&state);
        lang_btn.connect_clicked(move |_| {
            show_language_dialog(&app_c, &win_c, Rc::clone(&st_c), None);
        });
    }

    // Wire About button
    let win_about = window.clone();
    about_btn.connect_clicked(move |_| {
        let about = adw::AboutDialog::builder()
            .application_name("Lufus")
            .application_icon("org.lufus.Lufus")
            .version(env!("CARGO_PKG_VERSION"))
            .developer_name("Aaron (pikoro)")
            .website("https://github.com/pikoro/Lufus")
            .issue_url("https://github.com/pikoro/Lufus/issues")
            .license_type(gtk4::License::Gpl30)
            .comments("Native Linux port of Rufus 4.16 in Rust, with 38 bundled languages and standalone native Linux bcdboot, bcdedit, and dism utilities for Windows To Go.")
            .build();
        about.present(Some(&win_about));
    });

    // Wire Refresh button
    let st_ref = Rc::clone(&state);
    let dm_ref = device_model.clone();
    refresh_btn.connect_clicked(move |_| {
        st_ref.borrow_mut().refresh_drives();
        populate_devices(&st_ref, &dm_ref);
    });

    // Wire ISO file chooser
    let st_iso = Rc::clone(&state);
    let win_iso = window.clone();
    let iso_row_c = iso_row.clone();
    let label_row_c = label_row.clone();
    let im_model_c = image_opt_model.clone();
    let im_row_c = image_opt_row.clone();
    let f_row_c = fs_row.clone();
    select_iso_btn.connect_clicked(move |_| {
        let title = st_iso.borrow().tr("Select").to_string();
        let dialog = gtk4::FileDialog::builder().title(&title).build();
        let st = Rc::clone(&st_iso);
        let row = iso_row_c.clone();
        let lrow = label_row_c.clone();
        let im_m = im_model_c.clone();
        let im_r = im_row_c.clone();
        let fr = f_row_c.clone();
        dialog.open(Some(&win_iso), gtk4::gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res {
                if let Some(path) = file.path() {
                    st.borrow_mut().select_iso(path.clone());
                    row.set_subtitle(&path.display().to_string());
                    sync_ui_for_selected_iso(&st, &lrow, &im_m, &im_r, &fr);
                }
            }
        });
    });

    // Wire Download ISO dialog (Windows, Linux, UEFI Shell)
    let win_dl = window.clone();
    let st_dl = Rc::clone(&state);
    let tx_dl = ev_tx.clone();
    let cancel_dl = Arc::clone(&cancel_flag);
    download_iso_btn.connect_clicked(move |_| {
        show_download_dialog(&win_dl, Rc::clone(&st_dl), tx_dl.clone(), Arc::clone(&cancel_dl));
    });

    // Wire Scheme / Image Option / FS selectors
    let st_opt = Rc::clone(&state);
    image_opt_row.connect_selected_notify(move |r| {
        let mut s = st_opt.borrow_mut();
        if s.is_windows_iso() {
            s.windows_option = if r.selected() == 1 {
                WindowsImageOption::WindowsToGo
            } else {
                WindowsImageOption::StandardInstallation
            };
        } else if s.is_linux_iso() {
            s.linux_option = if r.selected() == 1 {
                LinuxImageOption::PreconfiguredUnattended
            } else {
                LinuxImageOption::StandardLiveOrInstaller
            };
        }
    });

    let st_sch = Rc::clone(&state);
    scheme_row.connect_selected_notify(move |r| {
        st_sch.borrow_mut().partition_scheme = if r.selected() == 0 {
            PartitionScheme::Gpt
        } else {
            PartitionScheme::Mbr
        };
    });

    let st_fs = Rc::clone(&state);
    fs_row.connect_selected_notify(move |r| {
        st_fs.borrow_mut().filesystem = match r.selected() {
            0 => FileSystem::Ntfs,
            1 => FileSystem::LargeFat32,
            2 => FileSystem::ExFat,
            3 => FileSystem::Ext4,
            4 => FileSystem::Ext3,
            _ => FileSystem::Udf,
        };
    });

    // Wire START button
    let st_start = Rc::clone(&state);
    let win_start = window.clone();
    let drow_start = device_row.clone();
    let lrow_start = label_row.clone();
    let qrow_start = quick_row.clone();
    let drrow_start = dry_run_row.clone();
    let tx_start = ev_tx.clone();
    let sbtn_c = start_btn.clone();
    start_btn.connect_clicked(move |_| {
        let (is_windows_iso, is_linux_preconfig) = {
            let mut s = st_start.borrow_mut();
            let sel_idx = drow_start.selected() as usize;
            s.selected_drive_idx = if sel_idx < s.drives.len() {
                Some(sel_idx)
            } else {
                None
            };
            s.volume_label = lrow_start.text().to_string();
            s.quick_format = qrow_start.is_active();
            s.dry_run = drrow_start.is_active();
            if s.selected_drive_idx.is_none() {
                let _ = tx_start.send(UiEvent::Error("No target USB device selected".into()));
                return;
            }
            (
                s.is_windows_iso(),
                s.is_linux_iso() && s.linux_option == LinuxImageOption::PreconfiguredUnattended,
            )
        };

        if is_windows_iso {
            show_wue_dialog(
                &win_start,
                Rc::clone(&st_start),
                tx_start.clone(),
                sbtn_c.clone(),
            );
        } else if is_linux_preconfig {
            show_linux_preconfig_dialog(
                &win_start,
                Rc::clone(&st_start),
                tx_start.clone(),
                sbtn_c.clone(),
            );
        } else {
            proceed_after_wue(&win_start, &st_start, tx_start.clone(), sbtn_c.clone());
        }
    });

    window.present();

    // Optional automated screenshot / language dialog preview mode
    if launch_opts.open_lang_dialog {
        let app_c = app.clone();
        let win_c = window.clone();
        let st_c = Rc::clone(&state);
        let shot = launch_opts.screenshot_path.clone();
        glib::timeout_add_local_once(Duration::from_millis(350), move || {
            show_language_dialog(&app_c, &win_c, st_c, shot);
        });
    } else if let Some(shot_path) = launch_opts.screenshot_path {
        let win_c = window.clone();
        let app_c = app.clone();
        glib::timeout_add_local_once(Duration::from_millis(450), move || {
            capture_widget_png(win_c.upcast_ref::<gtk4::Widget>(), &shot_path);
            app_c.quit();
        });
    }
}

fn capture_widget_png(widget: &gtk4::Widget, path: &str) {
    let paintable = gtk4::WidgetPaintable::new(Some(widget));
    let w = widget.width().max(1) as f32;
    let h = widget.height().max(1) as f32;
    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
    if let Some(node) = snapshot.to_node() {
        if let Some(native) = widget.native() {
            if let Some(renderer) = native.renderer() {
                let rect = gtk4::graphene::Rect::new(0.0, 0.0, w, h);
                let texture = renderer.render_texture(node, Some(&rect));
                let _ = texture.save_to_png(path);
            }
        }
    }
}

fn show_language_dialog(
    app: &adw::Application,
    parent: &adw::ApplicationWindow,
    state: Rc<RefCell<GuiState>>,
    screenshot_path: Option<String>,
) {
    let (title, active_override, active_code) = {
        let s = state.borrow();
        (
            s.tr("Language").to_string(),
            s.settings.locale.clone(),
            s.catalog.locale_code.clone(),
        )
    };
    let sys_loc = detect_system_locale();

    let header = adw::HeaderBar::new();
    let list_box = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();

    // Row 0: System Default
    let sys_row = adw::ActionRow::builder()
        .title(&format!("{} System Default — {}", sys_loc.flag, sys_loc.display_name))
        .subtitle(sys_loc.code)
        .activatable(true)
        .build();
    if active_override.is_none() {
        sys_row.add_suffix(&gtk4::Image::from_icon_name("object-select-symbolic"));
    }
    list_box.append(&sys_row);

    // Rows 1..=38: All 38 supported languages
    let mut lang_rows: Vec<(adw::ActionRow, &'static str)> = Vec::with_capacity(SUPPORTED_LOCALES.len());
    for loc in SUPPORTED_LOCALES {
        let row = adw::ActionRow::builder()
            .title(&format!("{} {}", loc.flag, loc.display_name))
            .subtitle(loc.code)
            .activatable(true)
            .build();
        if active_override.is_some() && active_code.eq_ignore_ascii_case(loc.code) {
            row.add_suffix(&gtk4::Image::from_icon_name("object-select-symbolic"));
        }
        list_box.append(&row);
        lang_rows.push((row, loc.code));
    }

    let scrolled = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&list_box)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();

    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    content.append(&header);
    content.append(&scrolled);

    let dlg = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(&title)
        .default_width(440)
        .default_height(540)
        .content(&content)
        .build();

    // Wire System Default click
    {
        let app_c = app.clone();
        let parent_c = parent.clone();
        let dlg_c = dlg.clone();
        let st_c = Rc::clone(&state);
        sys_row.connect_activated(move |_| {
            st_c.borrow_mut().set_language(None, true);
            dlg_c.close();
            parent_c.close();
            build_main_window(&app_c, Rc::clone(&st_c), LaunchOptions::default());
        });
    }

    // Wire each language row click
    for (row, code) in lang_rows {
        let app_c = app.clone();
        let parent_c = parent.clone();
        let dlg_c = dlg.clone();
        let st_c = Rc::clone(&state);
        row.connect_activated(move |_| {
            st_c.borrow_mut().set_language(Some(code.to_string()), true);
            dlg_c.close();
            parent_c.close();
            build_main_window(&app_c, Rc::clone(&st_c), LaunchOptions::default());
        });
    }

    dlg.present();

    if let Some(shot_path) = screenshot_path {
        let dlg_c = dlg.clone();
        let app_c = app.clone();
        glib::timeout_add_local_once(Duration::from_millis(450), move || {
            capture_widget_png(dlg_c.upcast_ref::<gtk4::Widget>(), &shot_path);
            app_c.quit();
        });
    }
}

fn proceed_after_wue(
    win_start: &adw::ApplicationWindow,
    state: &Rc<RefCell<GuiState>>,
    tx_start: mpsc::Sender<UiEvent>,
    sbtn_c: gtk4::Button,
) {
    let is_dry_run = state.borrow().dry_run;
    if is_dry_run {
        show_dry_run_dialog(win_start, state, tx_start);
    } else {
        confirm_and_start_format(win_start, state, tx_start, sbtn_c);
    }
}

fn show_dry_run_dialog(
    parent: &adw::ApplicationWindow,
    state: &Rc<RefCell<GuiState>>,
    tx_start: mpsc::Sender<UiEvent>,
) {
    let (plan, close_lbl) = {
        let s = state.borrow();
        let Some(req) = s.build_format_request() else {
            let _ = tx_start.send(UiEvent::Error("No target USB device selected".into()));
            return;
        };
        (s.build_dry_run_plan(&req), s.tr("Close").to_string())
    };

    let header = adw::HeaderBar::new();
    let tv = gtk4::TextView::builder()
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .top_margin(12)
        .bottom_margin(12)
        .left_margin(12)
        .right_margin(12)
        .build();
    tv.buffer().set_text(&plan);

    let scrolled = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&tv)
        .build();

    let btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    btn_box.set_halign(gtk4::Align::End);
    btn_box.set_margin_top(8);
    btn_box.set_margin_bottom(12);
    btn_box.set_margin_start(12);
    btn_box.set_margin_end(12);

    let copy_btn = gtk4::Button::with_label("Copy");
    let close_btn = gtk4::Button::builder()
        .label(&close_lbl)
        .css_classes(["suggested-action"])
        .build();
    btn_box.append(&copy_btn);
    btn_box.append(&close_btn);

    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    content.append(&header);
    content.append(&scrolled);
    content.append(&btn_box);

    let dlg = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title("Dry Run — Planned Operations")
        .default_width(720)
        .default_height(560)
        .content(&content)
        .build();

    let plan_copy = plan.clone();
    let dlg_copy = dlg.clone();
    copy_btn.connect_clicked(move |_| {
        dlg_copy.clipboard().set_text(&plan_copy);
    });

    let dlg_close = dlg.clone();
    close_btn.connect_clicked(move |_| dlg_close.close());

    dlg.present();
}

fn confirm_and_start_format(
    win_start: &adw::ApplicationWindow,
    state: &Rc<RefCell<GuiState>>,
    tx_start: mpsc::Sender<UiEvent>,
    sbtn_c: gtk4::Button,
) {
    let (req, drive_details, cancel_lbl, ok_lbl) = {
        let s = state.borrow();
        let Some(req) = s.build_format_request() else {
            let _ = tx_start.send(UiEvent::Error("No target USB device selected".into()));
            return;
        };
        let drive = s.selected_drive_idx.and_then(|i| s.drives.get(i));
        let details = if let Some(d) = drive {
            let gib = d.size_bytes as f64 / 1_073_741_824.0;
            format!(
                "Device:   {}\nModel:    {} {} ({:.1} GiB)\nSerial:   {}\nMounts:   {:?}\nToken:    {}",
                d.device_path.display(),
                d.vendor,
                d.model,
                gib,
                d.serial.as_deref().unwrap_or("(none)"),
                d.mounted_partitions,
                d.safety_token
            )
        } else {
            format!("Device: {}", req.device_path.display())
        };
        (
            req,
            details,
            s.tr("Cancel").to_string(),
            s.tr("OK").to_string(),
        )
    };

    let alert = adw::AlertDialog::builder()
        .heading("Confirm Destructive Operation")
        .body(format!(
            "ALL DATA ON THE FOLLOWING DEVICE WILL BE DESTROYED:\n\n{drive_details}\n\nProceed with formatting ONLY this device?"
        ))
        .build();
    alert.add_response("cancel", &cancel_lbl);
    alert.add_response("proceed", &ok_lbl);
    alert.set_response_appearance("proceed", adw::ResponseAppearance::Destructive);
    alert.set_default_response(Some("cancel"));

    let tx = tx_start.clone();
    let sbtn = sbtn_c.clone();
    alert.choose(win_start, gtk4::gio::Cancellable::NONE, move |resp| {
        if resp == "proceed" {
            sbtn.set_sensitive(false);
            let _ = tx.send(UiEvent::Progress {
                fraction: 0.01,
                text: "Requesting elevated privileges...".into(),
            });
            let tx_bg = tx.clone();
            let req_bg = req.clone();
            std::thread::spawn(move || {
                let helper = resolve_helper_path();
                let ipc_req = HelperRequest::Format {
                    request: Box::new(req_bg),
                };
                if let Err(e) = run_privileged_helper(&helper, &ipc_req, |msg| match msg {
                    HelperMessage::Progress(p) => {
                        let _ = tx_bg.send(UiEvent::Progress {
                            fraction: f64::from(p.percent) / 100.0,
                            text: p.message,
                        });
                    }
                    HelperMessage::Completed { message } => {
                        let _ = tx_bg.send(UiEvent::FormatCompleted(message));
                    }
                    HelperMessage::Error { message, .. } => {
                        let _ = tx_bg.send(UiEvent::Error(message));
                    }
                    _ => {}
                }) {
                    let _ = tx_bg.send(UiEvent::Error(e.to_string()));
                }
            });
        }
    });
}

fn show_wue_dialog(
    parent: &adw::ApplicationWindow,
    state: Rc<RefCell<GuiState>>,
    tx_start: mpsc::Sender<UiEvent>,
    start_btn: gtk4::Button,
) {
    let t = |key: &str| -> String { state.borrow().tr(key).to_string() };
    let (current_wue, is_wtg) = {
        let s = state.borrow();
        (
            s.wue.clone(),
            s.windows_option == WindowsImageOption::WindowsToGo,
        )
    };

    let header = adw::HeaderBar::new();
    let group = adw::PreferencesGroup::builder()
        .title(&t("Windows User Experience"))
        .build();

    let cb_tpm = gtk4::CheckButton::with_label(&t(
        "Remove requirement for 4GB+ RAM, Secure Boot and TPM 2.0",
    ));
    cb_tpm.set_active(current_wue.bypass_tpm_ram_secureboot);
    if !is_wtg {
        let row = adw::ActionRow::new();
        row.set_child(Some(&cb_tpm));
        group.add(&row);
    }

    let cb_msa = gtk4::CheckButton::with_label(&t(
        "Remove requirement for an online Microsoft account",
    ));
    cb_msa.set_active(current_wue.bypass_msa);
    {
        let row = adw::ActionRow::new();
        row.set_child(Some(&cb_msa));
        group.add(&row);
    }

    let default_user = current_wue
        .local_account_name
        .clone()
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_else(|| "user".into());
    let cb_local = gtk4::CheckButton::with_label("Create a local account:");
    cb_local.set_active(current_wue.local_account_name.is_some());
    let user_entry = gtk4::Entry::builder()
        .text(&default_user)
        .sensitive(cb_local.is_active())
        .hexpand(true)
        .build();
    let local_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    local_box.set_margin_top(6);
    local_box.set_margin_bottom(6);
    local_box.set_margin_start(12);
    local_box.set_margin_end(12);
    local_box.append(&cb_local);
    local_box.append(&user_entry);
    {
        let row = adw::ActionRow::new();
        row.set_child(Some(&local_box));
        group.add(&row);
    }
    let ue_c = user_entry.clone();
    cb_local.connect_toggled(move |cb| ue_c.set_sensitive(cb.is_active()));

    let cb_regional = gtk4::CheckButton::with_label(&t(
        "Set regional options to the same values as this user's",
    ));
    cb_regional.set_active(current_wue.duplicate_regional_options);
    {
        let row = adw::ActionRow::new();
        row.set_child(Some(&cb_regional));
        group.add(&row);
    }

    let cb_privacy = gtk4::CheckButton::with_label(&t(
        "Disable data collection (Skip privacy questions)",
    ));
    cb_privacy.set_active(current_wue.disable_data_collection);
    {
        let row = adw::ActionRow::new();
        row.set_child(Some(&cb_privacy));
        group.add(&row);
    }

    let cb_bitlocker = gtk4::CheckButton::with_label(&t(
        "Disable BitLocker automatic device encryption",
    ));
    cb_bitlocker.set_active(current_wue.disable_bitlocker);
    {
        let row = adw::ActionRow::new();
        row.set_child(Some(&cb_bitlocker));
        group.add(&row);
    }

    let cb_offline_disks = gtk4::CheckButton::with_label(&t(
        "Prevent Windows To Go from accessing internal disks",
    ));
    cb_offline_disks.set_active(current_wue.offline_internal_drives);
    if is_wtg {
        let row = adw::ActionRow::new();
        row.set_child(Some(&cb_offline_disks));
        group.add(&row);
    }

    let cb_ca2023 = gtk4::CheckButton::with_label(&t(
        "Use 'Windows CA 2023' signed bootloaders (Requires a compatible target PC)",
    ));
    cb_ca2023.set_active(current_wue.use_ms2023_bootloaders);
    {
        let row = adw::ActionRow::new();
        row.set_child(Some(&cb_ca2023));
        group.add(&row);
    }

    let page = adw::PreferencesPage::new();
    page.add(&group);

    let btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    btn_box.set_halign(gtk4::Align::End);
    btn_box.set_margin_start(16);
    btn_box.set_margin_end(16);
    btn_box.set_margin_bottom(16);

    let cancel_btn = gtk4::Button::with_label(&t("Cancel"));
    let ok_btn = gtk4::Button::builder()
        .label(&t("OK"))
        .css_classes(["suggested-action"])
        .build();
    btn_box.append(&cancel_btn);
    btn_box.append(&ok_btn);

    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    content.append(&header);
    content.append(&page);
    content.append(&btn_box);

    let dlg = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(&t("Windows User Experience"))
        .default_width(560)
        .default_height(480)
        .content(&content)
        .build();

    let dlg_cancel = dlg.clone();
    cancel_btn.connect_clicked(move |_| dlg_cancel.close());

    let dlg_ok = dlg.clone();
    let parent_c = parent.clone();
    ok_btn.connect_clicked(move |_| {
        {
            let mut s = state.borrow_mut();
            s.wue.bypass_tpm_ram_secureboot = cb_tpm.is_active();
            s.wue.bypass_msa = cb_msa.is_active();
            s.wue.local_account_name = if cb_local.is_active() {
                let u = user_entry.text().trim().to_string();
                if u.is_empty() { None } else { Some(u) }
            } else {
                None
            };
            s.wue.duplicate_regional_options = cb_regional.is_active();
            s.wue.disable_data_collection = cb_privacy.is_active();
            s.wue.disable_bitlocker = cb_bitlocker.is_active();
            s.wue.offline_internal_drives = cb_offline_disks.is_active();
            s.wue.use_ms2023_bootloaders = cb_ca2023.is_active();
        }
        dlg_ok.close();
        proceed_after_wue(&parent_c, &state, tx_start.clone(), start_btn.clone());
    });

    dlg.present();
}

fn show_download_dialog(
    parent: &adw::ApplicationWindow,
    state: Rc<RefCell<GuiState>>,
    ev_tx: mpsc::Sender<UiEvent>,
    cancel_flag: Arc<AtomicBool>,
) {
    let t = |key: &str| -> String { state.borrow().tr(key).to_string() };
    let all_entries = default_catalog_families();
    let filtered = Rc::new(RefCell::new(all_entries.clone()));

    let header = adw::HeaderBar::new();
    let cat_model = gtk4::StringList::new(&["All", "Windows", "Linux", "UEFI Tools"]);
    let cat_row = adw::ComboRow::builder()
        .title("OS")
        .model(&cat_model)
        .build();

    let iso_model = gtk4::StringList::new(&[]);
    let iso_row = adw::ComboRow::builder()
        .title("Release")
        .model(&iso_model)
        .build();

    let info_row = adw::ActionRow::builder()
        .title("Source")
        .subtitle("")
        .build();

    let group = adw::PreferencesGroup::builder()
        .title(&t("Download ISO Image"))
        .build();
    group.add(&cat_row);
    group.add(&iso_row);
    group.add(&info_row);

    let dl_lbl = t("Download");
    let browser_lbl = t("Download using a browser");
    let action_btn = gtk4::Button::builder()
        .label(&dl_lbl)
        .css_classes(["suggested-action", "pill"])
        .build();

    let page = adw::PreferencesPage::new();
    page.add(&group);

    let btn_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    btn_box.set_margin_start(16);
    btn_box.set_margin_end(16);
    btn_box.set_margin_bottom(16);
    btn_box.append(&action_btn);

    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    content.append(&header);
    content.append(&page);
    content.append(&btn_box);

    let dlg = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(&t("Download ISO Image"))
        .default_width(480)
        .default_height(380)
        .content(&content)
        .build();

    let refresh_iso_list = {
        let filtered = Rc::clone(&filtered);
        let iso_model = iso_model.clone();
        let info_row = info_row.clone();
        let action_btn = action_btn.clone();
        let dl_l = dl_lbl.clone();
        let br_l = browser_lbl.clone();
        move |cat_idx: u32| {
            let items: Vec<IsoCatalogEntry> = all_entries
                .iter()
                .filter(|e| match cat_idx {
                    1 => e.category == CatalogCategory::Windows,
                    2 => e.category == CatalogCategory::Linux,
                    3 => e.category == CatalogCategory::UefiTools,
                    _ => true,
                })
                .cloned()
                .collect();
            let labels: Vec<String> = items
                .iter()
                .map(|e| format!("{} {} — {} ({:?})", e.product, e.release, e.edition, e.arch))
                .collect();
            let first = items.first().cloned();
            *filtered.borrow_mut() = items;

            while iso_model.n_items() > 0 {
                iso_model.remove(0);
            }
            for label in &labels {
                iso_model.append(label);
            }
            if let Some(first_entry) = first.as_ref() {
                update_entry_info(first_entry, &info_row, &action_btn, &dl_l, &br_l);
            }
        }
    };

    refresh_iso_list(0);

    let refresh_c = refresh_iso_list.clone();
    cat_row.connect_selected_notify(move |r| {
        refresh_c(r.selected());
    });

    {
        let filtered = Rc::clone(&filtered);
        let info_row = info_row.clone();
        let action_btn = action_btn.clone();
        let dl_l = dl_lbl.clone();
        let br_l = browser_lbl.clone();
        iso_row.connect_selected_notify(move |r| {
            if let Some(entry) = filtered.borrow().get(r.selected() as usize) {
                update_entry_info(entry, &info_row, &action_btn, &dl_l, &br_l);
            }
        });
    }

    {
        let filtered = Rc::clone(&filtered);
        let iso_row = iso_row.clone();
        let dlg_c = dlg.clone();
        let parent_c = parent.clone();
        action_btn.connect_clicked(move |_| {
            let Some(entry) = filtered.borrow().get(iso_row.selected() as usize).cloned() else {
                return;
            };

            if let Some(url) = entry.download_url.clone() {
                let save_dlg = gtk4::FileDialog::builder()
                    .title("Save ISO")
                    .initial_name(&entry.suggested_filename)
                    .build();
                let tx = ev_tx.clone();
                let cancel = Arc::clone(&cancel_flag);
                let dlg_close = dlg_c.clone();
                save_dlg.save(Some(&dlg_c), gtk4::gio::Cancellable::NONE, move |res| {
                    if let Ok(file) = res {
                        if let Some(dest) = file.path() {
                            dlg_close.close();
                            cancel.store(false, Ordering::Relaxed);
                            let tx_bg = tx.clone();
                            let cancel_bg = Arc::clone(&cancel);
                            std::thread::spawn(move || {
                                let _ = tx_bg.send(UiEvent::Progress {
                                    fraction: 0.0,
                                    text: format!("Connecting to {url}..."),
                                });
                                let client = match build_secure_client() {
                                    Ok(c) => c,
                                    Err(e) => {
                                        let _ = tx_bg.send(UiEvent::Error(e.to_string()));
                                        return;
                                    }
                                };
                                match download_to_file(&client, &url, &dest, &cancel_bg, |done, total| {
                                    let mb = done as f64 / 1_048_576.0;
                                    let (frac, text) = if let Some(t) = total.filter(|&x| x > 0) {
                                        let tmb = t as f64 / 1_048_576.0;
                                        (
                                            done as f64 / t as f64,
                                            format!("{mb:.1} / {tmb:.1} MiB"),
                                        )
                                    } else {
                                        (0.0, format!("{mb:.1} MiB"))
                                    };
                                    let _ = tx_bg.send(UiEvent::Progress { fraction: frac, text });
                                }) {
                                    Ok(_) => {
                                        let _ = tx_bg.send(UiEvent::DownloadFinished(dest));
                                    }
                                    Err(e) => {
                                        let _ = tx_bg.send(UiEvent::Error(e.to_string()));
                                    }
                                }
                            });
                        }
                    }
                });
            } else if let Some(portal) = entry.portal_url.clone() {
                let launcher = gtk4::UriLauncher::new(&portal);
                launcher.launch(Some(&parent_c), gtk4::gio::Cancellable::NONE, |_| {});
                dlg_c.close();
            }
        });
    }

    dlg.present();
}

fn update_entry_info(
    entry: &IsoCatalogEntry,
    info_row: &adw::ActionRow,
    action_btn: &gtk4::Button,
    dl_lbl: &str,
    browser_lbl: &str,
) {
    if let Some(url) = &entry.download_url {
        info_row.set_title("HTTPS");
        info_row.set_subtitle(url);
        action_btn.set_label(dl_lbl);
    } else if let Some(portal) = &entry.portal_url {
        info_row.set_title(browser_lbl);
        info_row.set_subtitle(portal);
        action_btn.set_label(browser_lbl);
    }
}

fn resolve_helper_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(sibling) = exe.parent().map(|p| p.join("lufus-helper")) {
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    let installed = PathBuf::from("/usr/libexec/lufus-helper");
    if installed.is_file() {
        return installed;
    }
    PathBuf::from("lufus-helper")
}

fn sync_ui_for_selected_iso(
    state: &Rc<RefCell<GuiState>>,
    label_row: &adw::EntryRow,
    image_opt_model: &gtk4::StringList,
    image_opt_row: &adw::ComboRow,
    fs_row: &adw::ComboRow,
) {
    let (vol_label, is_win, is_linux, fs, std_win, wtg_lbl, no_iso) = {
        let s = state.borrow();
        (
            s.volume_label.clone(),
            s.is_windows_iso(),
            s.is_linux_iso(),
            s.filesystem,
            s.tr("Standard Windows installation").to_string(),
            s.tr("Windows To Go").to_string(),
            s.tr("No image selected").to_string(),
        )
    };

    label_row.set_text(&vol_label);

    while image_opt_model.n_items() > 0 {
        image_opt_model.remove(0);
    }
    if is_win {
        image_opt_model.append(&std_win);
        image_opt_model.append(&wtg_lbl);
        image_opt_row.set_sensitive(true);
        image_opt_row.set_selected(0);
    } else if is_linux {
        image_opt_model.append("Standard Linux live / installer");
        image_opt_model.append("Pre-configured Linux (user, root password & Wi-Fi)");
        image_opt_row.set_sensitive(true);
        image_opt_row.set_selected(0);
    } else {
        image_opt_model.append(&no_iso);
        image_opt_row.set_sensitive(false);
    }

    let fs_idx = match fs {
        FileSystem::Ntfs => 0,
        FileSystem::LargeFat32 | FileSystem::Fat32 | FileSystem::Fat16 => 1,
        FileSystem::ExFat => 2,
        FileSystem::Ext4 => 3,
        FileSystem::Ext3 | FileSystem::Ext2 => 4,
        FileSystem::Udf => 5,
    };
    fs_row.set_selected(fs_idx);
}

fn show_linux_preconfig_dialog(
    parent: &adw::ApplicationWindow,
    state: Rc<RefCell<GuiState>>,
    tx_start: mpsc::Sender<UiEvent>,
    start_btn: gtk4::Button,
) {
    let (cur, cancel_lbl, ok_lbl) = {
        let s = state.borrow();
        (
            s.linux_preconfig.clone(),
            s.tr("Cancel").to_string(),
            s.tr("OK").to_string(),
        )
    };

    let header = adw::HeaderBar::new();
    let group = adw::PreferencesGroup::builder()
        .title("Pre-configure Linux Installation")
        .description("Generate unattended config (cloud-init / autoinstall / Kickstart / preseed) for the selected Linux ISO.")
        .build();

    let distro_model = gtk4::StringList::new(&[
        "Ubuntu / Kubuntu (autoinstall / cloud-init)",
        "Debian (preseed.cfg)",
        "Fedora (Kickstart ks.cfg)",
        "Generic cloud-init (NoCloud)",
    ]);
    let distro_row = adw::ComboRow::builder()
        .title("Distro format")
        .model(&distro_model)
        .selected(match cur.distro {
            Some(LinuxDistroPreset::DebianPreseed) => 1,
            Some(LinuxDistroPreset::FedoraKickstart) => 2,
            Some(LinuxDistroPreset::GenericCloudInit) => 3,
            _ => 0,
        })
        .build();
    group.add(&distro_row);

    let host_row = adw::EntryRow::builder()
        .title("Hostname")
        .text(cur.hostname.as_deref().unwrap_or("lufus-linux"))
        .build();
    group.add(&host_row);

    let default_user = cur
        .username
        .clone()
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_else(|| "linuxuser".into());
    let user_row = adw::EntryRow::builder()
        .title("User account name")
        .text(&default_user)
        .build();
    group.add(&user_row);

    let user_pw_row = adw::PasswordEntryRow::builder()
        .title("User password")
        .text(cur.user_password.as_deref().unwrap_or(""))
        .build();
    group.add(&user_pw_row);

    let root_pw_row = adw::PasswordEntryRow::builder()
        .title("Default root password (optional)")
        .text(cur.root_password.as_deref().unwrap_or(""))
        .build();
    group.add(&root_pw_row);

    let wifi_ssid_row = adw::EntryRow::builder()
        .title("Wi-Fi SSID (optional)")
        .text(cur.wifi_ssid.as_deref().unwrap_or(""))
        .build();
    group.add(&wifi_ssid_row);

    let wifi_pw_row = adw::PasswordEntryRow::builder()
        .title("Wi-Fi password (WPA2/WPA3)")
        .text(cur.wifi_password.as_deref().unwrap_or(""))
        .build();
    group.add(&wifi_pw_row);

    let page = adw::PreferencesPage::new();
    page.add(&group);

    let btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    btn_box.set_halign(gtk4::Align::End);
    btn_box.set_margin_start(16);
    btn_box.set_margin_end(16);
    btn_box.set_margin_bottom(16);

    let cancel_btn = gtk4::Button::with_label(&cancel_lbl);
    let ok_btn = gtk4::Button::builder()
        .label(&ok_lbl)
        .css_classes(["suggested-action"])
        .build();
    btn_box.append(&cancel_btn);
    btn_box.append(&ok_btn);

    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    content.append(&header);
    content.append(&page);
    content.append(&btn_box);

    let dlg = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title("Linux User Experience")
        .default_width(520)
        .default_height(560)
        .content(&content)
        .build();

    let dlg_cancel = dlg.clone();
    cancel_btn.connect_clicked(move |_| dlg_cancel.close());

    let dlg_ok = dlg.clone();
    let parent_c = parent.clone();
    ok_btn.connect_clicked(move |_| {
        {
            let mut s = state.borrow_mut();
            s.linux_preconfig.distro = Some(match distro_row.selected() {
                1 => LinuxDistroPreset::DebianPreseed,
                2 => LinuxDistroPreset::FedoraKickstart,
                3 => LinuxDistroPreset::GenericCloudInit,
                _ => LinuxDistroPreset::UbuntuKubuntuAutoinstall,
            });
            let non_empty = |t: String| {
                let tr = t.trim().to_string();
                if tr.is_empty() { None } else { Some(tr) }
            };
            s.linux_preconfig.hostname = non_empty(host_row.text().to_string());
            s.linux_preconfig.username = non_empty(user_row.text().to_string());
            s.linux_preconfig.user_password = non_empty(user_pw_row.text().to_string());
            s.linux_preconfig.root_password = non_empty(root_pw_row.text().to_string());
            s.linux_preconfig.wifi_ssid = non_empty(wifi_ssid_row.text().to_string());
            s.linux_preconfig.wifi_password = non_empty(wifi_pw_row.text().to_string());
        }
        dlg_ok.close();
        proceed_after_wue(&parent_c, &state, tx_start.clone(), start_btn.clone());
    });

    dlg.present();
}

fn populate_devices(state: &Rc<RefCell<GuiState>>, model: &gtk4::StringList) {
    let labels: Vec<String> = {
        let s = state.borrow();
        if s.drives.is_empty() {
            vec!["No USB flash drives detected".to_string()]
        } else {
            s.drives
                .iter()
                .map(|d| {
                    let gib = d.size_bytes as f64 / 1_073_741_824.0;
                    format!("{} — {} ({:.1} GiB)", d.device_path.display(), d.model, gib)
                })
                .collect()
        }
    };

    while model.n_items() > 0 {
        model.remove(0);
    }
    for label in &labels {
        model.append(label);
    }
}
