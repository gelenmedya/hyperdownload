//! HyperGlass behind the window when rustyfiles' material is `glass` (rustyfiles' docs/addons.md, "HyperGlass"), the way
//! rustyfiles and its other add-ons do it: the window keeps Acrylic while the engine starts, turns transparent once the engine
//! has drawn the glass, and goes back to Acrylic for good when the engine gives up (until the material changes). Before this the
//! window drew Acrylic for `glass`, so it never looked like the rustyfiles window beside it.

use gpui::Window;

/// What one look at the engine found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Poll {
    /// No glass on the window: nothing more to watch.
    Off,
    Starting,
    /// `first`: the first time it was seen drawn (the window turns transparent now).
    Shown { first: bool },
    /// The engine gave up and the glass is off the window.
    Failed,
}

pub struct Glass {
    hwnd: isize,
    attached: bool,
    shown: bool,
    failed: bool,
}

impl Glass {
    pub fn new(window: &Window) -> Self {
        Self { hwnd: hwnd_of(window), attached: false, shown: false, failed: false }
    }

    /// Drawn now: the window must be transparent.
    pub fn shown(&self) -> bool { self.shown }

    /// On the window, starting or drawn.
    pub fn attached(&self) -> bool { self.attached }

    /// Gave up on this window; it stays on Acrylic until the material changes.
    pub fn failed(&self) -> bool { self.failed }

    /// rustyfiles' four HyperGlass values (frost, tint, refraction, saturation, 0 to 100) for every glass of this process.
    pub fn set_look(values: [f32; 4]) {
        #[cfg(windows)]
        rf_glass::set_look(rf_glass::LookParams { frost: values[0], tint: values[1], refraction: values[2], saturation: values[3] });
        #[cfg(not(windows))]
        let _ = values;
    }

    /// Puts the glass behind the window. False when it cannot even start.
    pub fn start(&mut self, dark: bool) -> bool {
        self.stop();
        #[cfg(windows)]
        if self.hwnd != 0 && rf_glass::attach(self.hwnd, dark) {
            // a window the user works in: its glass may rest while other windows cover it, as rustyfiles' own windows' glass does
            rf_glass::set_freezable(self.hwnd, true);
            self.attached = true;
            return true;
        }
        #[cfg(windows)]
        if self.hwnd != 0 { rf_glass::detach(self.hwnd); }
        let _ = dark;
        self.failed = true;
        false
    }

    pub fn set_dark(&self, dark: bool) {
        #[cfg(windows)]
        if self.attached { rf_glass::set_dark(self.hwnd, dark); }
        #[cfg(not(windows))]
        let _ = dark;
    }

    pub fn poll(&mut self) -> Poll {
        if !self.attached { return Poll::Off; }
        #[cfg(windows)]
        {
            match rf_glass::state(self.hwnd) {
                rf_glass::GlassState::Starting => Poll::Starting,
                rf_glass::GlassState::Running => {
                    let first = !self.shown;
                    self.shown = true;
                    Poll::Shown { first }
                }
                rf_glass::GlassState::Failed(_) => {
                    self.stop();
                    self.failed = true;
                    Poll::Failed
                }
                rf_glass::GlassState::Off => {
                    self.attached = false;
                    self.shown = false;
                    Poll::Off
                }
            }
        }
        #[cfg(not(windows))]
        Poll::Off
    }

    /// Takes the glass off and forgets a failure. Safe without glass.
    pub fn stop(&mut self) {
        #[cfg(windows)]
        if self.attached { rf_glass::detach(self.hwnd); }
        self.attached = false;
        self.shown = false;
        self.failed = false;
    }
}

impl Drop for Glass {
    fn drop(&mut self) { self.stop(); }
}

fn hwnd_of(window: &Window) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}
