// 公共部分:按环境变量 AX_APP(被测应用的 bundle id,如 com.example.app)找到进程。
// 编译见 build.sh(会把本文件拼到各工具前面)
import AppKit
import ApplicationServices

func targetApp() -> NSRunningApplication {
  guard let id = ProcessInfo.processInfo.environment["AX_APP"], !id.isEmpty else {
    print("先设置 AX_APP=<被测应用的 bundle id>"); exit(1)
  }
  guard let app = NSRunningApplication.runningApplications(withBundleIdentifier: id).first else {
    print("应用没在运行: \(id)"); exit(1)
  }
  return app
}
func attr(_ e: AXUIElement, _ n: String) -> AnyObject? {
  var v: AnyObject?
  return AXUIElementCopyAttributeValue(e, n as CFString, &v) == .success ? v : nil
}
func str(_ e: AXUIElement, _ n: String) -> String {
  guard let v = attr(e, n) else { return "" }
  if let t = v as? String { return t }
  if let num = v as? NSNumber { return num.stringValue }
  return ""
}
