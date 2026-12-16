// 用法:AX_APP=<bundle id> focuswatch
// 每 0.25 秒看一次焦点在哪个控件,共 10 秒,只打印变化。焦点自己来回跳 → 先用 keys 查是不是有键卡住。
let ax = AXUIElementCreateApplication(targetApp().processIdentifier)
var last = ""
for i in 0..<40 {
  var d = "nil"
  if let f = attr(ax, kAXFocusedUIElementAttribute) {
    let e = f as! AXUIElement
    d = [kAXRoleAttribute, kAXTitleAttribute, kAXDescriptionAttribute, kAXPlaceholderValueAttribute].map { str(e, $0) }.joined(separator: " ")
  }
  if d != last { print(String(format: "%.1fs", Double(i) * 0.25), d); last = d }
  usleep(250000)
}
