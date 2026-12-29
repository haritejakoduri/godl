import AVFoundation
import Network
import UIKit

@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    private let network = NWPathMonitor()

    func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        Godl.setUp()
        // Before anything starts that mustn't on mobile data, as far as iOS is that quick.
        network.pathUpdateHandler = { path in
            godl_network(path.isExpensive || path.isConstrained)
        }
        network.start(queue: DispatchQueue(label: "network"))
        // What's played is heard with the phone on silent too, and goes on when the app is left. The web view does the playing, and
        // starts and ends the sound itself.
        try? AVAudioSession.sharedInstance().setCategory(.playback)
        Downloads.shared.setUp()
        return true
    }

    func application(_ application: UIApplication, configurationForConnecting session: UISceneSession,
                     options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        let c = UISceneConfiguration(name: nil, sessionRole: session.role)
        c.delegateClass = SceneDelegate.self
        return c
    }
}

final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private var page: PageController?

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let p = PageController()
        let w = UIWindow(windowScene: scene)
        w.rootViewController = p
        w.makeKeyAndVisible()
        window = w
        page = p
        PageController.shown = p
        options.urlContexts.forEach { p.take($0.url) }
    }

    func scene(_ scene: UIScene, openURLContexts contexts: Set<UIOpenURLContext>) {
        contexts.forEach { page?.take($0.url) }
    }

    func sceneWillEnterForeground(_ scene: UIScene) {
        Downloads.shared.seen(true)
        page?.wake()
    }

    func sceneDidEnterBackground(_ scene: UIScene) {
        Downloads.shared.seen(false)
    }
}
