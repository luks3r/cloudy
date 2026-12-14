// IPC spike: from inside the sandbox, try every transport to the server.
import Foundation
import Darwin

func probeUnix(_ path: String) -> String {
    let fd = socket(AF_UNIX, SOCK_STREAM, 0); defer { close(fd) }
    var tv = timeval(tv_sec: 2, tv_usec: 0); setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
    var addr = sockaddr_un(); addr.sun_family = sa_family_t(AF_UNIX)
    withUnsafeMutableBytes(of: &addr.sun_path) { raw in let b = Array(path.utf8); raw.copyBytes(from: b.prefix(raw.count - 1)); raw[min(b.count, raw.count - 1)] = 0 }
    let r = withUnsafePointer(to: &addr) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) } }
    if r != 0 { return "connect: \(String(cString: strerror(errno)))" }
    return exchange(fd)
}

func probeTCP(_ port: UInt16) -> String {
    let fd = socket(AF_INET, SOCK_STREAM, 0); defer { close(fd) }
    var tv = timeval(tv_sec: 2, tv_usec: 0); setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
    var addr = sockaddr_in(); addr.sin_family = sa_family_t(AF_INET); addr.sin_port = port.bigEndian; addr.sin_addr.s_addr = inet_addr("127.0.0.1")
    let r = withUnsafePointer(to: &addr) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) } }
    if r != 0 { return "connect: \(String(cString: strerror(errno)))" }
    return exchange(fd)
}

func exchange(_ fd: Int32) -> String {
    _ = "ping\n".withCString { write(fd, $0, 5) }
    var buf = [UInt8](repeating: 0, count: 64)
    let n = read(fd, &buf, 64)
    return n > 0 ? String(decoding: buf.prefix(n), as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines) : "read: \(String(cString: strerror(errno)))"
}

func probeXPC(_ name: String) -> String {
    let c = xpc_connection_create_mach_service(name, nil, 0)
    xpc_connection_set_event_handler(c) { _ in }
    xpc_connection_resume(c)
    let msg = xpc_dictionary_create(nil, nil, 0)
    xpc_dictionary_set_string(msg, "op", "ping")
    let reply = xpc_connection_send_message_with_reply_sync(c, msg)
    xpc_connection_cancel(c)
    if xpc_get_type(reply) == XPC_TYPE_DICTIONARY, let s = xpc_dictionary_get_string(reply, "reply") { return String(cString: s) }
    return "error: \(String(cString: xpc_copy_description(reply)))"
}

/// Server writes into a temp file the extension opened in its container.
func probeXPCFd(_ name: String) -> String {
    let url = FileManager.default.temporaryDirectory.appendingPathComponent("fd-probe")
    FileManager.default.createFile(atPath: url.path, contents: nil)
    guard let h = try? FileHandle(forWritingTo: url) else { return "open failed" }
    let c = xpc_connection_create_mach_service(name, nil, 0)
    xpc_connection_set_event_handler(c) { _ in }
    xpc_connection_resume(c)
    let msg = xpc_dictionary_create(nil, nil, 0)
    xpc_dictionary_set_fd(msg, "fd", h.fileDescriptor)
    try? h.close()
    let reply = xpc_connection_send_message_with_reply_sync(c, msg)
    xpc_connection_cancel(c)
    let said = xpc_get_type(reply) == XPC_TYPE_DICTIONARY ? xpc_dictionary_get_string(reply, "reply").map { String(cString: $0) } ?? "?" : "error"
    let got = (try? String(contentsOf: url, encoding: .utf8))?.trimmingCharacters(in: .whitespacesAndNewlines) ?? "unreadable"
    return "\(said); file now: \(got)"
}

func runProbes() {
    let home = getpwuid(getuid()).map { String(cString: $0.pointee.pw_dir) } ?? ""  // real home, not the container
    let group = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: "LDQ9387CZ9.dev.cloudy.spike")
    log.notice("PROBE group container: \(group?.path ?? "nil", privacy: .public)")
    log.notice("PROBE unix-state: \(probeUnix("\(home)/.local/state/cloudy-spike/serve.sock"), privacy: .public)")
    log.notice("PROBE unix-group: \(group.map { probeUnix($0.appendingPathComponent("serve.sock").path) } ?? "no container", privacy: .public)")
    log.notice("PROBE tcp: \(probeTCP(47811), privacy: .public)")
    log.notice("PROBE xpc: start")
    log.notice("PROBE xpc: \(probeXPC("dev.cloudy.spike.xpc"), privacy: .public)")
    log.notice("PROBE xpc-fd: \(probeXPCFd("dev.cloudy.spike.xpc"), privacy: .public)")
}
