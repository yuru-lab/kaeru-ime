import Cocoa
import InputMethodKit

/// Borderless, click-through transparent NSPanel that renders muted-gray inline ghost predictions
/// and Apple Sonoma-style typo pills at the exact active caret using Apple's canonical
/// `IMKTextInput.attributes(forCharacterIndex:lineHeightRectangle:)` API.
final class KaeruGhostOverlay {
    static let shared = KaeruGhostOverlay()

    private final class NonActivatingPanel: NSPanel {
        override var canBecomeKey: Bool { false }
        override var canBecomeMain: Bool { false }
    }

    private final class GhostContentView: NSView {
        var displayText: String = ""
        var isTypoPill: Bool = false
        var fontSize: CGFloat = 14.0

        override var isOpaque: Bool { false }

        override func draw(_ dirtyRect: NSRect) {
            NSColor.clear.set()
            dirtyRect.fill()
            guard !displayText.isEmpty else { return }

            let textFont = NSFont.systemFont(ofSize: fontSize, weight: .regular)
            let tabFont = NSFont.systemFont(ofSize: max(10.0, fontSize * 0.72), weight: .medium)
            // Neutral mid-gray (`0.55`) renders unmistakably as muted gray on BOTH Dark and Light
            // editor backgrounds (never bright white in Dark Mode, never harsh black in Light Mode).
            let ghostColor = NSColor(calibratedWhite: 0.55, alpha: 0.90)
            let hintColor = NSColor(calibratedWhite: 0.55, alpha: 0.56)

            let attr = NSMutableAttributedString(
                string: displayText,
                attributes: [
                    .font: textFont,
                    .foregroundColor: ghostColor,
                ]
            )
            attr.append(
                NSAttributedString(
                    string: " ⇥",
                    attributes: [
                        .font: tabFont,
                        .foregroundColor: hintColor,
                    ]
                )
            )

            if isTypoPill {
                let pillRect = bounds.insetBy(dx: 0.5, dy: 0.5)
                let path = NSBezierPath(roundedRect: pillRect, xRadius: 5.0, yRadius: 5.0)
                NSColor(calibratedWhite: 0.50, alpha: 0.16).setFill()
                path.fill()
                NSColor(calibratedWhite: 0.55, alpha: 0.30).setStroke()
                path.lineWidth = 0.75
                path.stroke()
            }

            let textSize = attr.size()
            let padX: CGFloat = isTypoPill ? 6.0 : 1.0
            let drawY = max(0.0, (bounds.height - textSize.height) * 0.5)
            attr.draw(at: NSPoint(x: padX, y: drawY))
        }

        func idealSize() -> NSSize {
            let textFont = NSFont.systemFont(ofSize: fontSize, weight: .regular)
            let tabFont = NSFont.systemFont(ofSize: max(10.0, fontSize * 0.72), weight: .medium)
            let attr = NSMutableAttributedString(string: displayText, attributes: [.font: textFont])
            attr.append(NSAttributedString(string: " ⇥", attributes: [.font: tabFont]))
            let sz = attr.size()
            let padX: CGFloat = isTypoPill ? 12.0 : 4.0
            let padY: CGFloat = isTypoPill ? 4.0 : 2.0
            return NSSize(width: ceil(sz.width) + padX, height: ceil(sz.height) + padY)
        }
    }

    private let panel: NonActivatingPanel
    private let contentView: GhostContentView
    private(set) var isVisible: Bool = false

    private init() {
        let view = GhostContentView(frame: NSRect(x: 0, y: 0, width: 100, height: 22))
        let p = NonActivatingPanel(
            contentRect: view.frame,
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        p.isOpaque = false
        p.backgroundColor = .clear
        p.hasShadow = false
        p.ignoresMouseEvents = true
        p.isFloatingPanel = true
        p.hidesOnDeactivate = false
        p.level = .popUpMenu
        p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient, .ignoresCycle]
        p.contentView = view
        self.panel = p
        self.contentView = view
    }

    private func queryCaretRectAndFont(for client: IMKTextInput) -> (NSRect, CGFloat?)? {
        // 1. Canonical Apple InputMethodKit API (same mechanism `IMKCandidates` uses):
        //    `index = 0` with no inline session returns the exact 1px-wide caret rectangle
        //    and line height at the current selection across Chrome/Electron/Terminal/AppKit!
        var lineRect = NSRect.zero
        let attrs = client.attributes(forCharacterIndex: 0, lineHeightRectangle: &lineRect)
        var detectedFontSize: CGFloat? = nil
        if let font = attrs?[NSAttributedString.Key.font.rawValue] as? NSFont {
            detectedFontSize = font.pointSize
        } else if let font = attrs?[NSAttributedString.Key.font] as? NSFont {
            detectedFontSize = font.pointSize
        }

        if isPlausibleScreenRect(lineRect) {
            return (lineRect, detectedFontSize)
        }

        // 2. Fallback: query `firstRect(forCharacterRange:)` ONLY when `selectedRange` is a valid
        //    non-zero document offset (avoids Chrome/Electron returning top-left of page for loc=0).
        let sel = client.selectedRange()
        if sel.location != NSNotFound && sel.location > 0 {
            var actual = NSRange(location: NSNotFound, length: 0)
            let rect = client.firstRect(
                forCharacterRange: NSRange(location: sel.location, length: 0),
                actualRange: &actual
            )
            if isPlausibleScreenRect(rect) {
                return (rect, detectedFontSize)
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
        // Must intersect or lie near at least one connected display
        return NSScreen.screens.contains { $0.frame.insetBy(dx: -40, dy: -40).contains(rect.origin) }
    }

    func show(text: String, for client: IMKTextInput) {
        let trimmed = text.trimmingCharacters(in: .newlines)
        guard !trimmed.isEmpty else {
            hide()
            return
        }

        guard let (caretRect, detectedFont) = queryCaretRectAndFont(for: client) else {
            hide()
            return
        }

        let isTypo = trimmed.hasPrefix("→ ")
        let estFont: CGFloat
        if let f = detectedFont, f >= 9.0 && f <= 32.0 {
            estFont = min(max(f, 11.0), 24.0)
        } else if caretRect.height >= 10.0 && caretRect.height <= 48.0 {
            estFont = min(max(caretRect.height * 0.76, 12.0), 22.0)
        } else {
            estFont = 14.0
        }

        contentView.displayText = trimmed
        contentView.isTypoPill = isTypo
        contentView.fontSize = estFont

        let sz = contentView.idealSize()
        // If the client returned a wider line/word rect instead of a 1px caret rect, anchor at minX
        // so the ghost never shoots hundreds of pixels to the right.
        let caretX = caretRect.width <= 4.0 ? caretRect.maxX : caretRect.minX

        var originX: CGFloat
        var originY: CGFloat
        if isTypo {
            // Apple Sonoma/iOS Auto-Correction style: float subtle pill directly below the caret
            // so it never collides with text to the right of the cursor.
            originX = caretX
            originY = caretRect.minY - sz.height - 2.0
        } else {
            // Inline suffix / next-word prediction aligned directly on the caret's line box.
            originX = caretX + 1.0
            originY = caretRect.minY + (caretRect.height - sz.height) * 0.5
        }

        let screenFrame = (NSScreen.screens.first { $0.frame.contains(caretRect.origin) } ?? NSScreen.main)?.visibleFrame
        if let sf = screenFrame {
            if originX + sz.width > sf.maxX - 4.0 {
                originX = max(sf.minX + 4.0, sf.maxX - sz.width - 4.0)
            }
            if isTypo && originY < sf.minY + 4.0 {
                // Flip above the caret line when near the bottom edge of the screen
                originY = caretRect.maxY + 2.0
            }
            if originY < sf.minY + 4.0 {
                originY = sf.minY + 4.0
            } else if originY + sz.height > sf.maxY - 4.0 {
                originY = sf.maxY - sz.height - 4.0
            }
        }

        // Per Apple IMKInputSession.h: sit 1 level above the active client window
        let targetLevel = max(Int(client.windowLevel()) + 1, NSWindow.Level.floating.rawValue)
        panel.level = NSWindow.Level(rawValue: targetLevel)

        let frame = NSRect(x: round(originX), y: round(originY), width: sz.width, height: sz.height)
        panel.setFrame(frame, display: false)
        contentView.frame = NSRect(origin: .zero, size: sz)
        contentView.needsDisplay = true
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
