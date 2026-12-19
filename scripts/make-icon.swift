// macOS のアプリアイコンの 10 スロットの PNG を描く。icon.icns と Assets.car にするのは scripts/build-macos-icon.sh。
// 使い方: swift scripts/make-icon.swift ICONSET_DIR [MASTER_DIR]
//   MASTER_DIR を渡すと、1024px の mac-large.png と mac-small.png も書く。
import AppKit

let design = 1024.0
let srgb = CGColorSpace(name: CGColorSpace.sRGB)!

// 大きいスロット (Dock、Finder、@2x) は、角丸の四角形の周囲に各辺 10% の透明な余白を取る。
let largeInset = design * 0.10
let cornerRatio = 185.0 / 824.0

func plateGradient() -> NSGradient {
    NSGradient(
        starting: NSColor(calibratedRed: 0.31, green: 0.27, blue: 0.90, alpha: 1),
        ending: NSColor(calibratedRed: 0.05, green: 0.58, blue: 0.53, alpha: 1))!
}

func fillPlate(_ plate: NSRect, clip: NSBezierPath) {
    NSGraphicsContext.saveGraphicsState()
    clip.addClip()
    plateGradient().draw(in: plate, angle: -55)
    NSGraphicsContext.restoreGraphicsState()
}

// 「通い路」: 2 つの言語の間を行き来する道を、交差する 2 本の弧で表す。幅 824 の四角形に合わせた座標。
func drawPictogram() {
    NSColor(calibratedWhite: 1, alpha: 0.28).setStroke()
    for (startY, endY) in [(330.0, 694.0), (694.0, 330.0)] {
        let road = NSBezierPath()
        road.lineWidth = 46
        road.lineCapStyle = .round
        road.move(to: NSPoint(x: 210, y: startY))
        road.curve(
            to: NSPoint(x: 814, y: endY), controlPoint1: NSPoint(x: 470, y: startY),
            controlPoint2: NSPoint(x: 554, y: endY))
        road.stroke()
    }
    let glyph = NSAttributedString(
        string: "通",
        attributes: [
            .font: NSFont(name: "HiraMinProN-W6", size: 520) ?? NSFont.systemFont(ofSize: 520, weight: .bold),
            .foregroundColor: NSColor.white,
        ])
    let glyphSize = glyph.size()
    glyph.draw(at: NSPoint(x: (design - glyphSize.width) / 2, y: (design - glyphSize.height) / 2 + 10))
}

func render(pixels: Int, _ draw: () -> Void) -> CGImage {
    let context = CGContext(
        data: nil, width: pixels, height: pixels, bitsPerComponent: 8, bytesPerRow: 0, space: srgb,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    context.interpolationQuality = .high
    let scale = Double(pixels) / design
    context.scaleBy(x: scale, y: scale)
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(cgContext: context, flipped: false)
    draw()
    NSGraphicsContext.restoreGraphicsState()
    return context.makeImage()!
}

func pictogramBounds() -> NSRect {
    let size = Int(design)
    let image = render(pixels: size, drawPictogram)
    var data = [UInt8](repeating: 0, count: size * size * 4)
    let context = CGContext(
        data: &data, width: size, height: size, bitsPerComponent: 8, bytesPerRow: size * 4, space: srgb,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    context.draw(image, in: CGRect(x: 0, y: 0, width: size, height: size))
    var minX = size, minY = size, maxX = -1, maxY = -1
    for row in 0..<size {
        for x in 0..<size where data[(row * size + x) * 4 + 3] > 0 {
            minX = min(minX, x); maxX = max(maxX, x); minY = min(minY, row); maxY = max(maxY, row)
        }
    }
    return NSRect(x: Double(minX), y: design - Double(maxY + 1), width: Double(maxX - minX + 1), height: Double(maxY - minY + 1))
}

func drawLarge() {
    let plate = NSRect(x: largeInset, y: largeInset, width: design - largeInset * 2, height: design - largeInset * 2)
    let radius = plate.width * cornerRatio
    fillPlate(plate, clip: NSBezierPath(roundedRect: plate, xRadius: radius, yRadius: radius))
    let scale = plate.width / 824
    let transform = NSAffineTransform()
    transform.translateX(by: design / 2, yBy: design / 2)
    transform.scale(by: scale)
    transform.translateX(by: -design / 2, yBy: -design / 2)
    NSGraphicsContext.saveGraphicsState()
    transform.concat()
    drawPictogram()
    NSGraphicsContext.restoreGraphicsState()
}

// 小さい一覧のスロット (16pt と 32pt の @1x) は、余白を取ると中身が小さく見えるので、四角形を端まで広げ、
// 図柄を中央の 80% に収める。最外周の 1px だけ不透明度を 239/255 にする。縁まで不透明だと、macOS 27 は
// この大きさのアイコンに明るい枠を付けて描いた。
func drawSmall(pixels: Int, pictogram: NSRect) {
    let plate = NSRect(x: 0, y: 0, width: design, height: design)
    let radius = design * cornerRatio
    let ring = design / Double(pixels)
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current?.cgContext.setAlpha(239.0 / 255.0)
    fillPlate(plate, clip: NSBezierPath(roundedRect: plate, xRadius: radius, yRadius: radius))
    NSGraphicsContext.restoreGraphicsState()
    let core = plate.insetBy(dx: ring, dy: ring)
    fillPlate(plate, clip: NSBezierPath(roundedRect: core, xRadius: radius - ring, yRadius: radius - ring))

    let scale = design * 0.80 / max(pictogram.width, pictogram.height)
    let transform = NSAffineTransform()
    transform.translateX(by: design / 2, yBy: design / 2)
    transform.scale(by: scale)
    transform.translateX(by: -pictogram.midX, yBy: -pictogram.midY)
    NSGraphicsContext.saveGraphicsState()
    transform.concat()
    drawPictogram()
    NSGraphicsContext.restoreGraphicsState()
}

func write(_ image: CGImage, to path: String) {
    let url = URL(fileURLWithPath: path)
    guard let destination = CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil) else {
        fatalError("could not create \(path)")
    }
    CGImageDestinationAddImage(destination, image, nil)
    guard CGImageDestinationFinalize(destination) else { fatalError("could not write \(path)") }
}

let arguments = CommandLine.arguments
guard arguments.count >= 2 else {
    fatalError("Usage: swift scripts/make-icon.swift ICONSET_DIR [MASTER_DIR]")
}
let iconset = arguments[1]
try FileManager.default.createDirectory(atPath: iconset, withIntermediateDirectories: true)
let pictogram = pictogramBounds()

for points in [16, 32] {
    write(render(pixels: points) { drawSmall(pixels: points, pictogram: pictogram) }, to: "\(iconset)/icon_\(points)x\(points).png")
}
for points in [16, 32, 128, 256, 512] {
    write(render(pixels: points * 2, drawLarge), to: "\(iconset)/icon_\(points)x\(points)@2x.png")
}
for points in [128, 256, 512] {
    write(render(pixels: points, drawLarge), to: "\(iconset)/icon_\(points)x\(points).png")
}
if arguments.count >= 3 {
    let masters = arguments[2]
    try FileManager.default.createDirectory(atPath: masters, withIntermediateDirectories: true)
    let size = Int(design)
    write(render(pixels: size, drawLarge), to: "\(masters)/mac-large.png")
    write(render(pixels: size) { drawSmall(pixels: size, pictogram: pictogram) }, to: "\(masters)/mac-small.png")
}
