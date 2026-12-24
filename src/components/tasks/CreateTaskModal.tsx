import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Modal,
  Input,
  InputNumber,
  Segmented,
  DatePicker,
  Checkbox,
  Button,
  Tag,
  Dropdown,
  Select,
  TreeSelect,
  App as AntdApp,
  Space,
  Typography,
  theme as antdTheme,
} from "antd";
import type { InputRef, MenuProps, RefSelectProps } from "antd";
import dayjs, { type Dayjs } from "dayjs";
import { Plus, NotebookText, Folder as FolderIcon, File as FileIcon, Link as LinkIcon, X, Settings } from "lucide-react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { useNavigate } from "react-router-dom";
import { taskApi, taskCategoryApi, noteApi, configApi, projectApi, aiPlanApi } from "@/lib/api";
import { recognizeTask, type DueTime, type RecognizedTask } from "@/lib/taskTextParser";
import RecognizeResultCard, { type RecognizeSource } from "./RecognizeResultCard";
import {
  TASK_RECOGNIZE_MODE_KEY,
  normalizeRecognizeMode,
  type TaskRecognizeMode,
} from "@/components/settings/TaskRecognizeModeRow";
import type { AiRecognizedTask } from "@/types";
import { categoryTreeSelectData } from "@/lib/categoryTree";
import { relativeTime } from "@/lib/utils";
import type {
  Note,
  Project,
  Task,
  TaskCategory,
  TaskLinkInput,
  TaskPriority,
  TaskRepeatKind,
  UpdateTaskInput,
  CreateTaskInput,
} from "@/types";
import { SubtaskList } from "./SubtaskList";
import { ProjectManageModal } from "./ProjectManageModal";
import { MicButton } from "@/components/MicButton";
import TaskAttachments, {
  flushDraftAttachments,
  type DraftAttachment,
  type TaskAttachmentsHandle,
} from "./TaskAttachments";

type RepeatMode = "none" | "daily" | "weekdays" | "weekly" | "monthly" | "custom";
type EndMode = "never" | "until" | "count";
type CustomUnit = "day" | "week" | "month";

/**
 * 标题按**单行文本**存：粘贴 / 语音带进来的换行、制表一律折成空格。
 *
 * 标题输入框虽然会随字数自动长高（视觉折行，最多 5 行），但存的仍是一行 ——
 * 列表行、TaskCard、日历、搜索结果的 white-space 都是默认值，真换行只会被折叠成
 * 空格白改一场；导出 Markdown 的 `- [ ] ${title}` 更会被换行拆断成两条。
 * 需要分行陈述的内容请写进"备注"。
 *
 * 只折叠不 trim：首尾空格得留着，否则用户正打字时空格会被吞。保存时另有 title.trim()。
 */
function normalizeTaskTitle(v: string): string {
  return v.replace(/[\r\n\t]+/g, " ");
}

interface Props {
  open: boolean;
  editing?: Task | null;
  /** 新建时预设紧急度（看板某列 + 号传进来） */
  presetPriority?: TaskPriority;
  /** 新建时预设"重要"标记（四象限视图 + 号传进来） */
  presetImportant?: boolean;
  /** 新建时预设截止日期 YYYY-MM-DD（日历双击格子传进来） */
  presetDueDate?: string;
  /** 新建时预设分类 ID；null 表示未分类 */
  presetCategoryId?: number | null;
  /** 新建时预设标题（首页快速添加框里已经打的字） */
  presetTitle?: string;
  /** 新建时预设附件（首页快速添加框里粘贴的截图），打开后放进附件条 */
  presetFiles?: File[];
  onClose: () => void;
  /** 主任务"保存按钮"成功后触发（父组件通常会同时关闭 Modal） */
  onSaved: () => void;
  /**
   * 子任务变更（增/删/勾选）后触发——**不关闭** Modal，仅供父组件局部 patch
   * 当前主任务的 subtask_done/total 进度徽章（避免全量 reload 造成列表闪烁）。
   * 不传 = 父组件不更新进度徽章（用户切回主列表时自然刷新）。
   */
  onSubtaskChanged?: (done: number, total: number) => void;
}

export function CreateTaskModal({
  open,
  editing,
  presetPriority,
  presetImportant,
  presetDueDate,
  presetCategoryId,
  presetTitle,
  presetFiles,
  onClose,
  onSaved,
  onSubtaskChanged,
}: Props) {
  const { message } = AntdApp.useApp();
  const { token } = antdTheme.useToken();
  const navigate = useNavigate();

  /** 跳到设置页对应区块（默认提醒时刻），关闭当前弹窗 */
  function handleGoSettingsTaskReminder() {
    onClose();
    navigate("/settings", { state: { scrollTo: "settings-task-reminder" } });
  }

  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [priority, setPriority] = useState<TaskPriority>(1);
  const [important, setImportant] = useState(false);
  const [dueDate, setDueDate] = useState<Dayjs | null>(null);
  /** 提前多少分钟提醒；null=不提醒；0=准时 */
  const [remindBefore, setRemindBefore] = useState<number | null>(null);
  const [links, setLinks] = useState<TaskLinkInput[]>([]);
  const [saving, setSaving] = useState(false);
  const [aiRecognizing, setAiRecognizing] = useState(false);
  /** 粘贴识别结果（卡片展示 + 换时间 / 撤销用）；null = 没有识别或已收起 */
  const [recognized, setRecognized] = useState<{
    r: RecognizedTask;
    source: RecognizeSource;
    picked: number;
    aiNote: string | null;
    /** 被识别的原文（「应用 AI 结果」时判断是不是同一段，决定子任务去重） */
    text: string;
    /** AI 返回时用户已改过表单：结果先挂在这里，等用户点「应用」，不自动覆盖 */
    pendingAi?: RecognizedTask | null;
  } | null>(null);
  const [recognizeMode, setRecognizeMode] = useState<TaskRecognizeMode>("auto");
  const [continuous, setContinuous] = useState(false);
  // ─── 循环提醒状态 ─────────────────────────
  const [repeatMode, setRepeatMode] = useState<RepeatMode>("none");
  const [customInterval, setCustomInterval] = useState(2);
  const [customUnit, setCustomUnit] = useState<CustomUnit>("day");
  const [customWeekdays, setCustomWeekdays] = useState<number[]>([]);
  const [endMode, setEndMode] = useState<EndMode>("never");
  const [repeatUntil, setRepeatUntil] = useState<Dayjs | null>(null);
  const [repeatCount, setRepeatCount] = useState<number>(10);
  const [urlInputOpen, setUrlInputOpen] = useState(false);
  const [urlInput, setUrlInput] = useState("");
  /** 选日期时用于填充的默认时分（从 app_config.all_day_reminder_time 读，默认 09:00） */
  const [defaultTime, setDefaultTime] = useState("09:00");
  // ─── 分类 ─────────────────────────────────
  const [categories, setCategories] = useState<TaskCategory[]>([]);
  const [categoryId, setCategoryId] = useState<number | null>(null);
  // ─── 项目 + 起始日（v41） ─────────────────────
  const [projects, setProjects] = useState<Project[]>([]);
  const [projectId, setProjectId] = useState<number | null>(null);
  /** 项目下拉内联新建：是否展开输入框 / 输入值 / 创建中 */
  const [projectCreating, setProjectCreating] = useState(false);
  const [newProjectName, setNewProjectName] = useState("");
  const [projectSaving, setProjectSaving] = useState(false);
  /** 项目管理弹窗（改名/改色/归档/删除）；从下拉 footer 的"管理"打开 */
  const [projectManageOpen, setProjectManageOpen] = useState(false);
  /** 甘特图起始日；可单独存在（没截止也行）或与 dueDate 组成区间 */
  const [startDate, setStartDate] = useState<Dayjs | null>(null);
  /**
   * 时间输入模式（滴答清单同款）：
   * - single「日期」：只有一个截止时刻，日历上落在那一天（老行为）
   * - range「时间段」：起止区间，甘特图画成条、日历跨天显示
   * 只是同一组字段（start_date / due_date）的两种录入形态，不新增后端字段。
   */
  const [dateMode, setDateMode] = useState<"single" | "range">("single");
  // ─── 草稿子任务（仅新建模式用） ────────────────
  /** 新建态尚无主任务 id，子任务先在本地草稿数组里堆着；保存时拿到 newId 后批量 create */
  /** due：'YYYY-MM-DD HH:mm:ss'，粘贴识别出的子任务会带上自己的截止时间 */
  const [draftSubtasks, setDraftSubtasks] = useState<{ title: string; due?: string }[]>([]);
  const [draftSubInput, setDraftSubInput] = useState("");
  /** 新建态的附件同理：先暂存 File，主任务落库后再上传 */
  const [draftAttachments, setDraftAttachments] = useState<DraftAttachment[]>([]);
  /** 附件条还在读取外链 / 本地图片：此时保存会漏掉这些图，所以保存按钮先禁用 */
  const [attachmentsBusy, setAttachmentsBusy] = useState(false);
  /** 关弹窗 / 卸载时要释放草稿的 blob: 预览地址，effect 里拿最新值用 */
  const draftAttachmentsRef = useRef<DraftAttachment[]>([]);
  draftAttachmentsRef.current = draftAttachments;
  const attachmentsRef = useRef<TaskAttachmentsHandle>(null);

  /** 释放草稿预览 blob 并清空（关弹窗、重新打开、卸载都会走） */
  const discardDraftAttachments = useCallback(() => {
    draftAttachmentsRef.current.forEach(
      (d) => d.previewUrl && URL.revokeObjectURL(d.previewUrl),
    );
    draftAttachmentsRef.current = [];
    setDraftAttachments([]);
  }, []);
  useEffect(() => {
    if (open) return;
    discardDraftAttachments();
    // 关弹窗时 AI 识别可能还在跑：作废它，免得结果回来写进下一次打开的表单
    resetRecognition();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, discardDraftAttachments]);
  useEffect(() => () => discardDraftAttachments(), [discardDraftAttachments]);
  /** 回车追加草稿子任务后，保持焦点在输入框（连续录入体验） */
  const draftSubInputRef = useRef<InputRef>(null);

  // 拉分类列表（一次即可；管理弹窗变更后由父组件 onSaved 触发列表刷新）
  useEffect(() => {
    if (!open) return;
    taskCategoryApi
      .list()
      .then(setCategories)
      .catch(() => setCategories([]));
    // 项目列表：默认不要归档项目（用户给已归档项目挂新任务的场景极少）
    projectApi
      .list(false)
      .then(setProjects)
      .catch(() => setProjects([]));
  }, [open]);

  // 组件首次挂载时拉一次默认时分；早于用户打开弹窗加载，避免首屏跳变
  useEffect(() => {
    configApi
      .get("all_day_reminder_time")
      .then((v) => {
        if (v && /^\d{2}:\d{2}/.test(v)) setDefaultTime(v.slice(0, 5));
      })
      .catch(() => {});
    configApi
      .get(TASK_RECOGNIZE_MODE_KEY)
      .then((v) => setRecognizeMode(normalizeRecognizeMode(v)))
      .catch(() => {});
  }, []);

  /** 算出任务实际提醒时刻：截止时间 - remindBefore 分钟 */
  const reminderAt = useMemo<Dayjs | null>(() => {
    if (!dueDate || remindBefore === null) return null;
    return dueDate.second(0).subtract(remindBefore, "minute");
  }, [dueDate, remindBefore]);

  /** 切日期时，若已有 dueDate 则保留时分，否则用 defaultTime */
  function applyDate(target: Dayjs): Dayjs {
    const [h, m] = defaultTime.split(":").map(Number);
    return target
      .hour(dueDate?.hour() ?? h ?? 9)
      .minute(dueDate?.minute() ?? m ?? 0)
      .second(0)
      .millisecond(0);
  }

  // 笔记选择器状态（原地下拉）
  const [notePickerOpen, setNotePickerOpen] = useState(false);
  const [noteQuery, setNoteQuery] = useState("");
  const [noteOptions, setNoteOptions] = useState<Note[]>([]);
  const [noteLoading, setNoteLoading] = useState(false);
  const noteSelectRef = useRef<RefSelectProps>(null);
  const noteSearchTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const isEdit = !!editing;

  useEffect(() => {
    if (!open) return;
    if (editing) {
      setTitle(editing.title);
      setDescription(editing.description ?? "");
      setPriority(editing.priority);
      setImportant(editing.important);
      // 旧数据若长度 = 10（仅日期），自动补默认时分以满足"始终带时间"
      if (editing.due_date) {
        let d = dayjs(editing.due_date);
        if (editing.due_date.length <= 10) {
          const [h, m] = defaultTime.split(":").map(Number);
          d = d.hour(h ?? 9).minute(m ?? 0).second(0);
        }
        setDueDate(d);
      } else {
        setDueDate(null);
      }
      setRemindBefore(editing.remind_before_minutes);
      setCategoryId(editing.category_id);
      setProjectId(editing.project_id);
      setStartDate(editing.start_date ? dayjs(editing.start_date) : null);
      // 有起始日 = 这条任务本来就是个区间，打开时直接停在「时间段」页签
      setDateMode(editing.start_date ? "range" : "single");
      setLinks(
        editing.links.map((l) => ({
          kind: l.kind,
          target: l.target,
          label: l.label,
        })),
      );
      // 反向识别循环预设
      const { mode, unit, interval, weekdays } = detectRepeatMode(editing);
      setRepeatMode(mode);
      setCustomUnit(unit);
      setCustomInterval(interval);
      setCustomWeekdays(weekdays);
      // 结束条件
      if (editing.repeat_until) {
        setEndMode("until");
        setRepeatUntil(dayjs(editing.repeat_until));
        setRepeatCount(10);
      } else if (editing.repeat_count) {
        setEndMode("count");
        setRepeatCount(editing.repeat_count);
        setRepeatUntil(null);
      } else {
        setEndMode("never");
        setRepeatUntil(null);
        setRepeatCount(10);
      }
    } else {
      setTitle(presetTitle ?? "");
      setDescription("");
      setPriority(presetPriority ?? 1);
      setImportant(presetImportant ?? false);
      if (presetDueDate) {
        const [h, m] = defaultTime.split(":").map(Number);
        setDueDate(dayjs(presetDueDate).hour(h ?? 9).minute(m ?? 0).second(0));
      } else {
        setDueDate(null);
      }
      setRemindBefore(null);
      setCategoryId(presetCategoryId ?? null);
      setProjectId(null);
      setStartDate(null);
      setDateMode("single");
      setLinks([]);
      // 循环默认清零
      setRepeatMode("none");
      setCustomInterval(2);
      setCustomUnit("day");
      setCustomWeekdays([]);
      setEndMode("never");
      setRepeatUntil(null);
      setRepeatCount(10);
    }
    setContinuous(false);
    setUrlInputOpen(false);
    setUrlInput("");
    setNotePickerOpen(false);
    setNoteQuery("");
    setNoteOptions([]);
    setDraftSubtasks([]);
    discardDraftAttachments();
    resetRecognition();
    setDraftSubInput("");
    setProjectCreating(false);
    setNewProjectName("");
    // 预设附件要等上面清空草稿之后再放，否则会被一起清掉
    if (!editing && presetFiles && presetFiles.length > 0) {
      const files = presetFiles;
      setTimeout(() => void attachmentsRef.current?.addFiles(files), 0);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- discardDraftAttachments / resetRecognition 每次渲染都是新函数，加进来会反复重置
  }, [open, editing, presetPriority, presetImportant, presetDueDate, presetCategoryId, presetTitle, presetFiles]);

  /** 拉候选笔记：keyword 空 → 最近 8 条，非空 → 模糊搜前 10 条 */
  const loadNoteCandidates = useCallback(async (keyword: string) => {
    setNoteLoading(true);
    try {
      const result = await noteApi.list({
        page: 1,
        page_size: keyword.trim() ? 10 : 8,
        keyword: keyword.trim() || undefined,
        with_content: false,
      });
      setNoteOptions(result.items);
    } catch (e) {
      console.error("加载笔记候选失败:", e);
      setNoteOptions([]);
    } finally {
      setNoteLoading(false);
    }
  }, []);

  /** 防抖搜索 */
  const handleNoteSearch = useCallback(
    (v: string) => {
      setNoteQuery(v);
      if (noteSearchTimerRef.current) clearTimeout(noteSearchTimerRef.current);
      noteSearchTimerRef.current = setTimeout(() => {
        loadNoteCandidates(v);
      }, 300);
    },
    [loadNoteCandidates],
  );

  // 打开笔记选择器时加载"最近"
  useEffect(() => {
    if (!notePickerOpen) return;
    setNoteQuery("");
    loadNoteCandidates("");
  }, [notePickerOpen, loadNoteCandidates]);

  // 卸载清 timer
  useEffect(
    () => () => {
      if (noteSearchTimerRef.current) clearTimeout(noteSearchTimerRef.current);
    },
    [],
  );

  /** 打开行内笔记选择器（原地下拉） */
  function handleAddNoteLink() {
    setNotePickerOpen(true);
  }

  /** 选中笔记：加到 links，清空 select 值，保持下拉开，让用户继续选 */
  function handleNoteSelect(note: Note) {
    if (links.some((l) => l.kind === "note" && l.target === String(note.id))) {
      message.info("该笔记已关联");
    } else {
      setLinks((prev) => [
        ...prev,
        { kind: "note", target: String(note.id), label: note.title },
      ]);
    }
    // 清空搜索词 + 重新拉"最近"
    setNoteQuery("");
    loadNoteCandidates("");
    // 重新 focus 输入框，保持下拉打开
    setTimeout(() => noteSelectRef.current?.focus(), 0);
  }

  /**
   * 关联本地路径：directory=true 选目录，false 选文件。
   * 存储都走 kind="path"，点击时走 openPath，文件/目录均可用系统默认应用打开。
   */
  async function handleAddPathLink(directory: boolean) {
    try {
      const picked = await openDialog({ directory, multiple: false });
      if (!picked || typeof picked !== "string") return;
      const label = picked.split(/[\\/]/).filter(Boolean).pop() ?? picked;
      setLinks((prev) => [...prev, { kind: "path", target: picked, label }]);
    } catch (e) {
      message.error(`选择${directory ? "目录" : "文件"}失败: ${e}`);
    }
  }

  /**
   * 下拉内联新建项目：只收名称，颜色按现有项目数轮转取预设色（避免清一色）。
   * 起始/结束日期、描述等高级字段留给甘特图视图的"项目管理"补充。
   * 创建成功后刷新项目列表并自动选中新项目。
   */
  async function handleCreateProject() {
    const name = newProjectName.trim();
    if (!name) {
      message.warning("请输入项目名称");
      return;
    }
    setProjectSaving(true);
    try {
      const color =
        PROJECT_PRESET_COLORS[projects.length % PROJECT_PRESET_COLORS.length];
      const newId = await projectApi.create({ name, color });
      const list = await projectApi.list(false);
      setProjects(list);
      setProjectId(newId);
      setNewProjectName("");
      setProjectCreating(false);
      message.success("项目已创建并选中");
    } catch (e) {
      message.error(`创建项目失败: ${e}`);
    } finally {
      setProjectSaving(false);
    }
  }

  function handleAddUrlLink() {
    const trimmed = urlInput.trim();
    if (!trimmed) return;
    setLinks((prev) => [
      ...prev,
      { kind: "url", target: trimmed, label: trimmed },
    ]);
    setUrlInput("");
    setUrlInputOpen(false);
  }

  function removeLink(idx: number) {
    setLinks((prev) => prev.filter((_, i) => i !== idx));
  }

  async function handleSave() {
    if (!title.trim()) {
      message.warning("请填写任务标题");
      return;
    }
    // 按钮已禁用，这里兜住标题框回车保存的入口
    if (attachmentsBusy) {
      message.info("图片还在读取，稍等片刻再保存");
      return;
    }
    setSaving(true);
    try {
      const dueStr = dueDate ? dueDate.format("YYYY-MM-DD HH:mm:ss") : null;
      const startStr = startDate ? startDate.format("YYYY-MM-DD") : null;
      const repeatPayload = buildRepeatPayload({
        mode: repeatMode,
        unit: customUnit,
        interval: customInterval,
        weekdays: customWeekdays,
        endMode,
        until: repeatUntil,
        count: repeatCount,
      });
      if (isEdit && editing) {
        await taskApi.update(editing.id, {
          title: title.trim(),
          description: description.trim() || null,
          priority,
          important,
          due_date: dueStr ?? undefined,
          clear_due_date: !dueStr,
          remind_before_minutes: remindBefore ?? undefined,
          clear_remind_before_minutes: remindBefore === null,
          category_id: categoryId ?? undefined,
          clear_category_id: categoryId === null,
          project_id: projectId ?? undefined,
          clear_project_id: projectId === null,
          start_date: startStr ?? undefined,
          clear_start_date: !startStr,
          ...repeatPayload.update,
        });
        // 更新 links：简单策略——删除所有旧的，再加新的
        for (const l of editing.links) {
          await taskApi.removeLink(l.id).catch(() => {});
        }
        for (const l of links) {
          await taskApi.addLink(editing.id, l).catch(() => {});
        }
        message.success("已保存");
      } else {
        const newTaskId = await taskApi.create({
          title: title.trim(),
          description: description.trim() || null,
          priority,
          important,
          due_date: dueStr,
          remind_before_minutes: remindBefore,
          category_id: categoryId,
          project_id: projectId,
          start_date: startStr,
          links,
          ...repeatPayload.create,
        });
        if (draftAttachments.length > 0) {
          const flushed = draftAttachments;
          const failedAtt = await flushDraftAttachments(newTaskId, flushed);
          // 只移除已上传的那批：上传期间用户若又粘了图（连续新建场景），留给下一条
          setDraftAttachments((prev) => prev.filter((d) => !flushed.includes(d)));
          if (failedAtt > 0) message.warning(`${failedAtt} 个附件上传失败`);
        }
        // 草稿子任务：主任务落库后顺序创建，失败也不阻断主任务（仅 warn）
        if (draftSubtasks.length > 0) {
          let failed = 0;
          for (const sub of draftSubtasks) {
            try {
              await taskApi.create({
                title: sub.title,
                priority: 1,
                parent_task_id: newTaskId,
                // 子任务的时间就是「到点提醒」（与 SubtaskList 同语义）
                ...(sub.due ? { due_date: sub.due, remind_before_minutes: 0 } : {}),
              });
            } catch {
              failed++;
            }
          }
          if (failed > 0) {
            message.warning(`已创建主任务，但 ${failed} 条子任务创建失败`);
          } else {
            message.success(`已创建（含 ${draftSubtasks.length} 条子任务）`);
          }
        } else {
          message.success("已创建");
        }
      }
      if (continuous && !isEdit) {
        // 连续新建：保留紧急度和截止时间，清空标题/描述/关联/草稿子任务
        setTitle("");
        setDescription("");
        setLinks([]);
        setDraftSubtasks([]);
        setDraftSubInput("");
        // 上一条的识别卡片 / 撤销快照不能带到下一条，否则撤销会把上一条的内容还原回来
        resetRecognition();
        onSaved();
      } else {
        onSaved();
      }
    } catch (e) {
      message.error(`保存失败: ${e}`);
    } finally {
      setSaving(false);
    }
  }

  type DraftSub = { title: string; due?: string };
  type FormSnapshot = {
    title: string;
    dueDate: Dayjs | null;
    startDate: Dayjs | null;
    dateMode: "single" | "range";
    remindBefore: number | null;
    important: boolean;
    priority: TaskPriority;
    draftSubtasks: DraftSub[];
  };

  /**
   * 当前表单的实时值。AI 识别是异步的，回来时闭包里的 state 早就旧了，
   * 要判断「用户在等 AI 期间有没有改过表单」只能读这里。渲染时同步赋值，保证总是最新。
   */
  const formRef = useRef<FormSnapshot>(null as unknown as FormSnapshot);
  formRef.current = {
    title,
    dueDate,
    startDate,
    dateMode,
    remindBefore,
    important,
    priority,
    draftSubtasks,
  };

  /** 最近一次识别前的表单快照：撤销时整体还原（只回到最近一次识别前） */
  const preRecognizeRef = useRef<FormSnapshot | null>(null);
  /**
   * 最近一次识别实际写进表单的值：与 formRef 比较即可知道用户之后有没有手动改过。
   * `added` 是这次识别新加的草稿子任务对象（按引用识别），重新识别同一段文字时据此去重。
   */
  const appliedRef = useRef<{
    title: string;
    due: string | null;
    start: string | null;
    subtasks: DraftSub[] | null;
    added: DraftSub[];
    text: string;
  } | null>(null);
  /**
   * 识别请求序号：每次新识别 / 撤销 / 收起 / 关弹窗 / 连续新建都会 +1。
   * AI 返回时序号对不上就说明这次结果已经过期，直接丢弃，避免慢请求覆盖用户后来的操作。
   */
  const recognizeSeqRef = useRef(0);

  const fmtDay = (d: Dayjs | null) => (d ? d.format("YYYY-MM-DD HH:mm") : null);

  /** 用户在最近一次识别回填之后是否改过标题 / 时间 / 子任务 */
  function formChangedSinceApplied(): boolean {
    const a = appliedRef.current;
    if (!a) return false;
    const cur = formRef.current;
    if (cur.title !== a.title) return true;
    if (fmtDay(cur.dueDate) !== a.due) return true;
    if (fmtDay(cur.startDate) !== a.start) return true;
    if (a.subtasks) {
      if (cur.draftSubtasks.length !== a.subtasks.length) return true;
      if (cur.draftSubtasks.some((s, i) => s !== a.subtasks![i])) return true;
    }
    return false;
  }

  /** 作废进行中的识别并清掉卡片 / 快照（不改表单内容） */
  function resetRecognition() {
    recognizeSeqRef.current++;
    setAiRecognizing(false);
    setRecognized(null);
    preRecognizeRef.current = null;
    appliedRef.current = null;
  }

  /**
   * 开始一次新识别，返回作为回填基准的快照：
   * - 上次识别后表单没动过 → 沿用上次的快照（本次只是替换上次的识别结果，撤销仍回到最初）
   * - 动过 → 以当前表单为基准重拍，用户在两次识别之间的手动修改不会被吞掉；
   *   若识别的是同一段文字，先剔除上次识别加进来的子任务，避免重复
   */
  function beginRecognition(text: string): FormSnapshot {
    const prevBase = preRecognizeRef.current;
    const applied = appliedRef.current;
    if (prevBase && applied && !formChangedSinceApplied()) return prevBase;
    const cur = formRef.current;
    const base: FormSnapshot = {
      ...cur,
      draftSubtasks:
        applied && applied.text === text
          ? cur.draftSubtasks.filter((s) => !applied.added.includes(s))
          : cur.draftSubtasks,
    };
    preRecognizeRef.current = base;
    return base;
  }

  function dueToDayjs(d: DueTime): Dayjs {
    // 原文没写几点就用设置里的默认时间，与手动选日期一致
    const [h, m] = (d.time ?? defaultTime).split(":").map(Number);
    return dayjs(d.date).hour(h ?? 9).minute(m ?? 0).second(0);
  }

  /** 只改时间（卡片上点别的候选时间也走这里） */
  function applyDue(due: DueTime | null, start: string | null | undefined) {
    const base = preRecognizeRef.current;
    if (!due) return;
    setDueDate(dueToDayjs(due));
    if (start) {
      setStartDate(dayjs(start));
      setDateMode("range");
    } else if (base) {
      setStartDate(base.startDate);
      setDateMode(base.dateMode);
    }
  }

  /** 把识别结果回填表单：只填识别出的项；子任务只在新建时加（编辑时子任务是真实数据） */
  function applyRecognition(
    r: RecognizedTask,
    source: RecognizeSource,
    base: FormSnapshot,
    text: string,
    aiNote: string | null = null,
  ) {
    const nextTitle = r.title ? normalizeTaskTitle(r.title) : base.title;
    const nextDue = r.due ? dueToDayjs(r.due) : base.dueDate;
    const nextStart = r.due ? (r.start ? dayjs(r.start) : base.startDate) : base.startDate;
    setTitle(nextTitle);
    setDueDate(nextDue);
    setStartDate(nextStart);
    setDateMode(r.due && r.start ? "range" : base.dateMode);
    setRemindBefore(r.due && r.remindBefore != null ? r.remindBefore : base.remindBefore);
    setImportant(r.important || base.important);
    setPriority(r.urgent ? 0 : base.priority);
    let subtasks: DraftSub[] | null = null;
    let added: DraftSub[] = [];
    if (!isEdit) {
      added = r.subtasks.map((st) => ({
        title: st.title,
        due: st.due ? dueToDayjs(st.due).format("YYYY-MM-DD HH:mm:ss") : undefined,
      }));
      subtasks = [...base.draftSubtasks, ...added];
      setDraftSubtasks(subtasks);
    }
    appliedRef.current = {
      title: nextTitle,
      due: fmtDay(nextDue),
      start: fmtDay(nextStart),
      subtasks,
      added,
      text,
    };
    setRecognized({ r, source, picked: 0, aiNote, text, pendingAi: null });
  }

  function undoRecognition() {
    const base = preRecognizeRef.current;
    if (base) {
      setTitle(base.title);
      setDueDate(base.dueDate);
      setStartDate(base.startDate);
      setDateMode(base.dateMode);
      setRemindBefore(base.remindBefore);
      setImportant(base.important);
      setPriority(base.priority);
      setDraftSubtasks(base.draftSubtasks);
    }
    resetRecognition();
  }

  /**
   * AI 结构化结果 → 与本地同形，好共用卡片；本地的日期候选保留，方便用户在两者间切换。
   * AI 没给出的字段（没识别出时间、没拆子任务等）沿用本地规则结果，
   * 不能因为 AI 漏了一项就把本地已回填的值退回到识别前。
   */
  function fromAi(ai: AiRecognizedTask, local: RecognizedTask, text: string): RecognizedTask {
    const toDue = (s?: string | null): DueTime | null =>
      s ? { date: s.slice(0, 10), time: s.length > 10 ? s.slice(11, 16) : null } : null;
    const aiDue = toDue(ai.dueDate);
    const due = aiDue ?? local.due;
    const start = aiDue ? (ai.startDate ? ai.startDate.slice(0, 10) : null) : local.start;
    const aiCandidate = aiDue
      ? [
          {
            ...aiDue,
            start: start ?? undefined,
            role: start ? ("range" as const) : ("deadline" as const),
            past: false,
            label: "AI 判断",
            score: 99,
          },
        ]
      : [];
    const aiSubtasks = (ai.subtasks ?? []).map((st) => ({ title: st.title, due: toDue(st.dueDate) }));
    return {
      title: ai.title?.trim() || local.title,
      due,
      start,
      remindBefore: aiDue ? (ai.remindBefore ?? local.remindBefore) : local.remindBefore,
      important: !!ai.important || local.important,
      // AI 常把「务必按时」当成紧急：只有原文写了紧急类词语，或截止就在两天内，才采纳 priority=0
      urgent:
        local.urgent ||
        (ai.priority === 0 &&
          (/紧急|加急|特急|立即|马上|尽快|火速/.test(text) ||
            (!!due && dayjs(due.date).diff(dayjs().startOf("day"), "day") <= 2))),
      location: ai.location ?? local.location,
      subtasks: aiSubtasks.length > 0 ? aiSubtasks : local.subtasks,
      candidates: [...aiCandidate, ...local.candidates],
      confident: true,
    };
  }

  /** 应用挂起的 AI 结果（AI 返回时用户已改过表单，由用户点按钮决定） */
  function applyPendingAi() {
    const cur = recognized;
    if (!cur?.pendingAi) return;
    recognizeSeqRef.current++;
    applyRecognition(cur.pendingAi, "ai", beginRecognition(cur.text), cur.text);
  }

  /**
   * 识别一段通知：本地规则立刻回填；按设置决定是否再走 AI。
   * auto 模式下 AI 失败（没配模型 / 网络）不打扰用户，保留本地结果并在卡片上轻提示。
   */
  async function runRecognize(text: string, forceAi = false) {
    const seq = ++recognizeSeqRef.current;
    const base = beginRecognition(text);
    const local = recognizeTask(text);
    applyRecognition(local, "local", base, text);
    const useAi = forceAi || recognizeMode === "ai" || (recognizeMode === "auto" && !local.confident);
    if (!useAi) return;
    setAiRecognizing(true);
    try {
      const ai = await aiPlanApi.recognizeTask(text);
      // 期间又识别了一次 / 撤销 / 收起 / 关了弹窗：这份结果已过期
      if (seq !== recognizeSeqRef.current) return;
      const merged = fromAi(ai, local, text);
      if (formChangedSinceApplied()) {
        // 用户在等 AI 时已经动手改了：不覆盖，挂到卡片下方让用户自己决定
        setRecognized((prev) => (prev ? { ...prev, pendingAi: merged } : prev));
      } else {
        applyRecognition(merged, "ai", base, text);
      }
    } catch (e) {
      if (seq !== recognizeSeqRef.current) return;
      if (forceAi || recognizeMode === "ai") {
        message.error(`AI 识别失败：${e}（需先在设置里配置模型服务）`);
      }
      setRecognized((prev) =>
        prev ? { ...prev, aiNote: "AI 暂不可用，已使用本地规则结果" } : prev,
      );
    } finally {
      if (seq === recognizeSeqRef.current) setAiRecognizing(false);
    }
  }

  const addMenu: MenuProps = {
    items: [
      { key: "note", icon: <NotebookText size={14} />, label: "笔记" },
      { key: "file", icon: <FileIcon size={14} />, label: "本地文件" },
      { key: "path", icon: <FolderIcon size={14} />, label: "本地目录" },
      { key: "url", icon: <LinkIcon size={14} />, label: "外部链接" },
    ],
    onClick: ({ key }) => {
      if (key === "note") handleAddNoteLink();
      else if (key === "file") handleAddPathLink(false);
      else if (key === "path") handleAddPathLink(true);
      else {
        setUrlInputOpen(true);
      }
    },
  };

  return (
    <>
    <Modal
      title={isEdit ? "编辑任务" : "新建任务"}
      open={open}
      onCancel={onClose}
      // 720：附件条 / 识别卡片 / 时间区按钮一行放得下，分类与项目可并排；
      // 再宽在 1280 宽的笔记本上会显得空。高度随窗口走，少滚动
      width={720}
      destroyOnHidden
      // 编辑型 Modal 防误关：点遮罩不关闭（避免填到一半误点关 Modal 丢失编辑）；
      // Esc 仍可关（桌面应用预期行为，配合"取消"按钮）
      maskClosable={false}
      styles={{
        body: { maxHeight: "calc(100vh - 240px)", overflowY: "auto", paddingRight: 12 },
      }}
      footer={
        <div className="flex items-center justify-between">
          <Checkbox
            checked={continuous}
            onChange={(e) => setContinuous(e.target.checked)}
            disabled={isEdit}
          >
            <span className="text-xs">保存后继续新建下一条</span>
          </Checkbox>
          <Space>
            <Button onClick={onClose}>取消</Button>
            <Button
              type="primary"
              loading={saving}
              // 附件条还在读外链 / 本地图片时先等它读完，否则这些图不会随任务保存
              disabled={attachmentsBusy}
              title={attachmentsBusy ? "图片读取中…" : undefined}
              onClick={handleSave}
            >
              保存
            </Button>
          </Space>
        </div>
      }
    >
      <div className="flex flex-col gap-4 pt-1">
        {recognized && (
          <RecognizeResultCard
            result={recognized.r}
            source={recognized.source}
            picked={recognized.picked}
            onPick={(i) => {
              const c = recognized.r.candidates[i];
              if (!c) return;
              applyDue({ date: c.date, time: c.time }, c.start);
              setRecognized({ ...recognized, picked: i });
            }}
            onUndo={undoRecognition}
            // 收起 = 认可当前内容：作废还在跑的 AI，免得它回来又改表单
            onClose={resetRecognition}
            // 用卡片对应的那段原文重识别（标题框粘贴时描述里可能还有别的内容）
            onAiRetry={() => void runRecognize(recognized.text, true)}
            aiLoading={aiRecognizing}
            aiNote={recognized.aiNote}
            subtasksApplied={!isEdit}
          />
        )}
        {recognized?.pendingAi && (
          <div
            className="-mt-2 flex items-center gap-2 text-xs"
            style={{ color: token.colorTextSecondary }}
          >
            <span>AI 结果已返回，因你修改过表单未自动覆盖</span>
            <Button
              type="link"
              size="small"
              style={{ fontSize: 12, padding: 0, height: 20 }}
              onClick={applyPendingAi}
            >
              应用 AI 结果
            </Button>
          </div>
        )}
        {/* 标题 */}
        <div>
          <div
            className="text-[11px] mb-1"
            style={{ color: token.colorTextSecondary }}
          >
            标题 <span style={{ color: token.colorError }}>*</span>
          </div>
          {/* 标题框随字数自动长高，5 行封顶后内部滚动——长标题不用再在单行里左右拖着看。
              TextArea 不支持 suffix，麦克风改成绝对定位钉在右下角（paddingRight 给它留位）。 */}
          <div className="relative">
            <Input.TextArea
              autoFocus
              placeholder="做什么？"
              value={title}
              onChange={(e) => setTitle(normalizeTaskTitle(e.target.value))}
              onKeyDown={(e) => {
                // Enter 保存，沿用单行框的肌肉记忆；preventDefault 挡掉 TextArea 默认的插入换行。
                // isComposing 判断不能省：中文输入法选词时的回车不该把半截拼音存成任务。
                if (
                  e.key === "Enter" &&
                  !e.shiftKey &&
                  !e.nativeEvent.isComposing
                ) {
                  e.preventDefault();
                  void handleSave();
                }
              }}
              // 像快递地址识别：往标题粘一整段通知 → 原文进描述，标题 / 截止时间自动回填
              onPaste={(e) => {
                const text = e.clipboardData.getData("text/plain").trim();
                if (text.length < 30 && !text.includes("\n")) {
                  // 截图 / 短文字带图：图片进附件条，短文字照常粘进标题。
                  // 弹窗打开时焦点默认就在标题框，以前这里直接 return，粘截图没有任何反应
                  attachmentsRef.current?.handlePaste(e, { keepText: true });
                  return;
                }
                attachmentsRef.current?.handlePaste(e, { keepText: true });
                e.preventDefault();
                setDescription((prev) => (prev.trim() ? `${prev}\n${text}` : text));
                void runRecognize(text);
              }}
              autoSize={{ minRows: 1, maxRows: 5 }}
              style={{ fontSize: 15, paddingRight: 32, resize: "none" }}
              // 不用 allowClear：TextArea 的清除图标钉死在右上角，框只有一行高（32px）时
              // 正好压住右下角的麦克风。标题清空用 Ctrl+A 退格即可，语音入口更值得留。
            />
            {/* 定位套在外层 span 上而不是直接给 MicButton 加 .absolute：
                antd 的 .ant-btn 自带 position:relative（波纹要用），同为单类选择器时
                谁赢取决于 CSS 注入顺序，不可靠；内联样式没有这个问题。 */}
            <span style={{ position: "absolute", right: 4, bottom: 4 }}>
              <MicButton
                stripTrailingPunctuation
                onTranscribed={(text) =>
                  setTitle((prev) =>
                    normalizeTaskTitle(prev ? `${prev} ${text}` : text),
                  )
                }
              />
            </span>
          </div>
        </div>

        {/* 描述 + 附件：紧跟标题，读任务时先看到「做什么」再看「细节」 */}
        <div>
          <div
            className="text-[11px] mb-1 flex items-center justify-between"
            style={{ color: token.colorTextSecondary }}
          >
            <span>描述（可选，可直接粘贴截图）</span>
            <span className="flex items-center gap-1">
              {description.trim() && (
                <>
                  <Button
                    type="link"
                    size="small"
                    style={{ fontSize: 11, paddingInline: 4, height: 20 }}
                    title="从描述里识别标题、时间、子任务（按设置里的识别方式）"
                    onClick={() => void runRecognize(description)}
                  >
                    识别
                  </Button>
                  <Button
                    type="link"
                    size="small"
                    loading={aiRecognizing}
                    style={{ fontSize: 11, paddingInline: 4, height: 20 }}
                    title="用 AI 识别标题、时间、子任务、紧急度（需配置模型服务）"
                    onClick={() => void runRecognize(description, true)}
                  >
                    AI 识别
                  </Button>
                </>
              )}
              <MicButton
                onTranscribed={(text) =>
                  setDescription((prev) => (prev ? `${prev}\n${text}` : text))
                }
              />
            </span>
          </div>
          <Input.TextArea
            autoSize={{ minRows: 2, maxRows: 8 }}
            placeholder="备注 / 上下文"
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            // 粘贴截图 / 文件 → 进附件条；图文混合（网页、微信）→ 文字进描述、图片进附件条
            onPaste={(e) => {
              attachmentsRef.current?.handlePaste(e, { keepText: true });
            }}
          />
          <div className="mt-2">
            <TaskAttachments
              ref={attachmentsRef}
              taskId={editing?.id ?? null}
              drafts={draftAttachments}
              onDraftsChange={setDraftAttachments}
              onBusyChange={setAttachmentsBusy}
            />
          </div>
        </div>

        {/* 紧急度 + 重要性 */}
        <div className="flex items-center gap-4">
          <div>
            <div className="text-[11px] mb-1" style={{ color: token.colorTextSecondary }}>
              紧急度
            </div>
            <Segmented
              value={priority}
              onChange={(v) => setPriority(v as TaskPriority)}
              options={[
                {
                  label: (
                    <span className="flex items-center gap-1">
                      <span
                        className="inline-block w-2 h-2 rounded-full"
                        style={{ background: token.colorError }}
                      />
                      紧急
                    </span>
                  ),
                  value: 0,
                },
                {
                  label: (
                    <span className="flex items-center gap-1">
                      <span
                        className="inline-block w-2 h-2 rounded-full"
                        style={{ background: token.colorPrimary }}
                      />
                      一般
                    </span>
                  ),
                  value: 1,
                },
                {
                  label: (
                    <span className="flex items-center gap-1">
                      <span
                        className="inline-block w-2 h-2 rounded-full"
                        style={{ background: token.colorTextQuaternary }}
                      />
                      不急
                    </span>
                  ),
                  value: 2,
                },
              ]}
            />
          </div>
          <div>
            <div className="text-[11px] mb-1" style={{ color: token.colorTextSecondary }}>
              重要性（可选）
            </div>
            <Checkbox
              checked={important}
              onChange={(e) => setImportant(e.target.checked)}
            >
              <span className="text-xs">标记为重要</span>
            </Checkbox>
          </div>
        </div>

        {/* 分类 + 项目并排（弹窗加宽后一行放得下，少一屏滚动） */}
        <div className="grid grid-cols-2 gap-4">
        <div className="min-w-0">
          <div className="text-[11px] mb-1" style={{ color: token.colorTextSecondary }}>
            分类（可选）
          </div>
          {/* v66 多级分类：树形选择，父子都能选 */}
          <TreeSelect
            value={categoryId ?? undefined}
            onChange={(v) => setCategoryId((v as number | undefined) ?? null)}
            allowClear
            placeholder="未分类"
            style={{ width: "100%" }}
            treeDefaultExpandAll
            treeData={categoryTreeSelectData(categories)}
            treeTitleRender={(n) => (
              <span className="inline-flex items-center gap-2">
                <span
                  style={{
                    display: "inline-block",
                    width: 10,
                    height: 10,
                    borderRadius: 999,
                    background: (n as { color?: string }).color,
                  }}
                />
                {String((n as { title?: unknown }).title ?? "")}
              </span>
            )}
          />
        </div>

        {/* 项目（v41）— 配合甘特图。起始日已并入下方「时间」区（时间段模式） */}
        <div className="min-w-0">
          <div>
            <div className="text-[11px] mb-1" style={{ color: token.colorTextSecondary }}>
              项目（可选，配合甘特图）
            </div>
            <Select
              value={projectId}
              onChange={(v) => setProjectId(v ?? null)}
              allowClear
              placeholder="无项目"
              style={{ width: "100%" }}
              options={[
                {
                  value: null,
                  label: <span style={{ color: token.colorTextTertiary }}>无项目</span>,
                },
                ...projects.map((p) => ({
                  value: p.id,
                  label: (
                    <span className="inline-flex items-center gap-2">
                      <span
                        style={{
                          display: "inline-block",
                          width: 10,
                          height: 10,
                          borderRadius: 2,
                          background: p.color,
                        }}
                      />
                      {p.name}
                    </span>
                  ),
                })),
              ]}
              popupRender={(menu) => (
                <div>
                  {menu}
                  <div
                    style={{
                      borderTop: `1px solid ${token.colorBorderSecondary}`,
                      marginTop: 4,
                      paddingTop: 4,
                    }}
                  >
                    {projectCreating ? (
                      <div
                        className="flex items-center gap-1 px-2 py-1"
                        // 阻止 mousedown 冒泡，避免点输入框时下拉收起
                        onMouseDown={(e) => e.preventDefault()}
                      >
                        <Input
                          autoFocus
                          size="small"
                          value={newProjectName}
                          onChange={(e) => setNewProjectName(e.target.value)}
                          onPressEnter={(e) => {
                            e.stopPropagation();
                            void handleCreateProject();
                          }}
                          placeholder="项目名称，回车创建"
                          maxLength={64}
                          disabled={projectSaving}
                        />
                        <Button
                          size="small"
                          type="primary"
                          loading={projectSaving}
                          onClick={() => void handleCreateProject()}
                        >
                          创建
                        </Button>
                        <Button
                          size="small"
                          type="text"
                          onClick={() => {
                            setProjectCreating(false);
                            setNewProjectName("");
                          }}
                        >
                          取消
                        </Button>
                      </div>
                    ) : (
                      <div className="flex items-center justify-between gap-1">
                        <Button
                          type="text"
                          size="small"
                          icon={<Plus size={12} />}
                          style={{ flex: 1, justifyContent: "flex-start" }}
                          onMouseDown={(e) => e.preventDefault()}
                          onClick={() => setProjectCreating(true)}
                        >
                          新建项目
                        </Button>
                        <Button
                          type="text"
                          size="small"
                          icon={<Settings size={12} />}
                          style={{ color: token.colorTextTertiary }}
                          onMouseDown={(e) => e.preventDefault()}
                          onClick={() => setProjectManageOpen(true)}
                          title="项目管理（改名 / 改色 / 归档 / 删除）"
                        >
                          管理
                        </Button>
                      </div>
                    )}
                  </div>
                </div>
              )}
            />
          </div>
        </div>
        </div>

        {/* 时间：日期（单个截止时刻）/ 时间段（起止区间）—— 同一组字段的两种录入形态 */}
        <div>
          <div className="flex items-center justify-between mb-1">
            <div className="text-[11px]" style={{ color: token.colorTextSecondary }}>
              {dateMode === "range" ? "时间段" : "截止时间"}
            </div>
            <Segmented
              size="small"
              value={dateMode}
              onChange={(v) => {
                const next = v as "single" | "range";
                setDateMode(next);
                // 切回「日期」时清掉开始日：否则会留下一个界面上看不见、
                // 却仍然生效（甘特图 / 日历跨天条会用到）的区间左端
                if (next === "single") setStartDate(null);
              }}
              options={[
                { label: "日期", value: "single" },
                { label: "时间段", value: "range" },
              ]}
            />
          </div>

          {dateMode === "range" && (
            <div className="flex items-center gap-2 mb-2">
              <span
                className="text-xs shrink-0"
                style={{ color: token.colorTextSecondary, width: 28 }}
              >
                开始
              </span>
              <DatePicker
                value={startDate}
                onChange={(v) => setStartDate(v)}
                format="YYYY-MM-DD"
                placeholder="开始日期"
                style={{ flex: 1, minWidth: 160 }}
                allowClear
                // 开始日只存日期（后端 start_date 是 'YYYY-MM-DD'，甘特图条左端）
                disabledDate={(d) => (dueDate ? d.isAfter(dueDate, "day") : false)}
              />
            </div>
          )}

          <div className="flex items-center gap-2 flex-wrap">
            {dateMode === "range" && (
              <span
                className="text-xs shrink-0"
                style={{ color: token.colorTextSecondary, width: 28 }}
              >
                结束
              </span>
            )}
            <DatePicker
              value={dueDate}
              onChange={(v) => setDueDate(v ? applyDate(v) : null)}
              format="YYYY-MM-DD"
              placeholder="选择日期"
              style={{ flex: 1, minWidth: 160 }}
            />
            <Button size="small" onClick={() => setDueDate(applyDate(dayjs()))}>
              今天
            </Button>
            <Button
              size="small"
              onClick={() => setDueDate(applyDate(dayjs().add(1, "day")))}
            >
              明天
            </Button>
            <Button
              size="small"
              onClick={() =>
                setDueDate(
                  applyDate(
                    dayjs().day(6).isBefore(dayjs())
                      ? dayjs().day(6).add(7, "day")
                      : dayjs().day(6),
                  ),
                )
              }
            >
              本周末
            </Button>
            {dueDate && (
              <Button size="small" danger type="text" onClick={() => setDueDate(null)}>
                清空
              </Button>
            )}
          </div>
          {/* 时间选择器：始终显示，默认填充设置中的"默认提醒时刻" */}
          {dueDate && (
            <div className="flex items-center gap-2 flex-wrap mt-2">
              <span className="text-xs" style={{ color: token.colorTextSecondary }}>
                时间
              </span>
              <DatePicker
                picker="time"
                value={dueDate}
                onChange={(v) => v && setDueDate(v)}
                format="HH:mm"
                minuteStep={5}
                allowClear={false}
                style={{ width: 120 }}
              />
              <span className="text-[11px]" style={{ color: token.colorTextTertiary }}>
                默认 {defaultTime}（
                <Typography.Link
                  onClick={handleGoSettingsTaskReminder}
                  style={{ fontSize: 11 }}
                >
                  去设置中修改
                </Typography.Link>
                ）
              </span>
            </div>
          )}
        </div>

        {/* 提醒 */}
        <div>
          <div className="text-[11px] mb-1" style={{ color: token.colorTextSecondary }}>
            提醒
          </div>
          <Select
            value={remindBefore}
            onChange={setRemindBefore}
            disabled={!dueDate}
            style={{ width: 200 }}
            options={[
              { value: null, label: "不提醒" },
              { value: 0, label: "准时提醒" },
              { value: 15, label: "提前 15 分钟" },
              { value: 30, label: "提前 30 分钟" },
              { value: 60, label: "提前 1 小时" },
              { value: 180, label: "提前 3 小时" },
              { value: 1440, label: "提前 1 天" },
              { value: 10080, label: "提前 1 周" },
            ]}
          />
          {reminderAt && (
            <div className="text-[11px] mt-1" style={{ color: token.colorTextTertiary }}>
              {reminderAt.isBefore(dayjs()) ? (
                <span style={{ color: token.colorWarning }}>
                  提醒时刻 {formatReminderAt(reminderAt)} 已过，保存后不会再提醒
                </span>
              ) : (
                <>将于 <strong style={{ color: token.colorText }}>{formatReminderAt(reminderAt)}</strong> 提醒</>
              )}
            </div>
          )}
        </div>

        {/* 重复 */}
        <div>
          <div className="text-[11px] mb-1" style={{ color: token.colorTextSecondary }}>
            重复
          </div>
          <div className="flex items-center gap-2 flex-wrap">
            <Select
              value={repeatMode}
              onChange={setRepeatMode}
              disabled={!dueDate}
              style={{ width: 140 }}
              options={[
                { value: "none", label: "不重复" },
                { value: "daily", label: "每天" },
                { value: "weekdays", label: "工作日" },
                { value: "weekly", label: "每周" },
                { value: "monthly", label: "每月" },
                { value: "custom", label: "自定义" },
              ]}
            />
            {repeatMode === "custom" && (
              <>
                <span className="text-xs" style={{ color: token.colorTextSecondary }}>
                  每
                </span>
                <InputNumber
                  min={1}
                  max={365}
                  value={customInterval}
                  onChange={(v) => setCustomInterval(Math.max(1, Number(v) || 1))}
                  style={{ width: 70 }}
                />
                <Select
                  value={customUnit}
                  onChange={setCustomUnit}
                  style={{ width: 70 }}
                  options={[
                    { value: "day", label: "天" },
                    { value: "week", label: "周" },
                    { value: "month", label: "月" },
                  ]}
                />
              </>
            )}
          </div>
          {/* 自定义 + 周：星期多选 */}
          {repeatMode === "custom" && customUnit === "week" && (
            <div className="mt-2">
              <Checkbox.Group
                value={customWeekdays}
                onChange={(v) => setCustomWeekdays(v as number[])}
                options={WEEKDAY_OPTIONS}
              />
              <div className="text-[10px] mt-1" style={{ color: token.colorTextTertiary }}>
                不选则沿用截止日的星期
              </div>
            </div>
          )}
          {/* 结束条件 */}
          {repeatMode !== "none" && (
            <div className="mt-2 flex items-center gap-2 flex-wrap">
              <span className="text-xs" style={{ color: token.colorTextSecondary }}>
                结束：
              </span>
              <Segmented
                size="small"
                value={endMode}
                onChange={(v) => setEndMode(v as EndMode)}
                options={[
                  { value: "never", label: "永不" },
                  { value: "until", label: "截至日期" },
                  { value: "count", label: "重复 N 次" },
                ]}
              />
              {endMode === "until" && (
                <DatePicker
                  size="small"
                  value={repeatUntil}
                  onChange={setRepeatUntil}
                  format="YYYY-MM-DD"
                  placeholder="YYYY-MM-DD"
                  style={{ width: 140 }}
                />
              )}
              {endMode === "count" && (
                <Space size={4}>
                  <InputNumber
                    size="small"
                    min={1}
                    max={9999}
                    value={repeatCount}
                    onChange={(v) => setRepeatCount(Math.max(1, Number(v) || 1))}
                    style={{ width: 80 }}
                  />
                  <span className="text-xs" style={{ color: token.colorTextSecondary }}>
                    次
                  </span>
                </Space>
              )}
            </div>
          )}
          {!dueDate && repeatMode === "none" && (
            <div className="text-[10px] mt-1" style={{ color: token.colorTextTertiary }}>
              需先选择截止时间才能设置重复
            </div>
          )}
        </div>

        {/* 关联 */}
        <div>
          <div className="text-[11px] mb-1" style={{ color: token.colorTextSecondary }}>
            关联
          </div>
          <div className="flex flex-wrap items-center gap-1">
            {links.map((l, idx) => {
              const icon =
                l.kind === "note" ? (
                  <NotebookText size={10} />
                ) : l.kind === "path" ? (
                  <FolderIcon size={10} />
                ) : (
                  <LinkIcon size={10} />
                );
              const color =
                l.kind === "note" ? "blue" : l.kind === "path" ? "purple" : "green";
              return (
                <Tag
                  key={idx}
                  color={color}
                  closable
                  onClose={() => removeLink(idx)}
                  style={{ display: "inline-flex", alignItems: "center", gap: 4 }}
                >
                  {icon}
                  <span className="truncate max-w-[240px]">{l.label || l.target}</span>
                </Tag>
              );
            })}
            {notePickerOpen ? (
              <Select
                ref={noteSelectRef}
                autoFocus
                open
                showSearch
                allowClear
                filterOption={false}
                placeholder="搜索笔记标题…"
                value={undefined}
                loading={noteLoading}
                searchValue={noteQuery}
                onSearch={handleNoteSearch}
                onDropdownVisibleChange={(v) => {
                  if (!v) setNotePickerOpen(false);
                }}
                onBlur={() => {
                  // blur 时如果下拉已关闭则退出选择模式
                  setTimeout(() => setNotePickerOpen(false), 150);
                }}
                notFoundContent={
                  noteLoading ? (
                    <span className="text-xs" style={{ color: token.colorTextTertiary }}>
                      加载中…
                    </span>
                  ) : noteQuery.trim() ? (
                    <span className="text-xs" style={{ color: token.colorTextTertiary }}>
                      没有匹配「{noteQuery}」的笔记
                    </span>
                  ) : (
                    <span className="text-xs" style={{ color: token.colorTextTertiary }}>
                      还没有笔记
                    </span>
                  )
                }
                style={{ width: 280 }}
                options={noteOptions.map((n) => ({
                  value: n.id,
                  label: n.title,
                  data: n,
                }))}
                optionRender={(opt) => {
                  const note = (opt.data as { data: Note }).data;
                  return (
                    <div className="flex items-center justify-between gap-2 py-0.5">
                      <span className="truncate flex-1 text-xs">
                        <NotebookText
                          size={10}
                          style={{
                            display: "inline",
                            marginRight: 4,
                            color: token.colorPrimary,
                            verticalAlign: -1,
                          }}
                        />
                        {renderHighlight(note.title, noteQuery, token.colorPrimary)}
                      </span>
                      <span
                        className="text-[10px] shrink-0"
                        style={{ color: token.colorTextTertiary }}
                      >
                        {relativeTime(note.updated_at)}
                      </span>
                    </div>
                  );
                }}
                onSelect={(v) => {
                  const note = noteOptions.find((n) => n.id === v);
                  if (note) handleNoteSelect(note);
                }}
                popupRender={(menu) => (
                  <div>
                    {!noteQuery.trim() && (
                      <div
                        className="px-3 pt-2 pb-1 text-[10px]"
                        style={{ color: token.colorTextTertiary }}
                      >
                        最近编辑
                      </div>
                    )}
                    {menu}
                  </div>
                )}
              />
            ) : urlInputOpen ? (
              <Input
                size="small"
                autoFocus
                value={urlInput}
                onChange={(e) => setUrlInput(e.target.value)}
                onPressEnter={handleAddUrlLink}
                onBlur={() => {
                  if (!urlInput.trim()) setUrlInputOpen(false);
                }}
                placeholder="粘贴 URL 回车确认"
                style={{ width: 240 }}
              />
            ) : (
              <Dropdown menu={addMenu} trigger={["click"]}>
                <Button size="small" type="dashed" icon={<Plus size={12} />}>
                  添加关联
                </Button>
              </Dropdown>
            )}
          </div>
        </div>

        {/* 子任务区：
            - 编辑现有主任务：用 SubtaskList 直接操作真实子任务
            - 新建主任务：草稿模式（本地数组，主任务落库后批量创建）
            - 编辑子任务（parent_task_id != null）：不展示（子任务不嵌套） */}
        {isEdit && editing && !editing.parent_task_id && (
          <SubtaskList
            parentTaskId={editing.id}
            onChanged={onSubtaskChanged}
          />
        )}
        {!isEdit && (
          <div className="flex flex-col gap-1">
            <div
              className="text-[11px]"
              style={{ color: token.colorTextSecondary }}
            >
              子任务（可选，主任务保存后一并创建）
              {draftSubtasks.length > 0 && (
                <span
                  className="ml-1"
                  style={{ color: token.colorTextTertiary }}
                >
                  · {draftSubtasks.length} 条
                </span>
              )}
            </div>
            {draftSubtasks.length > 0 && (
              <div className="flex flex-col gap-1">
                {draftSubtasks.map((sub, idx) => (
                  <div
                    key={idx}
                    className="flex items-center gap-2 group"
                    style={{
                      padding: "2px 6px",
                      borderRadius: 4,
                      background: token.colorFillQuaternary,
                    }}
                  >
                    <span
                      className="flex-1 truncate"
                      style={{ fontSize: 13 }}
                      title={sub.title}
                    >
                      {sub.title}
                    </span>
                    {sub.due && (
                      <span style={{ fontSize: 11, color: token.colorTextTertiary }}>
                        {sub.due.slice(5, 16).replace("-", "/")}
                      </span>
                    )}
                    <Button
                      type="text"
                      size="small"
                      icon={<X size={12} />}
                      onClick={() =>
                        setDraftSubtasks((prev) =>
                          prev.filter((_, i) => i !== idx),
                        )
                      }
                      className="opacity-0 group-hover:opacity-100"
                      style={{ color: token.colorTextTertiary }}
                    />
                  </div>
                ))}
              </div>
            )}
            <Input
              ref={draftSubInputRef}
              size="small"
              value={draftSubInput}
              onChange={(e) => setDraftSubInput(e.target.value)}
              onPressEnter={(e) => {
                // 阻止冒泡到 Modal 标题 onPressEnter 触发保存
                e.stopPropagation();
                const t = draftSubInput.trim();
                if (!t) return;
                setDraftSubtasks((prev) => [...prev, { title: t }]);
                setDraftSubInput("");
                // 保险：保持焦点在输入框，回车可连续录入
                requestAnimationFrame(() =>
                  draftSubInputRef.current?.focus(),
                );
              }}
              placeholder="新增子任务（回车连续录入）"
              prefix={
                <Plus size={12} style={{ color: token.colorTextTertiary }} />
              }
              allowClear
            />
          </div>
        )}
      </div>
    </Modal>
    {/* 项目管理弹窗：从项目下拉 footer 的"管理"打开；关闭后刷新项目列表（改名/删除/归档需即时反映到下拉） */}
    <ProjectManageModal
      open={projectManageOpen}
      onClose={() => setProjectManageOpen(false)}
      onChanged={() => {
        projectApi
          .list(false)
          .then((list) => {
            setProjects(list);
            // 当前选中的项目若已被删除/归档（不在列表里），清掉失效选中避免下拉显示空 id
            setProjectId((prev) =>
              prev != null && !list.some((p) => p.id === prev) ? null : prev,
            );
          })
          .catch(() => {});
      }}
    />
    </>
  );
}

/** 展示提醒时刻：今天/明天/昨天用相对语，其余带日期 */
function formatReminderAt(t: Dayjs): string {
  const today = dayjs().startOf("day");
  const target = t.startOf("day");
  const diff = target.diff(today, "day");
  const hm = t.format("HH:mm");
  if (diff === 0) return `今天 ${hm}`;
  if (diff === 1) return `明天 ${hm}`;
  if (diff === -1) return `昨天 ${hm}`;
  return `${t.format("YYYY-MM-DD")} ${hm}`;
}

/** 项目预设色（与 ProjectManageModal 一致）：内联新建项目时按项目数轮转取色 */
const PROJECT_PRESET_COLORS = [
  "#1677ff",
  "#52c41a",
  "#faad14",
  "#ff4d4f",
  "#722ed1",
  "#13c2c2",
  "#eb2f96",
  "#fa8c16",
  "#8c8c8c",
];

/** 星期选项：ISO 1=Mon..7=Sun */
const WEEKDAY_OPTIONS = [
  { value: 1, label: "一" },
  { value: 2, label: "二" },
  { value: 3, label: "三" },
  { value: 4, label: "四" },
  { value: 5, label: "五" },
  { value: 6, label: "六" },
  { value: 7, label: "日" },
];

/** 从 Task 反推 UI 预设模式 */
function detectRepeatMode(task: Task): {
  mode: RepeatMode;
  unit: CustomUnit;
  interval: number;
  weekdays: number[];
} {
  const { repeat_kind, repeat_interval, repeat_weekdays } = task;
  const parsed = repeat_weekdays
    ? repeat_weekdays
        .split(",")
        .map((s) => Number(s.trim()))
        .filter((n) => n >= 1 && n <= 7)
    : [];
  if (repeat_kind === "none") {
    return { mode: "none", unit: "day", interval: 1, weekdays: [] };
  }
  const isDefault = repeat_interval === 1;
  if (repeat_kind === "daily" && isDefault) {
    return { mode: "daily", unit: "day", interval: 1, weekdays: [] };
  }
  if (repeat_kind === "weekly" && isDefault && repeat_weekdays === "1,2,3,4,5") {
    return { mode: "weekdays", unit: "week", interval: 1, weekdays: parsed };
  }
  if (repeat_kind === "weekly" && isDefault && parsed.length === 0) {
    return { mode: "weekly", unit: "week", interval: 1, weekdays: [] };
  }
  if (repeat_kind === "monthly" && isDefault) {
    return { mode: "monthly", unit: "month", interval: 1, weekdays: [] };
  }
  // 其他一律视作自定义
  const unit: CustomUnit =
    repeat_kind === "daily" ? "day" : repeat_kind === "weekly" ? "week" : "month";
  return {
    mode: "custom",
    unit,
    interval: Math.max(1, repeat_interval),
    weekdays: parsed,
  };
}

/** 把 UI 状态转成后端负载（create / update 格式不同） */
function buildRepeatPayload(args: {
  mode: RepeatMode;
  unit: CustomUnit;
  interval: number;
  weekdays: number[];
  endMode: EndMode;
  until: Dayjs | null;
  count: number;
}): {
  create: Partial<CreateTaskInput>;
  update: Partial<UpdateTaskInput>;
} {
  let kind: TaskRepeatKind = "none";
  let interval = 1;
  let weekdays: string | null = null;
  switch (args.mode) {
    case "none":
      return {
        create: { repeat_kind: "none" },
        update: {
          repeat_kind: "none",
          clear_repeat_weekdays: true,
          clear_repeat_until: true,
          clear_repeat_count: true,
        },
      };
    case "daily":
      kind = "daily";
      break;
    case "weekdays":
      kind = "weekly";
      weekdays = "1,2,3,4,5";
      break;
    case "weekly":
      kind = "weekly";
      break;
    case "monthly":
      kind = "monthly";
      break;
    case "custom":
      kind =
        args.unit === "day" ? "daily" : args.unit === "week" ? "weekly" : "monthly";
      interval = Math.max(1, args.interval);
      if (args.unit === "week" && args.weekdays.length > 0) {
        weekdays = [...args.weekdays].sort((a, b) => a - b).join(",");
      }
      break;
  }

  const create: Partial<CreateTaskInput> = {
    repeat_kind: kind,
    repeat_interval: interval,
  };
  const update: Partial<UpdateTaskInput> = {
    repeat_kind: kind,
    repeat_interval: interval,
  };
  if (weekdays) {
    create.repeat_weekdays = weekdays;
    update.repeat_weekdays = weekdays;
  } else {
    update.clear_repeat_weekdays = true;
  }
  if (args.endMode === "until" && args.until) {
    const u = args.until.format("YYYY-MM-DD");
    create.repeat_until = u;
    update.repeat_until = u;
    update.clear_repeat_count = true;
  } else if (args.endMode === "count" && args.count > 0) {
    create.repeat_count = args.count;
    update.repeat_count = args.count;
    update.clear_repeat_until = true;
  } else {
    update.clear_repeat_until = true;
    update.clear_repeat_count = true;
  }
  return { create, update };
}

/** 在标题中把匹配词加粗高亮（不区分大小写） */
function renderHighlight(text: string, keyword: string, color: string): React.ReactNode {
  const k = keyword.trim();
  if (!k) return text;
  const idx = text.toLowerCase().indexOf(k.toLowerCase());
  if (idx < 0) return text;
  return (
    <>
      {text.slice(0, idx)}
      <strong style={{ color, fontWeight: 600 }}>{text.slice(idx, idx + k.length)}</strong>
      {text.slice(idx + k.length)}
    </>
  );
}
