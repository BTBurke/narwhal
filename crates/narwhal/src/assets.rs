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

/// The sign-in screen's drawings. The narwhal is a bitmap; the rest are
/// one-colour shapes, tinted where they're drawn.
pub const SIGN_IN_NARWHAL: &str = "images/narwhal-surfacing.png";
pub const SIGN_IN_WORDMARK: &str = "icons/sign-in/wordmark.svg";
pub const SIGN_IN_CLOUD: &str = "icons/sign-in/cloud.svg";
pub const SIGN_IN_ENVELOPE: &str = "icons/sign-in/envelope.svg";

/// Our own files, by path.
const FILES: [(&str, &[u8]); 5] = [
    (
        BRAND_MARK,
        include_bytes!("../assets/icons/narwhal-mark.svg"),
    ),
    (
        SIGN_IN_NARWHAL,
        include_bytes!("../assets/images/narwhal-surfacing.png"),
    ),
    (
        SIGN_IN_WORDMARK,
        include_bytes!("../assets/icons/sign-in/wordmark.svg"),
    ),
    (
        SIGN_IN_CLOUD,
        include_bytes!("../assets/icons/sign-in/cloud.svg"),
    ),
    (
        SIGN_IN_ENVELOPE,
        include_bytes!("../assets/icons/sign-in/envelope.svg"),
    ),
];

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = FILES.iter().find(|(name, _)| *name == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = ShellIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ShellIcons.list(path)?);
        paths.extend(
            FILES
                .iter()
                .filter(|(name, _)| name.starts_with(path))
                .map(|(name, _)| SharedString::from(*name)),
        );
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
