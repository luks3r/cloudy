// Read-only File Provider domain over the cloudy archive (ADR-0018,
// ADR-0020). Every answer comes from `cloudy serve`; an item's identifier
// is its archive path, the root is "".
import FileProvider
import OSLog
import UniformTypeIdentifiers

let log = Logger(subsystem: "dev.cloudy.app", category: "files")

func identifier(_ path: String) -> NSFileProviderItemIdentifier {
    path.isEmpty ? .rootContainer : NSFileProviderItemIdentifier(path)
}

/// Archive path of an item; nil for the system's own containers.
func archivePath(_ id: NSFileProviderItemIdentifier) -> String? {
    switch id {
    case .rootContainer: return ""
    case .trashContainer, .workingSet: return nil
    default: return id.rawValue
    }
}

final class Item: NSObject, NSFileProviderItem {
    let node: Node
    init(_ node: Node) { self.node = node }

    var itemIdentifier: NSFileProviderItemIdentifier { identifier(node.id) }
    var parentItemIdentifier: NSFileProviderItemIdentifier { identifier(node.parent) }
    var filename: String { node.id.isEmpty ? "Archive" : node.name }
    var contentType: UTType {
        node.folder ? .folder : (UTType(filenameExtension: (node.name as NSString).pathExtension) ?? .data)
    }
    var documentSize: NSNumber? { node.folder ? nil : NSNumber(value: node.size) }
    // The file's own times, as recorded at archive time (ADR-0022).
    var creationDate: Date? { Date(timeIntervalSince1970: TimeInterval(node.created ?? node.modified)) }
    var contentModificationDate: Date? { Date(timeIntervalSince1970: TimeInterval(node.modified)) }
    var capabilities: NSFileProviderItemCapabilities {
        if isUploading { return [] }  // nothing to read until it is archived
        return node.folder ? [.allowsReading, .allowsContentEnumerating] : [.allowsReading]
    }
    // Upload badge while `archive run` uploads it (ADR-0021).
    var isUploading: Bool { node.uploading ?? false }
    var isUploaded: Bool { !isUploading }
    // Download on open; "Remove Download" frees the space again.
    var contentPolicy: NSFileProviderContentPolicy { .downloadLazily }
    var itemVersion: NSFileProviderItemVersion {
        let content = node.folder ? "folder" : node.version
        return NSFileProviderItemVersion(contentVersion: Data(content.utf8),
                                         metadataVersion: Data("\(content) \(node.size) \(node.modified)".utf8))
    }
}

let unsupported = NSError(domain: NSCocoaErrorDomain, code: NSFeatureUnsupportedError)

final class Extension: NSObject, NSFileProviderReplicatedExtension {
    let domain: NSFileProviderDomain

    required init(domain: NSFileProviderDomain) {
        self.domain = domain
        super.init()
    }

    func invalidate() {}

    func item(for identifier: NSFileProviderItemIdentifier, request: NSFileProviderRequest,
              completionHandler: @escaping (NSFileProviderItem?, Error?) -> Void) -> Progress {
        guard let path = archivePath(identifier) else {
            completionHandler(nil, NSError.fileProviderErrorForNonExistentItem(withIdentifier: identifier))
            return Progress()
        }
        Serve.call("item", path, as: Node.self) { r in
            switch r {
            case .success(let n): completionHandler(Item(n), nil)
            case .failure(let e): completionHandler(nil, e.nsError(identifier))
            }
        }
        return Progress()
    }

    func fetchContents(for itemIdentifier: NSFileProviderItemIdentifier, version requestedVersion: NSFileProviderItemVersion?,
                       request: NSFileProviderRequest,
                       completionHandler: @escaping (URL?, NSFileProviderItem?, Error?) -> Void) -> Progress {
        guard let path = archivePath(itemIdentifier) else {
            completionHandler(nil, nil, NSError.fileProviderErrorForNonExistentItem(withIdentifier: itemIdentifier))
            return Progress()
        }
        let url: URL
        let handle: FileHandle
        do {
            url = try NSFileProviderManager(for: domain)!.temporaryDirectoryURL().appendingPathComponent(UUID().uuidString)
            FileManager.default.createFile(atPath: url.path, contents: nil)
            handle = try FileHandle(forWritingTo: url)
        } catch {
            completionHandler(nil, nil, error)
            return Progress()
        }
        log.notice("fetch \(path, privacy: .public)")
        // Apps opening the file watch this progress: it must finish, or they
        // wait forever (Preview spins although the bytes are there).
        let progress = Progress(totalUnitCount: 1)
        Serve.call("fetch", path, fd: handle.fileDescriptor, as: Node.self) { r in
            try? handle.close()
            progress.completedUnitCount = 1
            switch r {
            case .success(let n): completionHandler(url, Item(n), nil)
            case .failure(let e):
                try? FileManager.default.removeItem(at: url)
                log.error("fetch \(path, privacy: .public) failed: \(String(describing: e), privacy: .public)")
                completionHandler(nil, nil, e.nsError(itemIdentifier))
            }
        }
        return progress
    }

    // Read-only in phase 1: items do not offer writing, renaming or deleting.
    func createItem(basedOn itemTemplate: NSFileProviderItem, fields: NSFileProviderItemFields, contents url: URL?,
                    options: NSFileProviderCreateItemOptions, request: NSFileProviderRequest,
                    completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void) -> Progress {
        completionHandler(nil, [], false, unsupported)
        return Progress()
    }

    func modifyItem(_ item: NSFileProviderItem, baseVersion version: NSFileProviderItemVersion,
                    changedFields: NSFileProviderItemFields, contents newContents: URL?,
                    options: NSFileProviderModifyItemOptions, request: NSFileProviderRequest,
                    completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void) -> Progress {
        completionHandler(nil, [], false, unsupported)
        return Progress()
    }

    func deleteItem(identifier: NSFileProviderItemIdentifier, baseVersion version: NSFileProviderItemVersion,
                    options: NSFileProviderDeleteItemOptions, request: NSFileProviderRequest,
                    completionHandler: @escaping (Error?) -> Void) -> Progress {
        completionHandler(unsupported)
        return Progress()
    }

    func enumerator(for containerItemIdentifier: NSFileProviderItemIdentifier,
                    request: NSFileProviderRequest) throws -> NSFileProviderEnumerator {
        switch containerItemIdentifier {
        case .workingSet: return Enumerator(.workingSet)
        case .trashContainer: return Enumerator(.trash)
        default: return Enumerator(.folder(archivePath(containerItemIdentifier) ?? ""))
        }
    }
}

/// What an enumerator lists. The working set is every item the manifest
/// knows; with a replicated extension it is the only container the system
/// asks for changes (signals to other containers are ignored).
enum Listed {
    case folder(String)
    case workingSet
    case trash
}

/// Changes are not itemized: a new anchor makes the system enumerate again.
final class Enumerator: NSObject, NSFileProviderEnumerator {
    let listed: Listed
    init(_ listed: Listed) { self.listed = listed }
    func invalidate() {}

    func enumerateItems(for observer: NSFileProviderEnumerationObserver, startingAt page: NSFileProviderPage) {
        let (op, path): (String, String)
        switch listed {
        case .trash: observer.finishEnumerating(upTo: nil); return
        case .workingSet: (op, path) = ("all", "")
        case .folder(let p): (op, path) = ("list", p)
        }
        Serve.call(op, path, as: Listing.self) { r in
            switch r {
            case .success(let l):
                observer.didEnumerate(l.items.map(Item.init))
                observer.finishEnumerating(upTo: nil)
            case .failure(let e): observer.finishEnumeratingWithError(e.nsError(identifier(path)))
            }
        }
    }

    func enumerateChanges(for observer: NSFileProviderChangeObserver, from anchor: NSFileProviderSyncAnchor) {
        Serve.call("anchor", "", as: Anchor.self) { r in
            switch r {
            case .success(let now) where Data(now.anchor.utf8) == anchor.rawValue:
                observer.finishEnumeratingChanges(upTo: anchor, moreComing: false)
            case .success:
                observer.finishEnumeratingWithError(NSError(domain: NSFileProviderErrorDomain,
                                                            code: NSFileProviderError.syncAnchorExpired.rawValue))
            case .failure(let e): observer.finishEnumeratingWithError(e.nsError(.workingSet))
            }
        }
    }

    func currentSyncAnchor(completionHandler: @escaping (NSFileProviderSyncAnchor?) -> Void) {
        Serve.call("anchor", "", as: Anchor.self) { r in
            completionHandler((try? r.get()).map { NSFileProviderSyncAnchor(Data($0.anchor.utf8)) })
        }
    }
}
