import CryptoKit
import Foundation

/// The folder in which the Share Extension leaves files for the app. Everything in it is
/// sealed. A file is there completely or not at all, whenever one of the two is ended.
///
///     <id>.part      being written
///     <id>.sealed    all bytes, not announced yet
///     <id>.ready     the sealed manifest, which announces it
public struct Inbox: Sendable {
    public static let appGroup = "group.dev.hamzalabs.maktab"
    /// More than this in one go is refused before a byte is copied.
    public static let maxItems = 10
    static let maxWaitingBytes: UInt64 = 1024 * 1024 * 1024

    public let folder: URL
    private let key: SymmetricKey
    private let log: InboxLog

    public init(folder: URL, key: SymmetricKey) throws(InboxError) {
        self.folder = folder
        self.key = key
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            var values = URLResourceValues()
            values.isExcludedFromBackup = true
            var own = folder
            try own.setResourceValues(values)
        } catch {
            throw .storage
        }
        log = InboxLog(file: folder.appendingPathComponent("log"), key: key)
    }

    /// The inbox that the app and its extension share. Only the app makes the key.
    public static func shared(createKey: Bool) throws(InboxError) -> Inbox {
        guard let group = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: appGroup)
        else { throw .unavailable }
        guard let secret = SharedSecret.inbox.load(create: createKey) else { throw .noKey }
        return try Inbox(folder: group.appendingPathComponent("inbox"), key: SymmetricKey(data: secret))
    }

    public var diagnostics: [String] { log.read() }

    // MARK: Extension

    /// Copy and seal one file, 64 KiB at a time. It is not announced before `publish`.
    public func take(from source: URL, stop: () -> Bool = { false }) throws(InboxError) -> ShareManifest {
        let id = ShareManifest.newID()
        let part = file(id, "part")
        do {
            let manifest = try copy(from: source, to: part, id: id, stop: stop)
            try FileManager.default.moveItem(at: part, to: file(id, "sealed"))
            log.write(.copy, outcome: "done", count: UInt64(manifest.chunks))
            return manifest
        } catch {
            try? FileManager.default.removeItem(at: part)
            let reason = error as? InboxError ?? .storage
            log.write(.copy, outcome: reason.rawValue, count: 0)
            throw reason
        }
    }

    private func copy(from source: URL, to part: URL, id: String, stop: () -> Bool) throws -> ShareManifest {
        let input = try FileHandle(forReadingFrom: source)
        defer { try? input.close() }
        let output = try Self.create(part)
        defer { try? output.close() }
        let seal = Seal(inbox: key, id: id, purpose: "part")
        // The real bytes are counted. What the other app says about the size is not asked for.
        let room = min(ShareManifest.maxItemBytes, Self.maxWaitingBytes - min(Self.maxWaitingBytes, waitingBytes()))
        var hash = SHA256()
        var total: UInt64 = 0
        var place: UInt32 = 0
        var found: ShareItemKind?
        while true {
            if stop() { throw InboxError.cancelled }
            let more = try autoreleasepool { () throws -> Bool in
                guard let chunk = try Self.read(input), !chunk.isEmpty else { return false }
                total += UInt64(chunk.count)
                guard total <= room else { throw InboxError.tooLarge }
                if found == nil { found = ShareItemKind(firstBytes: chunk) }
                hash.update(data: chunk)
                try output.write(contentsOf: seal.close(chunk, at: place))
                place += 1
                return true
            }
            if !more { break }
        }
        guard let kind = found else { throw InboxError.unavailable }
        try output.synchronize()
        return ShareManifest(
            id: id,
            kind: kind,
            plainBytes: total,
            sha256: Self.hex(hash.finalize()),
            createdUnix: UInt64(Date.now.timeIntervalSince1970)
        )
    }

    /// Announce items whose bytes are all here. Each one appears at once.
    public func publish(_ items: [ShareManifest]) throws(InboxError) {
        do {
            for item in items {
                let part = file(item.id, "manifest")
                let output = try Self.create(part)
                try output.write(contentsOf: Seal(inbox: key, id: item.id, purpose: "manifest").close(JSONEncoder().encode(item), at: 0))
                try output.synchronize()
                try output.close()
                try FileManager.default.moveItem(at: part, to: file(item.id, "ready"))
            }
            log.write(.publish, outcome: "done", count: UInt64(items.count))
        } catch {
            log.write(.publish, outcome: "storage", count: 0)
            throw .storage
        }
    }

    /// Forget an item, announced or not.
    public func remove(_ item: ShareManifest) {
        guard ShareManifest.isID(item.id) else { return }
        // The announcement goes first, so a crash in between leaves bytes that `sweep` finds.
        for end in ["ready", "manifest", "sealed", "part"] {
            try? FileManager.default.removeItem(at: file(item.id, end))
        }
    }

    // MARK: App

    /// The announced items, the newest first. The same file shared twice is there once.
    public func waiting() -> [ShareManifest] {
        var seen = Set<String>()
        return names(ending: "ready").compactMap(manifest).sorted { $0.createdUnix > $1.createdUnix }.filter { item in
            if seen.insert(item.sha256).inserted { return true }
            remove(item)
            return false
        }
    }

    private func manifest(_ id: String) -> ShareManifest? {
        do {
            let sealed = try Data(contentsOf: file(id, "ready"))
            let plain = try Seal(inbox: key, id: id, purpose: "manifest").open(sealed, at: 0)
            let item = try JSONDecoder().decode(ShareManifest.self, from: plain)
            try item.validate()
            guard item.id == id else { throw InboxError.damaged }
            return item
        } catch {
            log.write(.claim, outcome: "damaged", count: 0)
            for end in ["ready", "sealed"] { try? FileManager.default.removeItem(at: file(id, end)) }
            return nil
        }
    }

    /// Write the plain bytes of `item` to `target`, which appears only when all of them are
    /// there and are the ones that were shared. The item stays until `remove`.
    public func open(_ item: ShareManifest, to target: URL) throws(InboxError) {
        let part = target.appendingPathExtension("part")
        do {
            try item.validate()
            try write(item, to: part)
            try FileManager.default.moveItem(at: part, to: target)
            log.write(.claim, outcome: "done", count: UInt64(item.chunks))
        } catch {
            try? FileManager.default.removeItem(at: part)
            let reason = error as? InboxError ?? .storage
            log.write(.claim, outcome: reason.rawValue, count: 0)
            throw reason
        }
    }

    private func write(_ item: ShareManifest, to part: URL) throws {
        let input = try FileHandle(forReadingFrom: file(item.id, "sealed"))
        defer { try? input.close() }
        let output = try Self.create(part)
        defer { try? output.close() }
        let seal = Seal(inbox: key, id: item.id, purpose: "part")
        var hash = SHA256()
        var total: UInt64 = 0
        for place in 0..<item.chunks {
            try autoreleasepool {
                guard let sealed = try input.read(upToCount: ShareManifest.chunkBytes + Seal.overhead) else {
                    throw InboxError.damaged
                }
                let plain = try seal.open(sealed, at: place)
                total += UInt64(plain.count)
                hash.update(data: plain)
                try output.write(contentsOf: plain)
            }
        }
        guard total == item.plainBytes, Self.hex(hash.finalize()) == item.sha256 else { throw InboxError.damaged }
        try output.synchronize()
    }

    /// Remove what was never announced. Only old files, because an extension may be writing.
    public func sweep(olderThan age: TimeInterval = 3600) {
        let announced = Set(names(ending: "ready"))
        let files = (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: [.contentModificationDateKey])) ?? []
        for file in files {
            let id = file.deletingPathExtension().lastPathComponent
            guard ShareManifest.isID(id), file.pathExtension != "ready",
                  !(file.pathExtension == "sealed" && announced.contains(id)),
                  let changed = try? file.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate,
                  -changed.timeIntervalSinceNow >= age
            else { continue }
            try? FileManager.default.removeItem(at: file)
        }
    }

    // MARK: Files

    private func file(_ id: String, _ end: String) -> URL {
        folder.appendingPathComponent(id).appendingPathExtension(end)
    }

    private func names(ending end: String) -> [String] {
        ((try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? [])
            .filter { $0.pathExtension == end }
            .map { $0.deletingPathExtension().lastPathComponent }
            .filter(ShareManifest.isID)
    }

    private func waitingBytes() -> UInt64 {
        let files = (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: [.fileSizeKey])) ?? []
        return files.reduce(0) { $0 + UInt64((try? $1.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0) }
    }

    /// One whole chunk. A provider may give fewer bytes at a time, and only the last record of
    /// a file may be shorter.
    private static func read(_ input: FileHandle) throws -> Data? {
        guard var chunk = try input.read(upToCount: ShareManifest.chunkBytes) else { return nil }
        while chunk.count < ShareManifest.chunkBytes,
              let more = try input.read(upToCount: ShareManifest.chunkBytes - chunk.count), !more.isEmpty {
            chunk.append(more)
        }
        return chunk
    }

    /// A new private file that cannot be read while the phone is locked.
    static func create(_ file: URL) throws -> FileHandle {
        #if os(iOS)
        let attributes: [FileAttributeKey: Any] = [.protectionKey: FileProtectionType.complete]
        #else
        let attributes: [FileAttributeKey: Any] = [:]
        #endif
        guard FileManager.default.createFile(atPath: file.path, contents: nil, attributes: attributes) else {
            throw InboxError.storage
        }
        return try FileHandle(forWritingTo: file)
    }

    static func hex(_ digest: SHA256.Digest) -> String {
        digest.map { String(format: "%02x", $0) }.joined()
    }
}
