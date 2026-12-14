// Spike: minimal NSFileProviderReplicatedExtension serving a fixed,
// read-only tree. Contents are generated on fetch, so every download is
// visible in the log (subsystem dev.cloudy.spike).
import FileProvider
import OSLog
import UniformTypeIdentifiers

let log = Logger(subsystem: "dev.cloudy.spike", category: "ext")

/// name → size; contents are `size` bytes of the name repeated.
let files: [(String, Int)] = [("hello.txt", 12), ("report.pdf", 2_000_000), ("video.mp4", 20_000_000)]

final class Item: NSObject, NSFileProviderItem {
    let itemIdentifier: NSFileProviderItemIdentifier
    let parentItemIdentifier: NSFileProviderItemIdentifier = .rootContainer
    let filename: String
    let size: Int

    init(_ name: String, _ size: Int) {
        itemIdentifier = name == "" ? .rootContainer : NSFileProviderItemIdentifier(name)
        filename = name == "" ? "Cloudy Spike" : name
        self.size = size
    }

    var isFolder: Bool { itemIdentifier == .rootContainer }
    var contentType: UTType { isFolder ? .folder : (UTType(filenameExtension: (filename as NSString).pathExtension) ?? .data) }
    var documentSize: NSNumber? { isFolder ? nil : NSNumber(value: size) }
    var capabilities: NSFileProviderItemCapabilities { isFolder ? [.allowsReading, .allowsContentEnumerating] : [.allowsReading] }
    // Lazy: download on open, evictable ("Remove Download").
    var contentPolicy: NSFileProviderContentPolicy { .downloadLazily }
    var itemVersion: NSFileProviderItemVersion { NSFileProviderItemVersion(contentVersion: Data("1".utf8), metadataVersion: Data("1".utf8)) }
}

func lookup(_ id: NSFileProviderItemIdentifier) -> Item? {
    if id == .rootContainer { return Item("", 0) }
    return files.first { $0.0 == id.rawValue }.map { Item($0.0, $0.1) }
}

final class Extension: NSObject, NSFileProviderReplicatedExtension {
    let domain: NSFileProviderDomain

    required init(domain: NSFileProviderDomain) {
        self.domain = domain
        super.init()
        log.notice("init domain \(domain.identifier.rawValue, privacy: .public)")
        DispatchQueue.global().async { runProbes() }
    }

    func invalidate() { log.notice("invalidate") }

    func item(for identifier: NSFileProviderItemIdentifier, request: NSFileProviderRequest,
              completionHandler: @escaping (NSFileProviderItem?, Error?) -> Void) -> Progress {
        if let item = lookup(identifier) { completionHandler(item, nil) }
        else { completionHandler(nil, NSError.fileProviderErrorForNonExistentItem(withIdentifier: identifier)) }
        return Progress()
    }

    func fetchContents(for itemIdentifier: NSFileProviderItemIdentifier, version requestedVersion: NSFileProviderItemVersion?,
                       request: NSFileProviderRequest,
                       completionHandler: @escaping (URL?, NSFileProviderItem?, Error?) -> Void) -> Progress {
        log.notice("FETCH \(itemIdentifier.rawValue, privacy: .public)")
        guard let item = lookup(itemIdentifier), !item.isFolder else {
            completionHandler(nil, nil, NSError.fileProviderErrorForNonExistentItem(withIdentifier: itemIdentifier))
            return Progress()
        }
        do {
            let dir = try NSFileProviderManager(for: domain)!.temporaryDirectoryURL()
            let url = dir.appendingPathComponent(UUID().uuidString)
            let unit = Data(item.filename.utf8)
            var data = Data(capacity: item.size)
            while data.count < item.size { data.append(unit) }
            try data.prefix(item.size).write(to: url)
            completionHandler(url, item, nil)
        } catch {
            log.error("fetch failed: \(error.localizedDescription, privacy: .public)")
            completionHandler(nil, nil, error)
        }
        return Progress()
    }

    func createItem(basedOn itemTemplate: NSFileProviderItem, fields: NSFileProviderItemFields, contents url: URL?,
                    options: NSFileProviderCreateItemOptions, request: NSFileProviderRequest,
                    completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void) -> Progress {
        completionHandler(nil, [], false, NSError(domain: NSCocoaErrorDomain, code: NSFeatureUnsupportedError))
        return Progress()
    }

    func modifyItem(_ item: NSFileProviderItem, baseVersion version: NSFileProviderItemVersion,
                    changedFields: NSFileProviderItemFields, contents newContents: URL?,
                    options: NSFileProviderModifyItemOptions, request: NSFileProviderRequest,
                    completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void) -> Progress {
        completionHandler(nil, [], false, NSError(domain: NSCocoaErrorDomain, code: NSFeatureUnsupportedError))
        return Progress()
    }

    func deleteItem(identifier: NSFileProviderItemIdentifier, baseVersion version: NSFileProviderItemVersion,
                    options: NSFileProviderDeleteItemOptions, request: NSFileProviderRequest,
                    completionHandler: @escaping (Error?) -> Void) -> Progress {
        completionHandler(NSError(domain: NSCocoaErrorDomain, code: NSFeatureUnsupportedError))
        return Progress()
    }

    func enumerator(for containerItemIdentifier: NSFileProviderItemIdentifier,
                    request: NSFileProviderRequest) throws -> NSFileProviderEnumerator {
        log.notice("enumerate \(containerItemIdentifier.rawValue, privacy: .public)")
        return Enumerator(container: containerItemIdentifier)
    }
}

final class Enumerator: NSObject, NSFileProviderEnumerator {
    let container: NSFileProviderItemIdentifier
    init(container: NSFileProviderItemIdentifier) { self.container = container }
    func invalidate() {}

    func enumerateItems(for observer: NSFileProviderEnumerationObserver, startingAt page: NSFileProviderPage) {
        if container == .rootContainer { observer.didEnumerate(files.map { Item($0.0, $0.1) }) }
        observer.finishEnumerating(upTo: nil)
    }

    func enumerateChanges(for observer: NSFileProviderChangeObserver, from anchor: NSFileProviderSyncAnchor) {
        observer.finishEnumeratingChanges(upTo: anchor, moreComing: false)
    }

    func currentSyncAnchor(completionHandler: @escaping (NSFileProviderSyncAnchor?) -> Void) {
        completionHandler(NSFileProviderSyncAnchor(Data("1".utf8)))
    }
}
