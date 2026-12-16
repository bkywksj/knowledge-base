#!/bin/zsh
# 在测试 Mac 上编译这些小工具(需要 Xcode 命令行工具里的 swiftc)。产物放在本目录。
# 带顶层代码的 Swift 只能单文件编译,所以把 common.swift 和各工具拼成一个文件再编。
cd "$(dirname "$0")"
tmp=$(mktemp -d)
for t in ax axdo typer focuswatch; do
  cat common.swift $t.swift > $tmp/main.swift && swiftc -O $tmp/main.swift -o $t || exit 1
done
for t in keys ocr; do swiftc -O $t.swift -o $t || exit 1; done
rm -rf $tmp
echo "OK: ax axdo typer focuswatch keys ocr"
