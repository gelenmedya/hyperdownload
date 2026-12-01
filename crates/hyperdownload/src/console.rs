//! The program is built for the GUI subsystem, so Windows opens no console window when it is started by "Open with", by a link or
//! by the browser. For the command line (`serve`, `get`, `--register`, ...) it joins the console of the program that started it
//! (a terminal), so what it prints is still seen there, as with a console program.

/// Joins the parent's console when there is one and the standard handles are not already redirected. True when messages written to
/// stdout and stderr go somewhere a person can read them.
pub fn attach() -> bool {
    #[cfg(windows)]
    {
        imp::attach()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// Tells the person something went wrong: on the console when there is one, in a message box when the program was started from the
/// shell and nothing would be seen.
pub fn fail(has_console: bool, text: &str) {
    if has_console {
        eprintln!("{text}");
        return;
    }
    #[cfg(windows)]
    imp::message_box(text);
    #[cfg(not(windows))]
    eprintln!("{text}");
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::fs::OpenOptions;
    use std::os::windows::io::AsRawHandle;

    type Handle = *mut c_void;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> Handle;
        fn SetStdHandle(which: u32, handle: Handle) -> i32;
        fn AttachConsole(process: u32) -> i32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(window: Handle, text: *const u16, caption: *const u16, kind: u32) -> i32;
    }

    fn usable(h: Handle) -> bool {
        !h.is_null() && h as isize != -1
    }

    pub fn attach() -> bool {
        // SAFETY: plain Win32 calls with handles this function obtained itself.
        unsafe {
            let (out, err) = (GetStdHandle(STD_OUTPUT_HANDLE), GetStdHandle(STD_ERROR_HANDLE));
            if usable(out) && usable(err) {
                return true;
            }
            if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                return usable(out) || usable(err);
            }
            // the standard handles were empty: point them at the console just joined (kept open for the life of the process)
            if let Ok(con) = OpenOptions::new().read(true).write(true).open("CONOUT$") {
                let h = con.as_raw_handle() as Handle;
                if !usable(out) {
                    SetStdHandle(STD_OUTPUT_HANDLE, h);
                }
                if !usable(err) {
                    SetStdHandle(STD_ERROR_HANDLE, h);
                }
                std::mem::forget(con);
            }
            true
        }
    }

    pub fn message_box(text: &str) {
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (t, c) = (wide(text), wide("HyperDownload"));
        // MB_OK | MB_ICONERROR
        // SAFETY: both strings are NUL-terminated and outlive the call.
        unsafe {
            MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), 0x10);
        }
    }
}
