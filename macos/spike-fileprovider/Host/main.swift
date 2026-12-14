// Spike host: registers or removes the File Provider domain, then exits.
// Usage: CloudySpike add | remove | list | evict <name>
import FileProvider
import Foundation

let domain = NSFileProviderDomain(identifier: NSFileProviderDomainIdentifier("spike"), displayName: "Cloudy Spike")
let cmd = CommandLine.arguments.dropFirst().first ?? "add"
let done = DispatchSemaphore(value: 0)

func report(_ what: String) -> (Error?) -> Void {
    { err in print(err.map { "\(what) failed: \($0)" } ?? "\(what) ok"); done.signal() }
}

switch cmd {
case "add": NSFileProviderManager.add(domain, completionHandler: report("add"))
case "remove": NSFileProviderManager.remove(domain, completionHandler: report("remove"))
case "evict":
    let name = CommandLine.arguments.dropFirst(2).first ?? ""
    NSFileProviderManager(for: domain)!.evictItem(identifier: NSFileProviderItemIdentifier(name), completionHandler: report("evict \(name)"))
default:
    NSFileProviderManager.getDomainsWithCompletionHandler { domains, err in
        print(err.map { "list failed: \($0)" } ?? domains.map { "\($0.identifier.rawValue): \($0.displayName)" }.joined(separator: "\n"))
        done.signal()
    }
}
_ = done.wait(timeout: .now() + 30)
