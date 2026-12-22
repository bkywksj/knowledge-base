# 杀毒软件误报：检测与处理说明

> 2026-12-22 整理。适用于 Knowledge Base 与智码 AICoder 的 Windows 安装包（都用 evsign 的 MaxThinking 证书签名，指纹 F62E14）。
> 发版前自动检测的技能暂不做，先按本文手动处理。

## 一、发版前手动检查（约 2 分钟，建议每版都做）

1. 打开 https://www.virustotal.com/gui/home/upload （账号：`agilefr_kb`，用 Google 登录）。
2. 上传本次的 Windows 安装包（`*_x64-setup.exe`），等 1～3 分钟出结果。
   - 先在搜索框粘贴 SHA-256，已有报告就不用重复上传。
   - 上传的文件会共享给安全社区；安装包本来就公开下载，不影响。
3. 判断：
   - **0～2 家**：正常，继续发版。
   - **3 家以上，或比上一版多**：先看检测名，按第三节申诉后再发。
   - 检测名里有 **`CertBL`**：证书被拉黑，停止发版，联系 evsign 换证书。
4. 服务商（evsign）的参考线：5 家以下算正常；超过 30 家不再给签名，签发机构可能吊销证书。

## 二、看懂检测名

- **一串厂商报同一个名字**（如 `Gen:Variant.Nemesis.46857`）：多半是同一引擎的 OEM。
  BitDefender 引擎被 ALYac、Emsisoft、GData、VIPRE、Arcabit 等共用，**只需向 BitDefender 申诉一次**。
- **`Gen:Variant` / `Heur` / `ML` / `Generic`**：启发式泛化规则，基本是误报。
- **`CertBL.<指纹前 6 位>`**（ESET）：按签名证书拉黑，所有用这张证书签名的文件都会被报。历史上 RushRush（BCAB3E）证书中过招。
- VirusTotal 标签 `obfuscated` / `detect-debug-environment`：多半来自 NSIS 的 LZMA 整体压缩，是启发式规则常盯的特征。

## 三、各厂商误报申诉入口

| 厂商 | 入口 | 备注 |
|---|---|---|
| BitDefender（含其 OEM） | https://www.bitdefender.com/consumer/support/answer/29358/ 页面底部表单 | 类别选 False Positive，样本类型选 URL，填 GitHub 下载地址；邮箱 770492966@qq.com |
| ESET | 用户在 ESET 客户端「工具 → 提交样本以供分析 → 误报」；或发邮件到 samples@eset.com | 邮件附件用加密 ZIP，密码 `infected`，正文写明 false positive 和检测名 |
| 微软 Defender / SmartScreen | https://www.microsoft.com/wdsi/filesubmission | SmartScreen「已保护你的电脑」不是报毒，是新证书信誉不足，会随下载量好转 |
| 360 / 火绒 / 腾讯 | 各自官网的误报反馈或开发者白名单；腾讯走哈勃分析系统 | 这几家基本不在 VirusTotal 里，扫不出来，只能靠用户反馈 |

申诉说明模板（英文，替换版本号、哈希和检测名）：

```
False positive: <检测名> on our legitimate software installer "<产品名>" v<版本> (Windows x64, NSIS installer built with Tauri).
SHA-256: <哈希>
VirusTotal: https://www.virustotal.com/gui/file/<哈希>
The file is Authenticode-signed with an EV code signing certificate issued to "MaxThinking Software Ltd". No malicious behavior.
We release new versions regularly; please consider whitelisting by publisher / signing certificate rather than by single file hash, so future releases are not flagged again. Thank you.
```

## 四、用户反馈「报毒」时要问的

1. 杀软名称和版本（企业版/个人版）。
2. **检测名**（最关键），以及被报的文件路径：安装包，还是装好后的哪个 exe。
3. 装的是哪个版本的软件（旧版本可能用的是旧证书）。
4. 有截图最好。ESET 在「工具 → 日志文件 → 检测」里能查到。

VirusTotal 上没报、用户本机却报，常见原因：旧版本 + 旧证书；杀软的云信誉（如 ESET LiveGrid，VirusTotal 上只跑静态引擎）；运行时行为检测（启动子进程、开本地端口等）。

## 五、仍反复被报时可以尝试的改动

按 evsign 的建议（https://wiki.evsign.cn/reduce-positives），按代价从小到大：

1. 把 `bundle.windows.nsis.compression` 改成 `zlib` 或 `none` 再扫一次对比（安装包会变大）。
2. 把安装包内的主程序、sidecar、第三方 exe（如 RapidOCR-json.exe）单独上传扫描，定位是哪个文件触发。
3. 换打包方式（如 MSI）。
4. 长期：用公司主体买一张独享的 EV 证书，避免共用证书被连坐、服务商换证书后信誉清零。

## 六、记录

| 日期 | 产品 / 版本 | 结果 | 处理 |
|---|---|---|---|
| 2026-12-22 | Knowledge Base 3.9.3 安装包 | 7/68，`Gen:Variant.Nemesis.46857`（BitDefender 系） | 已向 BitDefender 提交误报，等待回复 |
| 2026-12-22 | 智码 AICoder 6.8.4 安装包（本机构建） | 0/67 | — |
| 2026-12-22 | 智码（用户反馈，ESET Endpoint Antivirus 13.0.2058.0） | 待用户提供检测名 | — |
