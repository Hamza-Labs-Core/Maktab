import Foundation

/// Why something could not be received. None of these carries a name, a path or content.
public enum InboxError: String, Error, Equatable, Sendable {
    /// The other app did not hand over a file.
    case unavailable
    /// The app was never opened, or the phone is locked.
    case noKey = "no_key"
    case tooLarge = "too_large"
    case damaged
    case storage
    case cancelled
}

/// The kind of a shared item, found by its first bytes and never by its name.
public enum ShareItemKind: String, Codable, Sendable {
    case pdf, office, diagram, image, other

    public init(firstBytes bytes: Data) {
        let text = String(decoding: bytes.prefix(256), as: UTF8.self)
        if text.hasPrefix("%PDF-") {
            self = .pdf
        } else if bytes.starts(with: [0x50, 0x4B, 3, 4]) {
            self = .office
        } else if text.contains("<mxfile") || text.contains("<mxGraphModel") {
            self = .diagram
        } else if bytes.starts(with: [0xFF, 0xD8, 0xFF]) || bytes.starts(with: [0x89, 0x50, 0x4E, 0x47])
            || bytes.dropFirst(4).starts(with: Data("ftyphei".utf8)) || bytes.dropFirst(4).starts(with: Data("ftypmif1".utf8)) {
            self = .image
        } else {
            self = .other
        }
    }
}

/// Published when every byte of one item is sealed. The app finds items only through it, so it
/// never sees half of one. The same record as `ShareManifest` in `maktab-protocol`.
public struct ShareManifest: Codable, Equatable, Identifiable, Sendable {
    public static let currentVersion: UInt16 = 1
    public static let chunkBytes = 64 * 1024
    public static let maxItemBytes: UInt64 = 512 * 1024 * 1024

    public let version: UInt16
    /// Random. Also the name of the sealed file.
    public let id: String
    public let kind: ShareItemKind
    public let chunks: UInt32
    public let plainBytes: UInt64
    /// Of the plain bytes, in lowercase hexadecimal.
    public let sha256: String
    public let createdUnix: UInt64

    enum CodingKeys: String, CodingKey {
        case version, kind, chunks, sha256
        case id = "item_id"
        case plainBytes = "plain_bytes"
        case createdUnix = "created_unix"
    }

    public init(id: String, kind: ShareItemKind, plainBytes: UInt64, sha256: String, createdUnix: UInt64) {
        version = Self.currentVersion
        self.id = id
        self.kind = kind
        chunks = Self.chunks(of: plainBytes)
        self.plainBytes = plainBytes
        self.sha256 = sha256
        self.createdUnix = createdUnix
    }

    static func chunks(of bytes: UInt64) -> UInt32 {
        let size = UInt64(chunkBytes)
        return UInt32(clamping: (bytes + size - 1) / size)
    }

    /// Refuse what no extension of this version could have written.
    public func validate() throws(InboxError) {
        guard version == Self.currentVersion, Self.isID(id), plainBytes > 0, sha256.count == 64,
              chunks == Self.chunks(of: plainBytes)
        else { throw .damaged }
        guard plainBytes <= Self.maxItemBytes else { throw .tooLarge }
    }

    static func newID() -> String { UUID().uuidString.lowercased() }

    /// The names on the disk are only these, so nothing can point out of the folder.
    static func isID(_ text: String) -> Bool {
        UUID(uuidString: text)?.uuidString.lowercased() == text
    }
}
