// Finder → Services → "Bring Back from Cloudy" (ADR-0024): runs
// `cloudy archive bring-back` on the selected links. LaunchServices starts
// the app for it, so macOS asks once for Downloads access for Cloudy.
import AppKit

final class Services: NSObject {
    private var running = 0

    /// Serve the menu item until idle; never returns.
    static func run() -> Never {
        let app = NSApplication.shared
        let services = Services()
        app.setActivationPolicy(.accessory)
        app.servicesProvider = services
        services.quitWhenIdle()
        app.run()
        exit(0)
    }

    @objc func bringBack(_ pboard: NSPasteboard, userData: String?, error: AutoreleasingUnsafeMutablePointer<NSString?>) {
        let urls = pboard.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL] ?? []
        guard !urls.isEmpty else { return }
        running += 1
        DispatchQueue.global().async {
            let (status, text) = Services.cloudy(["archive", "bring-back"] + urls.map(\.path))
            DispatchQueue.main.async { self.finished(status, text) }
        }
    }

    private func finished(_ status: Int32, _ text: String) {
        running -= 1
        if status != 0 {
            let alert = NSAlert()
            alert.messageText = "Could not bring back from Cloudy"
            alert.informativeText = text.trimmingCharacters(in: .whitespacesAndNewlines)
            NSApp.activate(ignoringOtherApps: true)
            alert.runModal()
        }
        quitWhenIdle()
    }

    /// Quit once no request has come for a while (Finder may send more).
    private func quitWhenIdle() {
        DispatchQueue.main.asyncAfter(deadline: .now() + 20) {
            if self.running == 0 { NSApp.terminate(nil) }
        }
    }

    /// Run cloudy through the login shell, so it finds cloudy and what
    /// cloudy runs (rclone) wherever they are installed; exit status and
    /// stderr. Paths go as separate arguments, never into the script.
    static func cloudy(_ args: [String]) -> (Int32, String) {
        let shell = getpwuid(getuid()).map { String(cString: $0.pointee.pw_shell) } ?? "/bin/zsh"
        let script = "command -v cloudy >/dev/null || exit 127; exec cloudy \"$@\""
        let (status, _, err) = output(shell, ["-l", "-c", script, "cloudy"] + args)
        return status == 127 ? (127, "cloudy not found on the PATH of \(shell) -l") : (status, err)
    }

    private static func output(_ exe: String, _ args: [String]) -> (Int32, String, String) {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: exe)
        p.arguments = args
        let out = Pipe(), err = Pipe()
        (p.standardOutput, p.standardError, p.standardInput) = (out, err, FileHandle.nullDevice)
        do { try p.run() } catch { return (126, "", "\(exe): \(error)") }
        // Read both pipes at once, so a full one cannot stall the child.
        let group = DispatchGroup()
        var errData = Data()
        DispatchQueue.global().async(group: group) { errData = err.fileHandleForReading.readDataToEndOfFile() }
        let outText = String(decoding: out.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
        group.wait()
        p.waitUntilExit()
        let errText = String(decoding: errData, as: UTF8.self)
        return (p.terminationStatus, outText, errText)
    }
}
