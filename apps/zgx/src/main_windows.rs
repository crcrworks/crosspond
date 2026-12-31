//! The main window's lifetime, and what belongs to it.
//!
//! The invisible browser-host window is declared by the main window's script
//! host and runs its pages while the main window is open, hidden or minimized.
//! It is not the person's window: closing the main window closes it too, so
//! the app's last-window rule (and its single-instance lock on Windows) follows
//! the person's window and not an invisible helper.
//!
//! A second launch (Windows' single-instance pipe, or macOS's Reopen) arrives
//! here as `ApplicationEvent::Reopen`: bringing the current main window back
//! is what the person asked for by launching the app again.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use zgx_desktop::WindowHandle;

/// What the main window and its hidden host window need from a window handle.
/// Implemented by [`WindowHandle`] in the app and by a recorder in tests.
pub(crate) trait AppWindow {
    fn is_closed(&self) -> bool;
    fn close(&self);
    fn set_visible(&self, visible: bool);
    fn set_minimized(&self, minimized: bool);
    fn request_focus(&self);
}

impl AppWindow for WindowHandle {
    fn is_closed(&self) -> bool {
        WindowHandle::is_closed(self)
    }
    fn close(&self) {
        WindowHandle::close(self)
    }
    fn set_visible(&self, visible: bool) {
        WindowHandle::set_visible(self, visible)
    }
    fn set_minimized(&self, minimized: bool) {
        WindowHandle::set_minimized(self, minimized)
    }
    fn request_focus(&self) {
        WindowHandle::request_focus(self)
    }
}

/// The current main window and the hidden browser-host windows belonging to
/// main windows, each tied to the main window that opened it.
pub(crate) struct MainWindows<W> {
    next_generation: u64,
    current_main: Option<(u64, W)>,
    browser_hosts: Vec<(u64, W)>,
}

impl<W> MainWindows<W> {
    pub(crate) fn new() -> Self {
        Self {
            next_generation: 0,
            current_main: None,
            browser_hosts: Vec::new(),
        }
    }
}

impl<W: AppWindow> MainWindows<W> {
    /// A main window opened (launch, `app.open_main`, or a replacement):
    /// remember it for Reopen and return its lifetime generation.
    pub(crate) fn open_main(&mut self, window: W) -> u64 {
        self.next_generation += 1;
        let generation = self.next_generation;
        self.current_main = Some((generation, window));
        generation
    }

    /// The hidden browser-host window opened for main window `main`.
    pub(crate) fn attach_browser_host(&mut self, main: u64, host: W) {
        self.browser_hosts.push((main, host));
    }

    /// A main window closed (the close button, `shell.close`, or a window
    /// being replaced): forget it if it is still the current one, and close
    /// every hidden browser-host window owned by it. A newer main window and
    /// its host are untouched, so a window swap does not close the app's
    /// replacement.
    pub(crate) fn close_main(&mut self, main: u64) {
        if self
            .current_main
            .as_ref()
            .is_some_and(|(generation, _)| *generation == main)
        {
            self.current_main = None;
        }
        let mut index = 0;
        while index < self.browser_hosts.len() {
            if self.browser_hosts[index].0 == main {
                let (_, host) = self.browser_hosts.remove(index);
                host.close();
            } else {
                index += 1;
            }
        }
    }

    /// A second launch or Dock click: show, restore and focus the main window
    /// if one is still open. A closed window is not brought back; without a
    /// main window (intro/setup) there is nothing here to front.
    pub(crate) fn reopen(&self) {
        let Some((_, main)) = &self.current_main else {
            return;
        };
        if main.is_closed() {
            return;
        }
        main.set_visible(true);
        main.set_minimized(false);
        main.request_focus();
    }
}

thread_local! {
    static MAIN_WINDOWS: RefCell<MainWindows<WindowHandle>> = RefCell::new(MainWindows::new());
}

/// A main window opened: remember it for `ApplicationEvent::Reopen`.
pub(crate) fn main_opened(window: WindowHandle) -> u64 {
    MAIN_WINDOWS.with(|windows| windows.borrow_mut().open_main(window))
}

/// The hidden browser-host window opened for main window `main`.
pub(crate) fn browser_host_opened(main: u64, host: WindowHandle) {
    MAIN_WINDOWS.with(|windows| windows.borrow_mut().attach_browser_host(main, host));
}

/// Main window `main` closed: close its hidden browser-host window too.
pub(crate) fn main_closed(main: u64) {
    MAIN_WINDOWS.with(|windows| windows.borrow_mut().close_main(main));
}

/// A second launch arrived: bring the current main window back.
pub(crate) fn reopen() {
    MAIN_WINDOWS.with(|windows| windows.borrow().reopen());
}

/// Whether this process built the app's UI, or was a forwarded launch.
///
/// On Windows `Application::run` returns `Ok(())` before building anything
/// when another instance owns the single-instance pipe and took the launch.
/// The post-run hooks (quit prompt, update install on quit, relaunch) belong
/// to the instance that ran the app, not to this forwarded process.
#[derive(Clone, Default)]
pub(crate) struct AppLaunch(Rc<Cell<bool>>);

impl AppLaunch {
    /// Called as the app's build callback runs, before its UI exists.
    pub(crate) fn entered_ui(&self) {
        self.0.set(true);
    }

    /// Run the after-quit work only when this launch actually ran the app.
    pub(crate) fn after_run(&self, finish: impl FnOnce()) {
        if self.0.get() {
            finish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct FakeWindow {
        name: &'static str,
        closed: Rc<Cell<bool>>,
        calls: Rc<RefCell<Vec<String>>>,
    }

    impl FakeWindow {
        fn new(name: &'static str, calls: &Rc<RefCell<Vec<String>>>) -> Self {
            Self {
                name,
                closed: Rc::new(Cell::new(false)),
                calls: calls.clone(),
            }
        }
    }

    impl AppWindow for FakeWindow {
        fn is_closed(&self) -> bool {
            self.closed.get()
        }
        fn close(&self) {
            if !self.closed.replace(true) {
                self.calls.borrow_mut().push(format!("close {}", self.name));
            }
        }
        fn set_visible(&self, visible: bool) {
            self.calls
                .borrow_mut()
                .push(format!("visible {} {visible}", self.name));
        }
        fn set_minimized(&self, minimized: bool) {
            self.calls
                .borrow_mut()
                .push(format!("minimized {} {minimized}", self.name));
        }
        fn request_focus(&self) {
            self.calls.borrow_mut().push(format!("focus {}", self.name));
        }
    }

    fn calls() -> Rc<RefCell<Vec<String>>> {
        Rc::new(RefCell::new(Vec::new()))
    }

    #[test]
    fn closing_the_main_window_closes_its_hidden_host_and_forgets_the_main() {
        let calls = calls();
        let mut windows = MainWindows::new();
        let main = FakeWindow::new("main", &calls);
        let main_closed = main.closed.clone();
        let generation = windows.open_main(main);
        windows.attach_browser_host(generation, FakeWindow::new("browser-host", &calls));

        windows.reopen();
        assert_eq!(
            *calls.borrow(),
            ["visible main true", "minimized main false", "focus main"]
        );
        assert!(
            !calls
                .borrow()
                .iter()
                .any(|call| call.starts_with("close browser-host")),
            "the hidden host closed while the main window was still open"
        );
        calls.borrow_mut().clear();

        // The main window closed first (`Host::drop` marks its handle closed
        // before running `on_closed`).
        main_closed.set(true);
        windows.close_main(generation);
        assert_eq!(*calls.borrow(), ["close browser-host"]);

        calls.borrow_mut().clear();
        windows.reopen();
        assert!(
            calls.borrow().is_empty(),
            "a closed main window must not be brought back"
        );
    }

    #[test]
    fn replacing_the_main_window_closes_only_the_old_browser_host() {
        let calls = calls();
        let mut windows = MainWindows::new();
        let old = windows.open_main(FakeWindow::new("old-main", &calls));
        windows.attach_browser_host(old, FakeWindow::new("old-host", &calls));
        let new = windows.open_main(FakeWindow::new("new-main", &calls));
        windows.attach_browser_host(new, FakeWindow::new("new-host", &calls));

        // `app.open_main` and `app.onboard` open the replacement before
        // closing the old main window; closing the old must not touch the new.
        windows.close_main(old);
        assert_eq!(*calls.borrow(), ["close old-host"]);
        calls.borrow_mut().clear();

        windows.reopen();
        assert_eq!(
            *calls.borrow(),
            [
                "visible new-main true",
                "minimized new-main false",
                "focus new-main"
            ]
        );
        calls.borrow_mut().clear();

        windows.close_main(new);
        assert_eq!(*calls.borrow(), ["close new-host"]);
    }

    #[test]
    fn reopening_a_closed_handle_does_nothing() {
        let calls = calls();
        let mut windows = MainWindows::new();
        let main = FakeWindow::new("main", &calls);
        let closed = main.closed.clone();
        windows.open_main(main);
        closed.set(true);
        windows.reopen();
        assert!(calls.borrow().is_empty());
    }

    #[test]
    fn a_forwarded_launch_runs_no_after_quit_hooks() {
        let forwarded = AppLaunch::default();
        let forwarded_build = forwarded.clone();
        let mut ran = 0;
        forwarded.after_run(|| ran += 1);
        assert_eq!(ran, 0, "a forwarded launch must not run quit hooks");

        let launched = AppLaunch::default();
        let launched_build = launched.clone();
        launched_build.entered_ui();
        launched.after_run(|| ran += 1);
        assert_eq!(ran, 1, "the instance that built the UI runs its quit hooks");

        // The clone handed to the build callback and the one main holds are
        // the same state.
        let _ = forwarded_build;
    }
}
