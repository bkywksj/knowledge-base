// 用法:AX_APP=<bundle id> typer <x> <y> <文字>
// 先把应用切到前台,在屏幕坐标(ax 打印的中心点)点一下,再逐字发 Unicode 键盘事件。
// 适合 axdo set 不生效的输入框(React 受控组件只认真实输入事件);文字传空串就只点击。
let a = CommandLine.arguments
targetApp().activate(options: [.activateIgnoringOtherApps])
usleep(400000)
let p = CGPoint(x: Double(a[1])!, y: Double(a[2])!)
let src = CGEventSource(stateID: .hidSystemState)
for t in [CGEventType.leftMouseDown, .leftMouseUp] {
  CGEvent(mouseEventSource: src, mouseType: t, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap)
  usleep(80000)
}
usleep(300000)
for ch in a[3].utf16 {
  var c = ch
  for down in [true, false] {
    let e = CGEvent(keyboardEventSource: src, virtualKey: 0, keyDown: down)!
    e.keyboardSetUnicodeString(stringLength: 1, unicodeString: &c)
    e.post(tap: .cghidEventTap)
  }
  usleep(15000)
}
print("typed", a[3].count)
