pub mod i18n;
pub mod state;

#[cfg(feature = "gtk4")]
mod gtk_ui;

fn main() {
    #[cfg(feature = "gtk4")]
    {
        gtk_ui::run();
    }

    #[cfg(not(feature = "gtk4"))]
    {
        let mut st = state::GuiState::default();
        st.refresh_drives();
        println!("Lufus GUI {} (built without `gtk4` feature)", env!("CARGO_PKG_VERSION"));
        println!("Detected {} eligible USB flash drive(s).", st.drives.len());
        println!();
        println!("To build and launch the native GTK4 + libadwaita UI:");
        println!("  Ubuntu/Debian: sudo apt install libgtk-4-dev libadwaita-1-dev");
        println!("  Fedora:        sudo dnf install gtk4-devel libadwaita-devel");
        println!("  Arch:          sudo pacman -S gtk4 libadwaita");
        println!("  Build & run:   cargo run -p lufus-gui --features gtk4");
    }
}
