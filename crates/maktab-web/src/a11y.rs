//! Accessibility landmarks, focus restoration, polite/urgent status announcements,
//! and logical RTL/LTR toolbar ordering.

use crate::commands::CommandId;
use crate::locale::{Locale, LocaleStrings};

/// Named ARIA landmarks required by the shell accessibility contract.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Landmark {
    SkipLink,
    Banner,
    DocumentToolbar,
    LanguageSwitcher,
    MainWorkspace,
    RegionalCloudRail,
    StatusBar,
}

/// ARIA live region politeness level.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LivePoliteness {
    Polite,
    Assertive,
}

/// Concise, localized status announcement emitted to assistive technology.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveAnnouncement {
    pub politeness: LivePoliteness,
    pub message: String,
}

/// Logical focusable control targets tracked for modal restoration and crash recovery.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FocusTarget {
    OpenFileButton,
    SaveCopyButton,
    KeepEditingButton,
    LanguageToggle,
    DropZone,
    EditorSurface,
    RecoveryRestartButton,
    RecoverySaveButton,
    DirtyPromptConfirmButton,
    DirtyPromptCancelButton,
}

/// Tracks prior focus before a dialog or recovery banner opens so keyboard focus
/// is always restored deterministically on dismissal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FocusRestoration {
    active: Option<FocusTarget>,
    saved_before_modal: Option<FocusTarget>,
}

impl FocusRestoration {
    pub const fn new(initial: FocusTarget) -> Self {
        Self {
            active: Some(initial),
            saved_before_modal: None,
        }
    }

    pub const fn active(&self) -> Option<FocusTarget> {
        self.active
    }

    pub fn set_active(&mut self, target: FocusTarget) {
        self.active = Some(target);
    }

    pub fn enter_modal(&mut self, modal_initial: FocusTarget) {
        if self.saved_before_modal.is_none() {
            self.saved_before_modal = self.active;
        }
        self.active = Some(modal_initial);
    }

    pub fn exit_modal(&mut self) -> Option<FocusTarget> {
        let restored = self
            .saved_before_modal
            .take()
            .or(Some(FocusTarget::OpenFileButton));
        self.active = restored;
        restored
    }

    pub fn focus_recovery(&mut self) {
        self.enter_modal(FocusTarget::RecoveryRestartButton);
    }
}

/// Logical toolbar action order shared across both LTR and RTL layouts (CSS flex
/// reverses physical placement automatically under `dir="rtl"`).
pub const TOOLBAR_COMMAND_ORDER: [CommandId; 3] = [
    CommandId::OpenFile,
    CommandId::SaveCopy,
    CommandId::KeepEditing,
];

/// Return the localized accessible label for each named landmark in `locale`.
pub fn landmark_accessible_name(landmark: Landmark, locale: Locale) -> String {
    let s = LocaleStrings::load(locale);
    match landmark {
        Landmark::SkipLink => s.skip_to_main.clone(),
        Landmark::Banner => s.brand.clone(),
        Landmark::DocumentToolbar => s.toolbar_label.clone(),
        Landmark::LanguageSwitcher => s.lang_switcher_label.clone(),
        Landmark::MainWorkspace => s.workspace_label.clone(),
        Landmark::RegionalCloudRail => s.side_rail_label.clone(),
        Landmark::StatusBar => s.status_local.clone(),
    }
}
