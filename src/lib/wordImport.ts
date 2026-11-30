// mammoth 约 600KB，只在真的导入 Word 时才动态加载（不进主包拖慢冷启动）
type Mammoth = typeof import("mammoth");
const loadMammoth = (): Promise<Mammoth> => import("mammoth").then((m) => m.default);
import { noteApi, sourceFileApi, imageApi } from "@/lib/api";
import { toKbAsset } from "@/lib/assetUrl";
import { cleanImageAlt } from "@/lib/imgAltRepair";
import type { Note } from "@/types";

export interface WordImportResult {
  sourcePath: string;
  noteId: number | null;
  title: string | null;
  error: string | null;
  warnings: string[];
}

/** base64 → ArrayBuffer */
function base64ToArrayBuffer(b64: string): ArrayBuffer {
  const binary = atob(b64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes.buffer;
}

/** 路径取文件名（不带扩展名） */
function fileStem(path: string): string {
  const base = path.split(/[\\/]/).pop() || "未命名";
  const dot = base.lastIndexOf(".");
  return dot > 0 ? base.slice(0, dot) : base;
}

/**
 * mammoth 把内联图片转成 data URL；后续替换成本地 asset://
 *
 * alt 必须显式给：不给的话 mammoth 会把 Word 的替代文字原样塞进去，而 Office 自动生成的
 * 那种带空行（「文本\n\n描述已自动生成」），会让正文按 Markdown 解析时把 <img> 截成两段文字。
 */
function imgConvertOption(mammoth: Mammoth) {
  return mammoth.images.imgElement(async (image) => {
    const buf = await image.read("base64");
    return {
      src: `data:${image.contentType};base64,${buf}`,
      // 运行时有 altText，只是 mammoth 的类型声明没写
      alt: cleanImageAlt((image as { altText?: string }).altText),
    };
  });
}

/** 把 HTML 里 data:image base64 替换成本地保存后的 asset:// URL */
async function relocateImages(html: string, noteId: number): Promise<string> {
  // 匹配 <img src="data:image/...;base64,...">
  const regex = /<img\s+([^>]*?)src="data:(image\/[a-zA-Z0-9+]+);base64,([^"]+)"([^>]*)>/g;
  const replacements: Array<{ match: string; replacement: string }> = [];
  let m: RegExpExecArray | null;
  let idx = 0;
  while ((m = regex.exec(html)) !== null) {
    const [whole, before, mime, b64, after] = m;
    const ext = mime.split("/")[1].split("+")[0] || "png";
    const fileName = `word-${Date.now()}-${idx++}.${ext}`;
    try {
      // imageApi.save 返回相对 data_dir 的 POSIX 路径；直接拼 kb-asset:// 写进 content
      const rel = await imageApi.save(noteId, fileName, b64);
      const url = toKbAsset(rel);
      replacements.push({
        match: whole,
        replacement: `<img ${before}src="${url}"${after}>`,
      });
    } catch {
      // 图片保存失败：保留原 data URL，至少不丢图
    }
  }
  let out = html;
  for (const { match, replacement } of replacements) {
    out = out.replace(match, replacement);
  }
  return out;
}

/** 导入一个 Word 文件（.docx 或 .doc） */
export async function importWordFile(
  filePath: string,
  folderId: number | null = null,
): Promise<{ note: Note; warnings: string[] }> {
  const lower = filePath.toLowerCase();
  const isDoc = lower.endsWith(".doc") && !lower.endsWith(".docx");
  const warnings: string[] = [];

  // 1. 拿到 .docx 字节（base64）；.doc 转换失败时降级占位
  let base64: string;
  let degradedToPlaceholder = false;
  try {
    base64 = isDoc
      ? await sourceFileApi.convertDocToDocxBase64(filePath)
      : await sourceFileApi.readFileAsBase64(filePath);
  } catch (e) {
    if (!isDoc) throw e; // .docx 失败就真没救
    // .doc 转换失败：降级为"只保存原文件 + 占位笔记"
    degradedToPlaceholder = true;
    warnings.push(
      `.doc 转换失败：${String(e)}\n` +
        `请安装 Microsoft Office 或 WPS Office 后重新导入即可解析正文。`,
    );
    base64 = "";
  }

  // 占位策略：直接建笔记 + 挂原文件，不跑 mammoth
  if (degradedToPlaceholder) {
    const title = fileStem(filePath);
    const placeholder =
      "<p>⚠️ <strong>未能解析此 .doc 文件正文</strong></p>" +
      "<p>系统未检测到 Microsoft Office 或 WPS Office 的 COM 自动化接口" +
      "（错误码常见为 0x80040154 REGDB_E_CLASSNOTREG）。</p>" +
      '<p>当前可用：通过下方"DOC"按钮用系统默认应用打开原文件。</p>' +
      "<p>装上 Office 或 WPS（确认 OLE 自动化可用）后，重新导入即可解析正文并支持全文搜索。</p>";
    const note = await noteApi.create({
      title,
      content: placeholder,
      folder_id: folderId,
    });
    try {
      await sourceFileApi.attach(note.id, filePath, "doc");
    } catch (e) {
      warnings.push(`原文件保存失败: ${e}`);
    }
    const fresh = await noteApi.get(note.id);
    return { note: fresh, warnings };
  }

  const arrayBuffer = base64ToArrayBuffer(base64);

  // 2. mammoth 转 HTML（图片先嵌入 data URL）
  const mammoth = await loadMammoth();
  const result = await mammoth.convertToHtml(
    { arrayBuffer },
    { convertImage: imgConvertOption(mammoth) },
  );
  const rawHtml = result.value || "<p></p>";
  for (const m of result.messages || []) {
    if (m.type === "warning" || m.type === "error") warnings.push(m.message);
  }

  // 3. 创建笔记
  const title = fileStem(filePath);
  const note = await noteApi.create({
    title,
    content: rawHtml,
    folder_id: folderId,
  });

  // 4. 抽出图片转存到 images/
  const finalHtml = await relocateImages(rawHtml, note.id);
  if (finalHtml !== rawHtml) {
    await noteApi.update(note.id, {
      title,
      content: finalHtml,
      folder_id: folderId,
    });
  }

  // 5. 挂上原文件（保留原 .doc/.docx）
  try {
    await sourceFileApi.attach(
      note.id,
      filePath,
      isDoc ? "doc" : "docx",
    );
  } catch (e) {
    warnings.push(`原文件保存失败: ${e}`);
  }

  // 6. 重新拿一次 note（带 source_file_path/type）
  const fresh = await noteApi.get(note.id);
  return { note: fresh, warnings };
}

/**
 * 批量导入，每个文件独立处理失败。
 *
 * `onProgress(current, fileName)` 在**开始处理**每个文件前回调（current 从 1 起）——
 * Word 这条通路的循环本来就在前端（mammoth 是 JS 库），所以进度不用走 IPC 事件。
 */
export async function importWordFiles(
  paths: string[],
  folderId: number | null = null,
  onProgress?: (current: number, fileName: string) => void,
): Promise<WordImportResult[]> {
  const results: WordImportResult[] = [];
  for (const [i, p] of paths.entries()) {
    onProgress?.(i + 1, p.split(/[\\/]/).pop() || p);
    try {
      const { note, warnings } = await importWordFile(p, folderId);
      results.push({
        sourcePath: p,
        noteId: note.id,
        title: note.title,
        error: null,
        warnings,
      });
    } catch (e) {
      results.push({
        sourcePath: p,
        noteId: null,
        title: null,
        error: String(e),
        warnings: [],
      });
    }
  }
  return results;
}
