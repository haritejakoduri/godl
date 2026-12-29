import BackgroundTasks
import UIKit
import UserNotifications

/// Watches how the downloads are. iOS stops an app soon after it's left: this makes the most of the time there is, and tells the user of
/// what ended and of what was cut off.
@MainActor
final class Downloads: NSObject, UNUserNotificationCenterDelegate {
    static let shared = Downloads()

    /// Also in Info.plist.
    private static let carrying = "io.github.haritejakoduri.godl.downloads"
    private static let cut = "cut", due = "due"
    private static let watchedSeconds = 3.0, leftSeconds = 1.0
    /// iOS doesn't say when it's about to stop the app until it's nearly too late to tell the user.
    private static let lastSeconds = 6.0
    /// How many times in a row there has to be nothing to do.
    private static let idle = 2
    /// And how many times something to download, before iOS is asked to show it: most are here by then.
    private static let long = 3

    private var inFront = false
    private var timer: Timer?
    private var looking = false
    private var idled = 0, moved = 0
    private var saidCut = false
    private var asked = false
    private var time = UIBackgroundTaskIdentifier.invalid
    /// A BGContinuedProcessingTask, with which downloads go on for as long as iOS 26 shows them.
    private var carried: BGTask?
    private var carriedAsked = false

    private var messages: UNUserNotificationCenter { UNUserNotificationCenter.current() }

    func setUp() {
        messages.delegate = self
        let open = UNNotificationAction(identifier: "open", title: "Open", options: [.foreground])
        let again = UNNotificationAction(identifier: "again", title: "Try again", options: [.foreground])
        messages.setNotificationCategories([
            UNNotificationCategory(identifier: "here", actions: [open], intentIdentifiers: [], options: []),
            UNNotificationCategory(identifier: "gone", actions: [again], intentIdentifiers: [], options: []),
        ])
        #if compiler(>=6.2)
        if #available(iOS 26.0, *) {
            _ = BGTaskScheduler.shared.register(forTaskWithIdentifier: Self.carrying, using: .main) { task in
                DispatchQueue.main.async { Downloads.shared.carry(task) }
            }
        }
        #endif
    }

    /// Called when the app comes on screen, and when it's left.
    func seen(_ on: Bool) {
        inFront = on
        idled = 0
        saidCut = false
        if on {
            // The app shows it all now.
            messages.removeAllDeliveredNotifications()
            messages.removePendingNotificationRequests(withIdentifiers: [Self.cut, Self.due])
            carriedAsked = carried != nil
            moved = 0
            rest()
        } else {
            goOn()
        }
        timer?.invalidate()
        timer = Timer.scheduledTimer(timeInterval: on ? Self.watchedSeconds : Self.leftSeconds, target: self, selector: #selector(look),
                                     userInfo: nil, repeats: true)
        look()
    }

    @objc private func look() {
        if looking { return }
        looking = true
        Godl.look { status, ended in
            self.looking = false
            self.hear(status, ended)
        }
    }

    private func hear(_ status: Godl.Status?, _ ended: [Godl.Ended]) {
        // While the app is on screen, that shows it.
        if !inFront {
            ended.filter { $0.tell }.forEach { tell($0) }
        }
        guard let s = status else { return }
        idled = s.busy > 0 ? 0 : idled + 1
        moved = s.moving ? moved + 1 : 0
        carry(on: s)
        if inFront {
            if s.busy > 0 { mayTell() }
        } else if s.busy == 0 {
            if idled >= Self.idle { rest() }
        } else if s.waits != 0 {
            wait(for: s)
            rest()
        } else if !saidCut {
            goOn()
            if carried == nil && UIApplication.shared.backgroundTimeRemaining < Self.lastSeconds {
                cutOff()
            }
        }
    }

    // MARK: the seconds that iOS gives

    private func goOn() {
        if time != .invalid { return }
        time = UIApplication.shared.beginBackgroundTask(withName: "downloads") {
            self.timeIsUp()
        }
    }

    private func rest() {
        if time == .invalid { return }
        UIApplication.shared.endBackgroundTask(time)
        time = .invalid
    }

    private func timeIsUp() {
        if inFront || carried != nil || saidCut || idled > 0 { rest() } else { cutOff() }
    }

    /// Says that iOS stops them now.
    private func cutOff() {
        saidCut = true
        let c = UNMutableNotificationContent()
        c.title = "Open godl to go on"
        c.body = "iOS stops godl soon after you leave it. What was on the way goes on from where it was."
        messages.add(UNNotificationRequest(identifier: Self.cut, content: c, trigger: nil)) { _ in
            DispatchQueue.main.async { if !self.inFront { self.rest() } }
        }
    }

    /// Nothing can start by itself while the app is stopped, so the user is told when it's time.
    private func wait(for s: Godl.Status) {
        let left = Double(s.waits) - Date().timeIntervalSince1970
        if s.waits < 0 || left < 1 { return }
        let c = UNMutableNotificationContent()
        c.title = "Open godl to start your download"
        c.body = "It’s time for it, and iOS doesn’t let godl start it by itself."
        c.sound = .default
        let then = UNTimeIntervalNotificationTrigger(timeInterval: left, repeats: false)
        messages.add(UNNotificationRequest(identifier: Self.due, content: c, trigger: then), withCompletionHandler: nil)
    }

    // MARK: going on for longer, from iOS 26 on

    /// Asks for it while the app is on screen, which is when iOS allows that, and then shows it how far they are.
    private func carry(on s: Godl.Status) {
        #if compiler(>=6.2)
        guard #available(iOS 26.0, *) else { return }
        if let task = carried as? BGContinuedProcessingTask {
            if s.moving {
                show(s, in: task)
            } else if idled != 1 {
                carried = nil
                carriedAsked = false
                task.setTaskCompleted(success: true)
            }
        } else if !s.moving {
            carriedAsked = false
        } else if inFront && !carriedAsked && moved >= Self.long && !Test.on {
            carriedAsked = true
            let r = BGContinuedProcessingTaskRequest(identifier: Self.carrying, title: s.title, subtitle: s.text)
            r.strategy = .fail
            // If it's refused, there are still the seconds that every app gets.
            do { try BGTaskScheduler.shared.submit(r) } catch { NSLog("godl: iOS won't carry on: %@", "\(error)") }
        }
        #endif
    }

    #if compiler(>=6.2)
    @available(iOS 26.0, *)
    private func show(_ s: Godl.Status, in task: BGContinuedProcessingTask) {
        if s.part >= 0 {
            task.progress.totalUnitCount = 1000
            task.progress.completedUnitCount = min(s.part, 1000)
        }
        task.updateTitle(s.title, subtitle: s.text)
    }

    @available(iOS 26.0, *)
    private func carry(_ task: BGTask) {
        carried = task
        task.expirationHandler = {
            DispatchQueue.main.async {
                guard let t = self.carried else { return }
                self.carried = nil
                if !self.inFront && !self.saidCut { self.cutOff() }
                t.setTaskCompleted(success: false)
            }
        }
        look()
    }
    #endif

    // MARK: messages

    /// Called whenever there's something to tell of: the first time, it asks whether it may.
    private func mayTell() {
        if asked || Test.on { return }
        asked = true
        messages.requestAuthorization(options: [.alert, .sound]) { _, _ in }
    }

    private func tell(_ d: Godl.Ended) {
        let c = UNMutableNotificationContent()
        c.title = d.title
        c.body = d.text
        c.sound = .default
        c.threadIdentifier = d.failed ? "gone" : "here"
        // Of a video that's only listed there's nothing to open yet.
        if !d.listed {
            c.categoryIdentifier = c.threadIdentifier
            c.userInfo = ["job": d.id, "tap": d.plays && !d.failed ? "godlWatch" : "godlShow"]
        }
        messages.add(UNNotificationRequest(identifier: d.id, content: c, trigger: nil), withCompletionHandler: nil)
    }

    func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
                                withCompletionHandler done: @escaping () -> Void) {
        let info = response.notification.request.content.userInfo
        if let job = info["job"] as? String {
            switch response.actionIdentifier {
            case "again": Godl.again(job)
            case "open": PageController.shown?.ask("godlOpen", job)
            case UNNotificationDefaultActionIdentifier: PageController.shown?.ask(info["tap"] as? String ?? "godlShow", job)
            default: break
            }
        }
        done()
    }
}
