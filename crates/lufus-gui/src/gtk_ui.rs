//! Native GTK4 + libadwaita UI for Lufus (enabled via `--features gtk4`).

#![cfg(feature = "gtk4")]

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

pub fn run() {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(build_ui);
    app.run();
}

enum UiEvent {
    Progress { fraction: f64, text: String },
    DownloadFinished(PathBuf),
    FormatCompleted(String),
    Error(String),
}

fn build_ui(app: &adw::Application) {
    let state = Rc::new(RefCell::new(GuiState::default()));
    state.borrow_mut().refresh_drives();

    let (ev_tx, ev_rx) = mpsc::channel::<UiEvent>();
    let cancel_flag = Arc::new(AtomicBool::new(false));

    let header = adw::HeaderBar::new();
    let refresh_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    refresh_btn.set_tooltip_text(Some("Refresh USB devices"));
    header.pack_start(&refresh_btn);

    let about_btn = gtk4::Button::from_icon_name("help-about-symbolic");
    about_btn.set_tooltip_text(Some("About Lufus"));
    header.pack_end(&about_btn);

    // Drive Properties group
    let drive_group = adw::PreferencesGroup::builder()
        .title("Drive Properties")
        .build();

    let device_model = gtk4::StringList::new(&[]);
    let device_row = adw::ComboRow::builder()
        .title("Device")
        .model(&device_model)
        .build();
    drive_group.add(&device_row);

    let iso_row = adw::ActionRow::builder()
        .title("Boot selection")
        .subtitle("No image selected")
        .build();
    let iso_btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    iso_btn_box.set_valign(gtk4::Align::Center);
    let select_iso_btn = gtk4::Button::with_label("Select ISO");
    let download_iso_btn = gtk4::Button::builder()
        .label("Download")
        .tooltip_text("Download official Windows or Linux ISO images")
        .build();
    iso_btn_box.append(&select_iso_btn);
    iso_btn_box.append(&download_iso_btn);
    iso_row.add_suffix(&iso_btn_box);
    drive_group.add(&iso_row);

    let image_opt_model = gtk4::StringList::new(&["No ISO selected"]);
    let image_opt_row = adw::ComboRow::builder()
        .title("Image option")
        .model(&image_opt_model)
        .sensitive(false)
        .build();
    drive_group.add(&image_opt_row);

    let scheme_model = gtk4::StringList::new(&["GPT (UEFI)", "MBR (BIOS or UEFI-CSM)"]);
    let scheme_row = adw::ComboRow::builder()
        .title("Partition scheme")
        .model(&scheme_model)
        .build();
    drive_group.add(&scheme_row);

    let adv_drive = adw::ExpanderRow::builder()
        .title("Advanced drive properties")
        .build();
    let show_hdds = adw::SwitchRow::builder()
        .title("List USB Hard Drives")
        .subtitle("Equivalent to Rufus Alt+F")
        .build();
    adv_drive.add_row(&show_hdds);
    drive_group.add(&adv_drive);

    // Format Options group
    let fmt_group = adw::PreferencesGroup::builder()
        .title("Format Options")
        .build();

    let label_row = adw::EntryRow::builder()
        .title("Volume label")
        .text("LUFUS")
        .build();
    fmt_group.add(&label_row);

    let fs_model = gtk4::StringList::new(&["NTFS", "Large FAT32", "exFAT", "ext4", "ext3", "UDF"]);
    let fs_row = adw::ComboRow::builder()
        .title("File system")
        .model(&fs_model)
        .build();
    fmt_group.add(&fs_row);

    let quick_row = adw::SwitchRow::builder()
        .title("Quick format")
        .active(true)
        .build();
    fmt_group.add(&quick_row);

    let dry_run_row = adw::SwitchRow::builder()
        .title("Dry run (preview commands only)")
        .subtitle("Show planned partitioning, format, and Windows/WTG commands without writing to disk")
        .active(false)
        .build();
    fmt_group.add(&dry_run_row);

    // Status & Start button
    let progress = gtk4::ProgressBar::new();
    progress.set_show_text(true);
    progress.set_text(Some("READY"));

    let start_btn = gtk4::Button::builder()
        .label("START")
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

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Lufus")
        .default_width(520)
        .default_height(700)
        .content(&root)
        .build();

    // Populate initial drive dropdown
    populate_devices(&state, &device_model);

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
                        prog.set_fraction(fraction.clamp(0.0, 1.0));
                        prog.set_text(Some(&text));
                    }
                    UiEvent::DownloadFinished(path) => {
                        st.borrow_mut().select_iso(path.clone());
                        irow.set_subtitle(&path.display().to_string());
                        sync_ui_for_selected_iso(&st, &lrow, &im_model, &im_row, &f_row);
                        prog.set_fraction(1.0);
                        prog.set_text(Some("ISO DOWNLOADED — READY"));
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
            .comments("Native Linux port of Rufus 4.16 in Rust, with standalone native Linux bcdboot, bcdedit, and dism utilities for Windows To Go.")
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
        let dialog = gtk4::FileDialog::builder()
            .title("Select Bootable ISO or Disk Image")
            .build();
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
    let tx_dl = ev_tx.clone();
    let cancel_dl = Arc::clone(&cancel_flag);
    download_iso_btn.connect_clicked(move |_| {
        show_download_dialog(&win_dl, tx_dl.clone(), Arc::clone(&cancel_dl));
    });

    // Wire Scheme / Image Option / FS / Label / Quick Format selectors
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
    let plan = {
        let s = state.borrow();
        let Some(req) = s.build_format_request() else {
            let _ = tx_start.send(UiEvent::Error("No target USB device selected".into()));
            return;
        };
        s.build_dry_run_plan(&req)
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

    let copy_btn = gtk4::Button::with_label("Copy to Clipboard");
    let close_btn = gtk4::Button::builder()
        .label("Close")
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
        .title("Dry Run — Planned Operations (No Disk Writes)")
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
    let (req, drive_details) = {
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
        (req, details)
    };

    let alert = adw::AlertDialog::builder()
        .heading("Confirm Destructive Operation")
        .body(format!(
            "ALL DATA ON THE FOLLOWING DEVICE WILL BE DESTROYED:\n\n{drive_details}\n\nProceed with formatting ONLY this device?"
        ))
        .build();
    alert.add_response("cancel", "Cancel");
    alert.add_response("proceed", "Format Drive");
    alert.set_response_appearance("proceed", adw::ResponseAppearance::Destructive);
    alert.set_default_response(Some("cancel"));

    let tx = tx_start.clone();
    let sbtn = sbtn_c.clone();
    alert.choose(win_start, gtk4::gio::Cancellable::NONE, move |resp| {
        if resp == "proceed" {
            sbtn.set_sensitive(false);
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
    let (current_wue, is_wtg) = {
        let s = state.borrow();
        (
            s.wue.clone(),
            s.windows_option == WindowsImageOption::WindowsToGo,
        )
    };

    let header = adw::HeaderBar::new();
    let group = adw::PreferencesGroup::builder()
        .title("Customize Windows installation?")
        .description("Select the Windows User Experience options to apply to this installation.")
        .build();

    let cb_tpm = gtk4::CheckButton::with_label(
        "Remove requirement for 4GB+ RAM, Secure Boot and TPM 2.0",
    );
    cb_tpm.set_active(current_wue.bypass_tpm_ram_secureboot);
    if !is_wtg {
        let row = adw::ActionRow::new();
        row.set_child(Some(&cb_tpm));
        group.add(&row);
    }

    let cb_msa = gtk4::CheckButton::with_label("Remove requirement for an online Microsoft account");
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
    let cb_local = gtk4::CheckButton::with_label("Create a local account with username:");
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

    let cb_regional = gtk4::CheckButton::with_label(
        "Set regional options to the same values as this user's",
    );
    cb_regional.set_active(current_wue.duplicate_regional_options);
    {
        let row = adw::ActionRow::new();
        row.set_child(Some(&cb_regional));
        group.add(&row);
    }

    let cb_privacy =
        gtk4::CheckButton::with_label("Disable data collection (Skip privacy questions)");
    cb_privacy.set_active(current_wue.disable_data_collection);
    {
        let row = adw::ActionRow::new();
        row.set_child(Some(&cb_privacy));
        group.add(&row);
    }

    let cb_bitlocker =
        gtk4::CheckButton::with_label("Disable BitLocker automatic device encryption");
    cb_bitlocker.set_active(current_wue.disable_bitlocker);
    {
        let row = adw::ActionRow::new();
        row.set_child(Some(&cb_bitlocker));
        group.add(&row);
    }

    let cb_offline_disks =
        gtk4::CheckButton::with_label("Prevent Windows To Go from accessing internal disks");
    cb_offline_disks.set_active(current_wue.offline_internal_drives);
    if is_wtg {
        let row = adw::ActionRow::new();
        row.set_child(Some(&cb_offline_disks));
        group.add(&row);
    }

    let cb_ca2023 = gtk4::CheckButton::with_label("Use Windows UEFI CA 2023 signed bootloaders");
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

    let cancel_btn = gtk4::Button::with_label("Cancel");
    let ok_btn = gtk4::Button::builder()
        .label("OK")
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
        .title("Windows User Experience")
        .default_width(540)
        .default_height(460)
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
    ev_tx: mpsc::Sender<UiEvent>,
    cancel_flag: Arc<AtomicBool>,
) {
    let all_entries = default_catalog_families();
    let filtered = Rc::new(RefCell::new(all_entries.clone()));

    let header = adw::HeaderBar::new();
    let cat_model = gtk4::StringList::new(&["All", "Windows", "Linux", "UEFI Tools"]);
    let cat_row = adw::ComboRow::builder()
        .title("Operating System")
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
        .title("Download Official ISO Image")
        .description("Download Linux/UEFI ISOs directly or open Microsoft's official Windows download portal.")
        .build();
    group.add(&cat_row);
    group.add(&iso_row);
    group.add(&info_row);

    let action_btn = gtk4::Button::builder()
        .label("Download ISO")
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
        .title("Download ISO")
        .default_width(480)
        .default_height(380)
        .content(&content)
        .build();

    let refresh_iso_list = {
        let filtered = Rc::clone(&filtered);
        let iso_model = iso_model.clone();
        let info_row = info_row.clone();
        let action_btn = action_btn.clone();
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
                update_entry_info(first_entry, &info_row, &action_btn);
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
        iso_row.connect_selected_notify(move |r| {
            if let Some(entry) = filtered.borrow().get(r.selected() as usize) {
                update_entry_info(entry, &info_row, &action_btn);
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
                    .title("Save Downloaded ISO")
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
                                            format!("Downloading: {mb:.1} / {tmb:.1} MiB"),
                                        )
                                    } else {
                                        (0.0, format!("Downloading: {mb:.1} MiB"))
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
) {
    if let Some(url) = &entry.download_url {
        info_row.set_title("Direct HTTPS Download");
        info_row.set_subtitle(url);
        action_btn.set_label("Download ISO");
    } else if let Some(portal) = &entry.portal_url {
        info_row.set_title("Official Microsoft Download Portal (Browser)");
        info_row.set_subtitle(portal);
        action_btn.set_label("Open Microsoft Download Portal");
    }
}

fn resolve_helper_path() -> PathBuf {
    let installed = PathBuf::from("/usr/libexec/lufus-helper");
    if installed.is_file() {
        return installed;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(sibling) = exe.parent().map(|p| p.join("lufus-helper")) {
            if sibling.is_file() {
                return sibling;
            }
        }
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
    // Snapshot state and drop borrow before mutating GTK models (avoids RefCell re-entrancy).
    let (vol_label, is_win, is_linux, fs) = {
        let s = state.borrow();
        (
            s.volume_label.clone(),
            s.is_windows_iso(),
            s.is_linux_iso(),
            s.filesystem,
        )
    };

    label_row.set_text(&vol_label);

    while image_opt_model.n_items() > 0 {
        image_opt_model.remove(0);
    }
    if is_win {
        image_opt_model.append("Standard Windows installation");
        image_opt_model.append("Windows To Go (native Linux bcdboot/bcdedit/dism)");
        image_opt_row.set_sensitive(true);
        image_opt_row.set_selected(0);
    } else if is_linux {
        image_opt_model.append("Standard Linux live / installer");
        image_opt_model.append("Pre-configured Linux (user, root password & Wi-Fi)");
        image_opt_row.set_sensitive(true);
        image_opt_row.set_selected(0);
    } else {
        image_opt_model.append("No ISO selected");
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
    let cur = state.borrow().linux_preconfig.clone();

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

    let cancel_btn = gtk4::Button::with_label("Cancel");
    let ok_btn = gtk4::Button::builder()
        .label("OK")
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
    // Snapshot device display strings and drop the RefCell borrow before mutating the GTK model,
    // because `model.remove`/`model.append` synchronously fires `device_row::notify::selected`
    // which calls `state.borrow_mut()`.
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
