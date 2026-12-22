//! Title bar of the window on Linux.

use gtk::prelude::*;
use tauri::WebviewWindow;

/// Lets the minimize, maximize and close buttons receive clicks on Wayland.
///
/// There `tao` 0.35 wraps the title bar in an `EventBox` placed above its
/// child, which takes every click before the buttons. Below the child, the box
/// still gets the clicks on the empty area, so dragging the window works.
/// On X11 the window manager draws the title bar and there is nothing to do.
pub fn let_clicks_through(window: &WebviewWindow) {
    let Ok(window) = window.gtk_window() else {
        return;
    };
    if let Some(event_box) = window
        .titlebar()
        .and_then(|bar| bar.downcast::<gtk::EventBox>().ok())
    {
        event_box.set_above_child(false);
    }
}
