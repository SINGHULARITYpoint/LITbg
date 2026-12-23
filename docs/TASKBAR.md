# Plan: a translucent taskbar inside LITbg

Goal: replace the separate TranslucentTB program with a built-in LITbg feature, in Rust, with no extra program running.

## What was found

Tested on the author's PC (Windows 11 26H2, build 26300, taskbar set to auto-hide):

| | TranslucentTB 2026.4 (Store) |
|---|---|
| Main process | 62.5 MB private, 68 MB working set. It loads the whole WinUI 3 / XAML stack (`Microsoft.UI.Xaml.dll`, `Windows.UI.Xaml.dll` and about 100 modules) just for its tray icon and settings window. |
| Injected into Explorer | `ExplorerTAP.dll`, 576 KB, copied to its package's `TempState` folder. |
| Settings | `settings.json` with an appearance per state (desktop, maximized window, Start, Search, Task View, battery saver). This PC uses only "desktop = acrylic, fully transparent tint, no line". |

### Why a plain call does not work on Windows 11

The old trick is `SetWindowCompositionAttribute` on the taskbar window. It still returns success on build 26300 but nothing changes, because the Windows 11 taskbar draws its own background inside Explorer, in XAML. (This was tested here with a probe: clear and acrylic modes, taskbar screenshots identical to the plain one.) On Windows 10 the plain call is enough.

### How TranslucentTB does it on Windows 11 (source read, GPL-3.0)

1. The main process calls `InjectExplorerTAP`. It stamps a Detours "payload" into Explorer, installs a `WH_CALLWNDPROC` hook on Explorer's taskbar thread so Windows loads `ExplorerTAP.dll` there, and pokes the window.
2. In Explorer, the DLL's `DllMain` sees the payload and starts a thread. The thread loads `Windows.UI.Xaml.dll` and calls its exported `InitializeXamlDiagnosticsEx` with the DLL's own path and a CLSID. This is the XAML debugging door that Visual Studio's live tree uses.
3. Windows loads the DLL as a COM class (`DllGetClassObject` gives a factory for `TAPSite`). `SetSite` hands the DLL an `IXamlDiagnostics`.
4. The DLL calls `IVisualTreeService3::AdviseVisualTreeChange`, and gets a callback for every XAML element created. It watches for:
   - `DesktopWindowXamlSource` (one per taskbar, remembered),
   - `Taskbar.TaskbarFrame` (matches a taskbar to its window),
   - a `Rectangle` named `BackgroundFill` and one named `BackgroundStroke` inside a `TaskbarFrame`.
5. It saves the rectangle's original `Fill`, and later swaps it for a transparent brush, an `AcrylicBrush` (background source `Backdrop`) or a blur brush. Restoring means putting the original fill back. A callback on `FillProperty` re-applies the change if Explorer resets it.
6. The main process talks to this through a COM "active object" with a custom proxy/stub. A second DLL (`ExplorerHooks.dll`) detours `SetWindowCompositionAttribute` inside Explorer so Explorer's own calls don't undo the look, and watches Task View.

The pieces that matter are steps 1 to 5. Step 6's COM marshalling is what we can replace with something much simpler.

## Spike result (phase 0): it works

`crates/litbg-tap` is the working spike. On the author's PC (Windows 11 build 26300) with TranslucentTB closed:

- The injector (`litbg-tap-ctl`) loaded `litbg_tap.dll` into Explorer through the same hook trick, and the DLL's log shows `InitializeXamlDiagnosticsEx ok`, then `taskbar BackgroundFill found` and `BackgroundStroke found`.
- With mode `clear` the taskbar became see-through: a screenshot of the revealed auto-hide taskbar shows the window behind it where the solid bar used to be. Acrylic mode applied too (it looks the same over a dark window).
- When the controlling process exited, the DLL logged `owner exited, restoring the taskbar` and the taskbar went back to normal. TranslucentTB was started again afterwards and is running.
- No engine code runs in Explorer except the DLL (about 250 KB). Settings travel through a named memory block and events, not COM.

Found along the way: the generated WinRT bindings (`src/xaml.rs`) come from the Windows SDK's merged `Windows.winmd` with `windows-bindgen` (the `windows` crate itself has no `Windows.UI.Xaml`). The DLL must be built with `panic = "unwind"` (`cargo build --profile tap -p litbg-tap`), so that a bug is caught instead of aborting Explorer.

## Licensing

TranslucentTB is GPL-3.0 and so is LITbg, so reuse is allowed. The plan is still a clean rewrite from the technique above (the XAML diagnostics API is Microsoft's and documented in `xamlom.h`), because the C++ code is built on WinRT/WIL/Detours helpers that would not carry over, and a rewrite keeps LITbg's code ours. If any code is copied, its notice and attribution go in with it.

## Design in Rust

Two pieces, no new always-on program:

1. **`crates/litbg-tap`** (new `cdylib`, `litbg_tap.dll`): the part that lives in Explorer.
   - `DllMain` starts a thread only when the payload marker is present, exactly so that nothing happens if some other process loads it.
   - Thread: load `Windows.UI.Xaml.dll`, call `InitializeXamlDiagnosticsEx` (retry up to 30 s, like TranslucentTB, because Explorer's XAML may not be up yet).
   - `DllGetClassObject` returns a factory for a `TAPSite` implementing `IObjectWithSite`. `SetSite` gets `IXamlDiagnostics`, then registers a visual-tree callback.
   - The callback tracks taskbars and their `BackgroundFill` / `BackgroundStroke` rectangles, using the `windows` crate's WinRT XAML types (`Windows.UI.Xaml.Shapes.Rectangle`, `Media.AcrylicBrush`, `SolidColorBrush`).
   - **Settings in:** a small named shared-memory block and a named event that the engine writes. The DLL's own watcher thread reads it and applies changes on the XAML dispatcher thread (`DispatcherQueue`). This replaces COM marshalling entirely.
   - **Safety:** every FFI entry point is wrapped in `catch_unwind`. Nothing the DLL does can hold a lock on Explorer's UI thread. It restores the original fills when the engine's process handle dies (like TranslucentTB's `RestoreAllTaskbarsToDefaultWhenProcessDies`) and when told to turn off.
   - The `windows` crate (0.61 to 0.62) has no bindings for `IXamlDiagnostics` / `IVisualTreeService` (it has the WinRT XAML types). Bindings come from `windows-bindgen` with the Win32 metadata, or about five hand-written `#[interface]` declarations taken from `xamlom.idl`. Settling this is the first thing the spike does.
2. **`crates/litbg-engine/src/taskbar.rs`** (already prototyped for Windows 10):
   - Injection (the Detours payload is just a tagged block of memory, so it can be a named object or a remote `VirtualAllocEx` we write ourselves; no Detours needed).
   - Writes settings to the shared block, restarts the injection when Explorer restarts (detect by `TaskbarCreated` broadcast).
   - On Windows 10 and Windows 11 before the XAML taskbar (build under 22000), skip injection and use the plain `SetWindowCompositionAttribute` call (the prototype).

Memory target: about 0.5 MB more in the engine, about 1 to 2 MB inside Explorer, and TranslucentTB's 62 MB gone.

Config (in `config.json`, shown in the app and CLI):

```json
"taskbar": { "mode": "acrylic", "tint": "00000000", "line": false,
             "maximized": { "mode": "clear" } }
```

CLI: `litbg taskbar acrylic --tint 00000000`, `litbg taskbar off`.

## Phases

| Phase | What | Done when |
|---|---|---|
| 0. Spike | Bindings for XAML diagnostics. A throwaway DLL + injector that finds `BackgroundFill` and makes it clear. | The taskbar on the author's PC is clear with TranslucentTB closed, and goes back to normal on exit. This also answers whether build 26300 still allows it. |
| 1. Modes | Clear, acrylic, blur, tint color, hide the bottom line. Multi-screen taskbars. Re-apply when Explorer restarts or a screen is added. | Works through an Explorer restart and a monitor plug/unplug. |
| 2. States | Different look when a window is maximized, Start / Search / Task View is open, battery saver. (Needs the `SetWindowCompositionAttribute` detour and Task View visibility from `ExplorerHooks`, or polling plus `SetWinEventHook`.) | Matches TranslucentTB's behavior for the author's settings. |
| 3. Safety | Off switch that never injects (`taskbar.enabled = false` and `LITBG_NO_TAP=1`). Version gate: if the expected XAML elements aren't found in 10 s, do nothing and say so in `litbg status`. | A deliberately broken build can't hurt Explorer. |
| 4. Product | App toggle and color/mode picker, CLI, installer ships the DLL, CI builds it, docs and README, then retire TranslucentTB for the author. | Memory measured side by side. |

Roughly: the spike is the risky part, a few hours. Phases 1 and 3 about a day. Phase 2 about a day. Phase 4 half a day.

## Risks (honest list)

- **Explorer crashes.** Our code runs in Explorer. A mistake there takes the desktop and taskbar down for a moment (Windows restarts it). Mitigations are in Phase 3; test only on the author's PC.
- **Windows updates.** The `BackgroundFill` / `TaskbarFrame` names are Microsoft internals and have changed before. The version gate is the answer, plus a quick "taskbar xaml dump" tool to find new names.
- **Antivirus.** Injecting a DLL into Explorer looks like malware to heuristics. TranslucentTB gets away with it partly by being a signed Store app. An unsigned LITbg might be flagged or blocked by SmartScreen/Defender, which means code signing matters sooner for this feature.
- **Insider builds.** The author's build (26300) is a preview build. It works for TranslucentTB today, which is a good sign, and the spike checks it.
- **x64 only at first.** ARM64 needs its own DLL and is left for later.

## Open questions for the author

1. Which states matter? Today's settings use only "desktop". Maximized-window and Start-menu looks can wait until after the basics.
2. Is an unsigned build acceptable while this is private to one PC, with signing before any public release of this feature?

## Added in v0.4

- **Next to the clock.** The DLL also watches for a `TextBlock` named `TimeInnerTextBlock`. If its panel sits in a `Grid` named `ContainerGrid`, our own `TextBlock` goes into that grid and the clock's panel gets a left margin to make room. The clock's own text is never set: Windows writes it through a binding, and replacing that could freeze the clock. The engine writes the words at offset 64 of the shared block and the DLL reports back at offset 1024 (nothing, no clock found, shown).
- **Older DLLs.** Explorer keeps a DLL until it restarts, so after an update the one from before may still be there. The start of the block has not changed, so the look keeps working; the text needs a new sign-in, and `litbg status` says so.
- **Colour.** The DLL recolours its brush instead of making a new one, because the colour eases over 600 ms.
- **Hiding** is not in the DLL. The engine switches auto-hide with `SHAppBarMessage` and keeps your setting in `%LOCALAPPDATA%\LITbg\taskbar-autohide` until it is back.

`xaml.rs` is generated by `windows-bindgen` 0.61 (`--flat --no-comment`) from the winmd files in the NuGet package `Microsoft.Windows.SDK.Contracts` 10.0.28000.1839. The types it is asked for are the ones `site.rs` and `clock.rs` import, plus their base classes.
