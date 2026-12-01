// Turns a picked picture into what `SetProjectAvatar` takes: the longest side at most 256 px
// (never enlarged), PNG, or JPEG when that is smaller and the picture has no transparency, and at
// most 512 KB. ImageIO does the decode, the orientation fix and the scaling, off the main thread.

import Foundation
import ImageIO
import UniformTypeIdentifiers

enum AvatarPreparer {
    static let maxSide = 256
    static let maxInputBytes = 32 * 1024 * 1024
    static let maxOutputBytes = 512 * 1024

    struct Prepared {
        let mime: String
        let bytes: Data
    }

    struct Failure: Error {
        let message: String
    }

    /// Scales and re-encodes `input`; the failure is a sentence for the user.
    static func prepare(_ input: Data) -> Result<Prepared, Failure> {
        if input.count > maxInputBytes {
            return .failure(Failure(message: "That file is too large to read. Pick a smaller image."))
        }
        guard let source = CGImageSourceCreateWithData(input as CFData, nil),
              CGImageSourceGetCount(source) > 0,
              let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = properties[kCGImagePropertyPixelWidth] as? Int,
              let height = properties[kCGImagePropertyPixelHeight] as? Int, width > 0, height > 0
        else {
            return .failure(Failure(message: "That file is not an image this app can read (PNG, JPEG or WebP)."))
        }
        // Try the full size, then smaller ones until the result fits.
        var side = min(maxSide, max(width, height))
        while side >= 32 {
            guard let image = thumbnail(source, side: side) else {
                return .failure(Failure(message: "That image could not be read."))
            }
            if let prepared = encode(image), prepared.bytes.count <= maxOutputBytes {
                return .success(prepared)
            }
            side = side * 3 / 4
        }
        return .failure(Failure(message: "That image could not be made small enough."))
    }

    private static func thumbnail(_ source: CGImageSource, side: Int) -> CGImage? {
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: side,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }

    private static func hasAlpha(_ image: CGImage) -> Bool {
        switch image.alphaInfo {
        case .none, .noneSkipFirst, .noneSkipLast: false
        default: true
        }
    }

    private static func encode(_ image: CGImage) -> Prepared? {
        let png = data(image, type: .png, quality: nil).map { Prepared(mime: "image/png", bytes: $0) }
        // Transparency would turn black in a JPEG, so a picture with any stays PNG.
        if !hasAlpha(image), let jpeg = data(image, type: .jpeg, quality: 0.88) {
            if let png, png.bytes.count <= jpeg.count { return png }
            return Prepared(mime: "image/jpeg", bytes: jpeg)
        }
        return png
    }

    private static func data(_ image: CGImage, type: UTType, quality: Double?) -> Data? {
        let output = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(
            output, type.identifier as CFString, 1, nil
        ) else { return nil }
        var options: [CFString: Any] = [:]
        if let quality { options[kCGImageDestinationLossyCompressionQuality] = quality }
        CGImageDestinationAddImage(destination, image, options as CFDictionary)
        return CGImageDestinationFinalize(destination) ? output as Data : nil
    }
}
