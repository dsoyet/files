# Drawer

A Wayland file manager and FileChooser portal using egui and Vulkan.

~~~sh
cargo install drawer --locked
drawer
~~~

Run as the desktop user. Pass an optional directory to open it. Ctrl+T
launches Keycap (keycap) in the current folder. Enter on an MP4, MKV or
WebM file launches Showtime (showtime). Only those actions need the
corresponding program on PATH. Neither is a Cargo dependency.

For the file chooser, start one instance on the desktop D-Bus session.

~~~sh
drawer --portal
~~~

Build with Rust, pkg-config and Wayland development files. The session
needs Wayland, xkbcommon, a Vulkan driver and these system fonts.

- /usr/share/fonts/dejavu/DejaVuSans.ttf
- /usr/share/fonts/dejavu/DejaVuSansMono.ttf
- /usr/share/fonts/noto/NotoSansSC-VF.ttf

GPL-3.0-or-later. The [original m7 source and history](https://github.com/dsoyet/buildroot/tree/860d866c5193a4c727a87fb5920d727f84b9f380/external/m7) remain available. Imported commits retain their source references. Third-party components retain their own licenses.
