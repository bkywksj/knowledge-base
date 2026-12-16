// 用法:AX_APP=<bundle id> ax [过滤词]
// 导出被测应用所有窗口的辅助功能树:角色 | 文字 | 中心点屏幕坐标(点,左上原点)。WebArea 额外打印 url 和子节点数。
let axApp = AXUIElementCreateApplication(targetApp().processIdentifier)
func center(_ e: AXUIElement) -> String {
  var p = CGPoint.zero, sz = CGSize.zero
  if let pv = attr(e, kAXPositionAttribute) { AXValueGetValue(pv as! AXValue, .cgPoint, &p) }
  if let sv = attr(e, kAXSizeAttribute) { AXValueGetValue(sv as! AXValue, .cgSize, &sz) }
  return String(format: "%.0f,%.0f", p.x + sz.width / 2, p.y + sz.height / 2)
}
let filter = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : ""
let controls = ["AXButton", "AXTextArea", "AXTextField", "AXCheckBox", "AXPopUpButton", "AXLink"]
var n = 0
func walk(_ e: AXUIElement, _ d: Int) {
  if d > 60 || n > 4000 { return }
  n += 1
  let role = str(e, kAXRoleAttribute)
  var txt = [str(e, kAXTitleAttribute), str(e, kAXDescriptionAttribute), str(e, kAXValueAttribute)]
    .filter { !$0.isEmpty }.joined(separator: " / ").replacingOccurrences(of: "\n", with: "\u{21B5}")
  if txt.count > 160 { txt = String(txt.prefix(160)) + "…" }
  if (!txt.isEmpty || controls.contains(role)) && (filter.isEmpty || txt.contains(filter) || role.contains(filter)) {
    if role == "AXWebArea" {
      if let u = attr(e, "AXURL") { print("  url:", u) }
      print("  kids:", (attr(e, kAXChildrenAttribute) as? [AXUIElement])?.count ?? -1)
    }
    let off = str(e, kAXEnabledAttribute) == "0" ? "(disabled)" : ""
    print("\(role.replacingOccurrences(of: "AX", with: ""))\(off) | \(txt) | \(center(e))")
  }
  for k in (attr(e, kAXChildrenAttribute) as? [AXUIElement]) ?? [] { walk(k, d + 1) }
}
for w in (attr(axApp, kAXWindowsAttribute) as? [AXUIElement]) ?? [] {
  print("== window:", str(w, kAXTitleAttribute), center(w)); walk(w, 0)
}
