import Cocoa
import InputMethodKit

/// Native macOS frosted-glass candidate popup window replacing Apple's buggy `IMKCandidates`.
///
/// Guarantees:
/// - Exact dynamic height matching the actual candidate count (zero empty blank rows) and smooth
///   5-row Compact -> 8-row Expanded progressive unfolding driven by `KaeruLookupView.page_size`.
/// - Clean macOS Sequoia visual grammar: 12pt frosted glass with crisp hairline border, airy 30pt
///   rows, subtle inset row dividers omitted around selection/hover, borderless system-accent pill,
///   and quiet multi-page footer omitted on 1-page lists.
/// - Click-to-select & scroll-to-page without ever stealing focus from the active app.
final class KaeruCandidateWindow {
    static let shared = KaeruCandidateWindow()

    var onSelect: ((Int) -> Void)?
    var onPage: ((Int) -> Void)?

    private final class NonActivatingPanel: NSPanel {
        override var canBecomeKey: Bool { false }
        override var canBecomeMain: Bool { false }
    }

    private final class CandidateListView: NSView {
        static let rowHeight: CGFloat = 30.0
        static let footerHeight: CGFloat = 22.0
        static let padX: CGFloat = 6.0
        static let padY: CGFloat = 6.0
        static let numColWidth: CGFloat = 18.0
        static let chipBadgeWidth: CGFloat = 24.0

        var pageItems: [String] = []
        var isCompactChip: Bool = false
        var paintedAt: TimeInterval?
        var selectedRowInPage: Int? = nil
        var hoveredRowInPage: Int? = nil
        var footerText: String? = nil
        var onRowClick: ((Int) -> Void)?
        var onScrollPage: ((Int) -> Void)?

        override var isFlipped: Bool { true }
        override var isOpaque: Bool { false }

        private var trackingArea: NSTrackingArea?

        override func updateTrackingAreas() {
            super.updateTrackingAreas()
            if let ta = trackingArea {
                removeTrackingArea(ta)
            }
            let ta = NSTrackingArea(
                rect: bounds,
                options: [.mouseMoved, .mouseEnteredAndExited, .activeAlways, .inVisibleRect],
                owner: self,
                userInfo: nil
            )
            addTrackingArea(ta)
            trackingArea = ta
        }

        private func rowIndex(at point: NSPoint) -> Int? {
            let y = point.y - Self.padY
            guard y >= 0 else { return nil }
            let idx = Int(y / Self.rowHeight)
            return (idx >= 0 && idx < pageItems.count) ? idx : nil
        }

        override func mouseMoved(with event: NSEvent) {
            let pt = convert(event.locationInWindow, from: nil)
            let newHover = rowIndex(at: pt)
            if newHover != hoveredRowInPage {
                hoveredRowInPage = newHover
                needsDisplay = true
            }
        }

        override func mouseExited(with event: NSEvent) {
            if hoveredRowInPage != nil {
                hoveredRowInPage = nil
                needsDisplay = true
            }
        }

        override func mouseDown(with event: NSEvent) {
            guard let paintedAt = paintedAt, event.timestamp >= paintedAt else { return }
            let pt = convert(event.locationInWindow, from: nil)
            if let row = rowIndex(at: pt) {
                onRowClick?(row) // The controller resolves a page-relative row.
            }
        }

        override func scrollWheel(with event: NSEvent) {
            if event.scrollingDeltaY < -2.0 {
                onScrollPage?(1)
            } else if event.scrollingDeltaY > 2.0 {
                onScrollPage?(-1)
            }
        }

        func idealSize() -> NSSize {
            let mainFont = NSFont.systemFont(ofSize: 15.0, weight: .medium)
            var maxTextWidth: CGFloat = isCompactChip ? 48.0 : 80.0
            for item in pageItems {
                let w = (item as NSString).size(withAttributes: [.font: mainFont]).width
                if w > maxTextWidth { maxTextWidth = w }
            }
            if let footer = footerText {
                let footFont = NSFont.monospacedDigitSystemFont(ofSize: 10.5, weight: .regular)
                let fw = (footer as NSString).size(withAttributes: [.font: footFont]).width
                if fw > maxTextWidth { maxTextWidth = fw }
            }
            let width: CGFloat
            if isCompactChip {
                width = min(max(ceil(maxTextWidth) + Self.chipBadgeWidth + Self.padX * 2 + 24.0, 96.0), 420.0)
            } else {
                width = min(max(ceil(maxTextWidth) + Self.numColWidth + Self.padX * 2 + 28.0, 148.0), 420.0)
            }
            let rowsH = CGFloat(pageItems.count) * Self.rowHeight
            let footH: CGFloat = footerText != nil ? (Self.footerHeight + 4.0) : 0.0
            let height = Self.padY * 2 + rowsH + footH
            return NSSize(width: width, height: height)
        }

        override func draw(_ dirtyRect: NSRect) {
            if paintedAt == nil { paintedAt = ProcessInfo.processInfo.systemUptime }
            NSColor.clear.set()
            dirtyRect.fill()

            let mainFont = NSFont.systemFont(ofSize: 15.0, weight: .regular)
            let selFont = NSFont.systemFont(ofSize: 15.0, weight: .medium)
            let numFont = NSFont.monospacedDigitSystemFont(ofSize: 11.0, weight: .regular)
            let badgeFont = NSFont.systemFont(ofSize: 11.0, weight: .medium)

            for (row, text) in pageItems.enumerated() {
                let rowY = Self.padY + CGFloat(row) * Self.rowHeight
                let rowRect = NSRect(
                    x: Self.padX,
                    y: rowY,
                    width: bounds.width - Self.padX * 2,
                    height: Self.rowHeight
                )
                let isSelected = !isCompactChip && (selectedRowInPage == row)
                let isHovered = (!isSelected && hoveredRowInPage == row)

                if isSelected {
                    let pill = NSBezierPath(roundedRect: rowRect, xRadius: 7.0, yRadius: 7.0)
                    NSColor.controlAccentColor.setFill()
                    pill.fill()
                } else if isHovered {
                    let pill = NSBezierPath(roundedRect: rowRect, xRadius: 7.0, yRadius: 7.0)
                    NSColor.labelColor.withAlphaComponent(0.06).setFill()
                    pill.fill()
                }

                // Subtle macOS hairline divider between unselected, non-hovered adjacent rows
                if row + 1 < pageItems.count {
                    let nextSelected = !isCompactChip && (selectedRowInPage == row + 1)
                    let nextHovered = !nextSelected && (hoveredRowInPage == row + 1)
                    if !isSelected && !isHovered && !nextSelected && !nextHovered {
                        let sepX = Self.padX + 8.0
                        let sepY = rowRect.maxY - 0.5
                        NSColor.separatorColor.withAlphaComponent(0.22).setFill()
                        NSRect(x: sepX, y: sepY, width: max(0.0, bounds.width - sepX * 2), height: 0.5).fill()
                    }
                }

                let textX: CGFloat
                let textRightPad: CGFloat
                if isCompactChip {
                    textX = rowRect.minX + 10.0
                    textRightPad = Self.chipBadgeWidth + 8.0

                    let badge = "⇥" as NSString
                    let badgeAttrs: [NSAttributedString.Key: Any] = [
                        .font: badgeFont,
                        .foregroundColor: NSColor.tertiaryLabelColor,
                    ]
                    let badgeSz = badge.size(withAttributes: badgeAttrs)
                    badge.draw(
                        at: NSPoint(
                            x: rowRect.maxX - badgeSz.width - 8.0,
                            y: rowRect.minY + (rowRect.height - badgeSz.height) * 0.5
                        ),
                        withAttributes: badgeAttrs
                    )
                } else {
                    // Right-aligned 1-based shortcut digit inside subtle left gutter
                    let numStr = "\(row + 1)" as NSString
                    let numColor: NSColor = isSelected
                        ? NSColor.white.withAlphaComponent(0.80)
                        : NSColor.tertiaryLabelColor
                    let numAttrs: [NSAttributedString.Key: Any] = [
                        .font: numFont,
                        .foregroundColor: numColor,
                    ]
                    let numSz = numStr.size(withAttributes: numAttrs)
                    let numX = rowRect.minX + Self.numColWidth - numSz.width
                    numStr.draw(
                        at: NSPoint(
                            x: max(rowRect.minX + 4.0, numX),
                            y: rowRect.minY + (rowRect.height - numSz.height) * 0.5
                        ),
                        withAttributes: numAttrs
                    )
                    textX = rowRect.minX + Self.numColWidth + 10.0
                    textRightPad = 10.0
                }

                // Candidate surface text
                let textColor: NSColor = isSelected ? .white : .labelColor
                let style = NSMutableParagraphStyle()
                style.lineBreakMode = .byTruncatingTail
                let textAttrs: [NSAttributedString.Key: Any] = [
                    .font: isSelected ? selFont : mainFont,
                    .foregroundColor: textColor,
                    .paragraphStyle: style,
                ]
                let textW = max(10.0, rowRect.maxX - textX - textRightPad)
                let textSz = (text as NSString).size(withAttributes: textAttrs)
                let textRect = NSRect(
                    x: textX,
                    y: rowRect.minY + (rowRect.height - textSz.height) * 0.5,
                    width: textW,
                    height: ceil(textSz.height) + 2.0
                )
                (text as NSString).draw(in: textRect, withAttributes: textAttrs)
            }

            if let footer = footerText {
                let sepY = Self.padY + CGFloat(pageItems.count) * Self.rowHeight + 2.0
                NSColor.separatorColor.withAlphaComponent(0.28).setFill()
                NSRect(x: Self.padX + 8.0, y: sepY, width: bounds.width - (Self.padX + 8.0) * 2, height: 0.5).fill()

                let footFont = NSFont.monospacedDigitSystemFont(ofSize: 10.5, weight: .regular)
                let footAttrs: [NSAttributedString.Key: Any] = [
                    .font: footFont,
                    .foregroundColor: NSColor.secondaryLabelColor,
                ]
                let footSz = (footer as NSString).size(withAttributes: footAttrs)
                (footer as NSString).draw(
                    at: NSPoint(
                        x: bounds.width - Self.padX - 10.0 - footSz.width,
                        y: sepY + (Self.footerHeight - footSz.height) * 0.5 + 1.0
                    ),
                    withAttributes: footAttrs
                )
            }

            // Crisp 0.5pt inset outer hairline border (adapts live to Light & Dark Mode)
            let borderPath = NSBezierPath(
                roundedRect: bounds.insetBy(dx: 0.25, dy: 0.25),
                xRadius: 11.75,
                yRadius: 11.75
            )
            borderPath.lineWidth = 0.5
            NSColor.separatorColor.withAlphaComponent(0.32).setStroke()
            borderPath.stroke()
        }
    }

    private let panel: NonActivatingPanel
    private let effectView: NSVisualEffectView
    private let listView: CandidateListView
    private(set) var isVisible: Bool = false

    private init() {
        let initialFrame = NSRect(x: 0, y: 0, width: 180, height: 100)
        let ev = NSVisualEffectView(frame: initialFrame)
        ev.material = .popover
        ev.blendingMode = .behindWindow
        ev.state = .active
        ev.wantsLayer = true
        ev.layer?.cornerRadius = 12.0
        ev.layer?.masksToBounds = true

        let lv = CandidateListView(frame: initialFrame)
        lv.autoresizingMask = [.width, .height]
        ev.addSubview(lv)

        let p = NonActivatingPanel(
            contentRect: initialFrame,
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        p.isOpaque = false
        p.backgroundColor = .clear
        p.hasShadow = true
        p.isFloatingPanel = true
        p.hidesOnDeactivate = false
        p.level = .popUpMenu
        p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient, .ignoresCycle]
        p.contentView = ev

        self.panel = p
        self.effectView = ev
        self.listView = lv

        lv.onRowClick = { [weak self] idx in
            self?.onSelect?(idx)
        }
        lv.onScrollPage = { [weak self] delta in
            self?.onPage?(delta)
        }
    }

    private func queryCaretRect(for client: IMKTextInput) -> NSRect? {
        var lineRect = NSRect.zero
        _ = client.attributes(forCharacterIndex: 0, lineHeightRectangle: &lineRect)
        if isPlausibleScreenRect(lineRect) {
            return lineRect
        }
        let sel = client.selectedRange()
        if sel.location != NSNotFound {
            var actual = NSRange(location: NSNotFound, length: 0)
            let rect = client.firstRect(
                forCharacterRange: NSRange(location: sel.location, length: 0),
                actualRange: &actual
            )
            if isPlausibleScreenRect(rect) {
                return rect
            }
        }
        return nil
    }

    private func isPlausibleScreenRect(_ rect: NSRect) -> Bool {
        guard rect.origin.x.isFinite && rect.origin.y.isFinite
            && rect.size.width.isFinite && rect.size.height.isFinite
        else {
            return false
        }
        guard rect.size.height >= 4.0 && rect.size.height <= 200.0 && rect.origin != .zero else {
            return false
        }
        return NSScreen.screens.contains { $0.frame.insetBy(dx: -40, dy: -40).contains(rect.origin) }
    }

    func update(lookup: KaeruLookupView, for client: IMKTextInput) {
        guard lookup.visible, !lookup.candidates.isEmpty else {
            hide()
            return
        }

        let compactChip = lookup.compact_chip ?? false
        let total = lookup.candidates.count
        let pageSize = compactChip ? 1 : max(1, Int(lookup.page_size > 0 ? lookup.page_size : 8))
        let cursorVisible = lookup.cursor_visible ?? true
        let cursorPos = min(max(0, Int(lookup.cursor_pos)), total - 1)
        let pageIdx = cursorPos / pageSize
        let totalPages = (total + pageSize - 1) / pageSize
        let start = pageIdx * pageSize
        let end = min(start + pageSize, total)

        listView.pageItems = Array(lookup.candidates[start..<end])
        listView.isCompactChip = compactChip
        listView.paintedAt = nil
        listView.selectedRowInPage = (!compactChip && cursorVisible) ? (cursorPos - start) : nil
        listView.hoveredRowInPage = nil
        listView.footerText = (!compactChip && totalPages > 1) ? "\(pageIdx + 1) / \(totalPages)" : nil

        let sz = listView.idealSize()
        let caretRect = queryCaretRect(for: client)

        if let rect = caretRect {
            let caretX = rect.width <= 4.0 ? rect.maxX : rect.minX
            var originX = caretX
            var originY = rect.minY - sz.height - 4.0

            let screenFrame = (NSScreen.screens.first { $0.frame.contains(rect.origin) } ?? NSScreen.main)?.visibleFrame
            if let sf = screenFrame {
                if originX + sz.width > sf.maxX - 6.0 {
                    originX = max(sf.minX + 6.0, sf.maxX - sz.width - 6.0)
                }
                if originY < sf.minY + 6.0 {
                    originY = rect.maxY + 4.0
                }
                if originY + sz.height > sf.maxY - 6.0 {
                    originY = sf.maxY - sz.height - 6.0
                }
            }
            let frame = NSRect(x: round(originX), y: round(originY), width: sz.width, height: sz.height)
            panel.setFrame(frame, display: false)
        } else if !isVisible {
            hide()
            return
        } else {
            // Keep existing origin if caret query momentarily failed during rapid stepping
            var frame = panel.frame
            let deltaH = sz.height - frame.height
            frame.origin.y -= deltaH
            frame.size = sz
            panel.setFrame(frame, display: false)
        }

        let targetLevel = max(Int(client.windowLevel()) + 1, NSWindow.Level.popUpMenu.rawValue)
        panel.level = NSWindow.Level(rawValue: targetLevel)
        effectView.frame = NSRect(origin: .zero, size: sz)
        listView.frame = NSRect(origin: .zero, size: sz)
        listView.needsDisplay = true
        panel.orderFrontRegardless()
        isVisible = true
    }

    func hide() {
        onSelect = nil
        onPage = nil
        if isVisible {
            panel.orderOut(nil)
            isVisible = false
        }
    }
}
