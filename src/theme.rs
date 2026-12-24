//! The TUI's colors: Catppuccin Mocha with the values Herdr and herdr-reviewr use by default, so the
//! pane looks like its neighbors. The terminal's own background is never painted, only surfaces on it.
use ratatui::style::Color;

/// Focus, titles, links and everything you can act on.
pub const ACCENT: Color = Color::Rgb(137, 180, 250);
/// Background of modals; also the text on an `ACCENT` fill.
pub const PANEL: Color = Color::Rgb(24, 24, 37);
/// A card on a Board; its Board color is mixed into it.
pub const CARD: Color = Color::Rgb(30, 30, 46);
/// Footer, group rows and code.
pub const SURFACE0: Color = Color::Rgb(49, 50, 68);
/// Active chips and the cursor row of a pane without focus.
pub const SURFACE1: Color = Color::Rgb(69, 71, 90);
/// The cursor row of the focused pane.
pub const CURSOR: Color = Color::Rgb(88, 91, 112);
/// Text selected with the mouse.
pub const SELECTION: Color = Color::Rgb(53, 61, 125);
/// Secondary text, placeholders, borders without focus.
pub const MUTED: Color = Color::Rgb(108, 112, 134);
pub const SUBTEXT: Color = Color::Rgb(166, 173, 200);
pub const TEXT: Color = Color::Rgb(205, 214, 244);
pub const MAUVE: Color = Color::Rgb(203, 166, 247);
pub const PINK: Color = Color::Rgb(245, 194, 231);
pub const GREEN: Color = Color::Rgb(166, 227, 161);
pub const YELLOW: Color = Color::Rgb(249, 226, 175);
pub const RED: Color = Color::Rgb(243, 139, 168);
pub const TEAL: Color = Color::Rgb(148, 226, 213);
pub const PEACH: Color = Color::Rgb(250, 179, 135);
