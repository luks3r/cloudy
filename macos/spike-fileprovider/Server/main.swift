// IPC spike server: stands in for `cloudy serve` (unsandboxed, ad-hoc
// signed like the Nix-built binary). Answers "ping" with "pong <transport>"
// on every transport the extension might use. Logs to stderr.
import Foundation
import Darwin

let team = "LDQ9387CZ9"
let home = FileManager.default.homeDirectoryForCurrentUser.path
let statePath = "\(home)/.local/state/cloudy-spike/serve.sock"
let groupDir = "\(home)/Library/Group Containers/\(team).dev.cloudy.spike"
let groupPath = "\(groupDir)/serve.sock"
let tcpPort: UInt16 = 47811
let machName = "dev.cloudy.spike.xpc"

func say(_ s: String) { FileHandle.standardError.write(Data("server: \(s)\n".utf8)) }

func serve(fd: Int32, name: String) {
    Thread.detachNewThread {
        while true {
            let c = accept(fd, nil, nil)
            if c < 0 { continue }
            var buf = [UInt8](repeating: 0, count: 64)
            _ = read(c, &buf, 64)
            let reply = "pong \(name)\n"
            _ = reply.withCString { write(c, $0, strlen($0)) }
            close(c)
            say("answered \(name)")
        }
    }
}

func unixListener(_ path: String, name: String) {
    let dir = (path as NSString).deletingLastPathComponent
    do { try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true) }
    catch { say("\(name): mkdir \(dir): \(error.localizedDescription)"); return }
    unlink(path)
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    var addr = sockaddr_un(); addr.sun_family = sa_family_t(AF_UNIX)
    let ok = withUnsafeMutableBytes(of: &addr.sun_path) { raw -> Bool in
        let b = Array(path.utf8); guard b.count < raw.count else { return false }
        raw.copyBytes(from: b); raw[b.count] = 0; return true
    }
    guard ok else { say("\(name): path too long"); return }
    let r = withUnsafePointer(to: &addr) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) } }
    guard r == 0, listen(fd, 8) == 0 else { say("\(name): bind \(path): \(String(cString: strerror(errno)))"); return }
    say("\(name): listening on \(path)")
    serve(fd: fd, name: name)
}

func tcpListener() {
    let fd = socket(AF_INET, SOCK_STREAM, 0)
    var yes: Int32 = 1; setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, 4)
    var addr = sockaddr_in(); addr.sin_family = sa_family_t(AF_INET); addr.sin_port = tcpPort.bigEndian
    addr.sin_addr.s_addr = inet_addr("127.0.0.1")
    let r = withUnsafePointer(to: &addr) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) } }
    guard r == 0, listen(fd, 8) == 0 else { say("tcp: bind: \(String(cString: strerror(errno)))"); return }
    say("tcp: listening on 127.0.0.1:\(tcpPort)")
    serve(fd: fd, name: "tcp")
}

var listener: xpc_connection_t?  // must outlive machListener(): ARC would cancel it

func machListener() {
    // C XPC API, the same one Rust would call through FFI.
    let l = xpc_connection_create_mach_service(machName, nil, UInt64(XPC_CONNECTION_MACH_SERVICE_LISTENER))
    xpc_connection_set_event_handler(l) { peer in
        say("xpc listener event: \(String(cString: xpc_copy_description(peer)).prefix(120))")
        guard xpc_get_type(peer) == XPC_TYPE_CONNECTION else { return }
        xpc_connection_set_event_handler(peer) { msg in
            say("xpc peer event: \(String(cString: xpc_copy_description(msg)).prefix(120))")
            guard xpc_get_type(msg) == XPC_TYPE_DICTIONARY, let reply = xpc_dictionary_create_reply(msg) else { return }
            // fetch: write content into the file descriptor the sandboxed
            // client opened in its own container.
            let fd = xpc_dictionary_dup_fd(msg, "fd")
            if fd >= 0 {
                let text = "content written by the unsandboxed server\n"
                let n = text.withCString { write(fd, $0, strlen($0)) }
                close(fd)
                xpc_dictionary_set_string(reply, "reply", "wrote \(n) bytes via fd")
            } else {
                xpc_dictionary_set_string(reply, "reply", "pong xpc")
            }
            xpc_connection_send_message(peer, reply)
            say("answered xpc")
        }
        xpc_connection_resume(peer)
    }
    xpc_connection_resume(l)
    listener = l
    say("xpc: listener on \(machName) (works only when launchd vends it)")
}

unixListener(statePath, name: "unix-state")
unixListener(groupPath, name: "unix-group")
tcpListener()
machListener()
dispatchMain()
