//! Maktab bilingual web shell.
//!
//! Keeps all engine workers decoupled from the initial launcher so the cold shell stays
//! lightweight and anonymous while the main thread owns locale, accessibility, file
//! handles, and crash recovery.

pub mod a11y;
#[cfg(target_arch = "wasm32")]
pub mod app;
#[cfg(target_arch = "wasm32")]
pub mod audience_view;
pub mod auth;
#[cfg(target_arch = "wasm32")]
mod browser;
pub mod commands;
pub mod compositor;
pub mod drive;
pub mod files;
pub mod font_cache;
pub mod gallery;
pub mod graphemes;
pub mod icons;
pub mod jadawel;
pub mod locale;
pub mod nosos;
pub mod overlay;
pub mod recovery;
pub mod region_picker;
pub mod regions;
pub mod rosoom;
pub mod scene;
#[cfg(target_arch = "wasm32")]
mod scene_format;
#[cfg(target_arch = "wasm32")]
pub mod scene_views;
pub mod selection;
pub mod session;
pub mod shara2e7;
#[cfg(target_arch = "wasm32")]
pub mod shell_views;
pub mod sign;
mod small;
#[cfg(target_arch = "wasm32")]
mod step_keys;
pub mod studio;
#[cfg(target_arch = "wasm32")]
pub mod studio_views;
pub mod suite;
pub mod supervisor;
pub mod theme;
#[cfg(target_arch = "wasm32")]
mod tooltip;
pub mod wathaeq;
#[cfg(target_arch = "wasm32")]
pub mod worker_host;
