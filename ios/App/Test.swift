import WebKit

/// For ios/test.sh, and only in a simulator: with "--test LINK" the app downloads that once the page is there, by way of the page's form,
/// and writes down how it goes in tmp/test.txt.
@MainActor
enum Test {
    #if targetEnvironment(simulator)
    private static let link: String? = {
        let all = ProcessInfo.processInfo.arguments
        guard let n = all.firstIndex(of: "--test"), n + 1 < all.count else { return nil }
        return all[n + 1]
    }()
    static let on = link != nil
    private static var began = false

    static func say(_ what: String) {
        guard on else { return }
        let path = NSTemporaryDirectory() + "test.txt"
        let before = (try? String(contentsOfFile: path, encoding: .utf8)) ?? ""
        try? (before + what + "\n").write(toFile: path, atomically: true, encoding: .utf8)
    }

    static func loaded(_ web: WKWebView, _ page: PageController) {
        guard let link = link, !began else { return }
        began = true
        run(web, "loaded", """
            for (let n = 0; n < 600 && !state.loaded; n++) await new Promise((r) => setTimeout(r, 100));
            if (!state.loaded) throw new Error('the page got no data');
            return true;
            """, [:]) {
            // Time for a picture of it.
            DispatchQueue.main.asyncAfter(deadline: .now() + 15) { fetch(link, web, page) }
        }
    }

    private static func fetch(_ link: String, _ web: WKWebView, _ page: PageController) {
        guard let u = URL(string: "godl:" + link) else {
            say("failed: that's no link")
            return
        }
        page.take(u)
        run(web, "asked", """
            const links = document.getElementById('new-links');
            for (let n = 0; n < 100 && !links.value.includes(link); n++) await new Promise((r) => setTimeout(r, 100));
            if (!links.value.includes(link)) throw new Error('the link is not in the form');
            document.getElementById('new-form').requestSubmit();
            return true;
            """, ["link": link]) {}
    }

    static func awake(_ web: WKWebView) {
        guard on, began else { return }
        run(web, "awake", """
            const r = await fetch('api/state');
            if (!r.ok) throw new Error('api/state says ' + r.status);
            return true;
            """, [:]) {}
    }

    private static func run(_ web: WKWebView, _ name: String, _ js: String, _ with: [String: Any], _ then: @escaping () -> Void) {
        web.callAsyncJavaScript(js, arguments: with, in: nil, in: .page) { result in
            switch result {
            case .success:
                say(name)
                then()
            case .failure(let e):
                say("failed: \(name): \((e as NSError).userInfo)")
            }
        }
    }
    #else
    static let on = false
    static func say(_ what: String) {}
    static func loaded(_ web: WKWebView, _ page: PageController) {}
    static func awake(_ web: WKWebView) {}
    #endif
}
