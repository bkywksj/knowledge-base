/**
 * 「快速记一笔」的图片支持（应用内弹窗 QuickNoteCaptureModal 与全局悬浮窗 quick-add 共用）。
 *
 * 和首页「随手记」同一套交互：粘贴截图 / 图片 → 先只在缩略图条里预览（blob 地址），
 * 点保存时才存进今天日记的素材目录，再由 Rust 的 append_quick_capture 接在时间戳那条后面。
 * 不保存就关掉的话什么都不落盘。缩略图样式复用首页的 .kb-quick-imgs / .kb-quick-img。
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type { ClipboardEvent } from "react";
import { X } from "lucide-react";
import { dailyApi, imageApi } from "@/lib/api";
import { fileToBase64, imageFilesFrom } from "@/lib/quickNote";
import { todayYmd } from "@/lib/utils";

export interface QuickImage {
  file: File;
  /** 预览用的 blob 地址 */
  url: string;
}

export function useQuickImages() {
  const [images, setImages] = useState<QuickImage[]>([]);
  // 卸载时释放还没清掉的 blob 地址
  const ref = useRef(images);
  ref.current = images;
  useEffect(() => () => ref.current.forEach((i) => URL.revokeObjectURL(i.url)), []);

  const add = useCallback((files: File[]) => {
    setImages((prev) => [...prev, ...files.map((file) => ({ file, url: URL.createObjectURL(file) }))]);
  }, []);
  const remove = useCallback((url: string) => {
    URL.revokeObjectURL(url);
    setImages((prev) => prev.filter((i) => i.url !== url));
  }, []);
  const clear = useCallback(() => {
    setImages((prev) => {
      prev.forEach((i) => URL.revokeObjectURL(i.url));
      return [];
    });
  }, []);
  /** 挂在输入框 onPaste 上：剪贴板里有图就收进来；只有图没有文字时拦掉默认粘贴 */
  const onPaste = useCallback(
    (e: ClipboardEvent) => {
      const files = imageFilesFrom(e.clipboardData);
      if (files.length === 0) return;
      if (!e.clipboardData.getData("text/plain").trim()) e.preventDefault();
      add(files);
    },
    [add],
  );

  return { images, add, remove, clear, onPaste };
}

/** 文字 + 图片一起记到今天的日记；返回当天日记 id */
export async function captureToToday(text: string, images: QuickImage[]): Promise<number> {
  if (images.length === 0) return dailyApi.appendQuickCapture(text);
  // 图片要存在今天这篇日记的目录下，所以先拿到（或建好）今天的日记
  const daily = await dailyApi.getOrCreate(todayYmd());
  const rels: string[] = [];
  for (const { file } of images) {
    const ext = (file.type.split("/")[1] || "png").replace("jpeg", "jpg");
    rels.push(await imageApi.save(daily.id, file.name || `image.${ext}`, await fileToBase64(file)));
  }
  return dailyApi.appendQuickCapture(text, rels);
}

/** 缩略图条：悬停出现 × 移除 */
export function QuickImageStrip({
  images,
  onRemove,
}: {
  images: QuickImage[];
  onRemove: (url: string) => void;
}) {
  if (images.length === 0) return null;
  return (
    <div className="kb-quick-imgs">
      {images.map((img) => (
        <span key={img.url} className="kb-quick-img">
          <img src={img.url} alt="" />
          <button type="button" title="移除" onClick={() => onRemove(img.url)}>
            <X size={12} />
          </button>
        </span>
      ))}
    </div>
  );
}
