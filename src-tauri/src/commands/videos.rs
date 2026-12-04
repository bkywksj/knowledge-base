//! 视频 Command（薄包装 → VideoService）
//!
//! 设计要点：
//! - `save_video` 接收 `Vec<u8>` 而非 base64 字符串：前端用 `Uint8Array` 调 invoke，
//!   Tauri 2.x 走 binary IPC 通道，比 base64 省 33% 体积 + 零编解码
//! - `save_video_from_path` 走 `std::fs::copy` 零拷贝，给"工具栏插入视频"
//!   或前端"大文件超限退化为文件选择器"的兜底场景
//! - v1 不支持加密笔记的视频 —— 加密笔记调用直接返回错误，由前端引导用户取消加密

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::services::asset_path;
use crate::services::video::VideoService;
use crate::services::{video_probe, video_transcode};
use crate::state::AppState;

/// 转码进度事件：payload = `VideoTranscodeProgress`
pub const EVENT_TRANSCODE_PROGRESS: &str = "video-transcode-progress";

/// 后端硬性上限：单文件 500MB。前端会按更小阈值（粘贴 50MB / 拖入 100MB）提前拦截，
/// 这里只兜底防止异常调用 OOM。
const MAX_BYTES: usize = 500 * 1024 * 1024;

fn to_relative(state: &AppState, abs: &str) -> Result<String, String> {
    asset_path::abs_to_rel(std::path::Path::new(abs), &state.data_dir).ok_or_else(|| {
        format!(
            "内部错误：保存的视频路径 {} 不在数据目录 {} 下",
            abs,
            state.data_dir.display()
        )
    })
}

/// 保存视频（前端 Uint8Array 直传，Tauri 2.x 走 binary IPC）
///
/// 返回**相对 data_dir 的 POSIX 路径**（如 `kb_assets/videos/1/x.mp4`）。
/// 前端拼 `kb-asset://<rel>` 写入 content。
#[tauri::command(async)]
pub fn save_video(
    state: State<'_, AppState>,
    note_id: i64,
    file_name: String,
    data: Vec<u8>,
) -> Result<String, String> {
    if data.is_empty() {
        return Err("视频内容为空".into());
    }
    if data.len() > MAX_BYTES {
        return Err(format!(
            "视频体积 {} MB 超过上限 {} MB；请用工具栏的「插入视频」按钮选择文件",
            data.len() / 1024 / 1024,
            MAX_BYTES / 1024 / 1024
        ));
    }
    // v1 不支持加密笔记的视频
    if state
        .db
        .get_note_is_encrypted(note_id)
        .map_err(|e| e.to_string())?
    {
        return Err("加密笔记暂不支持插入视频，请先取消加密".into());
    }

    let abs = VideoService::save_bytes(&state.data_dir, note_id, &file_name, &data)
        .map_err(|e| e.to_string())?;
    to_relative(&state, &abs)
}

/// 从本地文件路径保存视频（用于工具栏文件选择 / 大文件回退路径）
///
/// 后端走 `std::fs::copy` 零拷贝，避免大视频走 IPC
#[tauri::command(async)]
pub fn save_video_from_path(
    state: State<'_, AppState>,
    note_id: i64,
    source_path: String,
) -> Result<String, String> {
    if state
        .db
        .get_note_is_encrypted(note_id)
        .map_err(|e| e.to_string())?
    {
        return Err("加密笔记暂不支持插入视频，请先取消加密".into());
    }

    let abs = VideoService::save_from_path(&state.data_dir, note_id, &source_path)
        .map_err(|e| e.to_string())?;
    to_relative(&state, &abs)
}

/// 删除笔记的所有视频
#[tauri::command(async)]
pub fn delete_note_videos(state: State<'_, AppState>, note_id: i64) -> Result<(), String> {
    VideoService::delete_note_videos(&state.data_dir, note_id).map_err(|e| e.to_string())
}

/// 视频编码探测结果
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoProbeResult {
    /// 画面轨编码 fourcc（hvc1 / avc1 …），非 MP4/MOV 或读不到为 null
    pub codec: Option<String>,
    /// 本平台是否应转成 H.264（Windows + HEVC）
    pub needs_transcode: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoTranscodeProgress {
    /// 正在处理的视频（相对 data_dir，与 transcode_video 入参一致）
    pub rel: String,
    /// download（下载转换组件）/ transcode（转码中）
    pub stage: &'static str,
    pub percent: u8,
}

/// 探测视频编码：只读 MP4 box 头，毫秒级。给前端决定要不要提示 / 自动转换
#[tauri::command(async)]
pub fn probe_video(state: State<'_, AppState>, rel: String) -> Result<VideoProbeResult, String> {
    let abs = asset_path::rel_to_abs(&rel, &state.data_dir)?;
    let probe = video_probe::probe_file(&abs).map_err(|e| format!("读取视频失败: {e}"))?;
    Ok(VideoProbeResult {
        needs_transcode: video_transcode::platform_needs_transcode() && probe.is_hevc(),
        codec: probe.video_codec,
    })
}

/// 把 HEVC 视频转成 H.264，返回新文件的相对路径（同目录 `<原名>-h264.mp4`）。
///
/// - 需要时先按需下载 ffmpeg（见 `video_transcode`）
/// - 进度通过 `video-transcode-progress` 事件推给前端
/// - 原文件不删：笔记改引用后它变成孤儿，交给孤儿清理（撤销回去时仍能播）
#[tauri::command]
pub async fn transcode_video(
    app: AppHandle,
    state: State<'_, AppState>,
    rel: String,
) -> Result<String, String> {
    if !video_transcode::platform_needs_transcode() {
        return Err("当前系统可以直接播放该视频，无需转换".into());
    }
    let data_dir = state.data_dir.clone();
    let src = asset_path::rel_to_abs(&rel, &data_dir)?;
    if !src.exists() {
        return Err("视频文件不存在".into());
    }
    let local_data = app
        .path()
        .app_local_data_dir()
        .map_err(|e| format!("获取本地数据目录失败: {e}"))?;
    let tools = video_transcode::tools_dir(&local_data);

    let emitter = app.clone();
    let rel_for_evt = rel.clone();
    let on_progress = move |stage: video_transcode::Stage, percent: u8| {
        let _ = emitter.emit(
            EVENT_TRANSCODE_PROGRESS,
            VideoTranscodeProgress {
                rel: rel_for_evt.clone(),
                stage: stage.as_str(),
                percent,
            },
        );
    };

    let (ffmpeg, encoders) = video_transcode::ensure_ffmpeg(&tools, &on_progress)
        .await
        .map_err(|e| e.to_string())?;

    let abs_out = tokio::task::spawn_blocking(move || {
        let probe = video_probe::probe_file(&src).unwrap_or_default();
        let dst = video_transcode::output_path_for(&src);
        video_transcode::transcode_to_h264(
            &ffmpeg,
            &encoders,
            &src,
            &dst,
            probe.duration_secs,
            &on_progress,
        )
        .map(|_| dst)
    })
    .await
    .map_err(|e| format!("转码任务异常: {e}"))?
    .map_err(|e| e.to_string())?;

    asset_path::abs_to_rel(&abs_out, &data_dir)
        .ok_or_else(|| "内部错误：转码结果不在数据目录下".to_string())
}

/// 获取视频存储目录（设置页"打开目录"入口用）
#[tauri::command(async)]
pub fn get_videos_dir(state: State<'_, AppState>) -> Result<String, String> {
    let dir = VideoService::ensure_dir(&state.data_dir).map_err(|e| e.to_string())?;
    Ok(dir.to_string_lossy().into_owned())
}
