//! Shell-side unit and integration tests for Wathaeq web viewer, LRU tile cache,
//! viewport-center-first tiling, page organizer, Arabic page jump, link sanitization
//! and worker-crash recovery against the real `WathaeqSession` dispatcher.
#![cfg(not(target_arch = "wasm32"))]

#[path = "../../maktab-wasm/tests/support/pdf_fixtures.rs"]
mod pdf_fixtures;
#[path = "../../maktab-wasm/tests/support/mod.rs"]
mod support;

use maktab_protocol::web::frame::{
    release_tag, Command, Envelope, FrameMeta, PdfEdit, Request, Viewport, WEB_RELEASE,
};
use maktab_protocol::web::pdf::{
    CropKey, LinkKind, PageSlotId, PageSummary, PartialReason, PdfDocumentSummary, PdfLink,
    PdfSearchResults, RegionPx, SlotRect, TileKey, UnlockInput, TILE_OPT_GRAYSCALE,
    TILE_OPT_INVERT_PAPER, TILE_OPT_THUMBNAIL, TILE_OPT_TRANSPARENT_BG, TILE_SIZE_PX,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::dispatch::{Dispatcher, Inbound, Payload};
use maktab_wasm::wathaeq::WathaeqSession;
use maktab_web::locale::{Locale, LocaleStrings};
use maktab_web::recovery::DocSource;
use maktab_web::supervisor::{Arrived, Fault, HostAction, Stage, WorkerSupervisor};
use maktab_web::wathaeq::organizer::{
    delete_slot, handle_organizer_key, handle_organizer_key_at, move_slot_earlier, move_slot_later,
    move_slot_later_at, reorder_slot_to_index, OrganizerIntent,
};
use maktab_web::wathaeq::semantics::{format_page_position, format_partial_reason};
use maktab_web::wathaeq::viewer::{
    LinkActivation, PageNavOutcome, SummaryFollowup, WathaeqViewerState,
};
use maktab_web::wathaeq::{
    classify_viewer_link, parse_page_jump, plan_viewport_tiles, sanitize_viewer_link, TileCache,
    TileCacheKey, MAX_LIVE_TILE_CACHE_BYTES,
};
use pdf_fixtures::{ascii_text_ops, build_aes256_r6_pdf, build_flate_pdf, PageSpec};
use std::collections::VecDeque;
use std::rc::Rc;
use support::base_pack;

const WORKER_PATH: &str = "/assets/worker-wathaeq.0123456789ab.js";
const SESSION: [u8; 16] = *b"WATHAEQ-TEST-016";

struct PdfRig {
    sup: WorkerSupervisor,
    viewer: WathaeqViewerState,
    base: support::BuiltPack,
    worker: Option<(u32, Dispatcher<WathaeqSession>)>,
    hold: bool,
    held: VecDeque<HostAction>,
    trap_on_tile: Option<usize>,
    conflict_on_tile: Option<usize>,
    /// Tiles the worker never draws: of this page, and whether its previews or the page.
    refuse: Option<(PageSlotId, bool)>,
    /// Of those, only the parts in this row of tiles.
    refuse_row: Option<u32>,
    pages_failed: usize,
    fail_next_inspect: bool,
    tile_requests: usize,
    paint_requests: usize,
    spawned: Vec<u32>,
    drawn: Vec<FrameMeta>,
    discarded: usize,
    exported: Vec<Vec<u8>>,
    export_failed: Vec<WebErrorCode>,
    inspect_failed: Vec<WebErrorCode>,
    page_meta_failed: Vec<WebErrorCode>,
    hold_page_meta_by_slot: bool,
    summaries: Vec<PdfDocumentSummary>,
    searches: Vec<PdfSearchResults>,
}

impl PdfRig {
    fn new() -> Self {
        let base = base_pack();
        Self {
            sup: WorkerSupervisor::new(
                WebEngine::Wathaeq,
                WORKER_PATH.to_owned(),
                vec![base.key],
                SESSION,
                false,
            ),
            viewer: WathaeqViewerState::default(),
            base,
            worker: None,
            hold: false,
            held: VecDeque::new(),
            trap_on_tile: None,
            conflict_on_tile: None,
            refuse: None,
            refuse_row: None,
            pages_failed: 0,
            fail_next_inspect: false,
            tile_requests: 0,
            paint_requests: 0,
            spawned: Vec::new(),
            drawn: Vec::new(),
            discarded: 0,
            exported: Vec::new(),
            export_failed: Vec::new(),
            inspect_failed: Vec::new(),
            page_meta_failed: Vec::new(),
            hold_page_meta_by_slot: false,
            summaries: Vec::new(),
            searches: Vec::new(),
        }
    }

    fn run(&mut self, actions: Vec<HostAction>) {
        self.run_with(actions, None);
    }

    fn run_with(&mut self, actions: Vec<HostAction>, payload: Option<Payload>) {
        let mut batches: VecDeque<(VecDeque<HostAction>, Option<Payload>)> = VecDeque::new();
        batches.push_back((actions.into(), payload));
        while let Some((mut queue, mut payload)) = batches.pop_front() {
            while let Some(action) = queue.pop_front() {
                match action {
                    HostAction::Spawn { generation, .. } => {
                        let dispatcher = Dispatcher::new(
                            WebEngine::Wathaeq,
                            release_tag(WEB_RELEASE),
                            WathaeqSession::new(),
                        );
                        self.worker = Some((generation, dispatcher));
                        self.tile_requests = 0;
                        self.spawned.push(generation);
                        batches.push_back((self.sup.booted(generation).into(), None));
                    }
                    HostAction::Terminate { generation } => {
                        if self.worker.as_ref().is_some_and(|(g, _)| *g == generation) {
                            self.worker = None;
                        }
                    }
                    HostAction::Post { .. } if self.hold => self.held.push_back(action),
                    HostAction::Post {
                        generation,
                        header,
                        attachment,
                    } => {
                        if self.hold_page_meta_by_slot
                            && Envelope::<Request>::decode(&header).is_ok_and(|env| {
                                matches!(
                                    env.body,
                                    Request::Pdf(
                                        maktab_protocol::web::pdf::PdfRequest::PageMetaBySlot(_)
                                    )
                                )
                            })
                        {
                            self.held.push_back(HostAction::Post {
                                generation,
                                header,
                                attachment,
                            });
                            continue;
                        }
                        if let Some(batch) =
                            self.deliver(generation, &header, attachment.as_deref())
                        {
                            batches.push_back(batch);
                        }
                    }
                    HostAction::LoadPack(id) => {
                        let bytes: Rc<[u8]> = self.base.compressed.clone().into();
                        batches.push_back((self.sup.pack_loaded(id, bytes).into(), None));
                    }
                    HostAction::Draw { frame, .. } => {
                        assert!(payload.take().is_some());
                        self.drawn.push(frame);
                    }
                    HostAction::DrawPdfTile { frame, .. } => {
                        assert!(payload.take().is_some());
                        self.drawn.push(frame);
                        let bytes = (frame.stride as usize).saturating_mul(frame.h as usize);
                        self.viewer.record_cache_stats(bytes, bytes, 0, 1);
                    }
                    HostAction::Discard => {
                        assert!(payload.take().is_some());
                        self.discarded += 1;
                    }
                    HostAction::Exported { .. } => {
                        if let Some(Payload::Bytes(bytes)) = payload.take() {
                            self.exported.push(bytes);
                        }
                    }
                    HostAction::ExportFailed(code) => self.export_failed.push(code),
                    HostAction::PdfDocument(summary) => {
                        let followup = self.viewer.on_summary(summary.clone());
                        self.summaries.push(summary);
                        match followup {
                            SummaryFollowup::NeedPageMetaBySlot(slot) => {
                                let ask = self.sup.pdf_page_meta_by_slot(slot);
                                batches.push_back((ask.into(), None));
                            }
                            SummaryFollowup::NeedPageMeta(index) => {
                                let ask = self.sup.pdf_page_meta(index as u32);
                                batches.push_back((ask.into(), None));
                            }
                            SummaryFollowup::None => {}
                        }
                    }
                    HostAction::PdfInspectFailed(code) => self.inspect_failed.push(code),
                    HostAction::PdfPageMeta { index, page } => {
                        let _ = self.viewer.on_page_meta(index as usize, page);
                    }
                    HostAction::PdfPageMetaFailed(code) => {
                        self.page_meta_failed.push(code);
                        if let PageNavOutcome::NeedPageMeta(idx) = self.viewer.on_page_meta_failed()
                        {
                            batches.push_back((self.sup.pdf_page_meta(idx as u32).into(), None));
                        }
                    }
                    HostAction::PdfSearch(res) => self.searches.push(res),
                    HostAction::PdfPageFailed => self.pages_failed += 1,
                    HostAction::PdfTileDiscarded => {
                        self.viewer.record_stale_tile_discarded();
                    }
                    HostAction::Status(status) => {
                        if status == maktab_web::supervisor::EngineStatus::Recovering {
                            self.viewer.on_worker_restarted();
                        }
                    }
                    // A PDF has no text caret: nothing here asks for one.
                    HostAction::View { .. } | HostAction::ViewFailed { .. } => {
                        panic!("the PDF viewer never asks where a text caret is")
                    }
                    HostAction::Watch { .. }
                    | HostAction::Patch(_)
                    | HostAction::Copied { .. }
                    | HostAction::EditRejected(_)
                    | HostAction::EditUnchanged { .. }
                    | HostAction::PdfUnlockFailed(_)
                    | HostAction::SheetWorkbook(_)
                    | HostAction::SheetGrid(_)
                    | HostAction::SheetTableCreated
                    | HostAction::SheetHit { .. }
                    | HostAction::SheetCell(_)
                    | HostAction::SheetClipboard(..)
                    | HostAction::SheetEdge(_)
                    | HostAction::SheetNavFailed { .. }
                    | HostAction::SheetConflict
                    | HostAction::SceneDiagram(_)
                    | HostAction::SceneDeck(_)
                    | HostAction::SceneSlideDetail { .. }
                    | HostAction::SceneSlideDetailFailed { .. }
                    | HostAction::SceneInspectFailed(_)
                    | HostAction::SceneHit(_)
                    | HostAction::SceneTextStyle(_)
                    | HostAction::SceneLine { .. }
                    | HostAction::SceneTextDrawn
                    | HostAction::SceneTextNotDrawn
                    | HostAction::SceneLosses { .. }
                    | HostAction::SceneFace(_)
                    | HostAction::SceneBoldFace(_)
                    | HostAction::Sharpen { .. }
                    | HostAction::DrawSharp { .. }
                    | HostAction::PatchSharp { .. }
                    | HostAction::DrawSlideFrame { .. }
                    | HostAction::Studio { .. }
                    | HostAction::StudioFailed { .. }
                    | HostAction::StudioLetters { .. }
                    | HostAction::StudioRefused(_)
                    | HostAction::StudioUnchanged => {}
                }
            }
            assert!(
                payload.is_none(),
                "every frame payload must be drawn or closed"
            );
        }
    }

    fn deliver(
        &mut self,
        generation: u32,
        header: &[u8],
        attachment: Option<&[u8]>,
    ) -> Option<(VecDeque<HostAction>, Option<Payload>)> {
        let req = Envelope::<Request>::decode(header).unwrap();
        if matches!(req.body, Request::Paint(_)) {
            self.paint_requests += 1;
        }
        if matches!(
            req.body,
            Request::Pdf(maktab_protocol::web::pdf::PdfRequest::Inspect)
        ) && self.fail_next_inspect
        {
            self.fail_next_inspect = false;
            let reply = req
                .head()
                .with(maktab_protocol::web::frame::Reply::Failed {
                    code: WebErrorCode::Conflict,
                    retryable: true,
                })
                .encode()
                .unwrap();
            let actions = self.sup.reply(generation, &reply, Arrived::None);
            return Some((actions.into(), None));
        }
        if let Request::Pdf(maktab_protocol::web::pdf::PdfRequest::RenderTile(tile)) = &req.body {
            if self.refuse == Some((tile.key.slot, tile.thumbnail))
                && self.refuse_row.is_none_or(|row| row == tile.key.y)
            {
                let reply = req
                    .head()
                    .with(maktab_protocol::web::frame::Reply::Failed {
                        code: WebErrorCode::Limit,
                        retryable: false,
                    })
                    .encode()
                    .unwrap();
                let actions = self.sup.reply(generation, &reply, Arrived::None);
                return Some((actions.into(), None));
            }
        }
        if matches!(
            req.body,
            Request::Pdf(maktab_protocol::web::pdf::PdfRequest::RenderTile(_))
        ) {
            self.tile_requests += 1;
            if self.trap_on_tile == Some(self.tile_requests) {
                self.trap_on_tile = None;
                let actions = self.sup.fault(generation, Fault::WorkerError);
                return Some((actions.into(), None));
            }
            if self.conflict_on_tile == Some(self.tile_requests) {
                self.conflict_on_tile = None;
                let reply = req
                    .head()
                    .with(maktab_protocol::web::frame::Reply::Failed {
                        code: WebErrorCode::Conflict,
                        retryable: true,
                    })
                    .encode()
                    .unwrap();
                let actions = self.sup.reply(generation, &reply, Arrived::None);
                return Some((actions.into(), None));
            }
        }
        let (live, dispatcher) = self.worker.as_mut()?;
        if *live != generation {
            return None;
        }
        let inbound = attachment.map_or(Inbound::None, Inbound::Bytes);
        let out = dispatcher.handle(header, inbound)?;
        let arrived = match &out.payload {
            Payload::None => Arrived::None,
            Payload::Bytes(b) => Arrived::Bytes(b.len() as u32),
            Payload::Pixels { .. } => Arrived::Bitmap,
        };
        let actions = self.sup.reply(generation, &out.header, arrived);
        let payload = (arrived != Arrived::None).then_some(out.payload);
        Some((actions.into(), payload))
    }

    fn open_pdf(&mut self, bytes: &[u8]) {
        let actions = self.sup.start(DocSource::Bytes {
            format: LocalFormat::Pdf,
            bytes: Rc::from(bytes),
        });
        self.run(actions);
    }
}

#[test]
fn a_page_the_worker_refuses_is_told_once_and_only_for_the_page_in_view() {
    let page = |text| PageSpec {
        extra_dict: "",
        extra_resources: "",
        content: ascii_text_ops(50.0, 700.0, 14.0, text),
        inherit_media_box: false,
    };
    let pdf = build_flate_pdf(&[page("One"), page("Two")], "", &[], "", "");
    let mut rig = PdfRig::new();
    rig.open_pdf(&pdf);
    let (one, two) = (rig.viewer.pages()[0].slot, rig.viewer.pages()[1].slot);
    let show = |rig: &mut PdfRig, slot| {
        let _ = rig.viewer.select_slot(slot);
        assert_eq!(rig.viewer.active_slot, Some(slot));
        let mut tiles = rig.viewer.plan_active_tiles();
        rig.viewer.append_thumbnails(&mut tiles);
        assert!(tiles.iter().any(|tile| tile.thumbnail));
        let actions = rig.sup.set_pdf_tiles(tiles);
        rig.run(actions);
    };

    // The previews are drawn all the same.
    rig.refuse = Some((two, false));
    show(&mut rig, one);
    assert_eq!(rig.pages_failed, 0);
    let drawn = rig.drawn.len();
    show(&mut rig, two);
    assert_eq!(rig.pages_failed, 1);
    assert!(rig.drawn.len() > drawn);
    show(&mut rig, two);
    assert_eq!(rig.pages_failed, 2);

    // The refusal comes when the user is on another page already.
    rig.hold = true;
    show(&mut rig, two);
    show(&mut rig, one);
    rig.hold = false;
    let held: Vec<_> = rig.held.drain(..).collect();
    rig.run(held);
    assert_eq!(rig.pages_failed, 2);

    // A preview that cannot be drawn says nothing about the page.
    rig.refuse = Some((one, true));
    show(&mut rig, one);
    assert_eq!(rig.pages_failed, 2);

    // Only the top of the page cannot be drawn: told once, after the rest is there.
    rig.refuse = Some((two, false));
    rig.refuse_row = Some(0);
    let _ = rig.viewer.select_slot(two);
    rig.viewer.viewport_h = 800;
    let parts = rig.viewer.plan_active_tiles();
    let rest = parts.iter().filter(|part| part.key.y != 0).count();
    assert!(rest > 0 && rest < parts.len(), "{rest} of {}", parts.len());
    let drawn = rig.drawn.len();
    let actions = rig.sup.set_pdf_tiles(parts);
    rig.run(actions);
    assert_eq!((rig.pages_failed, rig.drawn.len()), (3, drawn + rest));
}

#[test]
fn lru_tile_cache_evicts_before_admission_stays_within_32_mib_and_tracks_scratch_separately() {
    let mut cache = TileCache::<Vec<u8>>::new(3 * 1024 * 1024, 1024 * 1024);
    let tile_bytes = TILE_SIZE_PX as usize * TILE_SIZE_PX as usize * 4; // 1 MiB
    let make_key = |x: u32| {
        TileCacheKey::new(
            TileKey {
                slot: PageSlotId([1; 16]),
                rev: 0,
                scale_q: Viewport::UNIT_SCALE,
                rotation: 0,
                crop: CropKey {
                    x0_q: 0,
                    y0_q: 0,
                    x1_q: 61_200,
                    y1_q: 79_200,
                },
                x,
                y: 0,
                options: 0,
                font_epoch: 1,
            },
            RegionPx {
                left: x * TILE_SIZE_PX,
                top: 0,
                width: TILE_SIZE_PX,
                height: TILE_SIZE_PX,
                bleed: 1,
            },
        )
    };

    // Distinct cache keys for rev, slot, scale_bits, rotation, RenderOptions bits, and bleed.
    let base_k = make_key(0);
    let mut diff_rev = base_k;
    diff_rev.rev = 1;
    let mut diff_slot = base_k;
    diff_slot.slot = PageSlotId([2; 16]);
    let mut diff_scale = base_k;
    diff_scale.scale_bits = 2.0f32.to_bits();
    let mut diff_rot = base_k;
    diff_rot.rotation = 90;
    let mut diff_bleed = base_k;
    diff_bleed.region.bleed = 0;
    for variant in [
        diff_rev,
        diff_slot,
        diff_scale,
        diff_rot,
        diff_bleed,
        TileCacheKey {
            options: TILE_OPT_INVERT_PAPER,
            ..base_k
        },
        TileCacheKey {
            options: TILE_OPT_TRANSPARENT_BG,
            ..base_k
        },
        TileCacheKey {
            options: TILE_OPT_GRAYSCALE,
            ..base_k
        },
        TileCacheKey {
            options: TILE_OPT_THUMBNAIL,
            ..base_k
        },
    ] {
        assert_ne!(base_k, variant);
    }

    assert!(cache
        .admit_value(make_key(0), tile_bytes, vec![10; 16])
        .unwrap()
        .is_empty());
    assert!(cache
        .admit_value(make_key(1), tile_bytes, vec![20; 16])
        .unwrap()
        .is_empty());
    assert!(cache
        .admit_value(make_key(2), tile_bytes, vec![30; 16])
        .unwrap()
        .is_empty());
    // Look up tile 0 (returns stored pixels and promotes to MRU so tile 1 becomes LRU).
    assert_eq!(
        cache.get_mut(&make_key(0)).map(Vec::as_slice),
        Some(&[10u8; 16][..])
    );
    let evicted = cache
        .admit_value(make_key(3), tile_bytes, vec![40; 16])
        .unwrap();
    assert_eq!(evicted, vec![make_key(1)]);
    assert_eq!(cache.live_bytes(), 3 * tile_bytes);
    assert_eq!(cache.evictions(), 1);
    assert_eq!(cache.hits(), 1);

    // Separate decode scratch accounting does not consume live tile cache.
    cache.reserve_scratch(512 * 1024).unwrap();
    assert_eq!(cache.scratch_bytes(), 512 * 1024);
    assert_eq!(cache.reserve_scratch(600 * 1024), Err(WebErrorCode::Limit));
    cache.release_scratch(512 * 1024);
    assert_eq!(cache.scratch_bytes(), 0);

    // Default cache never exceeds 32 MiB even when streaming 64 tiles of a 32 MP page.
    let mut big_cache = TileCache::default();
    for idx in 0..64u32 {
        big_cache.admit(make_key(idx), tile_bytes).unwrap();
        assert!(big_cache.live_bytes() <= MAX_LIVE_TILE_CACHE_BYTES);
    }
    assert!(big_cache.peak_live_bytes() <= MAX_LIVE_TILE_CACHE_BYTES);
    assert!(big_cache.evictions() >= 32);
}

#[test]
fn viewport_tile_planner_orders_visible_tiles_center_first_then_one_margin_ring() {
    let page = PageSummary {
        slot: PageSlotId([2; 16]),
        source_page: 0,
        label: "1".into(),
        crop: CropKey::from_points(0.0, 0.0, 8000.0, 4000.0).unwrap(), // 32 MP at 1x
        width_pt_bits: 8000.0f32.to_bits(),
        height_pt_bits: 4000.0f32.to_bits(),
        initial_rotation: 0,
        organizer_rotation: 0,
        image_only: false,
        partial_reasons: vec![],
        link_count: 0,
    };
    let tiles = plan_viewport_tiles(
        &page,
        0,
        0,
        Viewport::UNIT_SCALE,
        1,
        1536, // tile col 3
        1024, // tile row 2
        1024, // 2 cols visible: cols 3..=4
        512,  // 1 row visible: row 2
        32,
    );
    // Visible tiles (3,2) and (4,2) come before margin ring tiles (2..=5, 1..=3).
    assert!(tiles.len() <= 32);
    let first_two: Vec<(u32, u32)> = tiles[..2].iter().map(|t| (t.key.x, t.key.y)).collect();
    assert!(first_two.contains(&(3, 2)) && first_two.contains(&(4, 2)));
    for tile in &tiles {
        assert!(tile.region.width <= TILE_SIZE_PX && tile.region.height <= TILE_SIZE_PX);
        assert_eq!(tile.region.bleed, 1);
    }
}

#[test]
fn arabic_indic_page_jump_link_sanitization_keyboard_organizer_and_bilingual_strings() {
    assert_eq!(parse_page_jump("12", 20), Some(12));
    assert_eq!(parse_page_jump("١٢", 20), Some(12));
    assert_eq!(parse_page_jump("  ٠٣ ", 20), Some(3));
    assert_eq!(parse_page_jump("۱۲", 20), Some(12));
    assert_eq!(parse_page_jump("0", 20), None);
    assert_eq!(parse_page_jump("21", 20), None);
    assert_eq!(parse_page_jump("abc", 20), None);

    assert_eq!(
        classify_viewer_link("https://example.org/a"),
        LinkKind::SafeExternal
    );
    assert_eq!(
        classify_viewer_link("mailto:a@example.org"),
        LinkKind::SafeExternal
    );
    assert_eq!(
        sanitize_viewer_link(
            "mailto:a@example.org?subject=Review&attach=/etc/passwd&bcc=x@y.org&body=drop"
        ),
        Some("mailto:a@example.org?subject=Review".to_owned())
    );
    assert_eq!(
        classify_viewer_link("javascript:alert(1)"),
        LinkKind::BlockedAction
    );
    assert_eq!(
        classify_viewer_link("http://insecure.example"),
        LinkKind::BlockedAction
    );

    // Activating a mailto link strips everything except `subject` before confirmation.
    let mut viewer = WathaeqViewerState::default();
    let act = viewer.activate_link(&PdfLink {
        id: 1,
        slot: PageSlotId([1; 16]),
        rect: SlotRect::from_unit_f64(0.1, 0.1, 0.2, 0.2),
        kind: LinkKind::SafeExternal,
        target: "mailto:a@example.org?bcc=evil@example.org&subject=Docs&body=hi".into(),
    });
    assert_eq!(
        act,
        LinkActivation::ConfirmExternal("mailto:a@example.org?subject=Docs".into())
    );

    // Keyboard and pointer reorder produce identical PdfEdit::Reorder permutations.
    let pages: Vec<PageSummary> = (0..3u8)
        .map(|i| PageSummary {
            slot: PageSlotId([i + 1; 16]),
            source_page: u32::from(i),
            label: (i + 1).to_string(),
            crop: CropKey {
                x0_q: 0,
                y0_q: 0,
                x1_q: 61_200,
                y1_q: 79_200,
            },
            width_pt_bits: 612.0f32.to_bits(),
            height_pt_bits: 792.0f32.to_bits(),
            initial_rotation: 0,
            organizer_rotation: 0,
            image_only: false,
            partial_reasons: vec![],
            link_count: 0,
        })
        .collect();
    assert_eq!(
        move_slot_earlier(&pages, pages[1].slot),
        reorder_slot_to_index(&pages, pages[1].slot, 0)
    );
    assert_eq!(
        move_slot_later(&pages, pages[0].slot),
        reorder_slot_to_index(&pages, pages[0].slot, 1)
    );
    // Composing IME suppresses all organizer keyboard shortcuts.
    assert_eq!(
        handle_organizer_key("r", false, false, true, &pages, pages[0].slot),
        None
    );
    assert_eq!(
        handle_organizer_key("Delete", false, false, false, &pages, pages[0].slot),
        Some(OrganizerIntent::RequestDelete(pages[0].slot))
    );
    // Undo and Redo are not the list's: the window has them, and leaves Cmd+Y alone.
    for key in ["z", "Z", "y"] {
        let intent = handle_organizer_key(key, false, true, false, &pages, pages[0].slot);
        assert_eq!(intent, None, "{key}");
    }
    // Last page delete is refused.
    assert_eq!(delete_slot(&pages[..1], pages[0].slot), None);

    // Required bilingual EN/AR strings and live announcements.
    let ar = LocaleStrings::load(Locale::Ar);
    let en = LocaleStrings::load(Locale::En);
    assert!(ar.pdf_partial_badge.contains("عرض جزئي"));
    assert!(ar.pdf_signature_unverified.contains("تعذّر التحقق"));
    assert_eq!(en.pdf_partial_badge, "Partial preview");
    assert_eq!(
        format_page_position(Locale::Ar, 2, 12, "2"),
        "الصفحة 2 من 12"
    );
    assert_eq!(
        format_page_position(Locale::En, 2, 12, "ii"),
        "Page 2 of 12 (ii)"
    );
    assert!(!format_partial_reason(Locale::Ar, PartialReason::RecursionLimit).is_empty());
}

#[test]
fn worker_crash_recovery_mid_tile_after_reorder_during_save_and_reprompting_encrypted_pdf() {
    let pdf = build_flate_pdf(
        &[
            PageSpec {
                extra_dict: "",
                extra_resources: "",
                content: ascii_text_ops(50.0, 700.0, 14.0, "Page One"),
                inherit_media_box: false,
            },
            PageSpec {
                extra_dict: "",
                extra_resources: "",
                content: ascii_text_ops(50.0, 700.0, 14.0, "Page Two"),
                inherit_media_box: false,
            },
            PageSpec {
                extra_dict: "",
                extra_resources: "",
                content: ascii_text_ops(50.0, 700.0, 14.0, "Page Three"),
                inherit_media_box: false,
            },
        ],
        "",
        &[],
        "/PageLabels << /Nums [0 << /S /D /P (P) /St 1 >>] >>",
        "",
    );
    let mut rig = PdfRig::new();
    rig.open_pdf(&pdf);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.viewer.pages().len(), 3);

    // Select page 2 by slot, then reorder pages [1, 0, 2].
    let slot_p2 = rig.viewer.pages()[1].slot;
    assert!(rig.viewer.select_slot(slot_p2));
    let reorder = move_slot_earlier(rig.viewer.pages(), slot_p2).unwrap();
    let actions = rig.sup.edit(Command::Pdf(reorder)).unwrap();
    rig.run(actions);
    assert_eq!(rig.sup.rev(), 1);
    assert_eq!(rig.viewer.pages()[0].slot, slot_p2);
    assert_eq!(rig.viewer.active_slot, Some(slot_p2));

    // 1. Trap mid-tile after reorder acknowledgement: recovers once, replays reorder,
    // restores active page by slot and clears all leases.
    rig.trap_on_tile = Some(1);
    let tiles = rig.viewer.plan_active_tiles();
    let actions = rig.sup.set_pdf_tiles(tiles);
    rig.run(actions);
    assert_eq!(rig.spawned, [1, 2]);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), 1);
    assert_eq!(rig.viewer.pages()[0].slot, slot_p2);
    assert_eq!(rig.viewer.active_slot, Some(slot_p2));
    assert_eq!(rig.sup.ledger().live(), 0);

    // 2. Stale tile from an older view is closed/discarded without drawing.
    rig.hold = true;
    let first_tiles = rig.viewer.plan_active_tiles();
    let a1 = rig.sup.set_pdf_tiles(first_tiles);
    rig.run(a1);
    rig.viewer.zoom_in();
    let second_tiles = rig.viewer.plan_active_tiles();
    let a2 = rig.sup.set_pdf_tiles(second_tiles);
    rig.run(a2);
    rig.hold = false;
    let held: Vec<_> = rig.held.drain(..).collect();
    rig.run(held);
    assert!(rig.discarded >= 1);
    assert!(rig.viewer.stale_tiles_discarded >= 1);

    // 3. Trap during save: fails export cleanly, recovers once, and NEVER repeats export/write.
    let rot = PdfEdit::Rotate(vec![slot_p2], 90);
    let actions = rig.sup.edit(Command::Pdf(rot)).unwrap();
    rig.run(actions);
    rig.hold = true;
    let actions = rig.sup.export(LocalFormat::Pdf).unwrap();
    rig.run(actions);
    rig.hold = false;
    rig.held.clear();
    let actions = rig.sup.fault(rig.sup.generation(), Fault::WorkerError);
    rig.run(actions);
    assert_eq!(rig.export_failed, [WebErrorCode::Trap]);
    assert!(
        rig.exported.is_empty(),
        "save trap must never repeat a disk write"
    );
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), 2);
    assert_eq!(rig.viewer.active_slot, Some(slot_p2));

    // 4. Real AES-256 R6 encrypted PDF trap recovery: password is NEVER in journal, so recovery reprompts.
    let pass_token = ["web", "rig", "r6"].join("-");
    let owner_token = ["web", "owner", "r6"].join("-");
    let enc = build_aes256_r6_pdf(
        &ascii_text_ops(50.0, 700.0, 14.0, "Locked body"),
        &pass_token,
        &owner_token,
        -4,
        "web-rig-r6-crash",
    );
    let mut enc_rig = PdfRig::new();
    enc_rig.open_pdf(&enc);
    assert!(enc_rig.viewer.needs_password_prompt());
    let unlock_actions = enc_rig
        .sup
        .pdf_unlock(UnlockInput::new(pass_token).unwrap())
        .unwrap();
    enc_rig.run(unlock_actions);
    assert!(!enc_rig.viewer.is_locked());
    assert_eq!(enc_rig.viewer.pages().len(), 1);

    // Worker traps -> restarts -> reopens original bytes WITHOUT password -> reprompts!
    let actions = enc_rig
        .sup
        .fault(enc_rig.sup.generation(), Fault::WorkerError);
    enc_rig.run(actions);
    assert_eq!(enc_rig.spawned, [1, 2]);
    assert!(enc_rig.viewer.is_locked());
    assert!(enc_rig.viewer.needs_password_prompt());
}

#[test]
fn wathaeq_never_sends_full_paint_retries_conflict_tiles_and_navigates_600_pages() {
    let specs: Vec<PageSpec<'static>> = (0..600)
        .map(|i| PageSpec {
            extra_dict: "",
            extra_resources: "",
            content: ascii_text_ops(50.0, 700.0, 14.0, &format!("Rig Page {:03}", i + 1)),
            inherit_media_box: true,
        })
        .collect();
    let pdf = build_flate_pdf(&specs, "/MediaBox [0 0 612 792]", &[], "", "");
    let mut rig = PdfRig::new();
    rig.open_pdf(&pdf);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.viewer.total_pages(), 600);
    assert_eq!(rig.paint_requests, 0);

    // Setting a viewport on Wathaeq must NEVER trigger full-view Request::Paint.
    let vp_actions = rig.sup.set_viewport(Viewport {
        x: 0,
        y: 0,
        w: 640,
        h: 480,
        scale: Viewport::UNIT_SCALE,
        font_epoch: 1,
    });
    rig.run(vp_actions);
    assert_eq!(rig.paint_requests, 0);

    // Move page 3 (index 2 -> index 3) via O(1) PdfEdit::Move.
    let slot_p3 = rig.viewer.pages()[2].slot;
    let edit = move_slot_later_at(slot_p3, 2, rig.viewer.total_pages() as usize).unwrap();
    let actions = rig.sup.edit(Command::Pdf(edit)).unwrap();
    rig.run(actions);
    assert_eq!(rig.paint_requests, 0);
    assert_eq!(rig.viewer.pages()[3].slot, slot_p3);

    // Jump to page 590 (past 512): triggers NeedPageMeta(589), then renders tiles.
    assert_eq!(
        rig.viewer.jump_to_input("590"),
        PageNavOutcome::NeedPageMeta(589)
    );
    let meta_actions = rig.sup.pdf_page_meta(589);
    rig.run(meta_actions);
    assert_eq!(rig.viewer.active_page_index(), Some(589));
    assert_eq!(rig.viewer.active_page().unwrap().source_page, 589);

    // Inject a transient Conflict on the first tile of page 590: supervisor must retry and draw it.
    rig.conflict_on_tile = Some(1);
    let tiles = rig.viewer.plan_active_tiles();
    let expected_tiles = tiles.len();
    assert!(expected_tiles > 0);
    let tile_actions = rig.sup.set_pdf_tiles(tiles);
    rig.run(tile_actions);
    assert_eq!(rig.drawn.len(), expected_tiles);
    assert_eq!(rig.paint_requests, 0);
    assert_eq!(rig.sup.ledger().live(), 0);

    // P2-B: Walk page 590 up 3 steps (Alt+ArrowUp) and down 2 steps (Alt+ArrowDown),
    // proving active_slot stays locked onto the moved page past 512 instead of swapping back.
    let slot_590 = rig.viewer.active_slot.unwrap();
    for expected_idx in [588usize, 587, 586] {
        let cur_idx = rig.viewer.active_page_index().unwrap();
        let Some(OrganizerIntent::Edit(edit)) = handle_organizer_key_at(
            "ArrowUp",
            true,
            false,
            false,
            slot_590,
            cur_idx,
            rig.viewer.total_pages() as usize,
        ) else {
            panic!("expected Alt+ArrowUp Move edit");
        };
        let actions = rig.sup.edit(Command::Pdf(edit)).unwrap();
        rig.run(actions);
        assert_eq!(rig.viewer.active_slot, Some(slot_590));
        assert_eq!(rig.viewer.active_page_index(), Some(expected_idx));
        assert_eq!(rig.viewer.active_page().unwrap().source_page, 589);
    }
    for expected_idx in [587usize, 588] {
        let cur_idx = rig.viewer.active_page_index().unwrap();
        let Some(OrganizerIntent::Edit(edit)) = handle_organizer_key_at(
            "ArrowDown",
            true,
            false,
            false,
            slot_590,
            cur_idx,
            rig.viewer.total_pages() as usize,
        ) else {
            panic!("expected Alt+ArrowDown Move edit");
        };
        let actions = rig.sup.edit(Command::Pdf(edit)).unwrap();
        rig.run(actions);
        assert_eq!(rig.viewer.active_slot, Some(slot_590));
        assert_eq!(rig.viewer.active_page_index(), Some(expected_idx));
        assert_eq!(rig.viewer.active_page().unwrap().source_page, 589);
    }

    // P3-B: If the post-edit Inspect fails, supervisor emits PdfInspectFailed so the UI
    // clears its in-flight edit guard and subsequent edits are not permanently dropped.
    let rev_before = rig.sup.rev();
    rig.fail_next_inspect = true;
    let edit_a = PdfEdit::Rotate(vec![slot_590], 90);
    let actions = rig.sup.edit(Command::Pdf(edit_a)).unwrap();
    rig.run(actions);
    assert_eq!(rig.sup.rev(), rev_before + 1);
    assert_eq!(rig.inspect_failed, [WebErrorCode::Conflict]);

    let edit_b = PdfEdit::Rotate(vec![slot_590], 90);
    let actions = rig.sup.edit(Command::Pdf(edit_b)).unwrap();
    rig.run(actions);
    assert_eq!(rig.sup.rev(), rev_before + 2);

    // P3-1: Between Document arrival and PageMetaBySlot reply, active_page_index() returns None
    // (blocking any stale-index Alt+Down) and a typed page jump in that gap is preserved when
    // the superseded PageMetaBySlot reply arrives first.
    rig.hold_page_meta_by_slot = true;
    let move_up = PdfEdit::Move {
        slot: slot_590,
        to: 587,
    };
    let actions = rig.sup.edit(Command::Pdf(move_up)).unwrap();
    rig.run(actions);
    assert_eq!(rig.viewer.pending_page_slot, Some(slot_590));
    assert_eq!(
        rig.viewer.active_page_index(),
        None,
        "stale active_index must not be exposed while by-slot lookup is in flight"
    );
    // A rapid Alt+ArrowDown pressed in the gap sees active_page_index() == None -> no stale Move.
    assert!(rig.viewer.active_page_index().is_none());
    // A typed jump to page 550 in the same gap queues PageMeta(549) and supersedes the slot lookup.
    assert_eq!(
        rig.viewer.jump_to_input("550"),
        PageNavOutcome::NeedPageMeta(549)
    );
    assert_eq!(rig.viewer.pending_page_index, Some(549));
    assert_eq!(rig.viewer.pending_page_slot, None);
    let jump_actions = rig.sup.pdf_page_meta(549);
    // Deliver the held PageMetaBySlot(slot_590) FIRST, then the newer PageMeta(549).
    rig.hold_page_meta_by_slot = false;
    let held_slot_lookup: Vec<_> = rig.held.drain(..).collect();
    assert_eq!(held_slot_lookup.len(), 1);
    rig.run(held_slot_lookup);
    assert_eq!(
        rig.viewer.pending_page_index,
        Some(549),
        "stale by-slot lookup reply must not clear a newer pending_page_index"
    );
    rig.run(jump_actions);
    assert_eq!(rig.viewer.active_page_index(), Some(549));
    assert_eq!(rig.viewer.pending_page_index, None);

    // P3-2: Select page 590 of 600 (index 589), delete it, and assert PdfPageMetaFailed ->
    // on_page_meta_failed lands the viewer on the page that shifted into index 589.
    assert_eq!(
        rig.viewer.jump_to_input("591"),
        PageNavOutcome::NeedPageMeta(590)
    );
    let actions = rig.sup.pdf_page_meta(590);
    rig.run(actions);
    let expected_next_slot = rig.viewer.active_slot.unwrap();

    assert_eq!(
        rig.viewer.jump_to_input("590"),
        PageNavOutcome::NeedPageMeta(589)
    );
    let actions = rig.sup.pdf_page_meta(589);
    rig.run(actions);
    assert_eq!(rig.viewer.active_page_index(), Some(589));
    let deleted_slot = rig.viewer.active_slot.unwrap();

    let del_actions = rig
        .sup
        .edit(Command::Pdf(PdfEdit::Delete(vec![deleted_slot])))
        .unwrap();
    rig.run(del_actions);
    assert_eq!(rig.viewer.total_pages(), 599);
    assert_eq!(rig.page_meta_failed, [WebErrorCode::Conflict]);
    assert_eq!(rig.viewer.active_page_index(), Some(589));
    assert_eq!(rig.viewer.active_slot, Some(expected_next_slot));
    assert_eq!(rig.viewer.active_page().unwrap().source_page, 590);
}

#[test]
fn page_jump_past_the_summary_survives_a_worker_restart_and_a_shorter_document() {
    let specs: Vec<PageSpec<'static>> = (0..600)
        .map(|i| PageSpec {
            extra_dict: "",
            extra_resources: "",
            content: ascii_text_ops(50.0, 700.0, 14.0, &format!("Jump Page {:03}", i + 1)),
            inherit_media_box: true,
        })
        .collect();
    let pdf = build_flate_pdf(&specs, "/MediaBox [0 0 612 792]", &[], "", "");
    let mut rig = PdfRig::new();
    rig.open_pdf(&pdf);

    // The worker stops while the page is on its way: the answer never comes.
    assert_eq!(
        rig.viewer.jump_to_input("590"),
        PageNavOutcome::NeedPageMeta(589)
    );
    rig.hold = true;
    let ask = rig.sup.pdf_page_meta(589);
    rig.run(ask);
    assert_eq!(rig.held.len(), 1);
    rig.held.clear();
    rig.hold = false;
    assert_eq!(rig.viewer.active_page_index(), Some(0));
    let actions = rig.sup.fault(rig.sup.generation(), Fault::WorkerError);
    rig.run(actions);
    assert_eq!(rig.spawned, [1, 2]);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.viewer.pending_page_index, None);
    assert_eq!(rig.viewer.active_page_index(), Some(589));
    assert_eq!(rig.viewer.active_page().unwrap().source_page, 589);

    // A summary that comes before the answer keeps the jump, on a page that exists.
    let summary = rig.summaries.last().unwrap().clone();
    let mut viewer = WathaeqViewerState::default();
    assert_eq!(viewer.on_summary(summary.clone()), SummaryFollowup::None);
    assert_eq!(
        viewer.jump_to_input("590"),
        PageNavOutcome::NeedPageMeta(589)
    );
    assert_eq!(
        viewer.on_summary(summary.clone()),
        SummaryFollowup::NeedPageMeta(589)
    );
    let mut shorter = summary.clone();
    shorter.page_count = 550;
    assert_eq!(
        viewer.on_summary(shorter),
        SummaryFollowup::NeedPageMeta(549)
    );
    let mut short = summary;
    short.pages.truncate(100);
    short.page_count = 100;
    assert_eq!(viewer.on_summary(short), SummaryFollowup::None);
    assert_eq!(viewer.pending_page_index, None);
    assert_eq!(viewer.active_page_index(), Some(99));
}

/// What a search has found stands where it was on the page. On a page that is cropped in
/// another way that is another place.
#[test]
fn places_on_a_page_are_old_once_it_is_cropped_and_once_that_is_undone() {
    let specs: Vec<PageSpec<'static>> = (0..3)
        .map(|page| PageSpec {
            extra_dict: "",
            extra_resources: "",
            content: ascii_text_ops(50.0, 700.0, 14.0, &format!("Page {page}")),
            inherit_media_box: true,
        })
        .collect();
    let mut rig = PdfRig::new();
    rig.open_pdf(&build_flate_pdf(
        &specs,
        "/MediaBox [0 0 612 792]",
        &[],
        "",
        "",
    ));
    let before = rig.summaries.last().unwrap().clone();
    let mut viewer = WathaeqViewerState::default();
    assert!(!viewer.is_recropped(&before), "nothing was shown yet");
    viewer.on_summary(before.clone());
    assert!(!viewer.is_recropped(&before));

    // Pages that only changed their order, or went away, are what they were.
    let mut moved = before.clone();
    moved.pages.reverse();
    assert!(!viewer.is_recropped(&moved));
    moved.pages.pop();
    moved.page_count -= 1;
    assert!(!viewer.is_recropped(&moved));

    let mut cropped = before.clone();
    cropped.rev += 1;
    cropped.pages[2].crop.x0_q += 100;
    assert!(viewer.is_recropped(&cropped));
    viewer.on_summary(cropped);
    assert!(viewer.is_recropped(&before));

    // Of a very long document not every page is listed, so any change may be one.
    let mut long = before.clone();
    long.page_count = 900;
    viewer.on_summary(long.clone());
    assert!(!viewer.is_recropped(&long));
    long.rev += 1;
    assert!(viewer.is_recropped(&long));
}

#[test]
fn blank_wathaeq_session_presents_frames_via_tiles_without_full_paint() {
    let mut rig = PdfRig::new();
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(
        rig.paint_requests, 0,
        "Wathaeq must never send full-view Request::Paint"
    );
    assert_eq!(rig.viewer.total_pages(), 1);

    let tiles = rig.viewer.plan_active_tiles();
    assert!(!tiles.is_empty());
    let tile_actions = rig.sup.set_pdf_tiles(tiles);
    rig.run(tile_actions);
    assert!(!rig.drawn.is_empty());
    assert!(rig.sup.ledger().presented() >= 1);
    assert_eq!(rig.sup.ledger().live(), 0);
    assert_eq!(rig.paint_requests, 0);
}
