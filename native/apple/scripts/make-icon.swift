// Placeholder app icon: a throttle gauge on the brand blue (tone-active in crates/design-tokens).
// Run: swift native/apple/scripts/make-icon.swift native/apple/Assets.xcassets/AppIcon.appiconset/AppIcon.png
// Opaque, square, full-bleed: the system applies the corner mask. Replace with real art when it exists.
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

let size = 1024
let space = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: 0, space: space,
                    bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
let gradient = CGGradient(colorsSpace: space, colors: [
    CGColor(srgbRed: 0x4C / 255, green: 0x9A / 255, blue: 1, alpha: 1),
    CGColor(srgbRed: 0x0A / 255, green: 0x66 / 255, blue: 0xD8 / 255, alpha: 1),
] as CFArray, locations: [0, 1])!
ctx.drawLinearGradient(gradient, start: CGPoint(x: 0, y: CGFloat(size)), end: CGPoint(x: CGFloat(size), y: 0), options: [])

let c = CGPoint(x: 512, y: 480)
ctx.setStrokeColor(CGColor(srgbRed: 1, green: 1, blue: 1, alpha: 1))
ctx.setLineCap(.round)
ctx.setLineWidth(84)
ctx.addArc(center: c, radius: 300, startAngle: .pi * 1.25, endAngle: -.pi * 0.25, clockwise: true)
ctx.strokePath()
ctx.setLineWidth(70)
ctx.move(to: c)
ctx.addLine(to: CGPoint(x: c.x + 210, y: c.y + 210))
ctx.strokePath()
ctx.fillEllipse(in: CGRect(x: c.x - 62, y: c.y - 62, width: 124, height: 124))

let url = URL(fileURLWithPath: CommandLine.arguments[1])
let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil)!
CGImageDestinationAddImage(dest, ctx.makeImage()!, nil)
precondition(CGImageDestinationFinalize(dest))
