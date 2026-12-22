#![allow(non_snake_case)]
//! The few XAML diagnostics interfaces from the Windows SDK's `xamlOM.h` that we need.
//! Method order must match the header exactly; only the ones we call are used.

use core::ffi::c_void;

use windows_core::{BSTR, HRESULT, IUnknown, IUnknown_Vtbl, PCWSTR, interface};

#[repr(C)]
pub struct SourceInfo {
    pub file_name: BSTR,
    pub line: u32,
    pub column: u32,
    pub char_position: u32,
    pub hash: BSTR,
}

#[repr(C)]
pub struct VisualElement {
    pub handle: u64,
    pub src: SourceInfo,
    pub type_name: BSTR,
    pub name: BSTR,
    pub num_children: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ParentChildRelation {
    pub parent: u64,
    pub child: u64,
    pub child_index: u32,
}

pub const MUTATION_REMOVE: i32 = 1;

#[interface("18C9E2B6-3F43-4116-9F2B-FF935D7770D2")]
pub unsafe trait IXamlDiagnostics: IUnknown {
    pub unsafe fn GetDispatcher(&self, out: *mut *mut c_void) -> HRESULT;
    pub unsafe fn GetUiLayer(&self, out: *mut *mut c_void) -> HRESULT;
    pub unsafe fn GetApplication(&self, out: *mut *mut c_void) -> HRESULT;
    pub unsafe fn GetIInspectableFromHandle(&self, handle: u64, out: *mut *mut c_void) -> HRESULT;
    pub unsafe fn GetHandleFromIInspectable(&self, instance: *mut c_void, out: *mut u64) -> HRESULT;
    pub unsafe fn HitTest(&self, rect: windows::Win32::Foundation::RECT, count: *mut u32, handles: *mut *mut u64) -> HRESULT;
    pub unsafe fn RegisterInstance(&self, instance: *mut c_void, out: *mut u64) -> HRESULT;
    pub unsafe fn GetInitializationData(&self, out: *mut BSTR) -> HRESULT;
}

/// IVisualTreeService3 (which also contains 1 and 2). Only the first two methods are used here.
#[interface("0E79C6E0-85A0-4BE8-B41A-655CF1FD19BD")]
pub unsafe trait IVisualTreeService3: IUnknown {
    pub unsafe fn AdviseVisualTreeChange(&self, callback: *mut c_void) -> HRESULT;
    pub unsafe fn UnadviseVisualTreeChange(&self, callback: *mut c_void) -> HRESULT;
}

#[interface("AA7A8931-80E4-4FEC-8F3B-553F87B4966E")]
pub unsafe trait IVisualTreeServiceCallback: IUnknown {
    pub unsafe fn OnVisualTreeChange(&self, relation: ParentChildRelation, element: VisualElement, mutation: i32) -> HRESULT;
}

#[interface("BAD9EB88-AE77-4397-B948-5FA2DB0A19EA")]
pub unsafe trait IVisualTreeServiceCallback2: IVisualTreeServiceCallback {
    pub unsafe fn OnElementStateChanged(&self, handle: u64, state: i32, context: PCWSTR) -> HRESULT;
}
