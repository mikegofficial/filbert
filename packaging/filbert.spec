Name:           filbert
Version:        0.1.0
Release:        1%{?dist}
Summary:        Fast native Fedora/Linux (Wayland/GTK4) automated file organizer inspired by Hazel

License:        MIT
URL:            https://github.com/mikegofficial/filbert
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  cmake
BuildRequires:  pkg-config
BuildRequires:  dbus-devel
BuildRequires:  gtk4-devel >= 4.12
BuildRequires:  libadwaita-devel >= 1.5
BuildRequires:  systemd-rpm-macros

Requires:       gtk4 >= 4.12
Requires:       libadwaita >= 1.5
Recommends:     libnotify
Recommends:     poppler-utils
Suggests:       tesseract

%description
Filbert is a native Wayland/GTK4 Linux automated file organizer inspired by
Noodlesoft Hazel for macOS. It pairs a lightweight headless inotify watcher
daemon (filbert-daemon) with a GTK4/Libadwaita rule editor supporting nested
All/Any/None conditions, pattern capture tokens, live dry-run preview, full
Undo/Revert activity history, XDG Trash auto-cleanup, and Linux App Sweep.

%prep
%autosetup

%build
cargo build --release --workspace --locked

%install
install -Dm755 target/release/filbert %{buildroot}%{_bindir}/filbert
install -Dm755 target/release/filbert-daemon %{buildroot}%{_bindir}/filbert-daemon
install -Dm755 target/release/filbert-mcp %{buildroot}%{_bindir}/filbert-mcp
install -Dm755 target/release/filbert-ai-worker %{buildroot}%{_bindir}/filbert-ai-worker
install -Dm644 data/io.github.mikegofficial.Filbert.desktop %{buildroot}%{_datadir}/applications/io.github.mikegofficial.Filbert.desktop
install -Dm644 data/icons/hicolor/scalable/apps/io.github.mikegofficial.Filbert.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/io.github.mikegofficial.Filbert.svg
install -Dm644 data/icons/hicolor/128x128/apps/io.github.mikegofficial.Filbert.png %{buildroot}%{_datadir}/icons/hicolor/128x128/apps/io.github.mikegofficial.Filbert.png
install -Dm644 data/io.github.mikegofficial.Filbert.metainfo.xml %{buildroot}%{_datadir}/metainfo/io.github.mikegofficial.Filbert.metainfo.xml
install -Dm644 data/filbert.service %{buildroot}%{_userunitdir}/filbert.service
sed -i 's|%h/.local/bin/filbert-daemon|%{_bindir}/filbert-daemon|g' %{buildroot}%{_userunitdir}/filbert.service

%post
%systemd_user_post filbert.service

%preun
%systemd_user_preun filbert.service

%files
%license LICENSE
%doc README.md
%{_bindir}/filbert
%{_bindir}/filbert-daemon
%{_bindir}/filbert-mcp
%{_bindir}/filbert-ai-worker
%{_datadir}/applications/io.github.mikegofficial.Filbert.desktop
%{_datadir}/icons/hicolor/scalable/apps/io.github.mikegofficial.Filbert.svg
%{_datadir}/icons/hicolor/128x128/apps/io.github.mikegofficial.Filbert.png
%{_datadir}/metainfo/io.github.mikegofficial.Filbert.metainfo.xml
%{_userunitdir}/filbert.service

%changelog
* Mon Dec 21 2026 Michael W. Gnagy - 0.1.0-1
- Initial release of Filbert
