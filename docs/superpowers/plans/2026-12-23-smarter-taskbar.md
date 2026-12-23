# Smarter taskbar (v0.4) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task.

**Goal:** The Windows taskbar hides only while a window is maximized, takes its colour from the wallpaper, and shows PC stats, the current song and the weather next to the clock.

**Architecture:** What decides things is plain Rust with tests that run on every system. Hiding uses Windows' own auto-hide setting from a thread in the engine, so nothing new runs in Explorer for it. The colour is picked by the engine from one shrunken frame per wallpaper. The clock line is a few words the engine writes into the shared memory block that already carries the taskbar's look; the DLL in Explorer only displays them.

**Spec:** "LITbg build plan: v0.3 to v0.6", section v0.4 (https://claude.ai/artifact/23EejdRJVKaX9XFRqxvc2w).

## Global Constraints

- Everything new is off by default. Windows only.
- Engine under 30 MB while playing 4K. No web view in a resident process.
- Nothing here may stop the video: every call that waits for Explorer, the network or another program runs on its own thread.
- Old `config.json` files load unchanged. An older DLL that is still in Explorer keeps working with a newer engine.
- Clippy clean and tests green on Windows, Linux and macOS.
- Merging, releasing and tests on the owner's PC are the owner's decision.

## Decisions

- **Hide:** "a window is maximized" means any visible maximized window on the current desktop, not only the one in front. Hiding changes the size of maximized windows, so it must not follow every click on a smaller window. The user's own setting is written to `%LOCALAPPDATA%\LITbg\taskbar-autohide` before the first change, and the file is deleted once the setting is back.
- **Colour:** from the main screen's wallpaper, because one setting drives all taskbars. Web pages, GIFs and WebP are drawn by the web view, so the engine never sees them: the tint stays as set and `litbg status` says so.
- **Clock:** Windows' own clock text is never changed, so the clock cannot freeze or show the wrong time. Our line is a separate text element in the clock's `ContainerGrid`, and the clock moves over with a margin. If the expected elements (`TimeInnerTextBlock` in a panel in `ContainerGrid`) are not there, nothing is touched and `litbg status` says so.
- **Weather:** Open-Meteo. Its free service allows non-commercial apps under 10,000 calls a day and asks for attribution (CC BY 4.0). It has to be looked at again if LITbg ever makes money or gets hundreds of weather users, because the limit is counted per application as well as per address. MET Norway asks apps to go through a server of their own.

## Review Focus

- The engine is killed while the taskbar is hidden: the next start, and the uninstaller, put the setting back.
- Explorer restarts while the taskbar is hidden.
- The user changes auto-hide in Windows' settings while the feature is on: that becomes the setting to go back to.
- A wallpaper that starts with a black frame.
- Weather: no network, unknown city, a city name with spaces or accents, an answer that is not JSON.
- The DLL: every path that removes our text also puts the clock's margin back.

## Tasks

- [x] **1. Settings.** `litbg-ipc/src/taskbar.rs`: `TaskbarExtras { hide_when_maximized, match_wallpaper, clock: Vec<String>, city, fahrenheit }`, `check()`. Request `SetTaskbarExtras`, `Status.taskbar_extras`, `taskbar_info`, `weather_place`. Flattened into `TaskbarConfig`. Tests: an old file loads with everything off; unknown clock items are refused; duplicates go.
- [x] **2. Colour.** `litbg-engine/src/colour.rs`: `main_colour(pixels, light_text)`, `Ease`. Tests: black and white pictures stay grey, very bright pictures, contrast of at least 4.5 in both themes for every hue, a small vivid part beats a dull background, easing starts and ends exactly.
- [x] **3. Hiding.** `litbg-engine/src/autohide.rs`: `Hider` decides, a thread acts. Tests: 300 ms wait, flicker ignored, the user's setting is remembered once and follows a change made in Windows.
- [x] **4. Stats.** `crates/litbg-stats`: `Wants`, `Stats`, `Reader`, `lines()`. Tests: network rates, GPU counters added up per engine, text for each item, long song titles.
- [x] **5. Weather.** `litbg-engine/src/weather.rs`: addresses, answers, words for weather codes, WinHTTP. Tests on addresses and answers.
- [x] **6. Explorer.** Shared block gains the line and a report back; the DLL shows it. Tests on the block's layout.
- [x] **7. Engine, CLI, app, installer, docs, version 0.4.0.**
- [ ] **8. Finish.** Full checks, a fresh review of the whole branch, pull request. Then, with the owner's yes, the test on the PC: the clock first, then hiding, colour and memory.
