// r3-webkit-helper: draws R3's inline `html_render` pages.
//
// R3 starts one per window (`rust/crates/t3-ui-rune/src/webkit_render.rs`) and talks NDJSON
// over stdin/stdout, one request in flight at a time. Every page renders in the same offscreen
// WKWebView at its card's width, is measured, then snapshotted at `scale` into an sRGB PNG; the
// card's expand control opens the live page in a normal window. Pages are sandboxed: no
// persistent storage, and no network (only file, data, blob and about URLs load; http links
// the user clicks open in their browser). It quits, closing its windows, when stdin closes.
//
//   {"id":1,"op":"render","htmlPath":"/tmp/…/doc.html","width":728,"maxHeight":2000,"scale":2,"outPngPath":"/tmp/…/out.png"}
//   -> {"id":1,"ok":true,"width":728,"height":420,"pngPath":"/tmp/…/out.png"}
//   {"id":2,"op":"open_interactive","htmlPath":"/tmp/…/doc.html","title":"Chart","width":960,"height":720}
//   -> {"id":2,"ok":true}
//   Failures answer {"id":…,"ok":false,"error":"…"}.
//
// Build: swiftc -O -framework AppKit -framework WebKit rust/macos/r3-webkit-helper.swift -o r3-webkit-helper

import AppKit
import WebKit

let minHeight = 80.0
let defaultMaxHeight = 2000.0
let renderTimeout = 15.0

// MARK: - Replies

func send(_ object: [String: Any]) {
    guard var line = try? JSONSerialization.data(withJSONObject: object, options: [.withoutEscapingSlashes])
    else { return }
    line.append(0x0A)
    FileHandle.standardOutput.write(line)
}

func fail(_ id: Any, _ error: String) {
    send(["id": id, "ok": false, "error": error])
}

func log(_ message: String) {
    FileHandle.standardError.write(Data("r3-webkit-helper: \(message)\n".utf8))
}

/// Runs `work` on the main actor after `seconds`, from any thread or callback.
@discardableResult
func onMain(after seconds: Double = 0, _ work: @escaping @MainActor () -> Void) -> DispatchWorkItem {
    let item = DispatchWorkItem { MainActor.assumeIsolated { work() } }
    DispatchQueue.main.asyncAfter(deadline: .now() + seconds, execute: item)
    return item
}

/// One NDJSON request.
struct Request {
    let fields: [String: Any]

    var id: Any { fields["id"] ?? NSNull() }
    var op: String? { fields["op"] as? String }

    func string(_ key: String) -> String? {
        guard let value = fields[key] as? String, !value.isEmpty else { return nil }
        return value
    }

    func number(_ key: String) -> Double? {
        (fields[key] as? NSNumber)?.doubleValue
    }
}

// MARK: - Sandbox

/// The configuration every page loads in.
@MainActor
final class Sandbox {
    /// WebKit content rules have no alternation, so one rule per scheme family.
    private static let offline = """
        [{"trigger":{"url-filter":"^https?:"},"action":{"type":"block"}},
         {"trigger":{"url-filter":"^wss?:"},"action":{"type":"block"}},
         {"trigger":{"url-filter":"^ftp:"},"action":{"type":"block"}}]
        """

    /// Notes when the page last asked for an animation frame, so a snapshot waits for
    /// load-time animations (a chart growing in) to finish; keeps the original for the helper.
    private static let frameWatch = """
        (function(){var r=window.requestAnimationFrame;window.__r3LastFrame=0;window.__r3Frame=r;
        window.requestAnimationFrame=function(c){window.__r3LastFrame=performance.now();return r.call(window,c);};})();
        """

    private var rules: WKContentRuleList?

    /// Compiles the network block, then calls `done` (even if it could not be compiled).
    func prepare(_ done: @escaping @MainActor () -> Void) {
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent("r3-webkit-helper-rules", isDirectory: true)
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let store: WKContentRuleListStore? = WKContentRuleListStore(url: folder)
        guard let store else {
            log("no content rule store; remote loads stay blocked by navigation policy only")
            done()
            return
        }
        store.compileContentRuleList(forIdentifier: "r3-offline", encodedContentRuleList: Sandbox.offline) {
            list, error in
            onMain { [weak self] in
                if let error { log("could not compile the network block: \(error.localizedDescription)") }
                self?.rules = list
                done()
            }
        }
    }

    func configuration() -> WKWebViewConfiguration {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        configuration.defaultWebpagePreferences.allowsContentJavaScript = true
        configuration.mediaTypesRequiringUserActionForPlayback = .all
        if let rules { configuration.userContentController.add(rules) }
        configuration.userContentController.addUserScript(
            WKUserScript(source: Sandbox.frameWatch, injectionTime: .atDocumentStart, forMainFrameOnly: true))
        return configuration
    }

    /// Whether a page may load `url`: inline content, and files in its own folder.
    static func allows(_ url: URL?, within folder: URL?) -> Bool {
        guard let url, let scheme = url.scheme?.lowercased() else { return false }
        switch scheme {
        case "about", "data", "blob":
            return true
        case "file":
            guard let folder else { return false }
            let root = folder.resolvingSymlinksInPath().path
            return url.resolvingSymlinksInPath().path.hasPrefix(root + "/")
        default:
            return false
        }
    }
}

// MARK: - Snapshots

/// The reusable offscreen web view every card's snapshot is taken in.
@MainActor
final class Renderer: NSObject, WKNavigationDelegate {
    private struct Job {
        let serial: Int
        let request: Request
        let page: URL
        let output: URL
        let width: Double
        let maxHeight: Double
        let scale: Double
        var navigation: WKNavigation?
        var timeout: DispatchWorkItem?
    }

    /// Waits for fonts, a frame, and load-time animations (at most 1.5 s), then answers the
    /// page's height as the web's frame bridge measures it.
    private static let measure = """
        const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
        const raf = window.__r3Frame || window.requestAnimationFrame;
        const frame = () => new Promise((done) => { raf.call(window, () => done()); setTimeout(done, 50); });
        if (document.fonts && document.fonts.ready) await Promise.race([document.fonts.ready, sleep(1000)]);
        await frame();
        await frame();
        const start = performance.now();
        while (performance.now() - start < 1500) {
          let animating = false;
          try {
            animating = document.getAnimations().some((animation) =>
              animation.playState === "running" && isFinite(animation.effect.getComputedTiming().endTime));
          } catch (error) {}
          if (!animating && performance.now() - (window.__r3LastFrame || 0) > 100) break;
          await sleep(50);
        }
        const root = document.documentElement;
        return Math.ceil(root.scrollHeight > root.clientHeight ? root.scrollHeight : root.getBoundingClientRect().height);
        """

    private let window: NSWindow
    private let webView: WKWebView
    private var queue: [Request] = []
    private var job: Job?
    private var serial = 0

    init(sandbox: Sandbox) {
        let frame = NSRect(x: 0, y: 0, width: 728, height: minHeight)
        webView = WKWebView(frame: frame, configuration: sandbox.configuration())
        window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
        super.init()
        // An offscreen window counts as occluded, and WebKit pauses animation frames on occluded
        // pages, so charts that draw in requestAnimationFrame would snapshot blank.
        // Key-value coding finds the `_set<Key>:` setter; skipped where WebKit lacks it.
        if webView.responds(to: NSSelectorFromString("_setWindowOcclusionDetectionEnabled:")) {
            webView.setValue(false, forKey: "windowOcclusionDetectionEnabled")
        }
        webView.navigationDelegate = self
        window.isReleasedWhenClosed = false
        window.ignoresMouseEvents = true
        window.hasShadow = false
        window.isExcludedFromWindowsMenu = true
        window.collectionBehavior = [.ignoresCycle, .transient]
        window.contentView = webView
        window.setFrameOrigin(NSPoint(x: -100_000, y: -100_000))
        window.orderBack(nil)
    }

    func render(_ request: Request) {
        queue.append(request)
        pump()
    }

    private func pump() {
        guard job == nil, !queue.isEmpty else { return }
        let request = queue.removeFirst()
        guard let path = request.string("htmlPath"), let output = request.string("outPngPath"),
            let width = request.number("width"), width >= 1, width <= 8192
        else {
            fail(request.id, "A render needs htmlPath, outPngPath and a width.")
            return pump()
        }
        guard FileManager.default.isReadableFile(atPath: path) else {
            fail(request.id, "No page at \(path).")
            return pump()
        }
        serial += 1
        let current = serial
        let page = URL(fileURLWithPath: path)
        var next = Job(
            serial: current,
            request: request,
            page: page,
            output: URL(fileURLWithPath: output),
            width: width,
            maxHeight: max(minHeight, request.number("maxHeight") ?? defaultMaxHeight),
            scale: min(max(request.number("scale") ?? 2, 1), 4))
        next.timeout = onMain(after: renderTimeout) { [weak self] in
            self?.finish(current, error: "The page took too long to render.")
        }
        job = next
        // Measured in a viewport no taller than the smallest frame, so scrollHeight is the page's.
        resize(width: width, height: minHeight)
        job?.navigation = webView.loadFileURL(page, allowingReadAccessTo: page.deletingLastPathComponent())
    }

    private func resize(width: Double, height: Double) {
        window.setContentSize(NSSize(width: width, height: height))
    }

    func webView(
        _ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        let folder = job?.page.deletingLastPathComponent()
        decisionHandler(Sandbox.allows(navigationAction.request.url, within: folder) ? .allow : .cancel)
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        guard let job, navigation === job.navigation else { return }
        let current = job.serial
        webView.callAsyncJavaScript(Renderer.measure, arguments: [:], in: nil, in: .page) { result in
            onMain { [weak self] in self?.measured(current, result) }
        }
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        failed(navigation, error)
    }

    func webView(
        _ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error
    ) {
        failed(navigation, error)
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        if let job { finish(job.serial, error: "The page's renderer stopped.") }
    }

    private func failed(_ navigation: WKNavigation!, _ error: Error) {
        guard let job, navigation === job.navigation else { return }
        finish(job.serial, error: "The page could not load: \(error.localizedDescription)")
    }

    private func measured(_ current: Int, _ result: Result<Any, Error>) {
        guard let job, job.serial == current else { return }
        switch result {
        case .failure(let error):
            finish(current, error: "The page could not be measured: \(error.localizedDescription)")
        case .success(let value):
            let content = (value as? NSNumber)?.doubleValue ?? minHeight
            let height = min(max(content.rounded(.up), minHeight), job.maxHeight)
            resize(width: job.width, height: height)
            // One round trip through the page lets it lay out at its final size first.
            webView.evaluateJavaScript("0") { _, _ in
                onMain { [weak self] in self?.snapshot(current, height: height) }
            }
        }
    }

    private func snapshot(_ current: Int, height: Double) {
        guard let job, job.serial == current else { return }
        let configuration = WKSnapshotConfiguration()
        configuration.rect = CGRect(x: 0, y: 0, width: job.width, height: height)
        // Waiting for a screen update never ends for a view no screen shows.
        configuration.afterScreenUpdates = false
        let deviceScale = max(Double(window.backingScaleFactor), 1)
        configuration.snapshotWidth = NSNumber(value: job.width * job.scale / deviceScale)
        webView.takeSnapshot(with: configuration) { image, error in
            onMain { [weak self] in self?.snapshotted(current, image, error, height: height) }
        }
    }

    private func snapshotted(_ current: Int, _ image: NSImage?, _ error: Error?, height: Double) {
        guard let job, job.serial == current else { return }
        guard let image else {
            let reason = error?.localizedDescription ?? "no image"
            return finish(current, error: "The page could not be captured: \(reason)")
        }
        let pixelsWide = Int((job.width * job.scale).rounded())
        let pixelsHigh = Int((height * job.scale).rounded())
        guard let png = srgbPNG(image, pixelsWide: pixelsWide, pixelsHigh: pixelsHigh) else {
            return finish(current, error: "The snapshot could not be encoded.")
        }
        do {
            try png.write(to: job.output, options: .atomic)
        } catch {
            return finish(current, error: "The snapshot could not be saved: \(error.localizedDescription)")
        }
        finish(
            current,
            reply: ["width": Int(job.width.rounded()), "height": Int(height), "pngPath": job.output.path])
    }

    private func finish(_ current: Int, error: String? = nil, reply fields: [String: Any] = [:]) {
        guard let done = job, done.serial == current else { return }
        job = nil
        done.timeout?.cancel()
        if let error {
            fail(done.request.id, error)
        } else {
            var reply = fields
            reply["id"] = done.request.id
            reply["ok"] = true
            send(reply)
        }
        // Unload the page so its scripts and timers stop before the next one.
        webView.stopLoading()
        webView.loadHTMLString("", baseURL: nil)
        pump()
    }
}

/// `image` redrawn into exactly `pixelsWide` × `pixelsHigh` sRGB pixels, as a PNG: snapshots
/// come in the display's colour space and scale, and R3 draws straight sRGB at 2x.
func srgbPNG(_ image: NSImage, pixelsWide: Int, pixelsHigh: Int) -> Data? {
    guard pixelsWide > 0, pixelsHigh > 0,
        let source = image.cgImage(forProposedRect: nil, context: nil, hints: nil),
        let space = CGColorSpace(name: CGColorSpace.sRGB),
        let context = CGContext(
            data: nil, width: pixelsWide, height: pixelsHigh, bitsPerComponent: 8, bytesPerRow: 0,
            space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
    else { return nil }
    context.interpolationQuality = .high
    context.draw(source, in: CGRect(x: 0, y: 0, width: pixelsWide, height: pixelsHigh))
    guard let output = context.makeImage() else { return nil }
    return NSBitmapImageRep(cgImage: output).representation(using: .png, properties: [:])
}

// MARK: - Live pages

/// The windows the expand control opens, each a live, interactive copy of a page.
@MainActor
final class LivePages: NSObject, NSWindowDelegate, WKNavigationDelegate, WKUIDelegate {
    private struct Page {
        let window: NSWindow
        let view: WKWebView
        let folder: URL
    }

    private let sandbox: Sandbox
    private var pages: [ObjectIdentifier: Page] = [:]

    init(sandbox: Sandbox) {
        self.sandbox = sandbox
        super.init()
    }

    func open(_ request: Request) {
        guard let path = request.string("htmlPath"), FileManager.default.isReadableFile(atPath: path) else {
            return fail(request.id, "No page to open.")
        }
        let page = URL(fileURLWithPath: path)
        let folder = page.deletingLastPathComponent()
        let width = min(max(request.number("width") ?? 960, 320), 4096)
        let height = min(max(request.number("height") ?? 720, 240), 4096)
        let frame = NSRect(x: 0, y: 0, width: width, height: height)
        let window = NSWindow(
            contentRect: frame, styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered, defer: false)
        window.title = request.string("title") ?? "Page"
        window.isReleasedWhenClosed = false
        window.delegate = self
        let view = WKWebView(frame: frame, configuration: sandbox.configuration())
        view.navigationDelegate = self
        view.uiDelegate = self
        view.autoresizingMask = [.width, .height]
        window.contentView = view
        window.center()
        let offset = CGFloat(pages.count % 8) * 24
        window.setFrameOrigin(NSPoint(x: window.frame.minX + offset, y: window.frame.minY - offset))
        pages[ObjectIdentifier(window)] = Page(window: window, view: view, folder: folder)
        view.loadFileURL(page, allowingReadAccessTo: folder)
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        send(["id": request.id, "ok": true])
    }

    func windowWillClose(_ notification: Notification) {
        guard let window = notification.object as? NSWindow,
            let page = pages.removeValue(forKey: ObjectIdentifier(window))
        else { return }
        page.view.stopLoading()
        page.view.navigationDelegate = nil
        page.view.uiDelegate = nil
    }

    func webView(
        _ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        let url = navigationAction.request.url
        if let url, isWeb(url), navigationAction.navigationType == .linkActivated {
            NSWorkspace.shared.open(url)
            return decisionHandler(.cancel)
        }
        let folder = pages.values.first { $0.view === webView }?.folder
        decisionHandler(Sandbox.allows(url, within: folder) ? .allow : .cancel)
    }

    /// `target="_blank"` and `window.open`: web links open in the browser, nothing else opens.
    func webView(
        _ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction, windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        if let url = navigationAction.request.url, isWeb(url) {
            NSWorkspace.shared.open(url)
        }
        return nil
    }

    private func isWeb(_ url: URL) -> Bool {
        ["http", "https"].contains(url.scheme?.lowercased() ?? "")
    }
}

// MARK: - Main

@MainActor
final class Helper {
    private let sandbox = Sandbox()
    private lazy var renderer = Renderer(sandbox: sandbox)
    private lazy var live = LivePages(sandbox: sandbox)
    private var ready = false
    private var waiting: [String] = []

    func start() {
        sandbox.prepare { [weak self] in
            guard let self else { return }
            self.ready = true
            let lines = self.waiting
            self.waiting.removeAll()
            lines.forEach { self.handle($0) }
        }
        let reader = Thread { [weak self] in
            while let line = readLine(strippingNewline: true) {
                if line.isEmpty { continue }
                onMain { self?.handle(line) }
            }
            // R3 exited (or closed the pipe): close every window and quit.
            onMain { NSApp.terminate(nil) }
        }
        reader.start()
    }

    func handle(_ line: String) {
        guard ready else { return waiting.append(line) }
        guard let object = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any] else {
            return fail(NSNull(), "Each line must be a JSON object.")
        }
        let request = Request(fields: object)
        switch request.op {
        case "render": renderer.render(request)
        case "open_interactive": live.open(request)
        default: fail(request.id, "Unknown op \(request.op ?? "(none)").")
        }
    }
}

/// ⌘W closes a live page's window and ⌘C / ⌘A work inside it; there is no Quit, since R3 owns
/// the helper's lifetime.
@MainActor
func installMenu() {
    let menu = NSMenu()
    let windowItem = NSMenuItem()
    let windowMenu = NSMenu(title: "Window")
    windowMenu.addItem(withTitle: "Close", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
    windowItem.submenu = windowMenu
    menu.addItem(windowItem)
    let editItem = NSMenuItem()
    let editMenu = NSMenu(title: "Edit")
    editMenu.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
    editMenu.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
    editItem.submenu = editMenu
    menu.addItem(editItem)
    NSApp.mainMenu = menu
}

MainActor.assumeIsolated {
    let app = NSApplication.shared
    // No Dock icon or menu bar of its own: R3 is the app the user sees.
    app.setActivationPolicy(.accessory)
    installMenu()
    let helper = Helper()
    helper.start()
    app.run()
}
