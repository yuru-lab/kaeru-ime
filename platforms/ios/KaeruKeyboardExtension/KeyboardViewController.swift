#if canImport(UIKit)
import KaeruEngineKit
import UIKit
import os

/// Prototype iOS Keyboard Extension (`com.apple.keyboard-service`) backed by `KaeruEngineKit`.
///
/// Architectural guarantees for iOS App Extension limits:
/// - **Zero network / 100% offline**: `RequestsOpenAccess = false`; never transmits keystrokes.
/// - **Strict Jetsam memory hygiene (`<= 48 MiB` hard limit)**:
///   - Opens `KaeruEngine` with `lowMemory: true` (`KAERU_STATE_DORMANT`, 1T, read-only mmap lexicons).
///   - On `didReceiveMemoryWarning()`, `viewWillDisappear(_:)`, and 60s idle: cancels synchronously
///     on the main thread, bumps the shared generation lock so queued worker tasks skip themselves,
///     and dispatches `engine.handleMemoryWarning()` onto the serial worker queue so the UI thread
///     never blocks on the engine lock and stale tasks cannot reload weights.
/// - **Non-blocking UI thread**: every keystroke cancels in-flight inference synchronously via
///   `engine.cancel()` (< 1 ms abort) and checks generation on `workerQueue` before calling FFI.
/// - **Secure field isolation**: when `textDocumentProxy.isSecureTextEntry == true`, keystrokes
///   bypass `rawRomajiBuffer`, `preeditLabel`, conversion/prediction, and `engine.commit` completely.
public final class KeyboardViewController: UIInputViewController {
    private static let idleUnloadSeconds: TimeInterval = 60.0

    private let workerQueue = DispatchQueue(
        label: "dev.yurulab.kaeru.keyboard.engine",
        qos: .userInitiated
    )
    private let generationLock = OSAllocatedUnfairLock<UInt64>(initialState: 0)

    private var engine: KaeruEngine?
    private var rawRomajiBuffer: String = ""
    private var currentCandidates: [KaeruCandidate] = []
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
        clearComposition()
        scheduleUnload()
    }

    public override func didReceiveMemoryWarning() {
        super.didReceiveMemoryWarning()
        scheduleUnload()
    }

    public override func textWillChange(_ textInput: UITextInput?) {
        super.textWillChange(textInput)
        clearComposition()
    }

    public override func viewWillLayoutSubviews() {
        super.viewWillLayoutSubviews()
        nextKeyboardButton.isHidden = !needsInputModeSwitchKey
    }

    // MARK: - Generation & Engine Lifecycle

    @discardableResult
    private func bumpGeneration() -> UInt64 {
        generationLock.withLock { gen in
            gen &+= 1
            return gen
        }
    }

    private func currentGeneration() -> UInt64 {
        generationLock.withLock { $0 }
    }

    private func clearComposition() {
        _ = bumpGeneration()
        engine?.cancel()
        rawRomajiBuffer.removeAll()
        currentCandidates.removeAll()
        preeditLabel.text = ""
        renderCandidates([])
    }

    /// Non-blocking unload path safe to call on `@MainActor`:
    /// cancels in-flight FFI work, invalidates all queued worker tasks, and runs `handleMemoryWarning()`
    /// on `workerQueue` so UI never blocks and queued work cannot reload weights after unload.
    private func scheduleUnload() {
        _ = bumpGeneration()
        guard let engine = engine else { return }
        engine.cancel()
        workerQueue.async {
            engine.handleMemoryWarning()
        }
    }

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
            self?.scheduleUnload()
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
        // Never buffer, display in cleartext, or send secure-field keystrokes to the engine.
        if isPrivateInput {
            if !rawRomajiBuffer.isEmpty || !currentCandidates.isEmpty {
                clearComposition()
            }
            if key == "⌫" {
                textDocumentProxy.deleteBackward()
            } else {
                textDocumentProxy.insertText(key)
            }
            return
        }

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
        if isPrivateInput {
            clearComposition()
            textDocumentProxy.insertText(" ")
            return
        }
        guard !rawRomajiBuffer.isEmpty else {
            textDocumentProxy.insertText(" ")
            return
        }
        refreshComposition(explicitConvert: true)
    }

    @objc private func handleReturnTap() {
        resetIdleUnloadTimer()
        if isPrivateInput {
            clearComposition()
            textDocumentProxy.insertText("\n")
            return
        }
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
        clearComposition()

        if let engine = engine, !reading.isEmpty, !priv {
            workerQueue.async {
                _ = engine.commit(reading: reading, surface: surface, isPrivate: false)
            }
        }
    }

    private func refreshComposition(explicitConvert: Bool) {
        guard !isPrivateInput else {
            clearComposition()
            return
        }
        let reading = KaeruEngine.romajiToKana(rawRomajiBuffer, flushTrailingN: explicitConvert)
        preeditLabel.text = reading

        engine?.cancel()
        let gen = bumpGeneration()

        guard !reading.isEmpty else {
            currentCandidates.removeAll()
            renderCandidates([])
            return
        }
        guard let engine = engine else { return }

        let leftCtx = leftContextSnapshot
        let rawAscii = rawRomajiBuffer

        workerQueue.async { [weak self] in
            guard let self = self, self.currentGeneration() == gen else { return }
            let response: KaeruEngineResponse?
            if explicitConvert {
                let req = KaeruConvertRequest(
                    reading: reading,
                    leftContext: leftCtx,
                    rawAscii: rawAscii,
                    isPrivate: false,
                    maxCandidates: 8,
                    budgetMs: 250,
                    allowTypos: true
                )
                response = try? engine.convert(req)
            } else {
                let req = KaeruPredictRequest(
                    prefixReading: reading,
                    leftContext: leftCtx,
                    isPrivate: false,
                    limit: 6,
                    budgetMs: 120
                )
                response = try? engine.predict(req)
            }

            guard let resp = response, resp.ok, !resp.cancelled else { return }
            guard self.currentGeneration() == gen else { return }
            DispatchQueue.main.async { [weak self] in
                guard let self = self, self.currentGeneration() == gen else { return }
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
