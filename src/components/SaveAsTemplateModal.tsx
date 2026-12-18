import { useEffect, useState } from "react";
import { Modal, Input, Form, App as AntdApp } from "antd";

import { templateApi } from "@/lib/api";

interface Props {
  /** 要另存为模板的笔记；null = 弹窗关闭 */
  noteId: number | null;
  /** 模板名默认值（一般是笔记标题） */
  defaultName?: string;
  /** 调接口前的钩子：编辑器里用它先把未保存内容落库，否则存进模板的是旧正文 */
  beforeSave?: () => Promise<void>;
  onClose: () => void;
}

/**
 * 「另存为模板…」：把已有笔记的正文原样存成一个笔记模板。
 * 用户反馈原来只能在设置页从空白新建模板，写好的笔记想复用只能复制粘贴。
 * 笔记里手写的 {{date}} / {{date:YYYY年M月D日}} 等占位符会保留，套模板时再渲染。
 */
export function SaveAsTemplateModal({ noteId, defaultName = "", beforeSave, onClose }: Props) {
  const { message } = AntdApp.useApp();
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (noteId === null) return;
    setName(defaultName);
    setDescription("");
  }, [noteId, defaultName]);

  async function handleOk() {
    if (noteId === null) return;
    const trimmed = name.trim();
    if (!trimmed) {
      message.warning("请输入模板名称");
      return;
    }
    setSaving(true);
    try {
      if (beforeSave) await beforeSave();
      await templateApi.createFromNote(noteId, trimmed, description);
      message.success(`已存为模板「${trimmed}」，新建笔记时可从模板创建`);
      onClose();
    } catch (e) {
      message.error(`另存为模板失败：${e}`);
    } finally {
      setSaving(false);
    }
  }

  return (
    <Modal
      open={noteId !== null}
      title="另存为模板"
      okText="保存"
      cancelText="取消"
      confirmLoading={saving}
      onOk={() => void handleOk()}
      onCancel={onClose}
      destroyOnHidden
    >
      <Form layout="vertical" className="mt-4">
        <Form.Item label="模板名称" required>
          <Input
            autoFocus
            value={name}
            maxLength={100}
            placeholder="如：周报"
            onChange={(e) => setName(e.target.value)}
            onPressEnter={() => void handleOk()}
          />
        </Form.Item>
        <Form.Item
          label="描述"
          extra="正文原样复制到模板。正文里写 {{date}}、{{date:YYYY年M月D日}} 这类变量，用模板新建笔记时会换成当天日期；模板可在「设置 → 模板管理」里修改。"
        >
          <Input
            value={description}
            maxLength={200}
            placeholder="简要描述模板用途（可不填）"
            onChange={(e) => setDescription(e.target.value)}
          />
        </Form.Item>
      </Form>
    </Modal>
  );
}
