// 用法:AX_APP=<bundle id> axdo press <文字> [第几个,从0起] | axdo set <文字> <值> | axdo focus <文字>
// 按标题 / 描述 / 值里含的文字找可操作控件,执行点击、填值或聚焦。网页里的按钮要有可读文字或 aria-label 才找得到。
let a = CommandLine.arguments
guard a.count > 2 else { print("用法见文件头"); exit(1) }
let axApp = AXUIElementCreateApplication(targetApp().processIdentifier)
let actionable = ["AXButton", "AXTextArea", "AXTextField", "AXCheckBox", "AXPopUpButton", "AXLink",
                  "AXRadioButton", "AXMenuItem", "AXTab", "AXComboBox"]
var hits: [AXUIElement] = []
func walk(_ e: AXUIElement, _ d: Int) {
  if d > 60 { return }
  let role = str(e, kAXRoleAttribute)
  let txt = [str(e, kAXTitleAttribute), str(e, kAXDescriptionAttribute), str(e, kAXValueAttribute)].joined(separator: " ")
  if actionable.contains(role) && (txt.contains(a[2]) || (role == "AXTextArea" && a[2] == "TEXTAREA")) { hits.append(e) }
  for k in (attr(e, kAXChildrenAttribute) as? [AXUIElement]) ?? [] { walk(k, d + 1) }
}
for w in (attr(axApp, kAXWindowsAttribute) as? [AXUIElement]) ?? [] { walk(w, 0) }
let nth = (a[1] == "press" && a.count > 3) ? (Int(a[3]) ?? 0) : 0
guard hits.count > nth else { print("NOT FOUND: \(a[2]) (hits \(hits.count))"); exit(2) }
let e = hits[nth]
switch a[1] {
case "press": print("press:", AXUIElementPerformAction(e, kAXPressAction as CFString).rawValue, "hits=\(hits.count)")
case "set":
  AXUIElementSetAttributeValue(e, kAXFocusedAttribute as CFString, kCFBooleanTrue)
  print("set:", AXUIElementSetAttributeValue(e, kAXValueAttribute as CFString, a[3] as CFString).rawValue)
case "focus": print("focus:", AXUIElementSetAttributeValue(e, kAXFocusedAttribute as CFString, kCFBooleanTrue).rawValue)
default: print("未知动作:", a[1])
}
