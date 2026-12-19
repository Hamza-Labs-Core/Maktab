//! Dark/light chrome theme for the Maktab design language.
//!
//! The theme is applied as `data-theme` on the root `<html>` element; `style.css` maps it
//! to the shared design tokens. Document content keeps its own paper colors.

/// Chrome colour theme. Dark is the design-language default.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

/// `localStorage` key holding an explicit theme choice.
pub const THEME_STORAGE_KEY: &str = "maktab.theme";

impl Theme {
    /// Value written to `<html data-theme>`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub const fn toggle(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    /// Parse a stored `data-theme` value; anything else is ignored.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            _ => None,
        }
    }

    /// Resolve the initial theme: an explicit stored choice wins, then the system
    /// preference, then dark.
    pub fn resolve(stored: Option<&str>, prefers_light: bool) -> Self {
        stored.and_then(Self::parse).unwrap_or(if prefers_light {
            Self::Light
        } else {
            Self::Dark
        })
    }
}
