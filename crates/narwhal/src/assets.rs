//! The Lucide icons the shell uses on top of the kit's default set.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(
    ShellIcons,
    [
        Archive,
        Download,
        FileText,
        Ellipsis,
        ExternalLink,
        Globe,
        Image,
        Images,
        Forward,
        Moon,
        ReplyAll,
        Search,
        Settings2,
        Sun,
        SunMoon,
        AtSign,
        ChevronDown,
        ChevronRight,
        FilePen,
        Folder,
        FolderClosed,
        Inbox,
        Mail,
        MailOpen,
        Mails,
        PanelLeft,
        PanelLeftClose,
        PanelLeftOpen,
        Paperclip,
        Reply,
        Rows2,
        Rows4,
        Send,
        ShieldAlert,
        SquarePen,
        Star,
        Trash,
    ]
);

/// The Narwhal brand mark, a one-colour silhouette tinted by the band.
/// It is wider than tall: draw it at [`BRAND_MARK_SIZE`], not in a square.
pub const BRAND_MARK: &str = "icons/narwhal-mark.svg";

/// The mark's drawn size in the band, matching its 35x24 viewBox.
pub const BRAND_MARK_SIZE: (f32, f32) = (35., 24.);

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == BRAND_MARK {
            return Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/icons/narwhal-mark.svg"
            ))));
        }
        if let Some(bytes) = ShellIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ShellIcons.list(path)?);
        if BRAND_MARK.starts_with(path) {
            paths.push(BRAND_MARK.into());
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
