#if canImport(UIKit)
import KaeruEngineKit
import UIKit

/// Prototype iOS Keyboard Extension (`com.apple.keyboard-service`) backed by `KaeruEngineKit`.
///
/// Architectural guarantees for iOS App Extension limits:
/// - **Zero network / 100% offline**: `RequestsOpenAccess = false`; never transmits keystrokes.
/// - **Strict Jetsam memory hygiene (`<= 48 MiB` hard limit)**:
///   - Opens `KaeruEngine` with `lowMemory: true` (`KAERU_STATE_DORMANT`, 1T, read-only mmap lexicons).
///   - Immediately calls `engine.handleMemoryWarning()` on `didReceiveMemoryWarning()`,
///     `viewWillDisappear(_:)`, and after 60 seconds of inactivity to release neural weights.
/// - **Non-blocking UI thread**: every keystroke cancels in-flight inference synchronously via
///   `engine.cancel()` (< 1 ms abort) and dispatches conversion onto a serial background queue.
/// - **Secure field isolation**: detects `textDocumentProxy.isSecureTextEntry == true` and
///   switches conversion/commit to `isPrivate: true` automatically.
public final class KeyboardViewController: UIInputViewController {
    private static let idleUnloadSeconds: TimeInterval = 60.0

    private let workerQueue = DispatchQueue(
        label: "dev.yurulab.kaeru.keyboard.engine",
        qos: .userInitiated
    )

    private var engine: KaeruEngine?
    private var rawRomajiBuffer: String = ""
    private var currentCandidates: [KaeruCandidate] = []
    private var requestGeneration: UInt64 = 0
    private var idleTimer: Timer?

    private let preeditLabel = UILabel()
    private let candidateStack = UIStackView()
    private let candidateScroll = UIScrollView()
    private let keyboardStack = UIStackView()
    private let nextKeyboardButton = UIButton(type: .system)

    private let keyRows: [[String]] = [
        ["q", "w", "e", "r", "t", "y", "u", "i", "o", "p"],
        ["a", "s", "d", "f", "g", "h", "j", "k", "l"],
        ["z", "x", "c", "v", "b", "n", "m", "⌫"],
    ]

    public override func viewDidLoad() {
        super.viewDidLoad()
        setupUI()
        loadBundledEngine()
    }

    public override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        idleTimer?.invalidate()
        idleTimer = nil
        engine?.cancel()
        engine?.handleMemoryWarning()
    }

    public override func didReceiveMemoryWarning() {
        super.didReceiveMemoryWarning()
        engine?.cancel()
        engine?.handleMemoryWarning()
    }

    public override func textWillChange(_ textInput: UITextInput?) {
        super.textWillChange(textInput)
        engine?.cancel()
    }

    public override func viewWillLayoutSubviews() {
        super.viewWillLayoutSubviews()
        nextKeyboardButton.isHidden = !needsInputModeSwitchKey
    }

    // MARK: - Engine Lifecycle

    private func loadBundledEngine() {
        let bundle = Bundle(for: KeyboardViewController.self)
        guard let packDir = bundle.url(forResource: "KaeruMobilePack", withExtension: nil) else {
            preeditLabel.text = "KaeruMobilePack not bundled"
            return
        }
        do {
            engine = try KaeruEngine(
                lexiconDir: packDir,
                modelDir: packDir,
                cpuThreads: 1,
                lowMemory: true
            )
        } catch {
            preeditLabel.text = "Engine error: \(error.localizedDescription)"
        }
    }

    private func resetIdleUnloadTimer() {
        idleTimer?.invalidate()
        idleTimer = Timer.scheduledTimer(
            withTimeInterval: Self.idleUnloadSeconds,
            repeats: false
        ) { [weak self] _ in
            self?.engine?.handleMemoryWarning()
        }
    }

    private var isPrivateInput: Bool {
        textDocumentProxy.isSecureTextEntry == true
    }

    private var leftContextSnapshot: String {
        guard !isPrivateInput else { return "" }
        let raw = textDocumentProxy.documentContextBeforeInput ?? ""
        return String(raw.suffix(32))
    }

    // MARK: - Input Handling

    private func handleKeyTap(_ key: String) {
        resetIdleUnloadTimer()
        if key == "⌫" {
            if !rawRomajiBuffer.isEmpty {
                rawRomajiBuffer.removeLast()
                refreshComposition(explicitConvert: false)
            } else {
                textDocumentProxy.deleteBackward()
            }
            return
        }
        rawRomajiBuffer.append(key)
        refreshComposition(explicitConvert: false)
    }

    @objc private func handleConvertTap() {
        resetIdleUnloadTimer()
        guard !rawRomajiBuffer.isEmpty else {
            textDocumentProxy.insertText(" ")
            return
        }
        refreshComposition(explicitConvert: true)
    }

    @objc private func handleReturnTap() {
        resetIdleUnloadTimer()
        if let top = currentCandidates.first, !rawRomajiBuffer.isEmpty {
            commitCandidate(top.text)
        } else if !rawRomajiBuffer.isEmpty {
            let kana = KaeruEngine.romajiToKana(rawRomajiBuffer, flushTrailingN: true)
            commitCandidate(kana)
        } else {
            textDocumentProxy.insertText("\n")
        }
    }

    private func commitCandidate(_ surface: String) {
        let reading = KaeruEngine.romajiToKana(rawRomajiBuffer, flushTrailingN: true)
        let priv = isPrivateInput
        textDocumentProxy.insertText(surface)
        rawRomajiBuffer.removeAll()
        currentCandidates.removeAll()
        preeditLabel.text = ""
        renderCandidates([])

        if let engine = engine, !reading.isEmpty, !priv {
            workerQueue.async {
                _ = engine.commit(reading: reading, surface: surface, isPrivate: false)
            }
        }
    }

    private func refreshComposition(explicitConvert: Bool) {
        let reading = KaeruEngine.romajiToKana(rawRomajiBuffer, flushTrailingN: explicitConvert)
        preeditLabel.text = reading

        engine?.cancel()
        requestGeneration &+= 1
        let gen = requestGeneration

        guard !reading.isEmpty else {
            currentCandidates.removeAll()
            renderCandidates([])
            return
        }
        guard let engine = engine else { return }

        let leftCtx = leftContextSnapshot
        let rawAscii = rawRomajiBuffer
        let priv = isPrivateInput

        workerQueue.async { [weak self] in
            let response: KaeruEngineResponse?
            if explicitConvert {
                let req = KaeruConvertRequest(
                    reading: reading,
                    leftContext: leftCtx,
                    rawAscii: rawAscii,
                    isPrivate: priv,
                    maxCandidates: 8,
                    budgetMs: 250,
                    allowTypos: true
                )
                response = try? engine.convert(req)
            } else {
                let req = KaeruPredictRequest(
                    prefixReading: reading,
                    leftContext: leftCtx,
                    isPrivate: priv,
                    limit: 6,
                    budgetMs: 120
                )
                response = try? engine.predict(req)
            }

            guard let resp = response, resp.ok, !resp.cancelled else { return }
            DispatchQueue.main.async { [weak self] in
                guard let self = self, self.requestGeneration == gen else { return }
                self.currentCandidates = resp.candidates
                self.renderCandidates(resp.candidates)
            }
        }
    }

    // MARK: - Minimal Prototype UI

    private func setupUI() {
        view.backgroundColor = .secondarySystemBackground

        preeditLabel.font = .preferredFont(forTextStyle: .footnote)
        preeditLabel.textColor = .secondaryLabel
        preeditLabel.translatesAutoresizingMaskIntoConstraints = false

        candidateScroll.showsHorizontalScrollIndicator = false
        candidateScroll.translatesAutoresizingMaskIntoConstraints = false

        candidateStack.axis = .horizontal
        candidateStack.spacing = 8
        candidateStack.translatesAutoresizingMaskIntoConstraints = false
        candidateScroll.addSubview(candidateStack)

        keyboardStack.axis = .vertical
        keyboardStack.spacing = 6
        keyboardStack.distribution = .fillEqually
        keyboardStack.translatesAutoresizingMaskIntoConstraints = false

        for row in keyRows {
            let rowStack = UIStackView()
            rowStack.axis = .horizontal
            rowStack.spacing = 4
            rowStack.distribution = .fillEqually
            for label in row {
                let btn = makeKeyButton(title: label)
                btn.addAction(
                    UIAction { [weak self] _ in self?.handleKeyTap(label) },
                    for: .touchUpInside
                )
                rowStack.addArrangedSubview(btn)
            }
            keyboardStack.addArrangedSubview(rowStack)
        }

        // Bottom control row: Next Keyboard, Convert/Space, Return
        let controlRow = UIStackView()
        controlRow.axis = .horizontal
        controlRow.spacing = 6
        controlRow.distribution = .fillProportionally

        nextKeyboardButton.setTitle("🌐", for: .normal)
        nextKeyboardButton.addTarget(
            self,
            action: #selector(handleInputModeList(from:with:)),
            for: .allTouchEvents
        )
        let convertButton = makeKeyButton(title: "変換 / Space")
        convertButton.addTarget(self, action: #selector(handleConvertTap), for: .touchUpInside)

        let returnButton = makeKeyButton(title: "確定")
        returnButton.addTarget(self, action: #selector(handleReturnTap), for: .touchUpInside)

        controlRow.addArrangedSubview(nextKeyboardButton)
        controlRow.addArrangedSubview(convertButton)
        controlRow.addArrangedSubview(returnButton)
        keyboardStack.addArrangedSubview(controlRow)

        view.addSubview(preeditLabel)
        view.addSubview(candidateScroll)
        view.addSubview(keyboardStack)

        NSLayoutConstraint.activate([
            preeditLabel.topAnchor.constraint(equalTo: view.topAnchor, constant: 4),
            preeditLabel.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 8),
            preeditLabel.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -8),

            candidateScroll.topAnchor.constraint(equalTo: preeditLabel.bottomAnchor, constant: 2),
            candidateScroll.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 6),
            candidateScroll.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -6),
            candidateScroll.heightAnchor.constraint(equalToConstant: 36),

            candidateStack.topAnchor.constraint(equalTo: candidateScroll.topAnchor),
            candidateStack.bottomAnchor.constraint(equalTo: candidateScroll.bottomAnchor),
            candidateStack.leadingAnchor.constraint(equalTo: candidateScroll.leadingAnchor),
            candidateStack.trailingAnchor.constraint(equalTo: candidateScroll.trailingAnchor),
            candidateStack.heightAnchor.constraint(equalTo: candidateScroll.heightAnchor),

            keyboardStack.topAnchor.constraint(equalTo: candidateScroll.bottomAnchor, constant: 6),
            keyboardStack.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 4),
            keyboardStack.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -4),
            keyboardStack.bottomAnchor.constraint(equalTo: view.bottomAnchor, constant: -6),
            keyboardStack.heightAnchor.constraint(equalToConstant: 180),
        ])
    }

    private func makeKeyButton(title: String) -> UIButton {
        let btn = UIButton(type: .system)
        btn.setTitle(title, for: .normal)
        btn.backgroundColor = .systemBackground
        btn.setTitleColor(.label, for: .normal)
        btn.layer.cornerRadius = 6
        btn.titleLabel?.font = .systemFont(ofSize: 16, weight: .medium)
        return btn
    }

    private func renderCandidates(_ candidates: [KaeruCandidate]) {
        for view in candidateStack.arrangedSubviews {
            candidateStack.removeArrangedSubview(view)
            view.removeFromSuperview()
        }
        for cand in candidates {
            var config = UIButton.Configuration.filled()
            config.title = cand.text
            config.baseBackgroundColor = .tertiarySystemBackground
            config.baseForegroundColor = .label
            config.background.cornerRadius = 8
            config.contentInsets = NSDirectionalEdgeInsets(top: 4, leading: 10, bottom: 4, trailing: 10)
            let btn = UIButton(configuration: config)
            btn.addAction(
                UIAction { [weak self] _ in self?.commitCandidate(cand.text) },
                for: .touchUpInside
            )
            candidateStack.addArrangedSubview(btn)
        }
    }
}
#endif
