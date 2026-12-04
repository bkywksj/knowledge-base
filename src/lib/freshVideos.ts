/**
 * 「刚插入的视频」登记表（内存，本次运行有效）
 *
 * 用途：VideoNodeView 发现视频是 HEVC（Windows 上只有声音没画面）时，
 * - 刚插入的 → 自动转成 H.264，用户无感
 * - 笔记里原有的 → 只显示「转换为兼容格式」按钮，由用户决定（不擅自改旧笔记）
 *
 * 视频插入入口很多（工具栏 / 斜杠菜单 / 粘贴 / 拖入 / 手机端），但都走 videoApi.save / saveFromPath，
 * 所以在 api 层统一登记，入口代码不用各自改。
 */
const fresh = new Set<string>();

/** 登记刚保存的视频（相对 data_dir 的路径） */
export function markFreshVideo(rel: string): void {
  fresh.add(rel);
}

/** 是否刚插入；取一次即清除，避免同一文件之后被反复自动转换 */
export function takeFreshVideo(rel: string): boolean {
  return fresh.delete(rel);
}
