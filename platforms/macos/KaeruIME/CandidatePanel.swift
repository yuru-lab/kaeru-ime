import Cocoa

// MARK: - Native Floating macOS Candidate Window (Non-Activating Frosted Glass NSPanel)

final class CandidatePanel {
    private let panel: NSPanel
    private let stackView: NSStackView
    private let footerLabel: NSTextField
    private var rowViews: [CandidateRowView] = []
    private var onSelect: ((Int) -> Void)?

    init() {
        panel = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 240, height: 120),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        panel.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.popUpMenuWindow)) + 1)
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.ignoresMouseEvents = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary]
        panel.hidesOnDeactivate = false

        let effect = NSVisualEffectView()
        effect.material = .popover
        effect.blendingMode = .behindWindow
        effect.state = .active
        effect.wantsLayer = true
        effect.layer?.cornerRadius = 8
        effect.layer?.masksToBounds = true
        effect.layer?.borderWidth = 0.5
        effect.layer?.borderColor = NSColor.separatorColor.cgColor

        stackView = NSStackView()
        stackView.orientation = .vertical
        stackView.alignment = .leading
        stackView.spacing = 2
        stackView.translatesAutoresizingMaskIntoConstraints = false

        footerLabel = NSTextField(labelWithString: "")
        footerLabel.font = NSFont.systemFont(ofSize: 10, weight: .regular)
        footerLabel.textColor = .secondaryLabelColor
        footerLabel.alignment = .right
        footerLabel.translatesAutoresizingMaskIntoConstraints = false

        effect.addSubview(stackView)
        effect.addSubview(footerLabel)

        NSLayoutConstraint.activate([
            stackView.topAnchor.constraint(equalTo: effect.topAnchor, constant: 6),
            stackView.leadingAnchor.constraint(equalTo: effect.leadingAnchor, constant: 6),
            stackView.trailingAnchor.constraint(equalTo: effect.trailingAnchor, constant: -6),
            footerLabel.topAnchor.constraint(equalTo: stackView.bottomAnchor, constant: 4),
            footerLabel.leadingAnchor.constraint(equalTo: effect.leadingAnchor, constant: 8),
            footerLabel.trailingAnchor.constraint(equalTo: effect.trailingAnchor, constant: -8),
            footerLabel.bottomAnchor.constraint(equalTo: effect.bottomAnchor, constant: -5),
        ])

        panel.contentView = effect
    }

    func hide() {
        panel.orderOut(nil)
    }

    func show(lookup: KaeruLookupView, caretRect: NSRect, onSelect: @escaping (Int) -> Void) {
        self.onSelect = onSelect
        guard lookup.visible, !lookup.candidates.isEmpty else {
            hide()
            return
        }

        let pageSize = max(1, Int(lookup.page_size))
        let total = lookup.candidates.count
        let cursor = min(Int(lookup.cursor_pos), total - 1)
        let cursorVisible = lookup.cursor_visible ?? true
        let compactChip = lookup.compact_chip ?? false
        let pageIdx = cursor / pageSize
        let start = pageIdx * pageSize
        let end = min(start + pageSize, total)
        let pageCount = max(1, (total + pageSize - 1) / pageSize)

        for v in rowViews {
            stackView.removeArrangedSubview(v)
            v.removeFromSuperview()
        }
        rowViews.removeAll(keepingCapacity: true)

        let annotations = lookup.annotations ?? []
        var maxRowWidth: CGFloat = compactChip ? 140 : 190

        for globalIdx in start..<end {
            let localIdx = globalIdx - start
            let text = lookup.candidates[globalIdx]
            let ann = globalIdx < annotations.count ? annotations[globalIdx] : ""
            let isSelected = cursorVisible && (globalIdx == cursor)
            let shortcut = compactChip ? "Tab" : "\(localIdx + 1)"

            let row = CandidateRowView(
                shortcut: shortcut,
                text: text,
                annotation: ann,
                selected: isSelected,
                compact: compactChip
            ) { [weak self] in
                self?.onSelect?(globalIdx)
            }
            stackView.addArrangedSubview(row)
            row.widthAnchor.constraint(equalTo: stackView.widthAnchor).isActive = true
            rowViews.append(row)

            let estW = row.estimatedWidth
            if estW > maxRowWidth {
                maxRowWidth = estW
            }
        }

        if compactChip {
            footerLabel.stringValue = "Tab 確定"
        } else if !lookup.detail.isEmpty {
            footerLabel.stringValue = "\(lookup.detail)  (\(pageIdx + 1)/\(pageCount))"
        } else {
            footerLabel.stringValue = "\(cursor + 1)/\(total)  (\(pageIdx + 1)/\(pageCount))"
        }

        let panelWidth = min(max(maxRowWidth + 16, 160), 460)
        let rowHeight: CGFloat = compactChip ? 24 : 26
        let panelHeight = CGFloat(end - start) * (rowHeight + 2) + 28

        let origin = computeOrigin(caretRect: caretRect, panelSize: NSSize(width: panelWidth, height: panelHeight))
        panel.setFrame(NSRect(origin: origin, size: NSSize(width: panelWidth, height: panelHeight)), display: true)
        panel.orderFrontRegardless()
    }

    private func computeOrigin(caretRect: NSRect, panelSize: NSSize) -> NSPoint {
        let screen = NSScreen.screens.first { $0.frame.contains(caretRect.origin) } ?? NSScreen.main
        let visible = screen?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)

        var x = caretRect.origin.x
        var y = caretRect.origin.y - panelSize.height - 4

        if y < visible.minY + 4 {
            // Flip above the caret line when near the bottom of the screen.
            y = caretRect.origin.y + max(caretRect.height, 20) + 4
        }
        if x + panelSize.width > visible.maxX - 4 {
            x = visible.maxX - panelSize.width - 4
        }
        if x < visible.minX + 4 {
            x = visible.minX + 4
        }
        return NSPoint(x: x, y: y)
    }
}

private final class CandidateRowView: NSView {
    private let onClick: () -> Void
    let estimatedWidth: CGFloat

    init(shortcut: String, text: String, annotation: String, selected: Bool, compact: Bool, onClick: @escaping () -> Void) {
        self.onClick = onClick

        let mainFont = NSFont.systemFont(ofSize: compact ? 13 : 14, weight: selected ? .medium : .regular)
        let badgeFont = NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .medium)
        let annFont = NSFont.systemFont(ofSize: 11, weight: .regular)

        let textW = (text as NSString).size(withAttributes: [.font: mainFont]).width
        let annW = annotation.isEmpty ? 0 : (annotation as NSString).size(withAttributes: [.font: annFont]).width + 10
        let badgeW: CGFloat = compact ? 30 : 20
        self.estimatedWidth = badgeW + textW + annW + 24

        super.init(frame: .zero)
        wantsLayer = true
        layer?.cornerRadius = 5
        if selected {
            layer?.backgroundColor = NSColor.controlAccentColor.cgColor
        }

        let badge = NSTextField(labelWithString: shortcut)
        badge.font = badgeFont
        badge.textColor = selected ? .white.withAlphaComponent(0.85) : .secondaryLabelColor
        badge.alignment = .center
        badge.translatesAutoresizingMaskIntoConstraints = false

        let mainLabel = NSTextField(labelWithString: text)
        mainLabel.font = mainFont
        mainLabel.textColor = selected ? .white : .labelColor
        mainLabel.lineBreakMode = .byTruncatingTail
        mainLabel.translatesAutoresizingMaskIntoConstraints = false

        addSubview(badge)
        addSubview(mainLabel)

        var constraints: [NSLayoutConstraint] = [
            heightAnchor.constraint(equalToConstant: compact ? 24 : 26),
            badge.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 6),
            badge.centerYAnchor.constraint(equalTo: centerYAnchor),
            badge.widthAnchor.constraint(equalToConstant: badgeW),
            mainLabel.leadingAnchor.constraint(equalTo: badge.trailingAnchor, constant: 4),
            mainLabel.centerYAnchor.constraint(equalTo: centerYAnchor),
        ]

        if !annotation.isEmpty {
            let annLabel = NSTextField(labelWithString: annotation)
            annLabel.font = annFont
            annLabel.textColor = selected ? .white.withAlphaComponent(0.8) : .tertiaryLabelColor
            annLabel.lineBreakMode = .byTruncatingTail
            annLabel.translatesAutoresizingMaskIntoConstraints = false
            addSubview(annLabel)
            constraints.append(contentsOf: [
                annLabel.leadingAnchor.constraint(greaterThanOrEqualTo: mainLabel.trailingAnchor, constant: 8),
                annLabel.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8),
                annLabel.centerYAnchor.constraint(equalTo: centerYAnchor),
            ])
        } else {
            constraints.append(mainLabel.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -8))
        }

        NSLayoutConstraint.activate(constraints)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func mouseDown(with event: NSEvent) {
        onClick()
    }
}
