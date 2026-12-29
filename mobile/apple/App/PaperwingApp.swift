import SwiftUI
import UIKit

final class PaperwingDelegate: NSObject, UIApplicationDelegate {
    func application(_ application: UIApplication, handleEventsForBackgroundURLSession identifier: String,
                     completionHandler: @escaping () -> Void) {
        guard identifier == DownloadQueue.sessionID else {
            completionHandler()
            return
        }
        DownloadQueue.shared.handleBackgroundEvents(completionHandler)
    }
}

@main
struct PaperwingApp: App {
    @UIApplicationDelegateAdaptor(PaperwingDelegate.self) private var delegate
    @Environment(\.scenePhase) private var phase
    @StateObject private var downloads = DownloadQueue.shared
    @StateObject private var inbox = Inbox()

    var body: some Scene {
        WindowGroup {
            HomeView()
                .environmentObject(downloads)
                .environmentObject(inbox)
                .onAppear(perform: refresh)
                .onChange(of: phase) { newValue in
                    if newValue == .active { refresh() }
                }
                .onOpenURL { inbox.open($0) }
        }
    }

    private func refresh() {
        downloads.connect()
        inbox.refresh()
    }
}
