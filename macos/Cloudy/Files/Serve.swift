// Client for `cloudy serve` over XPC (ADR-0019, ADR-0020): one connection
// per request; replies carry `json`, or `error` + `kind`.
import FileProvider
import Foundation

struct Node: Decodable {
    let id: String
    let parent: String
    let name: String
    let folder: Bool
    let size: Int64
    let modified: Int64
    let created: Int64?
    let version: String
    /// On its way up (ADR-0021); absent = false.
    let uploading: Bool?
}

struct Listing: Decodable {
    let anchor: String
    let items: [Node]
}

struct Anchor: Decodable {
    let anchor: String
}

enum ServeError: Error {
    case notFound
    case failed(String)
    case unreachable(String)

    func nsError(_ id: NSFileProviderItemIdentifier) -> NSError {
        switch self {
        case .notFound: return NSError.fileProviderErrorForNonExistentItem(withIdentifier: id)
        case .failed(let m), .unreachable(let m):
            return NSError(domain: NSFileProviderErrorDomain, code: NSFileProviderError.serverUnreachable.rawValue,
                           userInfo: [NSLocalizedDescriptionKey: m])
        }
    }
}

enum Serve {
    static let service = "dev.cloudy.serve"

    /// `fd` is duplicated into the message; the caller keeps and closes its own.
    static func call<T: Decodable>(_ op: String, _ id: String, fd: Int32? = nil, as: T.Type,
                                   _ done: @escaping (Result<T, ServeError>) -> Void) {
        send(op, id, fd: fd, retry: fd == nil) { r in
            done(r.flatMap { data in
                do { return .success(try JSONDecoder().decode(T.self, from: data)) }
                catch { return .failure(.failed("bad reply to \(op): \(error)")) }
            })
        }
    }

    private static func send(_ op: String, _ id: String, fd: Int32?, retry: Bool,
                             _ done: @escaping (Result<Data, ServeError>) -> Void) {
        let c = xpc_connection_create_mach_service(service, nil, 0)
        xpc_connection_set_event_handler(c) { _ in }
        xpc_connection_resume(c)
        let msg = xpc_dictionary_create(nil, nil, 0)
        xpc_dictionary_set_string(msg, "op", op)
        xpc_dictionary_set_string(msg, "id", id)
        if let fd { xpc_dictionary_set_fd(msg, "fd", fd) }
        xpc_connection_send_message_with_reply(c, msg, DispatchQueue.global()) { reply in
            defer { xpc_connection_cancel(c) }
            if xpc_get_type(reply) == XPC_TYPE_ERROR {
                // Interrupted: cloudy serve exited while idle. Requests that
                // write into an fd are not repeated (half-written file).
                if reply === XPC_ERROR_CONNECTION_INTERRUPTED && retry {
                    send(op, id, fd: fd, retry: false, done)
                } else {
                    done(.failure(.unreachable("cloudy serve not reachable (launchd agent dev.cloudy.serve loaded?)")))
                }
                return
            }
            let str = { (k: String) in xpc_dictionary_get_string(reply, k).map { String(cString: $0) } }
            if let json = str("json") {
                done(.success(Data(json.utf8)))
            } else if str("kind") == "not_found" {
                done(.failure(.notFound))
            } else {
                done(.failure(.failed(str("error") ?? "cloudy serve failed")))
            }
        }
    }
}
