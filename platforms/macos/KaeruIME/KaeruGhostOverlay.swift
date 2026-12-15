import Cocoa
import InputMethodKit

/// Borderless, click-through transparent NSPanel that renders muted-gray inline ghost predictions
/// and subtle typo suggestions right at the active caret — immune to Electron/Chrome/Terminal
/// stripping `.foregroundColor` from `IMKTextInput.setMarkedText(...)`.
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
            let tabFont = NSFont.systemFont(ofSize: max(10.0, fontSize * 0.74), weight: .medium)
            // Neutral mid-gray (`0.55`) renders unmistakably as muted gray on BOTH Dark and Light
            // editor backgrounds (never white in Dark Mode, never harsh black in Light Mode).
            let ghostColor = NSColor(calibratedWhite: 0.55, alpha: 0.90)
            let hintColor = NSColor(calibratedWhite: 0.55, alpha: 0.58)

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
            let tabFont = NSFont.systemFont(ofSize: max(10.0, fontSize * 0.74), weight: .medium)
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

    func show(text: String, for client: IMKTextInput) {
        let trimmed = text.trimmingCharacters(in: .newlines)
        guard !trimmed.isEmpty else {
            hide()
            return
        }

        let sel = client.selectedRange()
        guard sel.location != NSNotFound else {
            hide()
            return
        }

        var actual = NSRange(location: NSNotFound, length: 0)
        let caretRect = client.firstRect(
            forCharacterRange: NSRange(location: sel.location, length: 0),
            actualRange: &actual
        )
        guard caretRect.size.height > 0 || caretRect.origin != .zero else {
            hide()
            return
        }

        let isTypo = trimmed.hasPrefix("→ ")
        let estFont: CGFloat
        if caretRect.height >= 10.0 && caretRect.height <= 48.0 {
            estFont = min(max(caretRect.height * 0.78, 12.0), 22.0)
        } else {
            estFont = 14.0
        }

        contentView.displayText = trimmed
        contentView.isTypoPill = isTypo
        contentView.fontSize = estFont

        let sz = contentView.idealSize()
        var originX = caretRect.maxX + (isTypo ? 4.0 : 1.0)
        var originY: CGFloat
        if isTypo {
            // Subtle Apple Sonoma-style pill right beside/aligned with the caret baseline
            originY = caretRect.minY - (sz.height - max(caretRect.height, sz.height)) * 0.5
        } else {
            // Align inline suffix vertically with the caret line
            originY = caretRect.minY + (caretRect.height - sz.height) * 0.5
        }

        // Clamp within the active screen so the ghost never overflows off-monitor.
        let screenFrame = (NSScreen.screens.first { $0.frame.contains(caretRect.origin) } ?? NSScreen.main)?.visibleFrame
        if let sf = screenFrame {
            if originX + sz.width > sf.maxX - 4.0 {
                originX = max(sf.minX + 4.0, sf.maxX - sz.width - 4.0)
            }
            if originY < sf.minY + 4.0 {
                originY = sf.minY + 4.0
            } else if originY + sz.height > sf.maxY - 4.0 {
                originY = sf.maxY - sz.height - 4.0
            }
        }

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
