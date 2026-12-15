import Cocoa
import InputMethodKit

/// Ultra-compact, non-activating, click-through macOS frosted-glass micro-pill positioned directly
/// below the active caret (Apple Sonoma/Sequoia Auto-Correction style).
///
/// Rendering below the caret avoids cross-app CSS `line-height`/baseline drift (Chrome, Electron,
/// Slack, Notion, Safari, Notes) and guarantees true muted-gray typography in both Dark & Light Mode.
final class KaeruGhostOverlay {
    static let shared = KaeruGhostOverlay()

    private final class NonActivatingPanel: NSPanel {
        override var canBecomeKey: Bool { false }
        override var canBecomeMain: Bool { false }
    }

    private final class PillLabelView: NSView {
        var displayText: String = ""

        override var isOpaque: Bool { false }

        private func makeAttributed() -> NSAttributedString {
            let textFont = NSFont.systemFont(ofSize: 12.5, weight: .regular)
            let tabFont = NSFont.systemFont(ofSize: 10.5, weight: .medium)
            let attr = NSMutableAttributedString(
                string: displayText,
                attributes: [
                    .font: textFont,
                    .foregroundColor: NSColor.secondaryLabelColor,
                ]
            )
            attr.append(
                NSAttributedString(
                    string: "  ⇥",
                    attributes: [
                        .font: tabFont,
                        .foregroundColor: NSColor.tertiaryLabelColor,
                    ]
                )
            )
            return attr
        }

        override func draw(_ dirtyRect: NSRect) {
            NSColor.clear.set()
            dirtyRect.fill()
            guard !displayText.isEmpty else { return }

            let attr = makeAttributed()
            let sz = attr.size()
            let drawY = max(0.0, (bounds.height - sz.height) * 0.5)
            attr.draw(at: NSPoint(x: 8.0, y: drawY))

            // Subtle hairline border matching macOS native popovers
            let borderRect = bounds.insetBy(dx: 0.5, dy: 0.5)
            let path = NSBezierPath(roundedRect: borderRect, xRadius: 6.0, yRadius: 6.0)
            NSColor.separatorColor.withAlphaComponent(0.45).setStroke()
            path.lineWidth = 0.75
            path.stroke()
        }

        func idealSize() -> NSSize {
            let sz = makeAttributed().size()
            return NSSize(
                width: min(max(ceil(sz.width) + 16.0, 44.0), 360.0),
                height: max(ceil(sz.height) + 6.0, 22.0)
            )
        }
    }

    private let panel: NonActivatingPanel
    private let effectView: NSVisualEffectView
    private let labelView: PillLabelView
    private(set) var isVisible: Bool = false

    private init() {
        let initialFrame = NSRect(x: 0, y: 0, width: 100, height: 24)
        let ev = NSVisualEffectView(frame: initialFrame)
        ev.material = .popover
        ev.blendingMode = .behindWindow
        ev.state = .active
        ev.wantsLayer = true
        ev.layer?.cornerRadius = 6.0
        ev.layer?.masksToBounds = true

        let lv = PillLabelView(frame: initialFrame)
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
        p.ignoresMouseEvents = true
        p.isFloatingPanel = true
        p.hidesOnDeactivate = false
        p.level = .popUpMenu
        p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient, .ignoresCycle]
        p.contentView = ev

        self.panel = p
        self.effectView = ev
        self.labelView = lv
    }

    private func queryCaretRect(for client: IMKTextInput) -> NSRect? {
        // 1. Canonical Apple InputMethodKit API (same mechanism `IMKCandidates` uses):
        //    `index = 0` returns the caret rectangle & line height at the current selection.
        var lineRect = NSRect.zero
        _ = client.attributes(forCharacterIndex: 0, lineHeightRectangle: &lineRect)
        if isPlausibleScreenRect(lineRect) {
            return lineRect
        }

        // 2. Fallback: query `firstRect(forCharacterRange:)` only for non-zero document offsets.
        let sel = client.selectedRange()
        if sel.location != NSNotFound && sel.location > 0 {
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
        guard rect.size.height >= 4.0 && rect.size.height <= 200.0 else {
            return false
        }
        guard rect.origin != .zero else {
            return false
        }
        return NSScreen.screens.contains { $0.frame.insetBy(dx: -40, dy: -40).contains(rect.origin) }
    }

    func show(text: String, for client: IMKTextInput) {
        let trimmed = text.trimmingCharacters(in: .newlines)
        guard !trimmed.isEmpty, let caretRect = queryCaretRect(for: client) else {
            hide()
            return
        }

        labelView.displayText = trimmed
        let sz = labelView.idealSize()

        // Always anchor directly below the caret (flips cleanly above near bottom screen edge).
        let caretX = caretRect.width <= 4.0 ? caretRect.maxX : caretRect.minX
        var originX = caretX
        var originY = caretRect.minY - sz.height - 3.0

        let screenFrame = (NSScreen.screens.first { $0.frame.contains(caretRect.origin) } ?? NSScreen.main)?.visibleFrame
        if let sf = screenFrame {
            if originX + sz.width > sf.maxX - 4.0 {
                originX = max(sf.minX + 4.0, sf.maxX - sz.width - 4.0)
            }
            if originY < sf.minY + 4.0 {
                originY = caretRect.maxY + 3.0
            }
            if originY + sz.height > sf.maxY - 4.0 {
                originY = sf.maxY - sz.height - 4.0
            }
        }

        let targetLevel = max(Int(client.windowLevel()) + 1, NSWindow.Level.floating.rawValue)
        panel.level = NSWindow.Level(rawValue: targetLevel)

        let frame = NSRect(x: round(originX), y: round(originY), width: sz.width, height: sz.height)
        panel.setFrame(frame, display: false)
        effectView.frame = NSRect(origin: .zero, size: sz)
        labelView.frame = NSRect(origin: .zero, size: sz)
        labelView.needsDisplay = true
        panel.orderFrontRegardless()
        isVisible = true
    }

    func hide() {
        if isVisible {
            panel.orderOut(nil)
            isVisible = false
        }
    }
}
