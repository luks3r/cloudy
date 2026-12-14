// Cloudy host app: registers the Archive domain, then exits.
// Usage: Cloudy add | remove | list | evict <archive path> | signal [--wait]
// Without arguments (LaunchServices starts it): Finder services, see
// Services.swift.
import FileProvider
import Foundation

let domain = NSFileProviderDomain(identifier: NSFileProviderDomainIdentifier("archive"), displayName: "Archive")
let args = CommandLine.arguments.dropFirst()
let done = DispatchSemaphore(value: 0)

func report(_ what: String) -> (Error?) -> Void {
    { err in
        if let err { FileHandle.standardError.write(Data("\(what) failed: \(err)\n".utf8)); exit(1) }
        print("\(what) ok"); done.signal()
    }
}

// LaunchServices adds `-psn_…` on older systems.
if args.first.map({ $0.hasPrefix("-psn") }) ?? true { Services.run() }

switch args.first ?? "" {
case "add": NSFileProviderManager.add(domain, completionHandler: report("add"))
case "remove": NSFileProviderManager.remove(domain, completionHandler: report("remove"))
case "evict":
    let path = args.dropFirst().first ?? ""
    NSFileProviderManager(for: domain)!.evictItem(identifier: NSFileProviderItemIdentifier(path), completionHandler: report("evict \(path)"))
case "signal":
    // Re-read the tree now (e.g. after `cloudy archive run`). Replicated
    // extensions are only asked for changes through the working set.
    // `--wait`: return once Finder has caught up (ADR-0023).
    let manager = NSFileProviderManager(for: domain)!
    let wait = args.dropFirst().first == "--wait"
    manager.signalEnumerator(for: .workingSet) { err in
        if let err { report("signal")(err); return }
        if wait { manager.waitForStabilization(completionHandler: report("signal")) } else { report("signal")(nil) }
    }
case "list":
    NSFileProviderManager.getDomainsWithCompletionHandler { domains, err in
        if let err { FileHandle.standardError.write(Data("list failed: \(err)\n".utf8)); exit(1) }
        print(domains.map { "\($0.identifier.rawValue): \($0.displayName)" }.joined(separator: "\n"))
        done.signal()
    }
default:
    FileHandle.standardError.write(Data("usage: Cloudy add | remove | list | evict <archive path> | signal [--wait]\n".utf8))
    exit(2)
}
_ = done.wait(timeout: .now() + 30)
