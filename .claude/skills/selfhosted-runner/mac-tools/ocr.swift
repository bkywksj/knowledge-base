// 用法:ocr <png>(不需要 AX_APP;编译时不用带 common.swift)
// 用系统 Vision 认图里的文字,按行打印「x,y  文字」(像素坐标,左上原点)。有截屏权限时配合 screencapture 看界面。
import Vision
import AppKit
let url = URL(fileURLWithPath: CommandLine.arguments[1])
guard let img = NSImage(contentsOf: url), let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil) else {
  print("图片读不了"); exit(1)
}
let W = Double(cg.width), H = Double(cg.height)
let req = VNRecognizeTextRequest()
req.recognitionLevel = .accurate
req.recognitionLanguages = ["zh-Hans", "en-US"]
try VNImageRequestHandler(cgImage: cg, options: [:]).perform([req])
var rows: [(Double, Double, String)] = []
for o in req.results ?? [] {
  guard let t = o.topCandidates(1).first else { continue }
  rows.append(((1 - o.boundingBox.midY) * H, o.boundingBox.midX * W, t.string))
}
rows.sort { abs($0.0 - $1.0) < 6 ? $0.1 < $1.1 : $0.0 < $1.0 }
for r in rows { print(String(format: "%4.0f,%4.0f  %@", r.1, r.0, r.2)) }
