# Patched dependencies

Copies of crates.io packages with small fixes, used through `[patch.crates-io]` in the root
`Cargo.toml`. Each keeps its own license.

| Crate | Change |
|---|---|
| `xattr-0.2.3` | Builds on Linux with current `libc` (`ENOATTR` is `ENODATA` there). |
| `gpui-0.2.2` | Windows: the "VSyncProvider" thread no longer wakes the app at every screen refresh while its windows are hidden or minimized (it looks 4 times a second instead), and with `GPUI_BACKGROUND_FPS` set it draws at most that often while another app's window is in front. Idle, Deskbridge went from about 1.5% of a core to under 0.03%. The change is in `src/platform/windows/platform.rs`, marked "Deskbridge patch". Examples, tests and docs aren't copied. |

To pick up a newer upstream version, copy it here, reapply the change, and update the
version in the path.
