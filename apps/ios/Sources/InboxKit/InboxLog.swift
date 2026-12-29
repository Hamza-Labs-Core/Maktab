import CryptoKit
import Foundation

/// What happened in the inbox, in numbers and fixed words, sealed before it is written. The
/// extension may not keep more than 64 KiB. Without a key or without room nothing is written,
/// and never to the console instead.
public struct InboxLog: Sendable {
    public enum Event: String, Sendable {
        case copy = "inbox.copy"
        case publish = "inbox.publish"
        case claim = "inbox.claim"
    }

    static let limit = 64 * 1024
    let file: URL
    private let key: SymmetricKey

    init(file: URL, key: SymmetricKey) {
        self.file = file
        self.key = HKDF<SHA256>.deriveKey(inputKeyMaterial: key, info: Data("maktab.inbox.v1.log".utf8), outputByteCount: 32)
    }

    func write(_ event: Event, outcome: String, count: UInt64) {
        let line = "{\"event\":\"\(event.rawValue)\",\"outcome\":\"\(outcome)\",\"count\":\(count)}"
        guard let box = try? AES.GCM.seal(Data(line.utf8), using: key), let sealed = box.combined,
              let length = UInt16(exactly: sealed.count)
        else { return }
        var record = Data()
        withUnsafeBytes(of: length.bigEndian) { record.append(contentsOf: $0) }
        record.append(sealed)
        guard let handle = (try? FileHandle(forWritingTo: file)) ?? (try? Inbox.create(file)) else { return }
        defer { try? handle.close() }
        guard let end = try? handle.seekToEnd() else { return }
        if Int(end) + record.count > Self.limit {
            // The newest entries are the useful ones, so it starts again.
            try? handle.truncate(atOffset: 0)
        }
        try? handle.write(contentsOf: record)
    }

    func read() -> [String] {
        guard var rest = try? Data(contentsOf: file) else { return [] }
        var lines: [String] = []
        while rest.count > 2 {
            let length = rest.prefix(2).reduce(0) { $0 << 8 | Int($1) }
            let sealed = Data(rest.dropFirst(2).prefix(length))
            guard sealed.count == length, let box = try? AES.GCM.SealedBox(combined: sealed),
                  let plain = try? AES.GCM.open(box, using: key)
            else { break }
            lines.append(String(decoding: plain, as: UTF8.self))
            rest = rest.dropFirst(2 + length)
        }
        return lines
    }
}
