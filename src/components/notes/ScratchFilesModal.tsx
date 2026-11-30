/**
 * 「临时文件」列表弹层。
 *
 * ## 为什么是弹层而不是侧栏树节点
 *
 * 临时笔记（`is_scratch=1`）**不属于文件夹体系** —— 不能拖进拖出、不参与排序、
 * 不参与「未分类」那套虚拟节点逻辑。硬塞进笔记树要接上拖拽落点 / 右键菜单 /
 * 排序等一整套触点，收益却只是"能翻到它"。
 *
 * 而实际使用频率也支持轻量方案：用户打开一份外部 .md 改完就走，
 * 偶尔才需要"我昨天那份临时文件哪去了"。一个按需拉起的列表正好。
 *
 * ## 能做什么
 *
 * - 点条目 → 跳转编辑（编辑器里有「转为正式笔记」的提示条）
 * - 转为正式笔记 → 清掉 is_scratch，立刻回到主列表 / 搜索 / 双链
 * - 显示原文件路径 —— 临时文件的身份就是"某个外部 .md"，路径比标题更能认出它
 * - 移到回收站 / 全部清理 —— 只删知识库里的这份记录，磁盘上的原 .md 不动
 *   （用户反馈：临时笔记同步到手机后才发现，想删却找不到删除入口）
 */
import { useCallback, useEffect, useState } from "react";
import {
  Modal,
  List,
  Button,
  Empty,
  Typography,
  message,
  Tooltip,
  Pagination,
  Popconfirm,
} from "antd";
import { FileText, BookOpen, Trash2 } from "lucide-react";
import { useNavigate } from "react-router-dom";
import { noteApi } from "@/lib/api";
import { useAppStore } from "@/store";
import type { Note } from "@/types";

const { Text } = Typography;

const PAGE_SIZE = 20;

interface Props {
  open: boolean;
  onClose: () => void;
}

export function ScratchFilesModal({ open, onClose }: Props) {
  const navigate = useNavigate();
  const [items, setItems] = useState<Note[]>([]);
  const [total, setTotal] = useState(0);
  const [page, setPage] = useState(1);
  const [loading, setLoading] = useState(false);
  const [clearing, setClearing] = useState(false);

  const load = useCallback(async (p: number) => {
    setLoading(true);
    try {
      const r = await noteApi.listScratch(p, PAGE_SIZE);
      setItems(r.items);
      setTotal(r.total);
    } catch (e) {
      message.error(`加载临时文件失败: ${e}`);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!open) return;
    // 每次打开都重拉：期间用户可能在别处新开了临时文件或把某条转正了
    setPage(1);
    void load(1);
  }, [open, load]);

  async function handleConvert(note: Note) {
    try {
      await noteApi.setScratch(note.id, false);
      message.success(`「${note.title || "未命名"}」已转为正式笔记`);
      // 主列表此前过滤掉了这条，转正后要让侧栏立刻能看到
      useAppStore.getState().bumpNotesRefresh();
      // 当前页可能因此空掉；停留在同一页重拉即可（后端会返回该页最新内容）
      void load(page);
    } catch (e) {
      message.error(`转换失败: ${e}`);
    }
  }

  async function handleTrash(note: Note) {
    try {
      await noteApi.trashBatch([note.id]);
      message.success(`「${note.title || "未命名"}」已移到回收站，原文件未改动`);
      void load(page);
    } catch (e) {
      message.error(`删除失败: ${e}`);
    }
  }

  /** 全部移到回收站。列表接口每页最多 100 条，删掉的会从列表消失，所以反复取第 1 页直到取空 */
  async function handleTrashAll() {
    setClearing(true);
    let done = 0;
    try {
      for (;;) {
        const r = await noteApi.listScratch(1, 100);
        if (r.items.length === 0) break;
        const n = await noteApi.trashBatch(r.items.map((x) => x.id));
        done += n;
        if (n === 0) break; // 一条都删不掉就别空转
      }
      message.success(`已将 ${done} 个临时文件移到回收站，原文件未改动`);
    } catch (e) {
      message.error(`清理失败（已处理 ${done} 个）: ${e}`);
    } finally {
      setClearing(false);
      setPage(1);
      void load(1);
    }
  }

  function handleOpen(note: Note) {
    onClose();
    navigate(`/notes/${note.id}`);
  }

  return (
    <Modal
      open={open}
      onCancel={onClose}
      footer={null}
      width={640}
      title="临时文件"
      destroyOnHidden
    >
      <div className="flex items-start gap-3" style={{ marginBottom: 8 }}>
        <Text type="secondary" style={{ fontSize: 12, flex: 1 }}>
          以「临时编辑」方式打开的外部 .md。改动照常保存回原文件，
          但不出现在笔记列表 / 搜索 / 双向链接中。删除只移除知识库里的记录，原文件不受影响。
        </Text>
        {total > 0 && (
          <Popconfirm
            title={`将全部 ${total} 个临时文件移到回收站？`}
            description="磁盘上的原 .md 文件不会被删除；同步后其他设备上也会一并移除"
            okText="全部移到回收站"
            okButtonProps={{ danger: true }}
            onConfirm={() => handleTrashAll()}
          >
            <Button size="small" danger loading={clearing} icon={<Trash2 size={13} />}>
              全部清理
            </Button>
          </Popconfirm>
        )}
      </div>

      {!loading && items.length === 0 ? (
        <Empty
          description="还没有临时文件"
          image={Empty.PRESENTED_IMAGE_SIMPLE}
          style={{ padding: "24px 0" }}
        />
      ) : (
        <>
          <List
            loading={loading}
            dataSource={items}
            size="small"
            style={{ maxHeight: "50vh", overflow: "auto" }}
            renderItem={(note) => (
              <List.Item
                actions={[
                  <Tooltip
                    key="convert"
                    title="清除临时标记，让它回到笔记列表与搜索结果"
                  >
                    <Button
                      size="small"
                      type="link"
                      icon={<BookOpen size={13} />}
                      onClick={() => void handleConvert(note)}
                    >
                      转为正式笔记
                    </Button>
                  </Tooltip>,
                  <Button
                    key="trash"
                    size="small"
                    type="text"
                    danger
                    title="移到回收站（原 .md 文件不受影响）"
                    icon={<Trash2 size={13} />}
                    onClick={() => void handleTrash(note)}
                  />,
                ]}
              >
                <List.Item.Meta
                  avatar={<FileText size={16} style={{ marginTop: 4, opacity: 0.6 }} />}
                  title={
                    <a onClick={() => handleOpen(note)}>{note.title || "未命名"}</a>
                  }
                  description={
                    <Text
                      type="secondary"
                      style={{ fontSize: 11, wordBreak: "break-all" }}
                    >
                      {/* 临时文件的身份是"某个外部 .md"，路径比标题更能认出它 */}
                      {note.source_file_path || "（已解除外部关联）"}
                    </Text>
                  }
                />
              </List.Item>
            )}
          />
          {total > PAGE_SIZE && (
            <div style={{ textAlign: "right", marginTop: 12 }}>
              <Pagination
                size="small"
                current={page}
                pageSize={PAGE_SIZE}
                total={total}
                showSizeChanger={false}
                onChange={(p) => {
                  setPage(p);
                  void load(p);
                }}
              />
            </div>
          )}
        </>
      )}
    </Modal>
  );
}
