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
        Star,
        Trash,
    ]
);

/// The brand mark, drawn for the app (Lucide's plane is outline only).
pub const MAIL_MARK: &str = "icons/mail-mark.svg";

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == MAIL_MARK {
            return Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/icons/mail-mark.svg"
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
        if MAIL_MARK.starts_with(path) {
            paths.push(MAIL_MARK.into());
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
