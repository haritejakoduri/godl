import QuickLook
import UIKit
import WebKit

/// A window on godl's web interface, from edge to edge: the page itself keeps clear of the clock and the like.
final class PageController: UIViewController, WKNavigationDelegate, WKUIDelegate, QLPreviewControllerDataSource {
    static weak var shown: PageController?

    /// As much of a .torrent as godl takes.
    nonisolated private static let maxTorrent = 16 << 20
    /// More than anyone means to share at once.
    private static let most = 50

    private let start = StartView()
    private var web: WKWebView!
    private var bottom: NSLayoutConstraint!
    private var place: Godl.Place?
    /// Whether the page is all there.
    private var ready = false
    /// Whether godl is being asked where its page is.
    private var opening = false
    /// Whether loading it, or the password, went wrong and was tried again already.
    private var retried = false, refused = false
    /// What to ask of the page, in its own words, once it is: what another app shared, or a message's button.
    private var wish: String?
    /// Whether the page is dark even by day, as it is around a film.
    private var dark = false
    private var moves: NSKeyValueObservation?

    override func viewDidLoad() {
        super.viewDidLoad()
        start.frame = view.bounds
        start.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        start.again = { [weak self] in
            self?.refused = false
            self?.open()
        }
        view.addSubview(start)

        let c = WKWebViewConfiguration()
        c.allowsInlineMediaPlayback = true
        c.mediaTypesRequiringUserActionForPlayback = []
        c.allowsPictureInPictureMediaPlayback = true
        c.allowsAirPlayForMediaPlayback = true
        web = WKWebView(frame: view.bounds, configuration: c)
        web.navigationDelegate = self
        web.uiDelegate = self
        web.allowsBackForwardNavigationGestures = true
        // A long press selects a download.
        web.allowsLinkPreview = false
        web.scrollView.contentInsetAdjustmentBehavior = .never
        // Until it's there, the water behind it shows.
        web.isOpaque = false
        web.backgroundColor = .clear
        web.scrollView.backgroundColor = .clear
        web.alpha = 0
        web.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(web)
        bottom = web.bottomAnchor.constraint(equalTo: view.bottomAnchor)
        NSLayoutConstraint.activate([
            web.topAnchor.constraint(equalTo: view.topAnchor),
            web.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            web.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            bottom,
        ])
        // Something has been opened or closed, if only within the page.
        moves = web.observe(\.url) { [weak self] _, _ in
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) { self?.dress() }
        }
        NotificationCenter.default.addObserver(self, selector: #selector(keyboard), name: UIResponder.keyboardWillChangeFrameNotification, object: nil)
        open()
    }

    // MARK: how it looks

    override var preferredStatusBarStyle: UIStatusBarStyle { dark ? .lightContent : .default }
    override var prefersHomeIndicatorAutoHidden: Bool { dark }

    /// Has the clock be readable on what's behind it.
    private func dress() {
        web.evaluateJavaScript("!!window.godlDark&&godlDark()") { said, _ in
            let now = said as? Bool ?? false
            if now == self.dark { return }
            self.dark = now
            self.setNeedsStatusBarAppearanceUpdate()
            self.setNeedsUpdateOfHomeIndicatorAutoHidden()
        }
    }

    /// Has the page end where the keyboard begins. Its --safe-b is 0 by itself then.
    @objc private func keyboard(_ n: Notification) {
        guard let screen = view.window?.screen, let end = n.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect else { return }
        let at = view.convert(end, from: screen.coordinateSpace)
        // One that floats over the page of an iPad doesn't count.
        let docked = at.maxY >= view.bounds.maxY - 1 && at.width >= view.bounds.width - 1
        bottom.constant = docked ? -max(0, view.bounds.maxY - at.minY) : 0
        let time = n.userInfo?[UIResponder.keyboardAnimationDurationUserInfoKey] as? Double ?? 0.25
        let curve = n.userInfo?[UIResponder.keyboardAnimationCurveUserInfoKey] as? UInt ?? 7
        UIView.animate(withDuration: time, delay: 0, options: UIView.AnimationOptions(rawValue: curve << 16), animations: {
            self.view.layoutIfNeeded()
        }, completion: nil)
    }

    // MARK: getting there

    private func open() {
        if opening { return }
        opening = true
        start.waits()
        Godl.start { place in
            self.opening = false
            self.go(to: place)
        }
    }

    /// Called when the app comes on screen. It may have been asleep, and the page or what it's from gone.
    func wake() {
        if opening || place == nil { return }
        opening = true
        Godl.wake { place in
            self.opening = false
            Godl.startDue()
            if place.address == nil || place.address != self.place?.address || !self.ready {
                self.go(to: place)
            } else {
                Test.awake(self.web)
            }
        }
    }

    private func go(to place: Godl.Place) {
        self.place = place
        guard let address = place.address, let url = URL(string: address) else {
            fail(place.error ?? "It didn’t say where its page is.")
            return
        }
        ready = false
        web.load(URLRequest(url: url))
    }

    private func fail(_ why: String) {
        ready = false
        web.alpha = 0
        start.failed(why)
        Test.say("failed: \(why)")
    }

    private func isOurs(_ url: URL) -> Bool {
        guard let address = place?.address, let ours = URL(string: address) else { return false }
        return url.scheme == ours.scheme && url.host == ours.host && url.port == ours.port
    }

    func webView(_ v: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) {
        if v === web { ready = false }
    }

    func webView(_ v: WKWebView, didFinish navigation: WKNavigation!) {
        guard v === web, let url = v.url, isOurs(url) else { return }
        ready = true
        retried = false
        UIView.animate(withDuration: 0.25) { v.alpha = 1 }
        dress()
        hand()
        Test.loaded(v, self)
    }

    func webView(_ v: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        failed(v, error)
    }

    func webView(_ v: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        failed(v, error)
    }

    private func failed(_ v: WKWebView, _ error: Error) {
        let e = error as NSError
        guard v === web else { return }
        // It went elsewhere instead, or was for the app and not a page at all: the page is still there.
        if (e.domain == NSURLErrorDomain && e.code == NSURLErrorCancelled) || e.domain == "WebKitErrorDomain" {
            ready = v.url != nil && !v.isLoading && v.alpha > 0
            return
        }
        if retried {
            fail(e.localizedDescription)
            return
        }
        retried = true
        ready = false
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { self.wake() }
    }

    /// The phone was short of memory. The downloads aren't in there, so they go on.
    func webViewWebContentProcessDidTerminate(_ v: WKWebView) {
        guard v === web else { return }
        ready = false
        // Otherwise that's done when the app is opened again.
        if UIApplication.shared.applicationState != .background { wake() }
    }

    func webView(_ v: WKWebView, didReceive challenge: URLAuthenticationChallenge,
                 completionHandler done: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
        let space = challenge.protectionSpace
        let address = place?.address.flatMap { URL(string: $0) }
        let ours = space.host == address?.host && space.port == address?.port
        switch space.authenticationMethod {
        case NSURLAuthenticationMethodServerTrust:
            // godl makes its own certificate, and nothing leaves the phone on the way to it.
            if ours && space.host == "127.0.0.1", let trust = space.serverTrust {
                done(.useCredential, URLCredential(trust: trust))
            } else {
                done(.performDefaultHandling, nil)
            }
        case NSURLAuthenticationMethodHTTPBasic, NSURLAuthenticationMethodHTTPDigest, NSURLAuthenticationMethodDefault:
            if ours && challenge.previousFailureCount == 0, let name = place?.username, let word = place?.password, !name.isEmpty || !word.isEmpty {
                done(.useCredential, URLCredential(user: name, password: word, persistence: .forSession))
                return
            }
            done(.cancelAuthenticationChallenge, nil)
            // The settings changed since: find out what it wants now.
            if ours && !refused {
                refused = true
                open()
            }
        default:
            done(.performDefaultHandling, nil)
        }
    }

    // MARK: where the page wants to go

    func webView(_ v: WKWebView, decidePolicyFor action: WKNavigationAction, decisionHandler decide: @escaping (WKNavigationActionPolicy) -> Void) {
        guard let url = action.request.url else {
            decide(.cancel)
            return
        }
        if isOurs(url) || url.absoluteString == "about:blank" {
            decide(.allow)
            return
        }
        decide(.cancel)
        let scheme = url.scheme?.lowercased() ?? ""
        let top = action.targetFrame?.isMainFrame ?? true
        if scheme.hasPrefix("godl-") {
            if top && v === web { act(scheme, String(url.absoluteString.dropFirst(scheme.count + 1))) }
        } else if top && !["file", "data", "blob", "about", "javascript"].contains(scheme) {
            UIApplication.shared.open(url, options: [:]) { went in
                if !went { self.say("No app on this iPhone opens that") }
            }
        }
    }

    func webView(_ v: WKWebView, decidePolicyFor response: WKNavigationResponse, decisionHandler decide: @escaping (WKNavigationResponsePolicy) -> Void) {
        decide(response.canShowMIMEType ? .allow : .cancel)
    }

    /// The guide and the licences: over the page, which stays as it is.
    func webView(_ v: WKWebView, createWebViewWith configuration: WKWebViewConfiguration, for action: WKNavigationAction,
                 windowFeatures: WKWindowFeatures) -> WKWebView? {
        guard let url = action.request.url, isOurs(url) else { return nil }
        let other = WKWebView(frame: view.bounds, configuration: configuration)
        other.navigationDelegate = self
        other.uiDelegate = self
        other.allowsBackForwardNavigationGestures = true
        let c = UIViewController()
        c.view = other
        c.navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .done, primaryAction: UIAction { [weak c] _ in c?.dismiss(animated: true) })
        front.present(UINavigationController(rootViewController: c), animated: true)
        return other
    }

    // MARK: what the page is asked for

    /// Has the page do one of its window.godl… functions, once it's there.
    func ask(_ what: String, _ with: String...) {
        wish = words(what, with)
        hand()
    }

    /// Something said in the page's own words.
    private func words(_ what: String, _ with: [String]) -> String {
        let json = (try? JSONSerialization.data(withJSONObject: with)).flatMap { String(data: $0, encoding: .utf8) } ?? "[]"
        return "window.\(what)&&\(what)(...\(json));0"
    }

    private func hand() {
        guard let w = wish, ready else { return }
        wish = nil
        // What covers the page makes way.
        if presentedViewController != nil { dismiss(animated: true) }
        web.evaluateJavaScript(w, completionHandler: nil)
    }

    private func say(_ text: String) {
        web.evaluateJavaScript(words("godlSay", [text]), completionHandler: nil)
    }

    /// Something another app opened with godl. It only fills in the page's form. Starting the download is left to the user.
    func take(_ url: URL) {
        if url.isFileURL {
            torrent(url)
        } else if url.scheme?.lowercased() == "godl" {
            if let link = Self.link(in: url.absoluteString) { ask("godlShare", link) }
        } else {
            ask("godlShare", url.absoluteString)
        }
    }

    /// "godl:https://…" or "godl:https%3A%2F%2F…", with or without two slashes after "godl:".
    private static func link(in address: String) -> String? {
        var rest = String(address.dropFirst("godl:".count))
        if rest.hasPrefix("//") { rest.removeFirst(2) }
        // Otherwise what's escaped in it is the link's own.
        let whole = rest.contains(":") ? rest : rest.removingPercentEncoding ?? rest
        return whole.isEmpty ? nil : whole
    }

    /// Hands the page a .torrent.
    private func torrent(_ url: URL) {
        DispatchQueue.global(qos: .userInitiated).async {
            let lent = url.startAccessingSecurityScopedResource()
            defer { if lent { url.stopAccessingSecurityScopedResource() } }
            var data: Data?
            // Another app's folder may be in iCloud: this waits until it's here.
            NSFileCoordinator().coordinate(readingItemAt: url, options: [], error: nil) { at in
                let size = (try? at.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0
                if size <= Self.maxTorrent { data = try? Data(contentsOf: at) }
            }
            // iOS puts a copy there when it's sent rather than opened.
            if url.deletingLastPathComponent().lastPathComponent == "Inbox" && Self.isInDocuments(url) {
                try? FileManager.default.removeItem(at: url)
            }
            let found = data?.base64EncodedString()
            DispatchQueue.main.async {
                if let f = found {
                    self.ask("godlTorrent", url.lastPathComponent, f)
                } else {
                    self.ask("godlSay", "That file can’t be read")
                }
            }
        }
    }

    // MARK: what the page can't do itself

    /// It goes to an address that begins with one of these.
    private func act(_ what: String, _ with: String) {
        switch what {
        case "godl-paste":
            let held = UIPasteboard.general
            let text = held.string ?? held.url?.absoluteString ?? ""
            if text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { say("There’s nothing to paste") } else { ask("godlShare", text) }
        case "godl-open":
            guard let f = Self.file(with) else {
                say("That file isn’t there any more")
                return
            }
            if QLPreviewController.canPreview(f as NSURL) { preview(f) } else { share([f]) }
        case "godl-share":
            let files = with.split(separator: ",").prefix(Self.most).compactMap { Self.file(String($0)) }
            if files.isEmpty { say("That file isn’t there any more") } else { share(files) }
        case "godl-small":
            web.evaluateJavaScript("document.getElementById('p-video').webkitSetPresentationMode('picture-in-picture');0", completionHandler: nil)
        case "godl-playing":
            // The page tells iOS itself what's playing. But when it draws a film by itself, nothing else keeps the screen on.
            let p = with.removingPercentEncoding.flatMap { try? JSONSerialization.jsonObject(with: Data($0.utf8)) } as? [String: Any]
            let has = { (what: String) in p?[what] as? Bool == true }
            UIApplication.shared.isIdleTimerDisabled = has("own") && has("film") && !has("paused")
            dress()
        default:
            break
        }
    }

    /// The file at a path, if it's one of those that were downloaded. Nil for others: godl's own hold passwords and tokens.
    private static func file(_ escaped: String) -> URL? {
        guard let path = escaped.removingPercentEncoding, path.hasPrefix("/") else { return nil }
        let url = URL(fileURLWithPath: path).resolvingSymlinksInPath()
        var folder: ObjCBool = false
        return isInDocuments(url) && FileManager.default.fileExists(atPath: url.path, isDirectory: &folder) && !folder.boolValue ? url : nil
    }

    nonisolated private static func isInDocuments(_ url: URL) -> Bool {
        let ours = Godl.documents.resolvingSymlinksInPath().path
        return url.standardizedFileURL.resolvingSymlinksInPath().path.hasPrefix(ours + "/")
    }

    /// Whatever is in front, to show something over.
    private var front: UIViewController {
        var c: UIViewController = self
        while let next = c.presentedViewController, !next.isBeingDismissed { c = next }
        return c
    }

    private var previewed: URL?

    private func preview(_ f: URL) {
        previewed = f
        let c = QLPreviewController()
        c.dataSource = self
        front.present(c, animated: true)
    }

    func numberOfPreviewItems(in controller: QLPreviewController) -> Int {
        previewed == nil ? 0 : 1
    }

    func previewController(_ controller: QLPreviewController, previewItemAt index: Int) -> QLPreviewItem {
        (previewed ?? Godl.documents) as NSURL
    }

    private func share(_ files: [URL]) {
        let c = UIActivityViewController(activityItems: files, applicationActivities: nil)
        // An iPad has it point at something.
        if let p = c.popoverPresentationController {
            p.sourceView = view
            p.sourceRect = CGRect(x: view.bounds.midX, y: view.bounds.midY, width: 0, height: 0)
            p.permittedArrowDirections = []
        }
        front.present(c, animated: true)
    }
}
