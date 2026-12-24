//! The app's own icons, and where GPUI finds them.

use std::borrow::Cow;

use gpui_kit::component::Icon;
use gpui_kit::{AssetSource, Result, SharedString};

macro_rules! icons {
    ($($name:ident => $file:literal,)*) => {
        /// Drawn in the current text colour.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum AppIcon {
            $($name,)*
        }

        impl AppIcon {
            const fn path(self) -> &'static str {
                match self { $(Self::$name => concat!("storage-saver/", $file),)* }
            }
        }

        fn load(path: &str) -> Option<&'static [u8]> {
            match path {
                $(concat!("storage-saver/", $file) =>
                    Some(include_bytes!(concat!("../assets/icons/", $file))),)*
                _ => None,
            }
        }
    };
}

icons! {
    Check => "check.svg",
    Close => "close.svg",
    File => "file.svg",
    Folder => "folder.svg",
    Gear => "gear.svg",
    Reveal => "reveal.svg",
    Sparkles => "sparkles.svg",
    Trash => "trash.svg",
}

impl From<AppIcon> for Icon {
    fn from(icon: AppIcon) -> Self {
        Icon::empty().path(icon.path())
    }
}

/// The app's icons, then the ones GPUI Kit's own components use.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match load(path) {
            Some(icon) => Ok(Some(Cow::Borrowed(icon))),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}
