import CoreGraphics
import Foundation
import ImageIO
import MaktabMobile
import UniformTypeIdentifiers

/// Private copies of opened and exported files. Their names say nothing about them.
public struct Staging: Sendable {
    static let chunk = 64 * 1024
    /// The core refuses what does not fit the memory. This only protects the storage.
    static let maxBytes = 256 * 1024 * 1024

    public let folder: URL

    public func url(_ name: String) -> URL { folder.appendingPathComponent(name) }

    func prepare() throws {
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        } catch {
            throw MobileError.PermissionLost
        }
        Self.keepOutOfBackups(folder)
    }

    static func keepOutOfBackups(_ folder: URL) {
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        var own = folder
        try? own.setResourceValues(values)
    }

    /// Copy `source` under `name`, while its owner keeps it still and lets us in. The original
    /// is only read. The name appears when every byte is written.
    func take(_ source: URL, as name: String, limit: Int = Staging.maxBytes) throws {
        let scoped = source.startAccessingSecurityScopedResource()
        defer { if scoped { source.stopAccessingSecurityScopedResource() } }
        var refused: NSError?
        var result: Result<Void, any Error> = .failure(MobileError.PermissionLost)
        NSFileCoordinator().coordinate(readingItemAt: source, options: .withoutChanges, error: &refused) { real in
            result = Result { try copy(real, as: name, limit: limit) }
        }
        do {
            try result.get()
        } catch let error as MobileError {
            throw error
        } catch {
            throw MobileError.PermissionLost
        }
    }

    private func copy(_ source: URL, as name: String, limit: Int) throws {
        // A package is a folder, and folders are not documents.
        let kind = try source.resourceValues(forKeys: [.isRegularFileKey])
        guard kind.isRegularFile == true else { throw MobileError.Unsupported }
        let input = try FileHandle(forReadingFrom: source)
        defer { try? input.close() }
        let part = url(name).appendingPathExtension("part")
        do {
            let output = try create(part)
            defer { try? output.close() }
            var total = 0
            while true {
                let more = try autoreleasepool { () throws -> Bool in
                    guard let bytes = try input.read(upToCount: Self.chunk), !bytes.isEmpty else { return false }
                    total += bytes.count
                    guard total <= limit else { throw MobileError.BudgetExceeded }
                    try output.write(contentsOf: bytes)
                    return true
                }
                if !more { break }
            }
            guard total > 0 else { throw MobileError.Unsupported }
            try output.synchronize()
            try FileManager.default.moveItem(at: part, to: url(name))
        } catch {
            try? FileManager.default.removeItem(at: part)
            throw error
        }
    }

    private func create(_ file: URL) throws -> FileHandle {
        #if os(iOS)
        let attributes: [FileAttributeKey: Any] = [.protectionKey: FileProtectionType.complete]
        #else
        let attributes: [FileAttributeKey: Any] = [:]
        #endif
        guard FileManager.default.createFile(atPath: file.path, contents: nil, attributes: attributes) else {
            throw MobileError.PermissionLost
        }
        return try FileHandle(forWritingTo: file)
    }

    /// Write one picture as a JPEG for the scanner. Core Graphics turns it by itself if the
    /// camera held it sideways, so the file says nothing about how the phone was held.
    public func write(_ picture: CGImage, as name: String, quality: Double = 0.82) -> Bool {
        let type = UTType.jpeg.identifier as CFString
        guard let target = CGImageDestinationCreateWithURL(url(name) as CFURL, type, 1, nil) else { return false }
        CGImageDestinationAddImage(target, picture, [kCGImageDestinationLossyCompressionQuality: quality] as [CFString: Any] as CFDictionary)
        return CGImageDestinationFinalize(target)
    }

    /// Turn a picture of another kind into a JPEG that is upright and not larger than a scan.
    public func write(pictureAt source: URL, as name: String, longest: Int = 3508) -> Bool {
        autoreleasepool {
            guard let file = CGImageSourceCreateWithURL(source as CFURL, nil),
                  let picture = CGImageSourceCreateThumbnailAtIndex(file, 0, [
                      kCGImageSourceCreateThumbnailFromImageAlways: true,
                      kCGImageSourceCreateThumbnailWithTransform: true,
                      kCGImageSourceThumbnailMaxPixelSize: longest,
                  ] as [CFString: Any] as CFDictionary)
            else { return false }
            return write(picture, as: name)
        }
    }

    /// The staged file under a name that means something, for the moment in which the person
    /// chooses where to keep it. Remove the folder that it is in afterwards.
    public func offer(_ name: String, title: String, extension end: String) throws -> URL {
        let own = folder.appendingPathComponent("offer-\(UUID().uuidString)")
        do {
            try FileManager.default.createDirectory(at: own, withIntermediateDirectories: true)
            let safe = title.components(separatedBy: CharacterSet(charactersIn: "/:\\").union(.controlCharacters)).joined(separator: " ")
            let file = own.appendingPathComponent(safe.isEmpty ? "Maktab" : safe).appendingPathExtension(end)
            try FileManager.default.moveItem(at: url(name), to: file)
            return file
        } catch {
            try? FileManager.default.removeItem(at: own)
            throw MobileError.PermissionLost
        }
    }
}
