//! Shell tokens and persisted sidebar navigation state.

use crate::settings;
use enzui_widgets::app_shell::{PagePresentation, PaneStyle, ShellTokens, SidebarHeader};
use enzui_widgets::nav_split::{NavSplitState, SidebarPreference};
use enzui_widgets::surface::SurfaceTone;

// A shown preference restores as automatic so widening a window that booted
// narrow re-reveals a sidebar the user did not explicitly hide.
pub(crate) fn nav_from_settings(settings: &settings::Settings) -> NavSplitState {
    let mut nav = NavSplitState::new();
    nav.preference = if settings.sidebar_visible {
        SidebarPreference::Automatic
    } else {
        SidebarPreference::Hidden
    };
    nav
}

pub(crate) fn shell_tokens() -> ShellTokens {
    ShellTokens {
        sidebar_width: crate::SIDEBAR_WIDTH_PX,
        sidebar_width_adaptive: false,
        content_minimum: crate::EDITOR_PANE_MIN_WIDTH,
        shell_tone: SurfaceTone::Background,
        sidebar_header: SidebarHeader::Inside,
        page_presentation: PagePresentation::Flush,
        content: PaneStyle::blended(),
        ..ShellTokens::default()
    }
}

/// Phone: which page shows (the documents list, a document's editor, the workspaces), and whether
/// a document the user asked to open should come up in the editor when it arrives
pub(crate) mod phone {
    use std::sync::atomic::{AtomicBool, Ordering};
    static EDITING: AtomicBool = AtomicBool::new(false);
    static WORKSPACES: AtomicBool = AtomicBool::new(false);
    static OPEN_PENDING: AtomicBool = AtomicBool::new(false);
    pub(crate) fn editing() -> bool {
        EDITING.load(Ordering::Relaxed)
    }
    pub(crate) fn set_editing(on: bool) {
        EDITING.store(on, Ordering::Relaxed);
        if on {
            WORKSPACES.store(false, Ordering::Relaxed);
        }
    }
    pub(crate) fn workspaces() -> bool {
        WORKSPACES.load(Ordering::Relaxed)
    }
    pub(crate) fn set_workspaces(on: bool) {
        WORKSPACES.store(on, Ordering::Relaxed);
    }
    pub(crate) fn open_pending() -> bool {
        OPEN_PENDING.load(Ordering::Relaxed)
    }
    pub(crate) fn set_open_pending(on: bool) {
        OPEN_PENDING.store(on, Ordering::Relaxed);
    }
}
