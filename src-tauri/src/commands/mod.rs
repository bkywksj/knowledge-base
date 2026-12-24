pub mod ai;
pub mod app_lock;
pub mod asr;
pub mod attachment;
pub mod cards;
pub mod config;
pub mod daily;
// Excel 二维数据集（仅桌面端，模块内已 #![cfg(desktop)]）
pub mod dataset;
// Excel 导入为笔记（仅桌面端，模块内已 #![cfg(desktop)]）
pub mod excel_import;
pub mod dataview;
pub mod data_dir;
pub mod export;
// 系统字体枚举仅桌面端可用（font-enumeration 无 Android 后端）
#[cfg(desktop)]
pub mod font;
pub mod folders;
pub mod hidden_pin;
pub mod image;
pub mod import;
pub mod links;
pub mod mcp;
// 局域网同步（本机当主机）：桌面常驻，手机在「当主机」页面临时开启
pub mod lan_sync;
// 移动端"检查更新"（桌面端用 tauri-plugin-updater，不需要这个）
#[cfg(mobile)]
pub mod mobile_update;
// 笔记任务：汇总笔记里的 - [ ] 到待办，勾选写回
pub mod note_tasks;
pub mod notes;
#[cfg(desktop)]
pub mod ocr;
pub mod orphan;
pub mod pdf;
pub mod projects;
pub mod prompt;
// 待办提醒自定义提示音（导入 / 列举 / 删除音频文件）
pub mod reminder_sound;
pub mod scratch_policy;
pub mod snapshot;
pub mod push;
pub mod search;
// 全局快捷键仅桌面端可用（移动端无此概念）
#[cfg(desktop)]
pub mod shortcut;
pub mod source_file;
pub mod source_writeback;
pub mod sync;
pub mod sync_v1;
pub mod system;
pub mod tags;
pub mod task_attachment;
// 待办桌面便签：多窗口仅桌面端
#[cfg(desktop)]
pub mod task_widget;
pub mod tasks;
pub mod template;
pub mod trash;
// 软件更新（tauri-plugin-updater 仅桌面端）
#[cfg(desktop)]
pub mod updater;
pub mod vault;
pub mod videos;
pub mod whiteboard;
pub mod window;
