import Foundation

/// godl itself: src/ios.rs, by way of godl.h. What may block is done on a queue of its own, and answered on the main one.
enum Godl {
    /// Where its page is, or why there's none.
    struct Place: Decodable {
        var address: String?
        var username: String?
        var password: String?
        var error: String?
    }

    /// What there is to do: messages::Status.
    struct Status: Decodable {
        var busy: Int
        var title: String
        var text: String
        var moving: Bool
        /// In thousandths, or -1 if that's not known.
        var part: Int64
        /// When the first is due, in Unix time, -1 for once there's Wi-Fi, or 0 if anything goes on now.
        var waits: Int64
    }

    /// A download that's come to an end: messages::Ended.
    struct Ended: Decodable {
        var id: String
        var failed: Bool
        var title: String
        var text: String
        var tell: Bool
        var plays: Bool
        var listed: Bool
    }

    private static let queue = DispatchQueue(label: "godl", qos: .userInitiated)

    static var documents: URL {
        FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
    }

    /// Says where things go. That's asked for anew each time: iOS moves it all when the app is updated or signed again.
    static func setUp() {
        let files = FileManager.default
        var data = files.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("godl", isDirectory: true)
        try? files.createDirectory(at: data, withIntermediateDirectories: true)
        // Not backed up: the one holds passwords and tokens, and the other may be larger than all of iCloud.
        var no = URLResourceValues()
        no.isExcludedFromBackup = true
        try? data.setResourceValues(no)
        var downloads = documents
        try? downloads.setResourceValues(no)
        setenv("HOME", NSHomeDirectory(), 1)
        setenv("TMPDIR", NSTemporaryDirectory(), 1)
        setenv("GODL_DATA_DIR", data.path, 1)
        setenv("GODL_DOWNLOADS_DIR", downloads.path, 1)
        setenv("GODL_NO_TRAY", "1", 1)
    }

    /// Starts it unless it's running.
    static func start(_ done: @escaping (Place) -> Void) {
        ask(done) { godl_start() }
    }

    /// Has it listen again after the app was asleep.
    static func wake(_ done: @escaping (Place) -> Void) {
        ask(done) { godl_wake() }
    }

    private static func ask(_ done: @escaping (Place) -> Void, _ what: @escaping () -> UnsafeMutablePointer<CChar>?) {
        queue.async {
            let said = take(what())
            let place = decode(Place.self, said) ?? Place(error: "It said “\(said)”, which makes no sense.")
            DispatchQueue.main.async { done(place) }
        }
    }

    /// How it stands, or nil if it can't say, and what ended since the last time.
    static func look(_ done: @escaping (Status?, [Ended]) -> Void) {
        queue.async {
            let status = decode(Status.self, take(godl_status()))
            let ended = decode([Ended].self, take(godl_ended())) ?? []
            DispatchQueue.main.async { done(status, ended) }
        }
    }

    /// Tries again one that failed, once godl runs.
    static func again(_ job: String) {
        queue.async {
            _ = take(godl_start())
            godl_again(job)
        }
    }

    /// Starts what's due by now.
    static func startDue() {
        queue.async { godl_look() }
    }

    private static func take(_ said: UnsafeMutablePointer<CChar>?) -> String {
        guard let said = said else { return "" }
        defer { godl_free(said) }
        return String(cString: said)
    }

    private static func decode<T: Decodable>(_ type: T.Type, _ json: String) -> T? {
        try? JSONDecoder().decode(type, from: Data(json.utf8))
    }
}
