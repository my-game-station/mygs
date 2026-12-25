# Binary package of a tree staged by tools/release.py; rpmbuild -bb --define payload=<tree>.
%global debug_package %{nil}
# The Steam helper and core are single-file bundles that stripping would break.
%global __os_install_post %{nil}
%global _build_id_links none
%global prefix /usr/lib/mygs
# Private copies never satisfy another package's dependencies.
%global __provides_exclude_from ^%{prefix}/.*$
# The .NET Steam core and Streamscope carry their own libraries, built on another system: what those need
# has names no Fedora package has.
%global __requires_exclude_from ^%{prefix}/libexec/(steam-runtime|gamescope-pts/lib)/.*$
%global source_date_epoch_from_changelog 0
# tools/release.py mounts this folder at /packaging.
%{!?packaging_dir:%global packaging_dir /packaging}

Name:           mygs
Version:        %{mygs_version}
Release:        1%{?dist}
Summary:        MyGS game launcher and game streaming host
License:        MIT AND GPL-3.0-only AND BSD-2-Clause
URL:            https://github.com/my-game-station/mygs
ExclusiveArch:  x86_64
# Legendary (Epic support) runs on Python 3; the Steam helper uses flock and cat.
Requires:       python3
Requires:       util-linux
Requires:       coreutils
Requires:       hicolor-icon-theme
# WebKitGTK is linked by mygs-sign-in and picked up by the automatic ELF requires.
# iced, wgpu and winit load these libraries at runtime.
Requires:       vulkan-loader%{?_isa}
Requires:       libglvnd-egl%{?_isa}
Requires:       libglvnd-glx%{?_isa}
# Emulator add-ons draw with it.
Requires:       libglvnd-opengl%{?_isa}
Requires:       libxkbcommon%{?_isa}
Requires:       libxkbcommon-x11%{?_isa}
Requires:       libwayland-client%{?_isa}
Requires:       libX11%{?_isa}
Requires:       libxcb%{?_isa}
Requires:       libXcursor%{?_isa}
Requires:       libXi%{?_isa}
Requires:       libXrandr%{?_isa}
# Streaming: GStreamer plugins for capture, encode and decode, and pactl for the game's
# private audio sink. libseat and LuaJIT for Gamescope come from the automatic ELF requires.
Requires:       pulseaudio-utils
Requires:       pipewire-gstreamer
Requires:       gstreamer1-plugins-good
Requires:       gstreamer1-plugins-bad-free
Requires:       gstreamer1-plugin-libav
# 32-bit Windows games: Proton's 32-bit Wine loads these from the system. Without the
# 32-bit libXi a fullscreen game loops before its first frame.
Requires:       libX11(x86-32)
Requires:       libXext(x86-32)
Requires:       libXfixes(x86-32)
Requires:       libXi(x86-32)
Requires:       libXrandr(x86-32)
Requires:       libXcursor(x86-32)
Requires:       libXcomposite(x86-32)
Requires:       libXrender(x86-32)
Requires:       libXinerama(x86-32)
Requires:       libXxf86vm(x86-32)
Requires:       pulseaudio-libs(x86-32)
Requires:       freetype(x86-32)
Requires:       fontconfig(x86-32)
Requires:       gnutls(x86-32)
Requires:       libglvnd-glx(x86-32)
Requires:       libglvnd-egl(x86-32)
Requires:       vulkan-loader(x86-32)
# A 32-bit Vulkan and OpenGL driver: Mesa, or the RPM Fusion NVIDIA libraries on an NVIDIA machine.
Requires:       (mesa-vulkan-drivers(x86-32) or xorg-x11-drv-nvidia-libs(x86-32))
Requires:       (xorg-x11-drv-nvidia-libs(x86-32) if xorg-x11-drv-nvidia-libs(x86-64))
Requires:       (mesa-dri-drivers(x86-32) or xorg-x11-drv-nvidia-libs(x86-32))

%description
MyGS is one place for every game: a launcher for Steam, Epic, emulators and local games,
plus game streaming between your devices. This package holds the desktop app, its host
(myhost and workers) and the Steam, Epic, GOG and Amazon support it runs.

%install
mkdir -p %{buildroot}%{prefix} %{buildroot}%{_bindir} %{buildroot}%{_datadir}/applications \
  %{buildroot}%{_datadir}/icons/hicolor/256x256/apps
test -f %{payload}/libexec/mynav.exe
cp -a %{payload}/. %{buildroot}%{prefix}/
ln -s ../lib/mygs/bin/mygs-desktop %{buildroot}%{_bindir}/mygs
install -m 0644 %{payload}/share/app.mygs.desktop.desktop %{buildroot}%{_datadir}/applications/
install -m 0644 %{payload}/share/streamscope.desktop %{buildroot}%{_datadir}/applications/
install -m 0644 %{payload}/icon.png %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/app.mygs.desktop.png
# firewall-cmd --add-service=mygs allows the QUIC port and the UDP media port.
install -D -m 0644 %{packaging_dir}/mygs.firewalld.xml %{buildroot}%{_prefix}/lib/firewalld/services/mygs.xml
# Controller access for the person at the machine (DualSense raw lane, joined players).
install -D -m 0644 %{payload}/share/70-mygs-controllers.rules %{buildroot}%{_prefix}/lib/udev/rules.d/70-mygs-controllers.rules

%post
udevadm control --reload-rules >/dev/null 2>&1 || :
udevadm trigger --subsystem-match=hidraw --subsystem-match=misc >/dev/null 2>&1 || :

%files
%defattr(-,root,root,-)
%{prefix}
%{_bindir}/mygs
%{_datadir}/applications/app.mygs.desktop.desktop
%{_datadir}/applications/streamscope.desktop
%{_datadir}/icons/hicolor/256x256/apps/app.mygs.desktop.png
%{_prefix}/lib/firewalld/services/mygs.xml
%{_prefix}/lib/udev/rules.d/70-mygs-controllers.rules
