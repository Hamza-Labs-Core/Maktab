//! The views of a show, as a part of the program that is loaded when slides are opened.
//!
//! It shares the memory, the signals and the functions of the launcher, so what is given to it
//! is what any other view gets. Only [`load`] waits. What it answers makes views at once.

use crate::locale::{Locale, LocaleStrings};
use crate::scene_views::{InlineAudienceView, LocalCb, LocalVoidCb, PresenterConsoleView};
use crate::shara2e7::presenter::PresentKeyAction;
use crate::shara2e7::Shara2e7EditorState;
use leptos::prelude::*;
use leptos::wasm_split::SplitLoaderError;

#[derive(Clone, Copy)]
pub struct ShowParts {
    /// The view of the audience in this window, for when no other one can open.
    pub is_inline: bool,
    pub deck: RwSignal<Shara2e7EditorState>,
    pub locale: ReadSignal<Locale>,
    pub strings: Memo<LocaleStrings>,
    pub elapsed_ms: ReadSignal<u64>,
    pub on_action: LocalCb<PresentKeyAction>,
    pub on_resume_recovery: LocalVoidCb,
    pub on_request_fullscreen: LocalVoidCb,
}

pub type ShowView = fn(ShowParts) -> AnyView;

/// What `#[lazy]` of Leptos stands for, but with an error when the part cannot be loaded.
/// `#[lazy]` stops the whole page then.
#[cfg(feature = "split-show")]
#[leptos::wasm_split::wasm_split(show, wasm_split_path = ::leptos::wasm_split, fallible)]
pub fn load() -> Result<ShowView, SplitLoaderError> {
    Ok(show_view)
}

#[cfg(not(feature = "split-show"))]
pub async fn load() -> Result<ShowView, SplitLoaderError> {
    Ok(show_view)
}

fn show_view(parts: ShowParts) -> AnyView {
    let ShowParts {
        is_inline,
        deck,
        locale,
        strings,
        elapsed_ms,
        on_action,
        on_resume_recovery,
        on_request_fullscreen,
    } = parts;
    if is_inline {
        view! {
            <InlineAudienceView
                deck=deck
                strings=strings
                on_action=on_action
                on_resume_recovery=on_resume_recovery
                on_request_fullscreen=on_request_fullscreen
            />
        }
        .into_any()
    } else {
        view! {
            <PresenterConsoleView
                deck=deck
                locale=locale
                strings=strings
                elapsed_ms=elapsed_ms
                on_action=on_action
                on_resume_recovery=on_resume_recovery
                on_request_fullscreen=on_request_fullscreen
            />
        }
        .into_any()
    }
}
