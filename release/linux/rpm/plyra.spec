# RPM package for Fedora, RHEL 8 and newer, and openSUSE Tumbleweed: wraps the binaries already built on the
# release runner, it does not compile. `package.sh` passes `plyra_version` and `plyra_files`.
Name:           plyra
Version:        %{plyra_version}
Release:        1
Summary:        A lighter, faster desktop code editor
License:        GPL-3.0-or-later
URL:            https://github.com/Maidang1/Winc
ExclusiveArch:  x86_64 aarch64

# Libraries linked at build time (glibc and its symbol versions, libgcc) are found by rpmbuild. The
# window system libraries are loaded at run time and are named here by soname, which Fedora and
# openSUSE both provide under different package names.
Requires:       fontconfig
Requires:       libX11.so.6()(64bit)
Requires:       libX11-xcb.so.1()(64bit)
Requires:       libxcb.so.1()(64bit)
Requires:       libXcursor.so.1()(64bit)
Requires:       libXi.so.6()(64bit)
Requires:       libXrandr.so.2()(64bit)
Requires:       libxkbcommon.so.0()(64bit)
Requires:       libxkbcommon-x11.so.0()(64bit)
Requires:       libwayland-client.so.0()(64bit)
Recommends:     (dejavu-sans-fonts or dejavu-fonts)
# pdfinfo and pdftoppm render the PDF preview. Fedora calls the package poppler-utils, openSUSE
# poppler-tools.
Recommends:     (poppler-utils or poppler-tools)

# Ship the release binaries as built: no stripping and no debug package.
%global debug_package %{nil}
# There is no %changelog to take a build date from; the release notes live on winc.si.
%global source_date_epoch_from_changelog 0
%global __os_install_post %{nil}
%global _build_id_links none

%description
A native Rust editor with its own rendering engine, Git integration and terminal.

%install
src=%{plyra_files}
install -Dm755 "$src/plyra" "$src/plyra-pty" -t %{buildroot}%{_bindir}
install -Dm644 "$src/plyra.desktop" "$src/plyra-url-handler.desktop" \
  -t %{buildroot}%{_datadir}/applications
install -Dm644 "$src/plyra.png" %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/plyra.png
install -Dm644 "$src/plyra.xml" %{buildroot}%{_datadir}/mime/packages/plyra.xml
install -Dm644 "$src/project.svg" \
  %{buildroot}%{_datadir}/icons/hicolor/scalable/mimetypes/application-x-plyra-project.svg
install -Dm644 "$src/plyra-open-file.desktop" "$src/plyra-open-folder.desktop" \
  -t %{buildroot}%{_datadir}/kio/servicemenus
install -Dm644 "$src"/plyra-open-*.nemo_action -t %{buildroot}%{_datadir}/nemo/actions
install -Dm644 "$src/LICENSE" "$src/NOTICE" -t %{buildroot}%{_datadir}/licenses/plyra

%files
%{_bindir}/plyra
%{_bindir}/plyra-pty
%{_datadir}/applications/plyra.desktop
%{_datadir}/applications/plyra-url-handler.desktop
%{_datadir}/icons/hicolor/256x256/apps/plyra.png
%{_datadir}/mime/packages/plyra.xml
%{_datadir}/icons/hicolor/scalable/mimetypes/application-x-plyra-project.svg
%{_datadir}/kio/servicemenus/plyra-open-file.desktop
%{_datadir}/kio/servicemenus/plyra-open-folder.desktop
%{_datadir}/nemo/actions/plyra-open-*.nemo_action
%{_datadir}/licenses/plyra
