/**
 * VideoNode 的 React NodeView
 *
 * - 顶部条：显示「视频名」（auto-numbered: 视频 1 / 视频 2 ...）+ 改名 + 📍 加时间戳按钮
 * - 中部：原生 <video controls preload="metadata">
 * - 视频块带 data-video-id="<id>" 属性，VideoTimestamp 跳转时通过此选择器定位
 * - 改名后写入 attrs.label；自动编号通过遍历 doc 拿"本节点是第几个 video"
 *
 * 跳转高亮：外部触发 setAttribute("data-highlight","true") 后 1.2s 自动移除（CSS 动画）
 */
import { useEffect, useMemo, useRef, useState, type ChangeEvent } from "react";
import { NodeViewWrapper, type NodeViewProps } from "@tiptap/react";
import { listen } from "@tauri-apps/api/event";
import { Button, Input, Tooltip, message } from "antd";
import { MapPin, Pencil, Check, X, Scissors } from "lucide-react";
import { insertVideoTimestamp } from "./VideoTimestamp";
import { videoApi } from "@/lib/api";
import { parseKbAsset, toKbAsset } from "@/lib/assetUrl";
import { takeFreshVideo } from "@/lib/freshVideos";
import { useEditorEditable } from "./useEditorEditable";

/** 同一视频正在转码的任务（按相对路径去重：同一文件插了两次 / NodeView 重复挂载时只转一次） */
const inflightTranscodes = new Map<string, Promise<string>>();

interface TranscodeProgress {
  rel: string;
  stage: "download" | "transcode";
  percent: number;
}

export function VideoNodeView({ node, updateAttributes, editor, getPos }: NodeViewProps) {
  const src: string = (node.attrs.src as string | null) ?? "";
  const id: string = (node.attrs.id as string | null) ?? "";
  const label: string = (node.attrs.label as string | null) ?? "";

  const [editingLabel, setEditingLabel] = useState(false);
  const [labelInput, setLabelInput] = useState(label);
  // 区间时间戳「两次打点」的待定起点：null=未开始；数字=已记起点 A，等第二次点记终点 B
  const [rangeStart, setRangeStart] = useState<number | null>(null);
  const videoRef = useRef<HTMLVideoElement | null>(null);
  // 播放异常提示：
  //  - "no-picture"：元数据读到了（有时长、能出声）但画面宽高为 0 —— WebView2 解不了这条视频轨，
  //    常见于手机拍的 H.265/HEVC 视频（Windows 没装「HEVC 视频扩展」时只剩声音、画面全黑，
  //    且 <video> 退回默认 150px 高，看着像被压扁）
  //  - "error"：文件找不到或容器格式完全不支持
  const [playIssue, setPlayIssue] = useState<"no-picture" | "error" | null>(null);
  // HEVC（Windows 播不了画面）→ 转 H.264：刚插入的自动转，笔记里原有的给「转换」按钮
  const [needsTranscode, setNeedsTranscode] = useState(false);
  const [transcoding, setTranscoding] = useState<TranscodeProgress | null>(null);
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  /** 自动编号：本节点在 doc 中是第几个 video（从 1 开始） */
  const autoIndex = useMemo(() => {
    const pos = typeof getPos === "function" ? getPos() : null;
    if (typeof pos !== "number") return 1;
    let count = 0;
    let myIndex = 1;
    editor.state.doc.descendants((n, p) => {
      if (n.type.name === "video") {
        count += 1;
        if (p === pos) myIndex = count;
      }
      return true;
    });
    return myIndex;
  }, [editor.state.doc, getPos]);

  const displayLabel = label || `视频 ${autoIndex}`;
  const isEditable = useEditorEditable(editor);

  /** 把当前视频转成 H.264，成功后把节点 src 指向新文件（原文件留给孤儿清理，撤销回去仍能播） */
  async function startTranscode(rel: string) {
    setTranscoding({ rel, stage: "transcode", percent: 0 });
    const unlisten = await listen<TranscodeProgress>("video-transcode-progress", (e) => {
      if (e.payload.rel === rel && mountedRef.current) setTranscoding(e.payload);
    });
    try {
      let task = inflightTranscodes.get(rel);
      if (!task) {
        task = videoApi.transcode(rel);
        inflightTranscodes.set(rel, task);
      }
      const newRel = await task;
      if (!mountedRef.current) return; // 已切走：不动已卸载节点，下次打开仍会显示转换按钮
      updateAttributes({ src: toKbAsset(newRel) });
      setNeedsTranscode(false);
      message.success("视频已转换为兼容格式");
    } catch (e) {
      message.error(`视频转换失败：${e}`);
    } finally {
      inflightTranscodes.delete(rel);
      unlisten();
      if (mountedRef.current) setTranscoding(null);
    }
  }

  // 换 src 时探测编码（只读文件头，毫秒级）：本平台播不了就提示；刚插入的直接自动转换
  useEffect(() => {
    const rel = parseKbAsset(src);
    setNeedsTranscode(false);
    if (!rel) return;
    let cancelled = false;
    videoApi
      .probe(rel)
      .then((r) => {
        if (cancelled || !r.needsTranscode) return;
        setNeedsTranscode(true);
        if (isEditable && takeFreshVideo(rel)) void startTranscode(rel);
      })
      .catch(() => {
        /* 探测失败（文件缺失等）交给 <video> 的 onError 提示 */
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- startTranscode 每次渲染新建，只在 src 变化时探测
  }, [src, isEditable]);

  function handleSaveLabel() {
    const trimmed = labelInput.trim();
    updateAttributes({ label: trimmed || null });
    setEditingLabel(false);
  }

  function handleCancelLabel() {
    setLabelInput(label);
    setEditingLabel(false);
  }

  function handleAddTimestamp() {
    const v = videoRef.current;
    if (!v) {
      message.error("视频还未加载，请稍后再试");
      return;
    }
    if (!id) {
      message.error("视频缺少 ID，请重新插入视频");
      return;
    }
    const seconds = Math.floor(v.currentTime);
    insertVideoTimestamp(editor, {
      videoId: id,
      seconds,
      label: `📹 ${displayLabel} · ${formatTime(seconds)}`,
    });
    message.success(`已插入时间戳：${formatTime(seconds)}`);
  }

  /**
   * 区间时间戳「两次打点」：
   *  - 第一次点击：记当前播放位置为起点 A
   *  - 第二次点击：记当前播放位置为终点 B，插入 A→B 区间 chip（点它会从 A 播到 B 自动暂停）
   * 终点早于起点时自动对调容错；终点==起点时提示。
   */
  function handleAddRange() {
    const v = videoRef.current;
    if (!v) {
      message.error("视频还未加载，请稍后再试");
      return;
    }
    if (!id) {
      message.error("视频缺少 ID，请重新插入视频");
      return;
    }
    const now = Math.floor(v.currentTime);

    // 第一次点击：记起点
    if (rangeStart === null) {
      setRangeStart(now);
      message.info(`已标记区间起点 ${formatTime(now)}，播到终点后再点一次`);
      return;
    }

    // 第二次点击：记终点并插入区间
    let start = rangeStart;
    let end = now;
    if (end === start) {
      message.warning("终点与起点相同，请播放一段后再标记终点");
      return;
    }
    if (end < start) {
      [start, end] = [end, start]; // 终点在起点前 → 对调容错
    }
    insertVideoTimestamp(editor, {
      videoId: id,
      seconds: start,
      endSeconds: end,
      label: `📹 ${displayLabel} · ${formatTime(start)}→${formatTime(end)}`,
    });
    message.success(`已插入区间：${formatTime(start)}→${formatTime(end)}`);
    setRangeStart(null);
  }

  // 阻止 toolbar mousedown 把焦点给 ProseMirror（点选项时光标乱跳）
  function stopMouseDown(e: React.MouseEvent) {
    e.stopPropagation();
  }

  return (
    <NodeViewWrapper
      className="tiptap-video-block"
      data-video-id={id || undefined}
    >
      <div className="tiptap-video-toolbar" contentEditable={false} onMouseDown={stopMouseDown}>
        {editingLabel ? (
          <span className="tiptap-video-label-edit">
            <Input
              size="small"
              value={labelInput}
              onChange={(e: ChangeEvent<HTMLInputElement>) => setLabelInput(e.target.value)}
              onPressEnter={handleSaveLabel}
              autoFocus
              maxLength={32}
              style={{ width: 140 }}
            />
            <Button size="small" type="text" icon={<Check size={14} />} onClick={handleSaveLabel} />
            <Button size="small" type="text" icon={<X size={14} />} onClick={handleCancelLabel} />
          </span>
        ) : (
          <span className="tiptap-video-label" title={label ? "" : "自动编号"}>
            📹 {displayLabel}
          </span>
        )}

        <div className="tiptap-video-toolbar-spacer" />

        {isEditable && !editingLabel && (
          <>
            <Tooltip title="改名">
              <Button
                size="small"
                type="text"
                icon={<Pencil size={14} />}
                onClick={() => {
                  setLabelInput(label);
                  setEditingLabel(true);
                }}
              />
            </Tooltip>
            <Tooltip title="📍 在此插入当前播放位置的时间戳">
              <Button
                size="small"
                type="text"
                icon={<MapPin size={14} />}
                onClick={handleAddTimestamp}
              >
                加时间戳
              </Button>
            </Tooltip>
            {rangeStart === null ? (
              <Tooltip title="🎬 标记区间起点，播到终点后再点一次，生成 A→B 区间时间戳">
                <Button
                  size="small"
                  type="text"
                  icon={<Scissors size={14} />}
                  onClick={handleAddRange}
                >
                  加区间
                </Button>
              </Tooltip>
            ) : (
              <span className="tiptap-video-range-pending">
                <Tooltip title={`起点已记 ${formatTime(rangeStart)}，播到终点后点此结束`}>
                  <Button
                    size="small"
                    type="text"
                    danger
                    icon={<Scissors size={14} />}
                    onClick={handleAddRange}
                  >
                    标记终点（{formatTime(rangeStart)}→）
                  </Button>
                </Tooltip>
                <Tooltip title="取消区间标记">
                  <Button
                    size="small"
                    type="text"
                    icon={<X size={14} />}
                    onClick={() => setRangeStart(null)}
                  />
                </Tooltip>
              </span>
            )}
          </>
        )}
      </div>

      <video
        ref={videoRef}
        src={src}
        controls
        preload="metadata"
        className="tiptap-video"
        onLoadedMetadata={(e) => {
          const v = e.currentTarget;
          setPlayIssue(v.videoWidth === 0 && v.videoHeight === 0 ? "no-picture" : null);
        }}
        onError={() => setPlayIssue("error")}
      />
      {transcoding ? (
        <div className="tiptap-video-issue" contentEditable={false}>
          {transcoding.stage === "download"
            ? `首次使用，正在下载视频转换组件… ${transcoding.percent}%`
            : `正在把视频转换为兼容格式（H.264）… ${transcoding.percent}%`}
        </div>
      ) : needsTranscode && playIssue === "no-picture" ? (
        // 只在「确实没画面」时提示：装了 HEVC 扩展、能正常播的机器不打扰
        <div
          className="tiptap-video-issue tiptap-video-issue-action"
          contentEditable={false}
          onMouseDown={stopMouseDown}
        >
          <span>
            这个视频是 H.265/HEVC 格式（多为手机拍摄），当前系统只能播放声音。
            {isEditable ? "转换后即可正常显示画面。" : "切到「编辑」模式可一键转换。"}
          </span>
          {isEditable && (
            <Button
              size="small"
              type="primary"
              onClick={() => {
                const rel = parseKbAsset(src);
                if (rel) void startTranscode(rel);
              }}
            >
              转换为兼容格式
            </Button>
          )}
        </div>
      ) : playIssue && (
        <div className="tiptap-video-issue" contentEditable={false}>
          {playIssue === "no-picture"
            ? "只有声音没有画面：这个视频的画面编码（多为手机拍摄的 H.265/HEVC）当前系统解不了。可在微软商店安装「HEVC 视频扩展」后重开，或把视频转成 H.264 格式的 MP4 再插入。"
            : "视频无法播放：文件可能已被移动/删除，或格式不受支持（建议使用 H.264 编码的 MP4）。"}
        </div>
      )}
    </NodeViewWrapper>
  );
}

function formatTime(totalSeconds: number): string {
  const s = Math.max(0, Math.floor(totalSeconds));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  if (h > 0) {
    return `${h}:${pad(m)}:${pad(sec)}`;
  }
  return `${pad(m)}:${pad(sec)}`;
}

function pad(n: number): string {
  return n < 10 ? `0${n}` : String(n);
}
