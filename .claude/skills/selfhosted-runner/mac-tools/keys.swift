// 用法:keys(不需要 AX_APP;编译时不用带 common.swift)
// 列出当前被按住的键码。远程桌面断线常把键卡在按下,如 48 = Tab(焦点会不停跳)。
import CoreGraphics
var down: [Int] = []
for k in 0..<128 where CGEventSource.keyState(.combinedSessionState, key: CGKeyCode(k)) { down.append(k) }
print("keys down:", down, "flags:", CGEventSource.flagsState(.combinedSessionState).rawValue)
