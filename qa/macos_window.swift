// Verify a real top-level GPUI window on a Mac with Metal. No screen capture or UI privileges.
import AppKit
import Foundation
import Metal

func hasWindow(_ pid: pid_t) -> Bool {
    guard let entries = CGWindowListCopyWindowInfo(.optionOnScreenOnly,
        kCGNullWindowID) as? [[String: Any]] else { return false }
    return entries.contains { entry in
        guard (entry[kCGWindowOwnerPID as String] as? NSNumber)?.int32Value == pid,
              entry[kCGWindowLayer as String] as? Int == 0,
              let bounds = entry[kCGWindowBounds as String] as? [String: Any],
              let width = bounds["Width"] as? NSNumber,
              let height = bounds["Height"] as? NSNumber else { return false }
        return width.doubleValue >= 850 && height.doubleValue >= 550
    }
}

func launch(_ executable: URL) throws {
    guard !MTLCopyAllDevices().isEmpty, !NSScreen.screens.isEmpty else {
        print("::notice::No Metal device or display on this Mac. The desktop window test was skipped.")
        return
    }
    let profile = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(at: profile, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: profile) }
    let app = Process()
    app.executableURL = executable
    var environment = ProcessInfo.processInfo.environment
    environment["PEREGRINE_HOME"] = profile.resolvingSymlinksInPath().path
    app.environment = environment
    try app.run()
    defer {
        if app.isRunning { app.terminate() }
        app.waitUntilExit()
    }
    let end = Date().addingTimeInterval(35)
    while app.isRunning && Date() < end {
        if hasWindow(app.processIdentifier) {
            Thread.sleep(forTimeInterval: 1.5)
            if app.isRunning && hasWindow(app.processIdentifier) {
                print("Paperwing macOS window verified")
                return
            }
        }
        Thread.sleep(forTimeInterval: 0.25)
    }
    throw NSError(domain: "Paperwing.Window", code: 1,
                  userInfo: [NSLocalizedDescriptionKey: "No stable Paperwing desktop window"])
}

guard CommandLine.arguments.count == 2 else { exit(2) }
try launch(URL(fileURLWithPath: CommandLine.arguments[1]))
