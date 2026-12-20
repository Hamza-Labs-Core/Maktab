//! Bilingual Leptos 0.8 views for Rosoom diagram editor, Shara2e7 presentation editor,
//! Presenter Console, and Inline Audience-Only fallback (`S01-06`).

use crate::locale::{format_localized_count, Locale, LocaleStrings};
use crate::overlay::is_rtl_text;
use crate::rosoom::outline::{
    build_outline, nudge_node, resize_node_by, rotate_node_by, KEYBOARD_NUDGE_PX,
    KEYBOARD_RESIZE_PX, KEYBOARD_ROTATE_DEG,
};
use crate::rosoom::tools::{build_connect_op, can_export_single_page_svg, create_node_op};
use crate::rosoom::RosoomEditorState;
use crate::shara2e7::presenter::{format_elapsed_timer, BlankMode, PresentKeyAction};
use crate::shara2e7::slides::{
    add_shape_on_slide, add_slide_after, delete_slide_if_allowed, move_slide_earlier,
    move_slide_later, nudge_shape, resize_shape_by, rotate_shape_by, toggle_slide_hidden,
};
use crate::shara2e7::Shara2e7EditorState;
use leptos::ev;
use leptos::prelude::*;
use maktab_protocol::web::scene::{
    DiagramNodeKind, PortRef, PresentState, SceneFallbackReason, SceneOp, ScenePort, SceneTarget,
    SlideLayout, SlideShapeKind,
};
use maktab_protocol::web::LocalFormat;

/// Local UI callback wrapper safe inside Leptos `<Show>` closures.
pub type LocalCb<T> = StoredValue<Box<dyn Fn(T)>, LocalStorage>;
pub type LocalVoidCb = StoredValue<Box<dyn Fn()>, LocalStorage>;

/// Rosoom diagram editor toolbar, warnings, Arabic IME label editor, and focusable outline.
#[component]
pub fn RosoomEditorView(
    rosoom: RwSignal<RosoomEditorState>,
    locale: ReadSignal<Locale>,
    strings: Memo<LocaleStrings>,
    on_op: LocalCb<SceneOp>,
    on_export: LocalCb<LocalFormat>,
) -> impl IntoView {
    let label_composing = RwSignal::new(false);
    let emit_op = move |op: SceneOp| on_op.with_value(|f| f(op));
    let emit_export = move |fmt: LocalFormat| on_export.with_value(|f| f(fmt));

    let add_node = move |kind: DiagramNodeKind| {
        let loc = locale.get_untracked();
        let default_label = match loc {
            Locale::Ar => "عنصر جديد".to_owned(),
            Locale::En => "New node".to_owned(),
        };
        let op = rosoom.with_untracked(|st| {
            let page = st.active_page_summary()?;
            create_node_op(page, kind, default_label, Some(loc == Locale::Ar)).ok()
        });
        if let Some(op) = op {
            emit_op(op);
        }
    };

    let apply_label = move || {
        let op = rosoom.with_untracked(|st| {
            let target = st.selected?;
            let text = st.label_draft.clone();
            let rtl = Some(is_rtl_text(&text));
            Some(SceneOp::Label { target, text, rtl })
        });
        if let Some(op) = op {
            emit_op(op);
        }
    };

    let nudge = move |dx: f32, dy: f32| {
        let op = rosoom.with_untracked(|st| {
            let page = st.active_page_summary()?;
            match st.selected? {
                SceneTarget::Node { node, .. } => nudge_node(page, node, dx, dy).ok(),
                _ => None,
            }
        });
        if let Some(op) = op {
            emit_op(op);
        }
    };

    let resize = move |dw: f32, dh: f32| {
        let op = rosoom.with_untracked(|st| {
            let page = st.active_page_summary()?;
            match st.selected? {
                SceneTarget::Node { node, .. } => resize_node_by(page, node, dw, dh).ok(),
                _ => None,
            }
        });
        if let Some(op) = op {
            emit_op(op);
        }
    };

    let on_op_rotate = emit_op;
    let on_op_front = emit_op;
    let on_op_back = emit_op;
    let on_op_delete = emit_op;
    let on_op_undo = emit_op;
    let on_op_redo = emit_op;
    let on_op_connect = emit_op;
    let on_export_drawio = emit_export;
    let on_export_svg = emit_export;
    let add_rect = add_node;
    let add_rounded = add_node;
    let add_ellipse = add_node;
    let add_diamond = add_node;
    let add_text = add_node;
    let nudge_up = nudge;
    let nudge_down = nudge;
    let nudge_left = nudge;
    let nudge_right = nudge;
    let resize_up = resize;
    let resize_down = resize;
    let apply_label_btn = apply_label;
    let apply_label_submit = apply_label;

    view! {
        <section
            class="scene-editor"
            id="rosoomEditor"
            aria-label=move || strings.get().rosoom_editor_label
            data-rosoom-rev=move || rosoom.with(|s| s.summary.as_ref().map_or(0, |d| d.rev).to_string())
            data-rosoom-nodes=move || rosoom.with(|s| s.active_page_summary().map_or(0, |p| p.nodes.len()).to_string())
            data-rosoom-edges=move || rosoom.with(|s| s.active_page_summary().map_or(0, |p| p.edges.len()).to_string())
            data-rosoom-editable=move || rosoom.with(|s| s.can_edit().to_string())
            data-rosoom-partial=move || rosoom.with(|s| s.is_partial().to_string())
            data-rosoom-simplified=move || rosoom.with(|s| s.is_simplified().to_string())
            data-rosoom-can-undo=move || rosoom.with(|s| s.summary.as_ref().is_some_and(|d| d.can_undo).to_string())
            data-rosoom-can-redo=move || rosoom.with(|s| s.summary.as_ref().is_some_and(|d| d.can_redo).to_string())
            data-rosoom-dragging=move || rosoom.with(|s| s.gesture.is_some().to_string())
            data-rosoom-selected=move || rosoom.with(|s| match s.selected {
                Some(SceneTarget::Node { node, .. }) => format!("node:{node}"),
                Some(SceneTarget::Edge { edge, .. }) => format!("edge:{edge}"),
                _ => String::new(),
            })
        >
            <div class="pdf-banners">
                <Show when=move || rosoom.with(RosoomEditorState::is_partial)>
                    <div class="pdf-banner" id="rosoomPartialBanner" role="status">
                        <span>{move || strings.get().rosoom_partial_warning}</span>
                    </div>
                </Show>
                <Show when=move || rosoom.with(RosoomEditorState::is_simplified)>
                    <div class="pdf-banner" id="rosoomSimplifiedBanner" role="status">
                        <span>{move || strings.get().rosoom_simplified_warning}</span>
                    </div>
                </Show>
                <Show when=move || rosoom.with(|s| s.summary.as_ref().is_some_and(|d| !d.editable))>
                    <div class="pdf-banner" id="rosoomReadOnlySvgBanner" role="status">
                        <span>{move || strings.get().rosoom_read_only_svg}</span>
                    </div>
                </Show>
            </div>

            <div class="pdf-toolbar" id="rosoomToolbar" role="toolbar" aria-label=move || strings.get().rosoom_editor_label>
                <div class="pdf-toolbar-group">
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomAddRect"
                        disabled=move || !rosoom.with(RosoomEditorState::can_edit)
                        on:click=move |_| add_rect(DiagramNodeKind::Rectangle)>
                        {move || strings.get().rosoom_add_rect}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomAddRounded"
                        disabled=move || !rosoom.with(RosoomEditorState::can_edit)
                        on:click=move |_| add_rounded(DiagramNodeKind::RoundedRect)>
                        {move || strings.get().rosoom_add_rounded}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomAddEllipse"
                        disabled=move || !rosoom.with(RosoomEditorState::can_edit)
                        on:click=move |_| add_ellipse(DiagramNodeKind::Ellipse)>
                        {move || strings.get().rosoom_add_ellipse}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomAddDiamond"
                        disabled=move || !rosoom.with(RosoomEditorState::can_edit)
                        on:click=move |_| add_diamond(DiagramNodeKind::Diamond)>
                        {move || strings.get().rosoom_add_diamond}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomAddText"
                        disabled=move || !rosoom.with(RosoomEditorState::can_edit)
                        on:click=move |_| add_text(DiagramNodeKind::TextBox)>
                        {move || strings.get().rosoom_add_text}
                    </button>
                </div>

                <div class="pdf-toolbar-group">
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomConnectBtn"
                        disabled=move || !rosoom.with(|s| s.can_edit() && matches!(s.selected, Some(SceneTarget::Node { .. })))
                        on:click=move |_| {
                            let mut pending_op = None;
                            rosoom.update(|st| {
                                let Some(SceneTarget::Node { page, node }) = st.selected else {
                                    return;
                                };
                                if let Some(from) = st.connect_from.take() {
                                    let to = PortRef { page, node, port: ScenePort::West };
                                    if let Some(p) = st.active_page_summary() {
                                        pending_op = build_connect_op(p, from, to, true, String::new()).ok();
                                    }
                                } else {
                                    st.connect_from = Some(PortRef { page, node, port: ScenePort::East });
                                }
                            });
                            if let Some(op) = pending_op {
                                on_op_connect(op);
                            }
                        }>
                        {move || if rosoom.with(|s| s.connect_from.is_some()) {
                            strings.get().rosoom_connect_cancel
                        } else {
                            strings.get().rosoom_connect
                        }}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomNudgeUp"
                        disabled=move || !rosoom.with(|s| s.can_edit() && matches!(s.selected, Some(SceneTarget::Node { .. })))
                        on:click=move |_| nudge_up(0.0, -KEYBOARD_NUDGE_PX)>
                        {move || strings.get().rosoom_nudge_up}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomNudgeDown"
                        disabled=move || !rosoom.with(|s| s.can_edit() && matches!(s.selected, Some(SceneTarget::Node { .. })))
                        on:click=move |_| nudge_down(0.0, KEYBOARD_NUDGE_PX)>
                        {move || strings.get().rosoom_nudge_down}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomNudgeLeft"
                        disabled=move || !rosoom.with(|s| s.can_edit() && matches!(s.selected, Some(SceneTarget::Node { .. })))
                        on:click=move |_| nudge_left(-KEYBOARD_NUDGE_PX, 0.0)>
                        {move || strings.get().rosoom_nudge_left}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomNudgeRight"
                        disabled=move || !rosoom.with(|s| s.can_edit() && matches!(s.selected, Some(SceneTarget::Node { .. })))
                        on:click=move |_| nudge_right(KEYBOARD_NUDGE_PX, 0.0)>
                        {move || strings.get().rosoom_nudge_right}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomResizeLarger"
                        disabled=move || !rosoom.with(|s| s.can_edit() && matches!(s.selected, Some(SceneTarget::Node { .. })))
                        on:click=move |_| resize_up(KEYBOARD_RESIZE_PX, KEYBOARD_RESIZE_PX)>
                        {move || strings.get().rosoom_resize_larger}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomResizeSmaller"
                        disabled=move || !rosoom.with(|s| s.can_edit() && matches!(s.selected, Some(SceneTarget::Node { .. })))
                        on:click=move |_| resize_down(-KEYBOARD_RESIZE_PX, -KEYBOARD_RESIZE_PX)>
                        {move || strings.get().rosoom_resize_smaller}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomRotate15"
                        disabled=move || !rosoom.with(|s| s.can_edit() && matches!(s.selected, Some(SceneTarget::Node { .. })))
                        on:click=move |_| {
                            let op = rosoom.with_untracked(|st| {
                                let page = st.active_page_summary()?;
                                match st.selected? {
                                    SceneTarget::Node { node, .. } => rotate_node_by(page, node, KEYBOARD_ROTATE_DEG).ok(),
                                    _ => None,
                                }
                            });
                            if let Some(op) = op { on_op_rotate(op); }
                        }>
                        {move || strings.get().rosoom_rotate15}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomBringFront"
                        disabled=move || !rosoom.with(|s| s.can_edit() && s.selected.is_some())
                        on:click=move |_| {
                            if let Some(target) = rosoom.with_untracked(|s| s.selected) {
                                on_op_front(SceneOp::BringToFront { target });
                            }
                        }>
                        {move || strings.get().rosoom_bring_front}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomSendBack"
                        disabled=move || !rosoom.with(|s| s.can_edit() && s.selected.is_some())
                        on:click=move |_| {
                            if let Some(target) = rosoom.with_untracked(|s| s.selected) {
                                on_op_back(SceneOp::SendToBack { target });
                            }
                        }>
                        {move || strings.get().rosoom_send_back}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomDelete"
                        disabled=move || !rosoom.with(|s| s.can_edit() && s.selected.is_some())
                        on:click=move |_| {
                            if let Some(target) = rosoom.with_untracked(|s| s.selected) {
                                on_op_delete(SceneOp::DeleteTarget { target });
                            }
                        }>
                        {move || strings.get().rosoom_delete}
                    </button>
                </div>

                <div class="pdf-toolbar-group">
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomUndo"
                        disabled=move || !rosoom.with(|s| s.summary.as_ref().is_some_and(|d| d.can_undo))
                        on:click=move |_| on_op_undo(SceneOp::Undo)>
                        {move || strings.get().pdf_undo}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomRedo"
                        disabled=move || !rosoom.with(|s| s.summary.as_ref().is_some_and(|d| d.can_redo))
                        on:click=move |_| on_op_redo(SceneOp::Redo)>
                        {move || strings.get().pdf_redo}
                    </button>
                    <button type="button" class="btn btn-primary btn-xs" id="rosoomSaveDrawio"
                        disabled=move || !rosoom.with(RosoomEditorState::can_edit)
                        on:click=move |_| on_export_drawio(LocalFormat::Drawio)>
                        {move || strings.get().save_copy}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="rosoomExportSvg"
                        disabled=move || !rosoom.with(|s| s.summary.as_ref().is_some_and(can_export_single_page_svg))
                        on:click=move |_| on_export_svg(LocalFormat::Svg)>
                        {move || strings.get().rosoom_export_svg}
                    </button>
                </div>
            </div>

            <div class="scene-editor-body">
                <aside class="scene-outline" id="rosoomOutline" role="region" aria-label=move || strings.get().rosoom_outline_label>
                    <div class="pdf-organizer-title">{move || strings.get().rosoom_outline_label}</div>
                    <ul class="pdf-organizer-list" id="rosoomOutlineList" role="list">
                        {move || {
                            let selected = rosoom.with(|s| s.selected);
                            let items = rosoom.with(|s| s.active_page_summary().map(build_outline).unwrap_or_default());
                            items.into_iter().map(|item| {
                                let is_sel = selected == Some(item.target);
                                let target = item.target;
                                let dir = if item.rtl { "rtl" } else { "ltr" };
                                let kind_attr = if item.is_edge { "edge" } else { "node" };
                                let text = if item.label.is_empty() {
                                    format!("#{kind_attr}-{}", item.id)
                                } else {
                                    item.label.clone()
                                };
                                view! {
                                    <li
                                        class="pdf-org-item scene-outline-item"
                                        class:active=is_sel
                                        role="listitem"
                                        data-target-kind=kind_attr
                                        data-target-id=item.id.to_string()
                                        data-target-dir=dir
                                    >
                                        <button
                                            type="button"
                                            class="btn btn-ghost btn-xs scene-outline-btn"
                                            aria-pressed=is_sel.to_string()
                                            on:click=move |_| rosoom.update(|st| st.select(Some(target)))
                                        >
                                            <bdi dir=dir>{text}</bdi>
                                        </button>
                                    </li>
                                }
                            }).collect_view()
                        }}
                    </ul>
                </aside>

                <form
                    class="scene-label-form"
                    id="rosoomLabelForm"
                    on:submit=move |ev: ev::SubmitEvent| {
                        ev.prevent_default();
                        if !label_composing.get_untracked() {
                            apply_label_submit();
                        }
                    }
                >
                    <input
                        type="text"
                        id="rosoomLabelInput"
                        class="scene-text-input"
                        dir="auto"
                        autocomplete="off"
                        spellcheck="false"
                        disabled=move || !rosoom.with(|s| s.can_edit() && s.selected.is_some())
                        placeholder=move || strings.get().rosoom_label_placeholder
                        aria-label=move || strings.get().rosoom_label_placeholder
                        prop:value=move || rosoom.with(|s| s.label_draft.clone())
                        on:compositionstart=move |_| label_composing.set(true)
                        on:compositionend=move |ev: ev::CompositionEvent| {
                            label_composing.set(false);
                            let val = event_target_value(&ev);
                            rosoom.update(|st| {
                                st.label_draft = val.clone();
                                st.label_rtl = Some(is_rtl_text(&val));
                            });
                        }
                        on:input=move |ev| {
                            let val = event_target_value(&ev);
                            rosoom.update(|st| {
                                st.label_draft = val.clone();
                                st.label_rtl = Some(is_rtl_text(&val));
                            });
                        }
                    />
                    <button
                        type="button"
                        class="btn btn-primary btn-xs"
                        id="rosoomLabelApply"
                        disabled=move || !rosoom.with(|s| s.can_edit() && s.selected.is_some())
                        on:click=move |_| apply_label_btn()
                    >
                        {move || strings.get().rosoom_label_apply}
                    </button>
                </form>
            </div>
        </section>
    }
}

/// Shara2e7 presentation editor: view/edit mode toggle, slide sorter with thumbnails,
/// shape controls, Arabic IME shape text, private speaker notes, and Present button.
#[component]
pub fn Shara2e7EditorView(
    deck: RwSignal<Shara2e7EditorState>,
    locale: ReadSignal<Locale>,
    strings: Memo<LocaleStrings>,
    present_btn_ref: NodeRef<leptos::html::Button>,
    on_op: LocalCb<SceneOp>,
    on_select_slide: LocalCb<u64>,
    on_export: LocalCb<LocalFormat>,
    on_start_present: LocalVoidCb,
) -> impl IntoView {
    let shape_composing = RwSignal::new(false);
    let notes_composing = RwSignal::new(false);
    let emit_op = move |op: SceneOp| on_op.with_value(|f| f(op));
    let emit_export = move |fmt: LocalFormat| on_export.with_value(|f| f(fmt));
    let emit_select = move |sid: u64| on_select_slide.with_value(|f| f(sid));

    let on_op_begin = emit_op;
    let on_op_add_slide = emit_op;
    let on_op_dup = emit_op;
    let on_op_hide = emit_op;
    let on_op_del_slide = emit_op;
    let on_op_add_shape = emit_op;
    let on_op_nudge = emit_op;
    let on_op_resize = emit_op;
    let on_op_rotate = emit_op;
    let on_op_del_shape = emit_op;
    let on_op_undo = emit_op;
    let on_op_redo = emit_op;
    let on_op_shape_text = emit_op;
    let on_op_notes = emit_op;
    let on_op_rail = emit_op;
    let on_export_main = emit_export;
    let on_export_flat = emit_export;

    view! {
        <section
            class="scene-editor"
            id="shara2e7Editor"
            aria-label=move || strings.get().shara2e7_editor_label
            data-deck-rev=move || deck.with(|d| d.summary.as_ref().map_or(0, |s| s.rev).to_string())
            data-deck-slides=move || deck.with(|d| d.summary.as_ref().map_or(0, |s| s.slides.len()).to_string())
            data-deck-editing=move || deck.with(|d| d.is_editing_mode().to_string())
            data-deck-flattened=move || deck.with(|d| d.is_flattened().to_string())
            data-deck-truncated=move || deck.with(|d| d.is_truncated().to_string())
            data-deck-active-slide=move || deck.with(|d| d.active_slide.map_or_else(String::new, |id| id.to_string()))
            data-deck-can-undo=move || deck.with(|d| d.summary.as_ref().is_some_and(|s| s.can_undo).to_string())
            data-deck-can-redo=move || deck.with(|d| d.summary.as_ref().is_some_and(|s| s.can_redo).to_string())
            data-present-state=move || deck.with(|d| d.presenter.state().as_str())
        >
            <div class="pdf-banners">
                <Show when=move || deck.with(|d| d.summary.as_ref().is_some_and(|s| !s.editing))>
                    <div class="pdf-banner" id="shara2e7ViewBanner" role="status">
                        <span>{move || strings.get().shara2e7_view_mode_banner}</span>
                        <button type="button" class="btn btn-primary btn-xs" id="shara2e7BeginEdit"
                            on:click=move |_| on_op_begin(SceneOp::BeginDeckEdit)>
                            {move || strings.get().shara2e7_begin_edit}
                        </button>
                    </div>
                </Show>
                <Show when=move || deck.with(Shara2e7EditorState::needs_separate_copy_warning)>
                    <div class="pdf-banner" id="shara2e7FlattenedBanner" role="status">
                        <span>{move || strings.get().shara2e7_flattened_warning}</span>
                        <button type="button" class="btn btn-secondary btn-xs" id="shara2e7SaveSeparateCopy"
                            on:click=move |_| {
                                deck.update(|d| d.simplified_copy_acknowledged = true);
                                on_export_flat(LocalFormat::Pptx);
                            }>
                            {move || strings.get().shara2e7_save_separate_copy}
                        </button>
                    </div>
                </Show>
            </div>

            <div class="pdf-toolbar" id="shara2e7Toolbar" role="toolbar" aria-label=move || strings.get().shara2e7_editor_label>
                <div class="pdf-toolbar-group">
                    <button type="button" class="btn btn-primary btn-xs" id="shara2e7PresentBtn"
                        node_ref=present_btn_ref
                        disabled=move || deck.with(|d| d.summary.as_ref().is_none_or(|s| s.slides.is_empty()))
                        on:click=move |_| on_start_present.with_value(|f| f())>
                        {move || strings.get().present_start}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="shara2e7AddSlide"
                        disabled=move || !deck.with(Shara2e7EditorState::is_editing_mode)
                        on:click=move |_| {
                            let after = deck.with_untracked(|d| d.active_slide);
                            let rtl = locale.get_untracked() == Locale::Ar;
                            on_op_add_slide(add_slide_after(after, SlideLayout::TitleAndContent, rtl));
                        }>
                        {move || strings.get().shara2e7_add_slide}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="shara2e7DuplicateSlide"
                        disabled=move || !deck.with(|d| d.is_editing_mode() && d.active_slide.is_some())
                        on:click=move |_| {
                            if let Some(slide) = deck.with_untracked(|d| d.active_slide) {
                                on_op_dup(SceneOp::DuplicateSlide { slide });
                            }
                        }>
                        {move || strings.get().shara2e7_duplicate_slide}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="shara2e7ToggleHideSlide"
                        disabled=move || !deck.with(|d| d.is_editing_mode() && d.active_slide.is_some())
                        on:click=move |_| {
                            let op = deck.with_untracked(|d| {
                                toggle_slide_hidden(d.summary.as_ref()?, d.active_slide?)
                            });
                            if let Some(op) = op { on_op_hide(op); }
                        }>
                        {move || {
                            let hidden = deck.with(|d| d.active_slide_summary().is_some_and(|s| s.hidden));
                            if hidden { strings.get().shara2e7_unhide_slide } else { strings.get().shara2e7_hide_slide }
                        }}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="shara2e7DeleteSlide"
                        disabled=move || !deck.with(|d| {
                            d.is_editing_mode() && d.summary.as_ref().is_some_and(|s| s.slides.len() > 1)
                        })
                        on:click=move |_| {
                            let op = deck.with_untracked(|d| {
                                delete_slide_if_allowed(d.summary.as_ref()?, d.active_slide?)
                            });
                            if let Some(op) = op { on_op_del_slide(op); }
                        }>
                        {move || strings.get().shara2e7_delete_slide}
                    </button>
                </div>

                <div class="pdf-toolbar-group">
                    <button type="button" class="btn btn-secondary btn-xs" id="shara2e7AddShape"
                        disabled=move || !deck.with(|d| d.is_editing_mode() && d.active_slide.is_some())
                        on:click=move |_| {
                            let loc = locale.get_untracked();
                            let default_text = match loc {
                                Locale::Ar => "نص جديد".to_owned(),
                                Locale::En => "New text".to_owned(),
                            };
                            let op = deck.with_untracked(|d| {
                                let sum = d.active_slide_summary()?;
                                add_shape_on_slide(
                                    sum.id,
                                    sum.shape_count as usize,
                                    SlideShapeKind::TextBox,
                                    default_text,
                                    loc == Locale::Ar,
                                ).ok()
                            });
                            if let Some(op) = op { on_op_add_shape(op); }
                        }>
                        {move || strings.get().shara2e7_add_shape}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="shara2e7NudgeRight"
                        disabled=move || !deck.with(|d| d.is_editing_mode() && d.selected_shape.is_some())
                        on:click=move |_| {
                            let op = deck.with_untracked(|d| {
                                nudge_shape(d.active_slide_detail()?, d.selected_shape?, KEYBOARD_NUDGE_PX, 0.0).ok()
                            });
                            if let Some(op) = op { on_op_nudge(op); }
                        }>
                        {move || strings.get().rosoom_nudge_right}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="shara2e7ResizeLarger"
                        disabled=move || !deck.with(|d| d.is_editing_mode() && d.selected_shape.is_some())
                        on:click=move |_| {
                            let op = deck.with_untracked(|d| {
                                resize_shape_by(d.active_slide_detail()?, d.selected_shape?, KEYBOARD_RESIZE_PX, KEYBOARD_RESIZE_PX).ok()
                            });
                            if let Some(op) = op { on_op_resize(op); }
                        }>
                        {move || strings.get().rosoom_resize_larger}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="shara2e7Rotate15"
                        disabled=move || !deck.with(|d| d.is_editing_mode() && d.selected_shape.is_some())
                        on:click=move |_| {
                            let op = deck.with_untracked(|d| {
                                rotate_shape_by(d.active_slide_detail()?, d.selected_shape?, KEYBOARD_ROTATE_DEG).ok()
                            });
                            if let Some(op) = op { on_op_rotate(op); }
                        }>
                        {move || strings.get().rosoom_rotate15}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="shara2e7DeleteShape"
                        disabled=move || !deck.with(|d| d.is_editing_mode() && d.selected_shape.is_some())
                        on:click=move |_| {
                            if let Some((slide, shape)) = deck.with_untracked(|d| Some((d.active_slide?, d.selected_shape?))) {
                                on_op_del_shape(SceneOp::DeleteTarget {
                                    target: SceneTarget::Shape { slide, shape },
                                });
                            }
                        }>
                        {move || strings.get().rosoom_delete}
                    </button>
                </div>

                <div class="pdf-toolbar-group">
                    <button type="button" class="btn btn-secondary btn-xs" id="shara2e7Undo"
                        disabled=move || !deck.with(|d| d.summary.as_ref().is_some_and(|s| s.can_undo))
                        on:click=move |_| on_op_undo(SceneOp::Undo)>
                        {move || strings.get().pdf_undo}
                    </button>
                    <button type="button" class="btn btn-secondary btn-xs" id="shara2e7Redo"
                        disabled=move || !deck.with(|d| d.summary.as_ref().is_some_and(|s| s.can_redo))
                        on:click=move |_| on_op_redo(SceneOp::Redo)>
                        {move || strings.get().pdf_redo}
                    </button>
                    <button type="button" class="btn btn-primary btn-xs" id="shara2e7SavePptx"
                        disabled=move || deck.with(|d| d.is_truncated())
                        on:click=move |_| on_export_main(LocalFormat::Pptx)>
                        {move || strings.get().save_copy}
                    </button>
                </div>
            </div>

            <div class="scene-deck-grid">
                <aside class="scene-slide-rail" id="shara2e7SlideRail" role="region" aria-label=move || strings.get().shara2e7_slide_rail_label>
                    <div class="pdf-organizer-title">{move || strings.get().shara2e7_slide_rail_label}</div>
                    <ul class="pdf-organizer-list" id="shara2e7SlideList" role="list">
                        {move || {
                            let s = strings.get();
                            let loc = locale.get();
                            let active = deck.with(|d| d.active_slide);
                            let can_edit = deck.with(Shara2e7EditorState::is_editing_mode);
                            let slides = deck.with(|d| d.summary.as_ref().map(|x| x.slides.clone()).unwrap_or_default());
                            let total = slides.len();
                            let on_select = emit_select;
                            let on_op_move = on_op_rail;
                            slides.into_iter().enumerate().map(move |(idx, slide)| {
                                let sid = slide.id;
                                let is_active = active == Some(sid);
                                let num = format_localized_count(loc, idx + 1);
                                let title = if slide.title.is_empty() { format!("#{num}") } else { slide.title.clone() };
                                let dir = if slide.rtl { "rtl" } else { "ltr" };
                                let up_lbl = s.pdf_move_earlier.clone();
                                let down_lbl = s.pdf_move_later.clone();
                                let hidden_badge = s.shara2e7_slide_hidden_badge.clone();
                                let disable_up = !can_edit || idx == 0;
                                let disable_down = !can_edit || idx + 1 >= total;
                                let on_sel = on_select;
                                let on_up = on_op_move;
                                let on_dn = on_op_move;
                                view! {
                                    <li
                                        class="pdf-org-item slide-sorter-item"
                                        class:active=is_active
                                        role="listitem"
                                        data-slide-id=sid.to_string()
                                        data-slide-index=idx.to_string()
                                        data-slide-hidden=slide.hidden.to_string()
                                    >
                                        <div class="slide-thumb-wrap" dir="ltr">
                                            <canvas class="slide-thumb-canvas" id=format!("slide-thumb-{sid}") width="160" height="90"></canvas>
                                        </div>
                                        <div class="pdf-org-head">
                                            <button type="button" class="btn btn-ghost btn-xs slide-select-btn"
                                                aria-pressed=is_active.to_string()
                                                on:click=move |_| on_sel(sid)>
                                                <bdi class="slide-counter">{num}</bdi>
                                                " · "
                                                <bdi dir=dir>{title}</bdi>
                                            </button>
                                            {if slide.hidden {
                                                Some(view! { <span class="pdf-meta-chip slide-hidden-badge">{hidden_badge}</span> })
                                            } else {
                                                None
                                            }}
                                        </div>
                                        <div class="pdf-org-actions">
                                            <button type="button" class="btn btn-ghost btn-xs"
                                                data-slide-move-earlier=sid.to_string()
                                                disabled=disable_up
                                                on:click=move |_| {
                                                    let op = deck.with_untracked(|d| move_slide_earlier(d.summary.as_ref()?, sid));
                                                    if let Some(op) = op { on_up(op); }
                                                }>{up_lbl}</button>
                                            <button type="button" class="btn btn-ghost btn-xs"
                                                data-slide-move-later=sid.to_string()
                                                disabled=disable_down
                                                on:click=move |_| {
                                                    let op = deck.with_untracked(|d| move_slide_later(d.summary.as_ref()?, sid));
                                                    if let Some(op) = op { on_dn(op); }
                                                }>{down_lbl}</button>
                                        </div>
                                    </li>
                                }
                            }).collect_view()
                        }}
                    </ul>
                </aside>

                <div class="scene-inspector-col">
                    <div class="scene-subpanel" id="shara2e7ShapesPanel">
                        <div class="pdf-organizer-title">{move || strings.get().shara2e7_shapes_label}</div>
                        <ul class="pdf-organizer-list" id="shara2e7ShapeList" role="list">
                            {move || {
                                let sel_shape = deck.with(|d| d.selected_shape);
                                let shapes = deck.with(|d| d.active_slide_detail().map(|s| s.shapes.clone()).unwrap_or_default());
                                shapes.into_iter().map(|sh| {
                                    let is_sel = sel_shape == Some(sh.id);
                                    let dir = if sh.rtl { "rtl" } else { "ltr" };
                                    let label = if sh.text.is_empty() { format!("#{}", sh.id) } else { sh.text.clone() };
                                    view! {
                                        <li class="pdf-org-item" class:active=is_sel data-shape-id=sh.id.to_string()>
                                            <button type="button" class="btn btn-ghost btn-xs scene-outline-btn"
                                                aria-pressed=is_sel.to_string()
                                                on:click=move |_| deck.update(|d| d.select_shape(Some(sh.id)))>
                                                <bdi dir=dir>{label}</bdi>
                                            </button>
                                        </li>
                                    }
                                }).collect_view()
                            }}
                        </ul>

                        <div class="scene-label-form">
                            <input
                                type="text"
                                id="shara2e7ShapeText"
                                class="scene-text-input"
                                dir="auto"
                                autocomplete="off"
                                spellcheck="false"
                                disabled=move || !deck.with(|d| d.can_edit_slide_text() && d.selected_shape.is_some())
                                aria-label=move || strings.get().shara2e7_shape_text_label
                                placeholder=move || strings.get().shara2e7_shape_text_placeholder
                                prop:value=move || deck.with(|d| d.shape_text_draft.clone())
                                on:compositionstart=move |_| shape_composing.set(true)
                                on:compositionend=move |ev: ev::CompositionEvent| {
                                    shape_composing.set(false);
                                    let val = event_target_value(&ev);
                                    deck.update(|d| {
                                        d.shape_text_draft = val.clone();
                                        d.shape_text_rtl = Some(is_rtl_text(&val));
                                    });
                                }
                                on:input=move |ev| {
                                    let val = event_target_value(&ev);
                                    deck.update(|d| {
                                        d.shape_text_draft = val.clone();
                                        d.shape_text_rtl = Some(is_rtl_text(&val));
                                    });
                                }
                            />
                            <button type="button" class="btn btn-primary btn-xs" id="shara2e7ShapeApply"
                                disabled=move || !deck.with(|d| d.can_edit_slide_text() && d.selected_shape.is_some())
                                on:click=move |_| {
                                    if shape_composing.get_untracked() { return; }
                                    let op = deck.with_untracked(|d| {
                                        if !d.can_edit_slide_text() { return None; }
                                        let slide = d.active_slide?;
                                        let shape = d.selected_shape?;
                                        let text = d.shape_text_draft.clone();
                                        Some(SceneOp::Label {
                                            target: SceneTarget::Shape { slide, shape },
                                            rtl: Some(is_rtl_text(&text)),
                                            text,
                                        })
                                    });
                                    if let Some(op) = op { on_op_shape_text(op); }
                                }>
                                {move || strings.get().shara2e7_shape_apply}
                            </button>
                        </div>
                    </div>

                    <div class="scene-subpanel" id="shara2e7NotesSection">
                        <label class="pdf-organizer-title" for="shara2e7NotesInput">
                            {move || strings.get().presenter_notes}
                        </label>
                        <textarea
                            id="shara2e7NotesInput"
                            class="scene-notes-textarea"
                            dir="auto"
                            rows="3"
                            disabled=move || !deck.with(Shara2e7EditorState::can_edit_slide_text)
                            placeholder=move || strings.get().presenter_notes_placeholder
                            prop:value=move || deck.with(|d| d.notes_draft.clone())
                            on:compositionstart=move |_| notes_composing.set(true)
                            on:compositionend=move |ev: ev::CompositionEvent| {
                                notes_composing.set(false);
                                let val = event_target_value(&ev);
                                deck.update(|d| d.notes_draft = val);
                            }
                            on:input=move |ev| {
                                let val = event_target_value(&ev);
                                deck.update(|d| d.notes_draft = val);
                            }
                        />
                        <button type="button" class="btn btn-secondary btn-xs" id="shara2e7NotesApply"
                            disabled=move || !deck.with(Shara2e7EditorState::can_edit_slide_text)
                            on:click=move |_| {
                                if notes_composing.get_untracked() { return; }
                                let op = deck.with_untracked(|d| {
                                    if !d.can_edit_slide_text() { return None; }
                                    Some(SceneOp::Notes {
                                        slide: d.active_slide?,
                                        text: d.notes_draft.clone(),
                                    })
                                });
                                if let Some(op) = op { on_op_notes(op); }
                            }>
                            {move || strings.get().rosoom_label_apply}
                        </button>
                    </div>
                </div>
            </div>
        </section>
    }
}

/// Presenter console shown strictly in the presenter window (never in `/#audience` or inline fallback).
#[component]
pub fn PresenterConsoleView(
    deck: RwSignal<Shara2e7EditorState>,
    locale: ReadSignal<Locale>,
    strings: Memo<LocaleStrings>,
    elapsed_ms: ReadSignal<u64>,
    on_action: LocalCb<PresentKeyAction>,
    on_resume_recovery: LocalVoidCb,
    on_request_fullscreen: LocalVoidCb,
) -> impl IntoView {
    let emit_action = move |act: PresentKeyAction| on_action.with_value(|f| f(act));
    let act_prev = emit_action;
    let act_next = emit_action;
    let act_pause = emit_action;
    let act_blank = emit_action;
    let act_white = emit_action;
    let act_end = emit_action;

    view! {
        <section
            class="presenter-console"
            id="presenterConsole"
            role="region"
            tabindex="0"
            aria-label=move || strings.get().present_console_label
            data-present-state=move || deck.with(|d| d.presenter.state().as_str())
            data-present-slide=move || deck.with(|d| d.presenter.current_slide_id().map_or_else(String::new, |id| id.to_string()))
            data-present-blanked=move || deck.with(|d| d.presenter.is_blanked().to_string())
            data-present-blank-mode=move || deck.with(|d| d.presenter.blank_mode().as_str())
            data-present-end-card=move || deck.with(|d| d.presenter.is_at_end_card().to_string())
            data-fallback-reason=move || deck.with(|d| d.presenter.fallback_reason().as_str())
        >
            <Show when=move || deck.with(|d| d.presenter.state() == PresentState::Recovering)>
                <div class="pdf-banner pdf-banner-error" id="presenterRecoveringBanner" role="alert">
                    <span>{move || {
                        if deck.with(|d| d.presenter.fallback_reason() == SceneFallbackReason::PopupClosed) {
                            strings.get().present_popup_closed_notice
                        } else {
                            strings.get().present_recovering_notice
                        }
                    }}</span>
                    <button type="button" class="btn btn-primary btn-xs" id="presenterResumeBtn"
                        on:click=move |_| on_resume_recovery.with_value(|f| f())>
                        {move || strings.get().present_resume}
                    </button>
                </div>
            </Show>

            <div class="presenter-grid">
                <div class="presenter-stage-col">
                    <div class="presenter-canvas-frame" dir="ltr">
                        <canvas class="presenter-current-canvas" id="presenterCurrentCanvas"></canvas>
                    </div>
                    <div class="presenter-controls" id="presenterControls" role="toolbar">
                        <button type="button" class="btn btn-secondary btn-xs" id="presenterPrevBtn"
                            on:click=move |_| act_prev(PresentKeyAction::Prev)>
                            {move || strings.get().present_prev}
                        </button>
                        <button type="button" class="btn btn-primary btn-xs" id="presenterNextBtn"
                            on:click=move |_| act_next(PresentKeyAction::Next)>
                            {move || strings.get().present_next}
                        </button>
                        <button type="button" class="btn btn-secondary btn-xs" id="presenterPauseBtn"
                            on:click=move |_| act_pause(PresentKeyAction::TogglePause)>
                            {move || if deck.with(|d| d.presenter.state() == PresentState::Paused) {
                                strings.get().present_resume
                            } else {
                                strings.get().present_pause
                            }}
                        </button>
                        <button type="button" class="btn btn-secondary btn-xs" id="presenterBlankBtn"
                            on:click=move |_| act_blank(PresentKeyAction::ToggleBlank)>
                            {move || if deck.with(|d| d.presenter.blank_mode() == BlankMode::Black) {
                                strings.get().present_unblank
                            } else {
                                strings.get().present_blank
                            }}
                        </button>
                        <button type="button" class="btn btn-secondary btn-xs" id="presenterWhiteBtn"
                            on:click=move |_| act_white(PresentKeyAction::ToggleWhite)>
                            {move || if deck.with(|d| d.presenter.blank_mode() == BlankMode::White) {
                                strings.get().present_unblank
                            } else {
                                strings.get().present_white
                            }}
                        </button>
                        <button type="button" class="btn btn-secondary btn-xs" id="presenterFullscreenBtn"
                            on:click=move |_| on_request_fullscreen.with_value(|f| f())>
                            {move || strings.get().present_fullscreen}
                        </button>
                        <button type="button" class="btn btn-secondary btn-xs" id="presenterEndBtn"
                            on:click=move |_| act_end(PresentKeyAction::End)>
                            {move || strings.get().present_end}
                        </button>
                        <span class="presenter-timer" id="presenterTimer" dir="ltr">
                            {move || format_elapsed_timer(locale.get(), elapsed_ms.get())}
                        </span>
                    </div>
                </div>

                <aside class="presenter-side-col">
                    <div class="presenter-next-card">
                        <div class="pdf-organizer-title">{move || strings.get().present_next_preview}</div>
                        <div class="presenter-next-frame" dir="ltr">
                            <Show
                                when=move || deck.with(|d| d.presenter.next_slide_id().is_some())
                                fallback=move || view! {
                                    <div class="presenter-end-card" id="presenterEndOfShow">
                                        {move || strings.get().present_end_of_show}
                                    </div>
                                }
                            >
                                <canvas class="presenter-next-canvas" id="presenterNextCanvas"></canvas>
                            </Show>
                        </div>
                    </div>

                    <div class="presenter-notes-card" id="presenterNotesSection">
                        <h3 class="pdf-organizer-title">{move || strings.get().presenter_notes}</h3>
                        <div class="presenter-notes-body" id="presenterNotes" dir="auto">
                            {move || deck.with(|d| {
                                d.active_slide_detail().map(|detail| detail.notes.clone())
                            }).unwrap_or_default()}
                        </div>
                    </div>
                </aside>
            </div>
        </section>
    }
}

/// Inline audience-only fallback mounted when popup or fullscreen is denied.
/// Private presenter DOM and speaker notes are completely unmounted while this view is active.
#[component]
pub fn InlineAudienceView(
    deck: RwSignal<Shara2e7EditorState>,
    strings: Memo<LocaleStrings>,
    on_action: LocalCb<PresentKeyAction>,
    on_resume_recovery: LocalVoidCb,
    on_request_fullscreen: LocalVoidCb,
) -> impl IntoView {
    let emit_action = move |act: PresentKeyAction| on_action.with_value(|f| f(act));
    let act_prev = emit_action;
    let act_next = emit_action;
    let act_blank = emit_action;
    let act_white = emit_action;
    let act_end = emit_action;

    view! {
        <section
            class="inline-audience-view"
            id="inlineAudienceView"
            role="region"
            tabindex="0"
            aria-label=move || strings.get().audience_view_label
            data-present-state=move || deck.with(|d| d.presenter.state().as_str())
            data-present-slide=move || deck.with(|d| d.presenter.current_slide_id().map_or_else(String::new, |id| id.to_string()))
            data-present-blanked=move || deck.with(|d| d.presenter.is_blanked().to_string())
            data-present-blank-mode=move || deck.with(|d| d.presenter.blank_mode().as_str())
            data-fallback-reason=move || deck.with(|d| d.presenter.fallback_reason().as_str())
        >
            <div class="pdf-banner" id="inlineAudienceNotice" role="status">
                <span>{move || strings.get().present_inline_fallback_notice}</span>
            </div>
            <Show when=move || deck.with(|d| d.presenter.state() == PresentState::Recovering)>
                <div class="pdf-banner pdf-banner-error" id="inlineAudienceRecoveringBanner" role="alert">
                    <span>{move || strings.get().present_recovering_notice}</span>
                    <button type="button" class="btn btn-primary btn-xs" id="inlineAudienceResumeBtn"
                        on:click=move |_| on_resume_recovery.with_value(|f| f())>
                        {move || strings.get().present_resume}
                    </button>
                </div>
            </Show>
            <div
                class="audience-stage inline-audience-stage"
                class:audience-white=move || deck.with(|d| d.presenter.blank_mode() == BlankMode::White)
                dir="ltr"
            >
                <canvas
                    class="audience-canvas"
                    id="inlineAudienceCanvas"
                    hidden=move || deck.with(|d| d.presenter.is_blanked() || d.presenter.is_at_end_card())
                ></canvas>
                <Show when=move || deck.with(|d| d.presenter.is_blanked() || d.presenter.is_at_end_card())>
                    <div
                        class="audience-overlay"
                        class:audience-overlay-white=move || deck.with(|d| d.presenter.blank_mode() == BlankMode::White)
                        id="inlineAudienceBlankOverlay"
                        role="status"
                    >
                        {move || if deck.with(|d| d.presenter.is_at_end_card()) {
                            strings.get().present_end_of_show
                        } else if deck.with(|d| d.presenter.blank_mode() == BlankMode::White) {
                            String::new()
                        } else {
                            strings.get().audience_blanked
                        }}
                    </div>
                </Show>
            </div>
            <div class="presenter-controls" id="inlineAudienceControls" role="toolbar">
                <button type="button" class="btn btn-secondary btn-xs" id="inlineAudiencePrevBtn"
                    on:click=move |_| act_prev(PresentKeyAction::Prev)>
                    {move || strings.get().present_prev}
                </button>
                <button type="button" class="btn btn-primary btn-xs" id="inlineAudienceNextBtn"
                    on:click=move |_| act_next(PresentKeyAction::Next)>
                    {move || strings.get().present_next}
                </button>
                <button type="button" class="btn btn-secondary btn-xs" id="inlineAudienceBlankBtn"
                    on:click=move |_| act_blank(PresentKeyAction::ToggleBlank)>
                    {move || if deck.with(|d| d.presenter.blank_mode() == BlankMode::Black) {
                        strings.get().present_unblank
                    } else {
                        strings.get().present_blank
                    }}
                </button>
                <button type="button" class="btn btn-secondary btn-xs" id="inlineAudienceWhiteBtn"
                    on:click=move |_| act_white(PresentKeyAction::ToggleWhite)>
                    {move || if deck.with(|d| d.presenter.blank_mode() == BlankMode::White) {
                        strings.get().present_unblank
                    } else {
                        strings.get().present_white
                    }}
                </button>
                <button type="button" class="btn btn-secondary btn-xs" id="inlineAudienceFullscreenBtn"
                    on:click=move |_| on_request_fullscreen.with_value(|f| f())>
                    {move || strings.get().present_fullscreen}
                </button>
                <button type="button" class="btn btn-secondary btn-xs" id="inlineAudienceEndBtn"
                    on:click=move |_| act_end(PresentKeyAction::End)>
                    {move || strings.get().present_end}
                </button>
            </div>
        </section>
    }
}
