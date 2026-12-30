# Files

Wayland file manager and FileChooser portal using egui and Vulkan. Run `files [DIRECTORY]`. Enter opens directories and plays MP4, MKV and WebM via `player`. Ctrl+T opens `terminal` in the current folder. Both commands use the user session's PATH.

Start `files --portal` once from the Wayland session with its D-Bus session address. Requires Wayland, xkbcommon, Vulkan, DejaVu Sans, DejaVu Sans Mono and Noto Sans SC.

Install from a Wayland desktop user account on M19 or another compatible Linux system.

```sh
cargo install --locked --git https://github.com/dsoyet/files
```

For a reproducible install, append `--rev` and the full commit ID. Use `cargo uninstall files` to remove the executable.

The [original m7 source and history](https://github.com/dsoyet/buildroot/tree/860d866c5193a4c727a87fb5920d727f84b9f380/external/m7) remain available. Imported commits retain their source references. Third-party components retain their own licenses.

The lockfile pins [wgpu-hal](https://github.com/dsoyet/wgpu-hal) with the original Wayland Vulkan surface patch.
