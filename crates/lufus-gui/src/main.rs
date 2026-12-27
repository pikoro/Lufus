pub mod i18n;
pub mod state;

#[cfg(feature = "gtk4")]
mod gtk_ui;

fn main() {
    #[cfg(feature = "gtk4")]
    {
        let mut lang_override: Option<String> = None;
        let mut open_lang_dialog = false;
        let mut screenshot_path: Option<String> = None;

        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--lang" | "-l" => {
                    lang_override = args.next();
                }
                "--open-lang-dialog" => {
                    open_lang_dialog = true;
                }
                "--screenshot" => {
                    screenshot_path = args.next();
                }
                _ => {}
            }
        }

        gtk_ui::run(gtk_ui::LaunchOptions {
            lang_override,
            open_lang_dialog,
            screenshot_path,
        });
    }

    #[cfg(not(feature = "gtk4"))]
    {
        let mut st = state::GuiState::default();
        st.refresh_drives();
        println!(
            "Lufus GUI {} (built without `gtk4` feature, locale={})",
            env!("CARGO_PKG_VERSION"),
            st.catalog.locale_code
        );
        println!("Detected {} eligible USB flash drive(s).", st.drives.len());
        println!();
        println!("To build and launch the native GTK4 + libadwaita UI:");
        println!("  Ubuntu/Debian: sudo apt install libgtk-4-dev libadwaita-1-dev");
        println!("  Fedora:        sudo dnf install gtk4-devel libadwaita-devel");
        println!("  Arch:          sudo pacman -S gtk4 libadwaita");
        println!("  Build & run:   cargo run -p lufus-gui --features gtk4");
    }
}
