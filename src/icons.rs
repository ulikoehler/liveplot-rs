//! Icon glyphs and font initialization, abstracted over the icon font set.
//!
//! Two backends are supported, selected at compile time via cargo features:
//!
//! - `icons-material` (default): Material Symbols through the vendored
//!   `egui_material_icons` crate. `ICON_*` constants are `MaterialIcon`s.
//! - `icons-phosphor`: Phosphor icons (regular weight) through `egui-phosphor`.
//!   `ICON_*` constants are [`Icon`]s exposing the same `.codepoint` field and
//!   the same widget conversions (`Button::new`, `ui.label`, …).
//!
//! `icons-material` takes precedence when both features are enabled (e.g. under
//! `--all-features`); [`initialize`] prints a warning in that case. To select
//! Phosphor, build without the material feature:
//!
//! ```text
//! cargo build --no-default-features --features "tiles icons-phosphor"
//! ```

#[cfg(not(any(feature = "icons-material", feature = "icons-phosphor")))]
compile_error!(
    "no icon set selected; enable `icons-material` (default) or `icons-phosphor`"
);

/// A single icon glyph. Used by the `icons-phosphor` backend; the material
/// backend re-exports `egui_material_icons`' own `MaterialIcon` constants,
/// which expose the same `.codepoint` field.
#[cfg(all(feature = "icons-phosphor", not(feature = "icons-material")))]
#[derive(Clone, Copy, Debug)]
pub struct Icon {
    /// The font codepoint rendered for this icon.
    pub codepoint: &'static str,
}

#[cfg(all(feature = "icons-phosphor", not(feature = "icons-material")))]
impl Icon {
    pub const fn new(codepoint: &'static str) -> Self {
        Self { codepoint }
    }
}

#[cfg(all(feature = "icons-phosphor", not(feature = "icons-material")))]
impl From<Icon> for egui::RichText {
    fn from(icon: Icon) -> Self {
        egui::RichText::new(icon.codepoint)
    }
}

#[cfg(all(feature = "icons-phosphor", not(feature = "icons-material")))]
impl From<Icon> for egui::WidgetText {
    fn from(icon: Icon) -> Self {
        egui::RichText::new(icon.codepoint).into()
    }
}

#[cfg(feature = "icons-material")]
pub use egui_material_icons::icons::*;

#[cfg(all(feature = "icons-phosphor", not(feature = "icons-material")))]
mod phosphor {
    use super::Icon;
    use egui_phosphor::regular as p;

    macro_rules! icon {
        ($name:ident = $phosphor:ident) => {
            pub const $name: Icon = Icon::new(p::$phosphor);
        };
    }

    icon!(ICON_ADD = PLUS);
    icon!(ICON_ARROW_DOWNWARD = ARROW_DOWN);
    icon!(ICON_ARROW_UPWARD = ARROW_UP);
    icon!(ICON_BAR_CHART = CHART_BAR);
    icon!(ICON_BORDER_VERTICAL = LINE_VERTICAL);
    icon!(ICON_CALL_SPLIT = ARROWS_SPLIT);
    icon!(ICON_CHECK = CHECK);
    icon!(ICON_CIRCLE = CIRCLE);
    icon!(ICON_CLOSE = X);
    icon!(ICON_CSV = FILE_CSV);
    icon!(ICON_DELETE = TRASH);
    icon!(ICON_DELETE_SWEEP = BROOM);
    icon!(ICON_DESCRIPTION = FILE_TEXT);
    icon!(ICON_DIAMOND = DIAMOND);
    icon!(ICON_DRAG_INDICATOR = DOTS_SIX_VERTICAL);
    icon!(ICON_EDIT = PENCIL);
    icon!(ICON_EMERGENCY = ASTERISK);
    icon!(ICON_EXPAND_LESS = CARET_UP);
    icon!(ICON_EXPAND_MORE = CARET_DOWN);
    icon!(ICON_FIBER_MANUAL_RECORD = RECORD);
    icon!(ICON_FOLDER_OPEN = FOLDER_OPEN);
    icon!(ICON_IMAGE = IMAGE);
    icon!(ICON_KEYBOARD = KEYBOARD);
    icon!(ICON_MY_LOCATION = CROSSHAIR);
    icon!(ICON_NOTIFICATIONS = BELL);
    icon!(ICON_PALETTE = PALETTE);
    icon!(ICON_PAUSE = PAUSE);
    icon!(ICON_PLAY_ARROW = PLAY);
    icon!(ICON_RECYCLING = RECYCLE);
    icon!(ICON_REDO = ARROW_CLOCKWISE);
    icon!(ICON_REFRESH = ARROWS_CLOCKWISE);
    icon!(ICON_REMOVE = MINUS);
    icon!(ICON_SAVE = FLOPPY_DISK);
    icon!(ICON_SEARCH = MAGNIFYING_GLASS);
    icon!(ICON_SQUARE = SQUARE);
    icon!(ICON_STAR = STAR);
    icon!(ICON_STOP = STOP);
    icon!(ICON_STRAIGHTEN = RULER);
    icon!(ICON_STYLE = PAINT_BRUSH);
    icon!(ICON_SWAP_HORIZ = ARROWS_LEFT_RIGHT);
    icon!(ICON_SWAP_VERT = ARROWS_DOWN_UP);
    icon!(ICON_TABLE = TABLE);
    icon!(ICON_TRENDING_UP = CHART_LINE_UP);
    icon!(ICON_UNDO = ARROW_COUNTER_CLOCKWISE);
    icon!(ICON_UPLOAD = UPLOAD);
    icon!(ICON_VIEW_SIDEBAR = SIDEBAR);
    icon!(ICON_VISIBILITY = EYE);
    icon!(ICON_VISIBILITY_OFF = EYE_SLASH);
    icon!(ICON_WARNING = WARNING);
}

#[cfg(all(feature = "icons-phosphor", not(feature = "icons-material")))]
pub use phosphor::*;

/// Registers the selected icon font with the egui context.
///
/// Material Symbols are added as a low-priority fallback on the proportional
/// font; Phosphor (regular) is inserted as a fallback so icon codepoints mixed
/// into ordinary labels resolve correctly.
pub fn initialize(ctx: &egui::Context) {
    #[cfg(all(feature = "icons-material", feature = "icons-phosphor"))]
    eprintln!(
        "liveplot: both `icons-material` and `icons-phosphor` are enabled; \
         using Material Symbols (`icons-material` takes precedence)"
    );

    #[cfg(feature = "icons-material")]
    egui_material_icons::initialize(ctx);

    #[cfg(all(feature = "icons-phosphor", not(feature = "icons-material")))]
    {
        let mut fonts = egui::FontDefinitions::default();
        egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
        ctx.set_fonts(fonts);
    }
}
