#if targetEnvironment(simulator)
import Darwin
#endif
import MaktabKit
import MaktabMobile
import SwiftUI
import UIKit

/// The paper: tiles, pen strokes and the gestures that move them. Its coordinates are physical,
/// so a page looks the same when the app around it is mirrored for Arabic.
///
/// The scroll view only gives the movement. What is seen is drawn below it at whole pixels, so
/// text stays sharp at every zoom.
final class DocumentCanvas: UIView, UIScrollViewDelegate, UIGestureRecognizerDelegate {
    /// Points between two pages.
    private static let gap = 10.0
    private static let sheetZoom = 0.9
    private static let maxZoom = 8.0
    private static let darkPaper = UIColor(hex: 0x1C1A1B)

    var onPage: (Int) -> Void = { _ in }
    var onRefused: (any Error) -> Void = { _ in }

    var darkPages: Bool {
        get { model.darkPages }
        set { model.darkPages = newValue }
    }

    var penMode = false {
        didSet {
            pen.isEnabled = penMode
            twice.isEnabled = !penMode
            // One finger writes, two move the page.
            scroll.panGestureRecognizer.minimumNumberOfTouches = penMode ? 2 : 1
        }
    }

    /// One surface alone, as with sheets, or nil for all pages below each other.
    var only: Int? {
        didSet {
            guard only != oldValue else { return }
            placed = false
            arrange()
        }
    }

    private let model: ViewerModel
    private let paper = UIView()
    private let ink = InkView()
    private let scroll = UIScrollView()
    private let blank = UIView()
    private let pen = PenRecognizer()
    private lazy var twice = UITapGestureRecognizer(target: self, action: #selector(tappedTwice))

    private var shown: DocumentInfo?
    private var pages: [Int] = []
    private var layout = PageLayout([], gap: 0)
    private var size = CGSize.zero
    /// The zoom at which a page is as wide as the view.
    private var fitted = 1.0
    private var placed = false

    private struct Tile {
        let layer: CALayer
        let picture: CGImage
    }

    private var pageLayers: [Int: CALayer] = [:]
    private var tileLayers: [TileKey: Tile] = [:]

    private struct Writing {
        /// The place of the page in `pages`.
        let slot: Int
        let fitter: InkFitter
        var settled: [InkCurve] = []
        var open: InkCurve?
    }

    private var writing: Writing?

    #if targetEnvironment(simulator)
    // Ask the app's own Mach task at the instant XCTest queries the rendered page.
    // Keep the normal page-number value for VoiceOver outside the simulator tests.
    private let reportMemory = ProcessInfo.processInfo.environment["MAKTAB_UI_MEMORY"] == "1"

    override var accessibilityValue: String? {
        get {
            guard reportMemory else { return super.accessibilityValue }
            var info = task_vm_info_data_t()
            var count = mach_msg_type_number_t(
                MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size
            )
            let status = withUnsafeMutablePointer(to: &info) { pointer in
                pointer.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { words in
                    task_info(task_self_trap(), task_flavor_t(TASK_VM_INFO), words, &count)
                }
            }
            return status == KERN_SUCCESS ? String(info.phys_footprint) : nil
        }
        set { super.accessibilityValue = newValue }
    }
    #endif

    init(model: ViewerModel) {
        self.model = model
        super.init(frame: .zero)
        semanticContentAttribute = .forceLeftToRight
        scroll.semanticContentAttribute = .forceLeftToRight
        clipsToBounds = true
        paper.isUserInteractionEnabled = false
        ink.isUserInteractionEnabled = false
        ink.paint = { [weak self] in self?.paintInk($0) }
        scroll.delegate = self
        scroll.contentInsetAdjustmentBehavior = .never
        scroll.addSubview(blank)
        twice.numberOfTapsRequired = 2
        scroll.addGestureRecognizer(twice)
        for view in [paper, ink, scroll] { addSubview(view) }
        pen.isEnabled = false
        pen.cancelsTouchesInView = false
        pen.delegate = self
        pen.report = { [weak self] in self?.write($0, $1) }
        addGestureRecognizer(pen)
        isAccessibilityElement = true
        accessibilityLabel = model.title
        accessibilityIdentifier = "paper"
        accessibilityTraits = .image
        model.onFrame = { [weak self] in self?.draw() }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    /// The model has other pages, or they changed.
    func follow(_ info: DocumentInfo) {
        if shown != info {
            shown = info
            arrange()
        }
        draw()
    }

    // MARK: Place

    override func layoutSubviews() {
        super.layoutSubviews()
        for view in [paper, ink, scroll] { view.frame = bounds }
        guard size != bounds.size else { return }
        size = bounds.size
        arrange()
    }

    private var density: Double { max(1, Double(traitCollection.displayScale)) }

    private func arrange() {
        let surfaces = model.info.surfaces
        pages = only.map { only in surfaces.indices.contains(only) ? [only] : [] } ?? Array(surfaces.indices)
        layout = PageLayout(pages.map { PageSize(width: surfaces[$0].width, height: surfaces[$0].height) }, gap: Self.gap)
        guard bounds.width > 0, bounds.height > 0, let first = pages.first, layout.width > 0 else { return }
        let largest = Double(pages.map { surfaces[$0].maxZoomMilli }.min() ?? 1000) / 1000 / density
        let wide = Double(bounds.width) / layout.width
        let fit = min(surfaces[first].sheet ? max(wide, Self.sheetZoom) : wide, largest)
        // Whoever had the whole width before a rotation has it after it, too.
        let before = zoomed
        let zoom = !placed || abs(before - fitted) < 0.001 ? fit : before
        let corner = scroll.contentOffset
        fitted = fit
        scroll.minimumZoomScale = fit * 0.5
        scroll.maximumZoomScale = max(fit, min(largest, Self.maxZoom))
        scroll.zoomScale = zoom
        let whole = CGSize(width: layout.width * zoom, height: layout.height * zoom)
        blank.bounds = CGRect(x: 0, y: 0, width: layout.width, height: layout.height)
        blank.center = CGPoint(x: whole.width / 2, y: whole.height / 2)
        scroll.contentSize = whole
        centre()
        if placed {
            scroll.contentOffset = CGPoint(x: corner.x * zoom / before, y: corner.y * zoom / before)
        } else {
            placed = true
            // A right-to-left sheet begins on the right.
            let fromRight = surfaces[first].rtl && surfaces[first].sheet && whole.width > bounds.width
            scroll.contentOffset = CGPoint(
                x: fromRight ? whole.width - bounds.width : -scroll.contentInset.left,
                y: -scroll.contentInset.top
            )
        }
        draw()
        ask()
    }

    /// Hold paper that is smaller than the view in its middle.
    private func centre() {
        let x = layout.margin(view: bounds.width, length: scroll.contentSize.width)
        let y = layout.margin(view: bounds.height, length: scroll.contentSize.height)
        scroll.contentInset = UIEdgeInsets(top: y, left: x, bottom: y, right: x)
    }

    /// Points of the view for one of the page.
    private var zoomed: Double { Double(scroll.zoomScale) }

    private var camera: Camera {
        Camera(scale: zoomed * density, x: Double(scroll.contentOffset.x) * density, y: Double(scroll.contentOffset.y) * density)
    }

    private func visible(_ camera: Camera) -> [PageRegion] {
        camera.visible(
            layout,
            viewWidth: Int((Double(bounds.width) * density).rounded()),
            viewHeight: Int((Double(bounds.height) * density).rounded())
        )
    }

    private func ask() {
        guard placed, !pages.isEmpty else { return }
        let camera = self.camera
        let regions = visible(camera).map { region in
            PageRegion(page: pages[region.page], x: region.x, y: region.y, width: region.width, height: region.height)
        }
        let page = pages[camera.page(layout, viewHeight: Double(bounds.height) * density)]
        onPage(page)
        accessibilityValue = "\(page + 1) / \(model.info.surfaces.count)"
        model.show(Wish(zoomMilli: camera.zoomMilli, regions: regions))
    }

    // MARK: Movement

    func viewForZooming(in scrollView: UIScrollView) -> UIView? { blank }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        guard placed else { return }
        draw()
        // Every step of a pinch is another zoom, and only the last one is worth its tiles.
        if !scroll.isZooming, !scroll.isZoomBouncing { ask() }
    }

    func scrollViewDidZoom(_ scrollView: UIScrollView) {
        guard placed else { return }
        centre()
        draw()
    }

    func scrollViewDidEndZooming(_ scrollView: UIScrollView, with view: UIView?, atScale scale: CGFloat) { ask() }

    @objc private func tappedTwice(_ tap: UITapGestureRecognizer) {
        let near = zoomed > fitted * 1.3 ? fitted : min(zoomed * 2, Double(scroll.maximumZoomScale))
        let at = tap.location(in: blank)
        let part = CGSize(width: bounds.width / near, height: bounds.height / near)
        scroll.zoom(to: CGRect(x: at.x - part.width / 2, y: at.y - part.height / 2, width: part.width, height: part.height), animated: true)
    }

    override func accessibilityScroll(_ direction: UIAccessibilityScrollDirection) -> Bool {
        let step = bounds.height * 0.9
        let least = -scroll.contentInset.top
        let most = max(least, scroll.contentSize.height - bounds.height + scroll.contentInset.bottom)
        var y = scroll.contentOffset.y
        switch direction {
        case .down, .previous: y -= step
        case .up, .next: y += step
        default: return false
        }
        y = min(most, max(least, y))
        guard y != scroll.contentOffset.y else { return false }
        scroll.contentOffset.y = y
        UIAccessibility.post(notification: .pageScrolled, argument: accessibilityValue)
        return true
    }

    // MARK: Drawing

    private func draw() {
        guard placed else { return }
        let camera = self.camera
        let zoom = camera.zoomMilli
        var usedPages = Set<Int>()
        var usedTiles = Set<TileKey>()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for region in visible(camera) {
            let page = pages[region.page]
            usedPages.insert(page)
            let sheet = pageLayers[page] ?? newPage(page)
            sheet.backgroundColor = (darkPages ? Self.darkPaper : .white).cgColor
            sheet.frame = frame(of: region.page, camera)
            for entry in model.tiles.page(UInt32(page), zoom: zoom) {
                let place = entry.place
                usedTiles.insert(place.tile)
                let layer = self.tileLayer(for: entry, in: sheet)
                let own = place.tile.zoomMilli == zoom
                // At its own zoom a tile covers whole pixels and is not scaled at all.
                let ratio = (own ? 1 : camera.scale * 1000 / Double(place.tile.zoomMilli)) / density
                layer.zPosition = own ? 1 : 0
                layer.frame = CGRect(
                    x: Double(place.x) * ratio,
                    y: Double(place.y) * ratio,
                    width: Double(place.width) * ratio,
                    height: Double(place.height) * ratio
                )
            }
        }
        for (key, tile) in tileLayers where !usedTiles.contains(key) {
            tile.layer.removeFromSuperlayer()
            tileLayers[key] = nil
        }
        for (page, layer) in pageLayers where !usedPages.contains(page) {
            layer.removeFromSuperlayer()
            pageLayers[page] = nil
        }
        CATransaction.commit()
        ink.setNeedsDisplay()
    }

    private func frame(of slot: Int, _ camera: Camera) -> CGRect {
        let page = layout.pages[slot]
        return CGRect(
            x: Double(camera.originX(layout, slot)) / density,
            y: Double(camera.originY(layout, slot)) / density,
            width: (page.width * camera.scale).rounded(.up) / density,
            height: (page.height * camera.scale).rounded(.up) / density
        )
    }

    private func newPage(_ page: Int) -> CALayer {
        let layer = CALayer()
        layer.masksToBounds = true
        paper.layer.addSublayer(layer)
        pageLayers[page] = layer
        return layer
    }

    private func tileLayer(for entry: TileStore<CGImage>.Entry, in page: CALayer) -> CALayer {
        let key = entry.place.tile
        if let known = tileLayers[key], known.picture === entry.picture, known.layer.superlayer === page { return known.layer }
        tileLayers[key]?.layer.removeFromSuperlayer()
        let layer = CALayer()
        layer.contents = entry.picture
        page.addSublayer(layer)
        tileLayers[key] = Tile(layer: layer, picture: entry.picture)
        return layer
    }

    private func paintInk(_ context: CGContext) {
        guard placed, writing != nil || !model.strokes.isEmpty else { return }
        let camera = self.camera
        context.setLineCap(.round)
        for region in visible(camera) {
            let area = frame(of: region.page, camera)
            context.saveGState()
            context.clip(to: area)
            context.translateBy(x: area.minX, y: area.minY)
            for placed in model.strokes where Int(placed.surface) == pages[region.page] {
                paint(placed.stroke.curves, placed.stroke.color, context)
            }
            if let writing, writing.slot == region.page {
                paint(writing.settled + (writing.open.map { [$0] } ?? []), Pen.colour, context)
            }
            context.restoreGState()
        }
    }

    private func paint(_ curves: [InkCurve], _ colour: UInt32, _ context: CGContext) {
        let scale = zoomed
        let parts = darkPages ? TileProvider.darkColour(Pen.parts(colour)) : Pen.parts(colour)
        context.setStrokeColor(red: parts[0], green: parts[1], blue: parts[2], alpha: 1)
        for piece in curves.lazy.flatMap(\.pieces) {
            context.setLineWidth(piece.width * scale)
            context.move(to: CGPoint(x: piece.fromX * scale, y: piece.fromY * scale))
            context.addLine(to: CGPoint(x: piece.toX * scale, y: piece.toY * scale))
            context.strokePath()
        }
    }

    // MARK: Pen

    func gestureRecognizer(_ one: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool { true }

    private func write(_ phase: PenRecognizer.Phase, _ points: [PenPoint]) {
        defer { ink.setNeedsDisplay() }
        do {
            if phase == .began, let first = points.first, placed, !pages.isEmpty {
                let y = (Double(scroll.contentOffset.y) + first.y) / zoomed
                writing = Writing(slot: layout.page(at: y), fitter: try Pen.fitter())
            }
            guard phase != .cancelled, var now = writing else {
                writing = nil
                return
            }
            let page = frame(of: now.slot, camera)
            let (left, top, scale) = (Double(page.minX), Double(page.minY), zoomed)
            let update = try now.fitter.append(samples: points.map { point in
                point.sample { x, y in ((x - left) / scale, (y - top) / scale) }
            })
            now.settled += update.settled
            now.open = update.open
            writing = now
            if phase == .ended {
                writing = nil
                let stroke = try now.fitter.finish()
                model.keep(stroke, page: pages[now.slot]) { [weak self] in self?.onRefused($0) }
            }
        } catch {
            writing = nil
            onRefused(error)
        }
    }
}

/// Draws the strokes. The tiles below it are not touched while somebody writes.
private final class InkView: UIView {
    var paint: (CGContext) -> Void = { _ in }

    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = false
        backgroundColor = .clear
        contentMode = .redraw
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    override func draw(_ rect: CGRect) {
        if let context = UIGraphicsGetCurrentContext() { paint(context) }
    }
}

/// The canvas inside a SwiftUI screen.
struct Paper: UIViewRepresentable {
    let model: ViewerModel
    let info: DocumentInfo
    let dark: Bool
    let pen: Bool
    let only: Int?
    let onPage: (Int) -> Void
    let onRefused: (any Error) -> Void

    func makeUIView(context: Context) -> DocumentCanvas { DocumentCanvas(model: model) }

    func updateUIView(_ canvas: DocumentCanvas, context: Context) {
        canvas.onPage = { page in
            // The view is being updated, and the state of a screen may not change now.
            Task { onPage(page) }
        }
        canvas.onRefused = onRefused
        canvas.darkPages = dark
        canvas.penMode = pen
        canvas.only = only
        canvas.follow(info)
    }
}
