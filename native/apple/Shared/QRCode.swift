// A QR code drawn with CoreImage's CIQRCodeGenerator, for the pairing code (ADR-10).

import CoreImage
import CoreImage.CIFilterBuiltins
import SwiftUI

enum QRCode {
    /// The QR code of `text` as a crisp bitmap (one module is `scale` pixels), or nil if it does
    /// not fit in a QR code.
    static func image(for text: String, scale: CGFloat = 8) -> CGImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        // Medium: the code is shown on a screen and scanned straight from it.
        filter.correctionLevel = "M"
        guard let output = filter.outputImage else { return nil }
        let scaled = output.transformed(by: CGAffineTransform(scaleX: scale, y: scale))
        return CIContext().createCGImage(scaled, from: scaled.extent)
    }
}

/// A scannable QR code on a white tile (a code on a dark background does not scan).
struct QRCodeView: View {
    let text: String
    var side: CGFloat = 220

    var body: some View {
        Group {
            if let image = QRCode.image(for: text) {
                Image(decorative: image, scale: 1)
                    .interpolation(.none)
                    .resizable()
                    .scaledToFit()
            } else {
                Text("This code is too long for a QR code.").otFont(.caption)
            }
        }
        .padding(Tokens.Space.md)
        .frame(width: side, height: side)
        .background(Color.white, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .accessibilityLabel("Pairing QR code")
    }
}
