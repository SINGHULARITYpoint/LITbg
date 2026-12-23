//! Runs inside Explorer: the TAP site, the visual tree watcher and the brush swapping.

use core::ffi::c_void;
use std::cell::{Cell, RefCell};
use std::sync::Mutex;
use std::time::Duration;

use windows::Win32::Foundation::{
    CLASS_E_NOAGGREGATION, CloseHandle, E_FAIL, E_POINTER, HANDLE, S_OK, WAIT_OBJECT_0,
};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Ole::{IObjectWithSite, IObjectWithSite_Impl};
use windows::Win32::System::Threading::{
    INFINITE, OpenEventW, OpenProcess, PROCESS_SYNCHRONIZE, SetEvent, WaitForMultipleObjects,
    EVENT_MODIFY_STATE, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows_core::{BOOL, GUID, HRESULT, IInspectable, IUnknown, Interface, PCWSTR, Ref, implement, w};

use litbg_taskbar::shared::{self, Settings};
use crate::xaml::{
    AcrylicBackgroundSource, AcrylicBrush, Brush, DependencyObject, DependencyPropertyChangedCallback,
    DispatcherQueue, DispatcherQueueHandler, FrameworkElement, Rectangle, Shape, SolidColorBrush, TextBlock, VisualTreeHelper,
};
use crate::xamlom::*;
use crate::{CLSID_TAP_SITE, clock, log, module};

pub fn in_explorer() -> bool {
    let mut buf = [0u16; 260];
    let n = unsafe { GetModuleFileNameW(None, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n]).to_ascii_lowercase().ends_with("\\explorer.exe")
}

pub fn enabled() -> bool {
    unsafe {
        match OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, shared::EVT_ENABLE) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    }
}

type InitXamlDiagnosticsEx = unsafe extern "system" fn(PCWSTR, u32, PCWSTR, PCWSTR, GUID, PCWSTR) -> HRESULT;

/// Thread started from DllMain: asks XAML diagnostics to load this DLL as a TAP, retrying for 30 s
/// because Explorer's XAML may not be up yet.
pub fn install() {
    let _ = std::panic::catch_unwind(|| unsafe {
        let wux = match LoadLibraryExW(w!("Windows.UI.Xaml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) {
            Ok(m) => m,
            Err(e) => return log(&format!("cannot load Windows.UI.Xaml.dll: {e}")),
        };
        let Some(ixde) = GetProcAddress(wux, windows_core::s!("InitializeXamlDiagnosticsEx")) else {
            return log("InitializeXamlDiagnosticsEx not found");
        };
        let ixde: InitXamlDiagnosticsEx = std::mem::transmute(ixde);
        let mut path = [0u16; 520];
        let n = GetModuleFileNameW(Some(module()), &mut path) as usize;
        let dll: Vec<u16> = path[..n].iter().copied().chain(std::iter::once(0)).collect();
        let pid = std::process::id();
        let dll_addr = dll.as_ptr() as usize;
        // Keep trying for as long as the engine wants the taskbar: right after Explorer starts, its XAML
        // can take a while to be ready. (Each failure is logged, the first few and then every 20th.)
        let mut attempt = 0u32;
        while enabled() {
            attempt += 1;
            // XAML diagnostics can only be set up once per thread, so each try gets a fresh thread.
            let hr = std::thread::spawn(move || {
                let conn: Vec<u16> = format!("VisualDiagConnection{attempt}\0").encode_utf16().collect();
                ixde(PCWSTR(conn.as_ptr()), pid, PCWSTR::null(), PCWSTR(dll_addr as *const u16), CLSID_TAP_SITE, PCWSTR::null())
            })
            .join()
            .unwrap_or(E_FAIL);
            if hr.is_ok() {
                log(&format!("InitializeXamlDiagnosticsEx ok on attempt {attempt}"));
                return;
            }
            if attempt <= 3 || attempt.is_multiple_of(20) {
                log(&format!("InitializeXamlDiagnosticsEx attempt {attempt} failed: {hr:?}"));
            }
            std::thread::sleep(Duration::from_millis(if attempt < 60 { 500 } else { 3000 }));
        }
        log("the engine no longer wants the taskbar; giving up");
    });
}

struct SendBox<T>(T);
unsafe impl<T> Send for SendBox<T> {}
unsafe impl<T> Sync for SendBox<T> {}

static DISPATCHER: Mutex<Option<SendBox<DispatcherQueue>>> = Mutex::new(None);
static LINE: Mutex<String> = Mutex::new(String::new());
static LATEST: Mutex<Settings> = Mutex::new(Settings { version: 0, mode: 0, tint: 0, flags: 0, owner_pid: 0 });

struct Entry {
    handle: u64,
    shape: Shape,
    is_fill: bool,
    original: Option<Brush>,
    ours: Option<Brush>,
    /// Which `MODE_` our brush is for.
    ours_mode: u32,
    token: i64,
}

thread_local! {
    static ENTRIES: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    static APPLYING: Cell<bool> = const { Cell::new(false) };
}

fn color(argb: u32) -> crate::xaml::Color {
    crate::xaml::Color { A: (argb >> 24) as u8, R: (argb >> 16) as u8, G: (argb >> 8) as u8, B: argb as u8 }
}

fn solid(argb: u32) -> windows_core::Result<Brush> {
    let b = SolidColorBrush::new()?;
    b.SetColor(color(argb))?;
    b.cast()
}

fn acrylic(argb: u32) -> windows_core::Result<Brush> {
    let b = AcrylicBrush::new()?;
    // Backdrop (not HostBackdrop): keeps showing what is behind, and stays on when the window isn't active.
    b.SetBackgroundSource(AcrylicBackgroundSource::Backdrop)?;
    b.SetTintColor(color(argb))?;
    b.cast()
}

/// Gives our brush a new colour, if it is of the right kind already. The colour follows the
/// wallpaper in small steps, so making a new brush each time would be a waste.
fn recolour(e: &Entry, s: &Settings) -> bool {
    let Some(b) = e.ours.as_ref().filter(|_| e.is_fill && e.ours_mode == s.mode) else { return false };
    let done = match s.mode {
        shared::MODE_ACRYLIC => b.cast::<AcrylicBrush>().and_then(|b| b.SetTintColor(color(s.tint))),
        shared::MODE_SOLID => b.cast::<SolidColorBrush>().and_then(|b| b.SetColor(color(s.tint))),
        _ => return false,
    };
    done.is_ok()
}

/// XAML thread only.
fn apply_entry(e: &mut Entry, s: &Settings) {
    if recolour(e, s) {
        return;
    }
    APPLYING.with(|a| a.set(true));
    let brush = if s.mode == shared::MODE_OFF {
        None
    } else if e.is_fill {
        match s.mode {
            shared::MODE_ACRYLIC => acrylic(s.tint).ok(),
            _ => solid(s.tint).ok(),
        }
    } else if s.flags & shared::FLAG_HIDE_LINE != 0 {
        solid(0).ok()
    } else {
        None
    };
    match brush {
        Some(b) => {
            if e.shape.SetFill(&b).is_ok() {
                e.ours = Some(b);
                e.ours_mode = s.mode;
            }
        }
        None => {
            if e.ours.take().is_some() {
                match &e.original {
                    Some(o) => {
                        let _ = e.shape.SetFill(o);
                    }
                    None => {
                        let _ = e.shape.SetFill(None::<&Brush>);
                    }
                }
            }
        }
    }
    APPLYING.with(|a| a.set(false));
}

fn apply_all() {
    let s = *LATEST.lock().unwrap_or_else(|p| p.into_inner());
    ENTRIES.with(|v| {
        if let Ok(mut v) = v.try_borrow_mut() {
            for e in v.iter_mut() {
                apply_entry(e, &s);
            }
        }
    });
    let line = LINE.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let shown = clock::show(&line);
    if !line.is_empty() {
        shared::write_report(if shown { shared::REPORT_SHOWN } else { shared::REPORT_NO_CLOCK });
    }
}

/// Explorer (or something else) replaced the fill: remember it as the new original and put our look back.
fn on_fill_changed(sender: &DependencyObject) {
    if APPLYING.with(|a| a.get()) {
        return;
    }
    let Ok(sender_id) = sender.cast::<IUnknown>() else { return };
    let s = *LATEST.lock().unwrap_or_else(|p| p.into_inner());
    ENTRIES.with(|v| {
        let Ok(mut v) = v.try_borrow_mut() else { return };
        for e in v.iter_mut() {
            let Ok(id) = e.shape.cast::<IUnknown>() else { continue };
            if id != sender_id {
                continue;
            }
            let current = e.shape.Fill().ok();
            let is_ours = match (&current, &e.ours) {
                (Some(c), Some(o)) => c.cast::<IUnknown>().ok() == o.cast::<IUnknown>().ok(),
                _ => false,
            };
            if !is_ours {
                e.original = current;
                e.ours = None;
                apply_entry(e, &s);
            }
        }
    });
}

fn from_handle<T: Interface>(diag: &IXamlDiagnostics, handle: u64) -> Option<T> {
    unsafe {
        let mut raw: *mut c_void = std::ptr::null_mut();
        diag.GetIInspectableFromHandle(handle, &mut raw).ok().ok()?;
        if raw.is_null() {
            return None;
        }
        IInspectable::from_raw(raw).cast::<T>().ok()
    }
}

fn under_taskbar_frame(start: FrameworkElement) -> bool {
    let mut cur = start;
    for _ in 0..64 {
        if cur.Name().map(|n| n == "TaskbarFrame").unwrap_or(false) {
            return true;
        }
        let Ok(obj) = cur.cast::<DependencyObject>() else { return false };
        let Ok(parent) = VisualTreeHelper::GetParent(&obj) else { return false };
        let Ok(fe) = parent.cast::<FrameworkElement>() else { return false };
        cur = fe;
    }
    false
}

#[implement(IVisualTreeServiceCallback2)]
struct Watcher {
    diag: IXamlDiagnostics,
}

impl IVisualTreeServiceCallback_Impl for Watcher_Impl {
    unsafe fn OnVisualTreeChange(&self, relation: ParentChildRelation, element: VisualElement, mutation: i32) -> HRESULT {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.visual_tree_change(relation, element, mutation)));
        if r.is_err() {
            log("panic in OnVisualTreeChange (ignored)");
        }
        S_OK
    }
}

impl IVisualTreeServiceCallback2_Impl for Watcher_Impl {
    unsafe fn OnElementStateChanged(&self, _handle: u64, _state: i32, _context: PCWSTR) -> HRESULT {
        S_OK
    }
}

impl Watcher_Impl {
    fn visual_tree_change(&self, relation: ParentChildRelation, element: VisualElement, mutation: i32) {
        // The callback always arrives on Explorer's XAML thread: remember its dispatcher for later.
        if let Ok(mut d) = DISPATCHER.lock()
            && d.is_none()
            && let Ok(q) = DispatcherQueue::GetForCurrentThread()
        {
            *d = Some(SendBox(q));
        }
        if mutation == MUTATION_REMOVE {
            let handle = element.handle;
            if clock::gone(handle) {
                refresh();
            }
            ENTRIES.with(|v| {
                if let Ok(mut v) = v.try_borrow_mut() {
                    v.retain(|e| {
                        let keep = e.handle != handle;
                        if !keep
                            && e.token != 0
                            && let (Ok(d), Ok(dp)) = (e.shape.cast::<DependencyObject>(), Shape::FillProperty())
                        {
                            let _ = d.UnregisterPropertyChangedCallback(&dp, e.token);
                        }
                        keep
                    });
                }
            });
            return;
        }
        let type_name = element.type_name.to_string();
        let name = element.name.to_string();
        if name == "TimeInnerTextBlock" && type_name == "Windows.UI.Xaml.Controls.TextBlock" {
            if let Some(time) = from_handle::<TextBlock>(&self.diag, element.handle) {
                // Windows changes the text's colour with the light and dark theme: ours follows.
                let follow = DependencyPropertyChangedCallback::new(|_, _| {
                    refresh();
                    Ok(())
                });
                if let (Ok(d), Ok(dp)) = (time.cast::<DependencyObject>(), TextBlock::ForegroundProperty()) {
                    let _ = d.RegisterPropertyChangedCallback(&dp, &follow);
                }
                clock::found(element.handle, time);
                // Not from in here: the tree is still being put together.
                refresh();
            }
            return;
        }
        if type_name != "Windows.UI.Xaml.Shapes.Rectangle" || !(name == "BackgroundFill" || name == "BackgroundStroke") {
            return;
        }
        let Some(parent) = from_handle::<FrameworkElement>(&self.diag, relation.parent) else { return };
        if !under_taskbar_frame(parent) {
            return;
        }
        let Some(rect) = from_handle::<Rectangle>(&self.diag, element.handle) else { return };
        let Ok(shape) = rect.cast::<Shape>() else { return };
        let is_fill = name == "BackgroundFill";
        let original = shape.Fill().ok();
        let token = (|| {
            let dp = Shape::FillProperty().ok()?;
            let cb = DependencyPropertyChangedCallback::new(|sender: Ref<DependencyObject>, _dp| {
                if let Some(s) = sender.as_ref() {
                    on_fill_changed(s);
                }
                Ok(())
            });
            shape.cast::<DependencyObject>().ok()?.RegisterPropertyChangedCallback(&dp, &cb).ok()
        })()
        .unwrap_or(0);
        log(&format!("taskbar {name} found (handle {})", element.handle));
        let mut entry = Entry { handle: element.handle, shape, is_fill, original, ours: None, ours_mode: shared::MODE_OFF, token };
        let s = *LATEST.lock().unwrap_or_else(|p| p.into_inner());
        apply_entry(&mut entry, &s);
        ENTRIES.with(|v| {
            if let Ok(mut v) = v.try_borrow_mut() {
                v.push(entry);
            }
        });
    }
}

fn publish(s: Settings, line: Option<String>) {
    *LATEST.lock().unwrap_or_else(|p| p.into_inner()) = s;
    if let Some(l) = line {
        *LINE.lock().unwrap_or_else(|p| p.into_inner()) = l;
    }
    refresh();
}

/// Applies the latest look and line on the XAML thread, a little later.
fn refresh() {
    let q = DISPATCHER.lock().ok().and_then(|d| d.as_ref().map(|b| SendBox(b.0.clone())));
    if let Some(q) = q {
        let h = DispatcherQueueHandler::new(|| {
            let _ = std::panic::catch_unwind(apply_all);
            Ok(())
        });
        let _ = q.0.TryEnqueue(&h);
    }
}

/// Waits for the engine's changes (and for the engine to exit, which puts the taskbar back).
fn control_loop() {
    unsafe {
        let Ok(changed) = OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, shared::EVT_CHANGED) else {
            return log("control: cannot open the changed event");
        };
        let mut owner: Option<(u32, HANDLE)> = None;
        // Explorer may have restarted since the engine last wrote: pick up the current settings straight away.
        let mut first = true;
        loop {
            let mut handles = vec![changed];
            if let Some((_, h)) = owner {
                handles.push(h);
            }
            let r = if first { WAIT_OBJECT_0 } else { WaitForMultipleObjects(&handles, false, INFINITE) };
            first = false;
            let idx = r.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
            if idx == 0 {
                if let Some((s, line)) = shared::read() {
                    if owner.map(|(p, _)| p) != Some(s.owner_pid) {
                        if let Some((_, h)) = owner.take() {
                            let _ = CloseHandle(h);
                        }
                        owner = OpenProcess(PROCESS_SYNCHRONIZE, false, s.owner_pid).ok().map(|h| (s.owner_pid, h));
                    }
                    publish(s, line);
                }
            } else if idx == 1 {
                if let Some((_, h)) = owner.take() {
                    let _ = CloseHandle(h);
                }
                log("owner exited, restoring the taskbar");
                publish(Settings::default(), Some(String::new()));
            } else {
                log("control: wait failed");
                return;
            }
        }
    }
}

#[implement(IObjectWithSite)]
struct TapSite {
    site: RefCell<Option<IUnknown>>,
}

impl IObjectWithSite_Impl for TapSite_Impl {
    fn SetSite(&self, site: Ref<IUnknown>) -> windows_core::Result<()> {
        let Some(site) = site.as_ref() else { return Ok(()) };
        *self.site.borrow_mut() = Some(site.clone());
        let diag: IXamlDiagnostics = site.cast()?;
        let watcher: IVisualTreeServiceCallback2 = Watcher { diag: diag.clone() }.into();
        let payload = SendBox((diag, watcher));
        // Advising from another thread avoids hangs; the callbacks still arrive on the XAML thread.
        std::thread::Builder::new()
            .name("litbg-tap-advise".into())
            .spawn(move || {
                let payload = payload;
                let (diag, watcher) = payload.0;
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                    let svc: IVisualTreeService3 = diag.cast()?;
                    svc.AdviseVisualTreeChange(watcher.as_raw()).ok()
                }));
                match r {
                    Ok(Ok(())) => log("watching the XAML tree"),
                    Ok(Err(e)) => log(&format!("AdviseVisualTreeChange failed: {e}")),
                    Err(_) => log("panic while advising"),
                }
                std::thread::Builder::new().name("litbg-tap-control".into()).spawn(control_loop).ok();
                unsafe {
                    // This handle is kept on purpose: the event outlives the engine, so a restarted engine
                    // can see the DLL is already in Explorer and skip injecting again.
                    if let Ok(h) = OpenEventW(EVENT_MODIFY_STATE, false, shared::EVT_READY) {
                        let _ = SetEvent(h);
                    }
                }
                std::mem::forget(watcher); // the XAML side keeps using it for the life of Explorer
            })
            .map_err(|_| windows_core::Error::from(E_FAIL))?;
        Ok(())
    }

    fn GetSite(&self, riid: *const GUID, ppv: *mut *mut c_void) -> windows_core::Result<()> {
        if ppv.is_null() {
            return Err(E_POINTER.into());
        }
        match self.site.borrow().as_ref() {
            Some(s) => unsafe { s.query(riid, ppv).ok() },
            None => Err(E_FAIL.into()),
        }
    }
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, riid: *const GUID, ppv: *mut *mut c_void) -> windows_core::Result<()> {
        if outer.as_ref().is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let site: IObjectWithSite = TapSite { site: RefCell::new(None) }.into();
        unsafe { site.query(riid, ppv).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> windows_core::Result<()> {
        Ok(())
    }
}

pub unsafe fn class_factory(iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    let f: IClassFactory = Factory.into();
    unsafe { f.query(iid, out) }
}

