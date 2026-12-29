import Foundation

/// A page in points.
public struct PageSize: Equatable, Sendable {
    public let width: Double
    public let height: Double

    public init(width: Double, height: Double) {
        self.width = width
        self.height = height
    }
}

/// A part of a page in pixels of that page.
public struct PageRegion: Equatable, Sendable {
    public let page: Int
    public let x: Int
    public let y: Int
    public let width: Int
    public let height: Int

    public init(page: Int, x: Int, y: Int, width: Int, height: Int) {
        self.page = page
        self.x = x
        self.y = y
        self.width = width
        self.height = height
    }
}

/// Where pages stand: below each other and centred, or one alone.
public struct PageLayout: Equatable, Sendable {
    public let pages: [PageSize]
    private let tops: [Double]
    public let width: Double
    public let height: Double

    public init(_ pages: [PageSize], gap: Double) {
        var tops: [Double] = []
        var top = 0.0
        for page in pages {
            tops.append(top)
            top += page.height + gap
        }
        self.pages = pages
        self.tops = tops
        width = pages.map(\.width).max() ?? 0
        height = max(0, top - gap)
    }

    public func left(_ page: Int) -> Double { (width - pages[page].width) / 2 }
    public func top(_ page: Int) -> Double { tops[page] }

    /// The page at `y` points, or the nearest one.
    public func page(at y: Double) -> Int {
        var low = 0
        var high = tops.count
        while low < high {
            let middle = (low + high) / 2
            if tops[middle] <= y { low = middle + 1 } else { high = middle }
        }
        return max(0, low - 1)
    }

    /// The empty space on each side when the drawing is smaller than the view.
    public func margin(view: Double, length: Double) -> Double { max(0, (view - length) / 2) }
}

/// What is seen: `scale` pixels for a point, and the corner of the view on the drawing. The
/// corner may lie outside, while the paper is pulled over its end or is smaller than the view.
public struct Camera: Equatable, Sendable {
    public var scale: Double
    public var x: Double
    public var y: Double

    public init(scale: Double, x: Double, y: Double) {
        self.scale = scale
        self.x = x
        self.y = y
    }

    /// The scale as the core counts it. Tiles are drawn for whole steps only.
    public var zoomMilli: UInt32 { UInt32(max(1, (scale * 1000).rounded())) }

    /// The corner of a page in the view. Whole pixels keep text sharp.
    public func originX(_ layout: PageLayout, _ page: Int) -> Int { Int((layout.left(page) * scale - x).rounded()) }
    public func originY(_ layout: PageLayout, _ page: Int) -> Int { Int((layout.top(page) * scale - y).rounded()) }

    /// The page to name: the first one at the top of the paper, and the last one at its end.
    public func page(_ layout: PageLayout, viewHeight: Double) -> Int {
        let rest = layout.height * scale - viewHeight
        return rest <= 0 ? 0 : layout.page(at: layout.height * min(1, max(0, y / rest)))
    }

    /// What is visible of each page, the page in the middle of the view first.
    public func visible(_ layout: PageLayout, viewWidth: Int, viewHeight: Int) -> [PageRegion] {
        guard !layout.pages.isEmpty, viewWidth > 0, viewHeight > 0 else { return [] }
        let first = layout.page(at: y / scale)
        let last = layout.page(at: (y + Double(viewHeight)) / scale)
        let middle = layout.page(at: (y + Double(viewHeight) / 2) / scale)
        return (first...last).sorted { (abs($0 - middle), $0) < (abs($1 - middle), $1) }.compactMap { page in
            let left = originX(layout, page)
            let top = originY(layout, page)
            let size = layout.pages[page]
            let fromX = max(0, -left)
            let fromY = max(0, -top)
            let toX = min(Int(size.width * scale) + 1, viewWidth - left)
            let toY = min(Int(size.height * scale) + 1, viewHeight - top)
            guard toX > fromX, toY > fromY else { return nil }
            return PageRegion(page: page, x: fromX, y: fromY, width: toX - fromX, height: toY - fromY)
        }
    }
}
