use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

const CF_UNICODETEXT: u32 = 13;

/// Reads UTF-16 Unicode text from the Win32 clipboard.
pub fn get_clipboard_text() -> Option<String> {
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        let result = if handle.is_null() {
            None
        } else {
            let byte_len = GlobalSize(handle as HGLOBAL);
            let max_units = byte_len / std::mem::size_of::<u16>();
            if max_units == 0 {
                None
            } else {
                let ptr = GlobalLock(handle as HGLOBAL) as *const u16;
                if ptr.is_null() {
                    None
                } else {
                    let mut len = 0usize;
                    while len < max_units && *ptr.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(ptr, len);
                    let text = String::from_utf16_lossy(slice);
                    GlobalUnlock(handle as HGLOBAL);
                    Some(text)
                }
            }
        };
        CloseClipboard();
        result
    }
}

/// Writes UTF-16 Unicode text to the Win32 clipboard, associating an owning `HWND`
/// when available to satisfy MSDN's `EmptyClipboard` + `SetClipboardData` contract.
pub fn set_clipboard_text_with_hwnd(owner_hwnd: Option<isize>, text: &str) -> bool {
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = utf16.len() * std::mem::size_of::<u16>();
    unsafe {
        let hwnd: HWND = match owner_hwnd {
            Some(raw) if raw != 0 => raw as HWND,
            _ => GetForegroundWindow(),
        };
        if OpenClipboard(hwnd) == 0 {
            return false;
        }
        if EmptyClipboard() == 0 {
            CloseClipboard();
            return false;
        }
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            CloseClipboard();
            return false;
        }
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(utf16.as_ptr(), dst, utf16.len());
        GlobalUnlock(hmem);
        let set_res: HANDLE = SetClipboardData(CF_UNICODETEXT, hmem as HANDLE);
        // On success the clipboard owns hmem; on failure it is still ours.
        if set_res.is_null() {
            GlobalFree(hmem);
        }
        CloseClipboard();
        !set_res.is_null()
    }
}

/// Writes UTF-16 Unicode text to the Win32 clipboard.
pub fn set_clipboard_text(text: &str) -> bool {
    set_clipboard_text_with_hwnd(None, text)
}
