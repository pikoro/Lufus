%{!?srcroot: %define srcroot %{_builddir}}
%define debug_package %{nil}

Name:           lufus
Version:        0.2.0
Release:        1%{?dist}
Summary:        Native Linux port of Rufus 4.16 in Rust (with bcdboot, bcdedit, dism & Windows To Go)
License:        GPL-3.0-or-later
URL:            https://github.com/pikoro/Lufus

BuildRequires:  cargo rust gtk4-devel libadwaita-devel
Requires:       gtk4 libadwaita polkit dosfstools ntfsprogs exfatprogs e2fsprogs xorriso
Recommends:     wimlib-utils udftools syslinux qemu-img

%description
Lufus is a native Linux port of Rufus 4.16 in Rust featuring a shared core,
GTK4 + libadwaita GUI, headless CLI, Polkit-isolated privileged helper, and
standalone native Linux bcdboot, bcdedit, and dism utilities for Windows To Go.

%build
cd %{srcroot}
cargo build --release --workspace
cargo build --release -p lufus-gui --features gtk4

%install
install -Dm755 %{srcroot}/target/release/lufus %{buildroot}%{_bindir}/lufus
install -Dm755 %{srcroot}/target/release/lufus-gui %{buildroot}%{_bindir}/lufus-gui
install -Dm755 %{srcroot}/target/release/bcdboot %{buildroot}%{_bindir}/bcdboot
install -Dm755 %{srcroot}/target/release/bcdedit %{buildroot}%{_bindir}/bcdedit
install -Dm755 %{srcroot}/target/release/dism %{buildroot}%{_bindir}/dism
install -Dm755 %{srcroot}/target/release/lufus-helper %{buildroot}%{_libexecdir}/lufus-helper
install -Dm644 %{srcroot}/polkit/org.lufus.helper.policy %{buildroot}%{_datadir}/polkit-1/actions/org.lufus.helper.policy
install -Dm644 %{srcroot}/packaging/org.lufus.Lufus.desktop %{buildroot}%{_datadir}/applications/org.lufus.Lufus.desktop
install -dm755 %{buildroot}%{_datadir}/lufus
cp -r %{srcroot}/resources %{buildroot}%{_datadir}/lufus/resources

%files
%{_bindir}/lufus
%{_bindir}/lufus-gui
%{_bindir}/bcdboot
%{_bindir}/bcdedit
%{_bindir}/dism
%{_libexecdir}/lufus-helper
%{_datadir}/polkit-1/actions/org.lufus.helper.policy
%{_datadir}/applications/org.lufus.Lufus.desktop
%{_datadir}/lufus/resources
