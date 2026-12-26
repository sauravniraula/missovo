//! The icon in the macOS menu bar. It is there as long as the app runs, also
//! while the window is closed.

use tauri::image::Image;
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Runtime};

use crate::APP_NAME;
use crate::menu;

pub const ID: &str = "main";

/// brand/menu-bar.svg at twice the 18 points macOS shows it at.
const ICON: Image<'_> = tauri::include_image!("./icons/menu-bar.png");

/// Call on the main thread. Clicks arrive in `menu::on_event`.
pub fn create<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    TrayIconBuilder::with_id(ID)
        // As a template, macOS colours it to suit the menu bar.
        .icon_templated(ICON)
        .tooltip(APP_NAME)
        .menu(&menu::for_tray(app)?)
        .build(app)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_is_a_shape_on_a_clear_background() {
        assert_eq!((ICON.width(), ICON.height()), (36, 36));
        let alpha = |x: usize, y: usize| ICON.rgba()[(y * 36 + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 0, "corner");
        assert_eq!(alpha(18, 9), 255, "letter");
        assert_eq!(alpha(18, 28), 255, "envelope");
    }
}
