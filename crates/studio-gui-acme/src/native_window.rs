//! The application's main window as an owner for native dialogs. AcmeUI does not expose its
//! window handle, so it is looked up on the calling (event loop) thread.

use std::num::NonZeroIsize;

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle,
    Win32WindowHandle, WindowHandle,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, IsWindowVisible,
    WS_EX_TOOLWINDOW,
};

/// A visible top-level window of this thread that no other window owns. Tool windows do not
/// count: winit's event target is one, and it is "visible" without ever being displayed.
#[derive(Clone, Copy, Debug)]
pub struct MainWindow(NonZeroIsize);

impl MainWindow {
    /// `None` before the window is shown, and on threads without a window.
    pub fn find() -> Option<Self> {
        let mut hwnd: HWND = std::ptr::null_mut();
        // SAFETY: the callback only runs during the call and writes to the live local.
        unsafe {
            EnumThreadWindows(
                GetCurrentThreadId(),
                Some(first_main),
                &raw mut hwnd as LPARAM,
            );
        }
        NonZeroIsize::new(hwnd as isize).map(Self)
    }

    pub fn hwnd(self) -> isize {
        self.0.get()
    }
}

unsafe extern "system" fn first_main(hwnd: HWND, out: LPARAM) -> i32 {
    // SAFETY: `hwnd` comes from the enumeration, `out` is the slot passed by `find`.
    unsafe {
        let tool = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_TOOLWINDOW as isize != 0;
        if tool || IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, GW_OWNER).is_null() {
            return 1;
        }
        *(out as *mut HWND) = hwnd;
    }
    0
}

impl HasWindowHandle for MainWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(self.0));
        // SAFETY: the handle belongs to this thread, which also runs the modal dialog; a window
        // that is gone by then only makes the dialog unowned.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl HasDisplayHandle for MainWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::windows())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_without_windows_has_no_main_window() {
        assert!(MainWindow::find().is_none());
    }
}
