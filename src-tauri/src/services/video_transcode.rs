//! HEVC 视频转 H.264（仅 Windows 桌面端启用）
//!
//! 背景：手机拍的视频多为 H.265/HEVC。Windows 的 WebView2 要「HEVC 视频扩展」+ 显卡硬解才能播，
//! 否则只有声音、画面全黑（2026-12 用户反馈）。macOS / iOS / 多数安卓 WebView 能直接播 HEVC，
//! 所以只在 Windows 上把 HEVC 转成到处都能播的 H.264。
//!
//! ffmpeg 来源（首个可用即用）：
//! 1. 本应用按需下载的 `{app_local_data}/tools/ffmpeg/ffmpeg.exe`
//! 2. 系统 PATH 里的 `ffmpeg`（开发者 / 自己装过的用户）
//! 3. 都没有 → 从加速地址（失败退回 R2）下载 LGPL 版 ffmpeg（zip，校验 SHA-256 后解出 ffmpeg.exe）
//!
//! 不打进安装包：只有遇到 HEVC 的用户才需要它，安装包体积不变。
//!
//! 编码器按顺序尝试：`h264_mf`（Windows Media Foundation，系统自带、专利授权由系统负责，
//! LGPL 版 ffmpeg 即可用）→ `libx264` / `libopenh264`（用户自装的 ffmpeg 可能带）→ 显卡硬编。
//! 一个失败换下一个（如 Windows N 版缺 Media Feature Pack 时 h264_mf 不可用）。

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::error::AppError;

/// 按需下载的 ffmpeg 包，依次尝试：国内加速地址（缓存 R2，路径相同）→ 直连 R2。
/// 🔴 换包要用新文件名（加速服务器按片缓存，覆盖同名文件会下载失败），并同步改 SHA-256。
pub const FFMPEG_ZIP_URLS: [&str; 2] = [
    "https://dl.ruoyi.plus/knowledge-base/tools/ffmpeg-win64-lgpl-v1.zip",
    "https://pub-9d9e6c0cb6934fb0a0c505e3c64f39b2.r2.dev/knowledge-base/tools/ffmpeg-win64-lgpl-v1.zip",
];
/// 上面 zip 的 SHA-256（小写 hex）。下载后不匹配直接丢弃，防止被替换 / 下载不完整。
/// 包内容：BtbN/FFmpeg-Builds `ffmpeg-master-latest-win64-lgpl`（2026-12-04 构建）的 ffmpeg.exe +
/// LICENSE.txt + README.txt，约 56MB（解压后 ffmpeg.exe 约 133MB）
pub const FFMPEG_ZIP_SHA256: &str =
    "62cc3153d55619d4682c5c690eef4c43dfbc97f55c1cd940c6c0a6cd5ca34cca";

/// 依次尝试的 H.264 编码器
const ENCODER_CANDIDATES: &[&str] = &[
    "h264_mf",
    "libx264",
    "libopenh264",
    "h264_nvenc",
    "h264_qsv",
    "h264_amf",
];

/// 进度阶段
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// 正在下载 ffmpeg
    Download,
    /// 正在转码
    Transcode,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Download => "download",
            Stage::Transcode => "transcode",
        }
    }
}

/// 本平台是否需要把 HEVC 转成 H.264
pub fn platform_needs_transcode() -> bool {
    cfg!(target_os = "windows")
}

/// ffmpeg 下载目录：`{app_local_data}/tools/ffmpeg/`
pub fn tools_dir(app_local_data: &Path) -> PathBuf {
    app_local_data.join("tools").join("ffmpeg")
}

fn bundled_exe(tools: &Path) -> PathBuf {
    tools.join(if cfg!(target_os = "windows") {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    })
}

/// 找一个能编 H.264 的 ffmpeg，返回 (路径, 它支持的候选编码器)
fn find_ffmpeg(tools: &Path) -> Option<(PathBuf, Vec<&'static str>)> {
    let local = bundled_exe(tools);
    let candidates = [local, PathBuf::from("ffmpeg")];
    for exe in candidates {
        if let Some(encoders) = available_encoders(&exe) {
            if !encoders.is_empty() {
                return Some((exe, encoders));
            }
        }
    }
    None
}

/// 跑 `ffmpeg -encoders`，返回 ENCODER_CANDIDATES 里它支持的那些；ffmpeg 跑不起来返回 None
fn available_encoders(exe: &Path) -> Option<Vec<&'static str>> {
    let mut cmd = Command::new(exe);
    cmd.args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    add_no_window(&mut cmd);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let found = ENCODER_CANDIDATES
        .iter()
        .copied()
        .filter(|enc| {
            text.lines()
                .any(|l| l.split_whitespace().nth(1) == Some(*enc))
        })
        .collect();
    Some(found)
}

/// 确保有可用的 ffmpeg：本地 / PATH 都没有就从 R2 下载。
///
/// `on_progress(Stage::Download, 百分比)` 报告下载进度。
pub async fn ensure_ffmpeg(
    tools: &Path,
    on_progress: &(dyn Fn(Stage, u8) + Send + Sync),
) -> Result<(PathBuf, Vec<&'static str>), AppError> {
    // 同一时刻只允许一个下载（多个视频同时插入时不重复下）
    static DOWNLOAD_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = DOWNLOAD_LOCK.lock().await;

    let tools_owned = tools.to_path_buf();
    if let Some(found) = tokio::task::spawn_blocking(move || find_ffmpeg(&tools_owned))
        .await
        .map_err(|e| AppError::Custom(format!("检测 ffmpeg 失败: {e}")))?
    {
        return Ok(found);
    }
    if !cfg!(target_os = "windows") {
        return Err(AppError::Custom("当前系统未找到 ffmpeg".into()));
    }

    download_ffmpeg(tools, on_progress).await?;

    let tools_owned = tools.to_path_buf();
    tokio::task::spawn_blocking(move || find_ffmpeg(&tools_owned))
        .await
        .map_err(|e| AppError::Custom(format!("检测 ffmpeg 失败: {e}")))?
        .ok_or_else(|| AppError::Custom("转换组件已下载，但无法运行（可能被安全软件拦截）".into()))
}

/// 从单个地址下载 ffmpeg 包到 `zip_path` 并校验 SHA-256；不匹配就删掉并报错
async fn download_zip(
    url: &str,
    zip_path: &Path,
    on_progress: &(dyn Fn(Stage, u8) + Send + Sync),
) -> Result<(), AppError> {
    use futures::StreamExt;
    use sha2::{Digest, Sha256};

    // 连不上或半路卡死要尽快报错，好换下一个地址
    let client = crate::services::http_client::with_system_proxy(reqwest::Client::builder())
        .connect_timeout(std::time::Duration::from_secs(15))
        .read_timeout(std::time::Duration::from_secs(60))
        .timeout(std::time::Duration::from_secs(1800))
        .build()
        .map_err(|e| AppError::Custom(format!("创建 HTTP 客户端失败: {e}")))?;
    let resp = client
        .get(url)
        .header("User-Agent", "knowledge-base")
        .send()
        .await
        .map_err(|e| AppError::Custom(format!("下载视频转换组件失败: {e}")))?;
    if !resp.status().is_success() {
        return Err(AppError::Custom(format!(
            "下载视频转换组件失败，服务端返回 {}",
            resp.status()
        )));
    }
    let total = resp.content_length().unwrap_or(0);

    let mut file = std::fs::File::create(zip_path)?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_percent: u8 = 0;
    on_progress(Stage::Download, 0);
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| AppError::Custom(format!("下载中断: {e}")))?;
        file.write_all(&chunk)?;
        hasher.update(&chunk);
        downloaded += chunk.len() as u64;
        if total > 0 {
            let p = ((downloaded * 100) / total).min(100) as u8;
            if p != last_percent {
                last_percent = p;
                on_progress(Stage::Download, p);
            }
        }
    }
    file.flush()?;
    drop(file);

    let digest: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if !digest.eq_ignore_ascii_case(FFMPEG_ZIP_SHA256) {
        let _ = std::fs::remove_file(zip_path);
        return Err(AppError::Custom(
            "视频转换组件校验失败（下载不完整或被篡改），请重试".into(),
        ));
    }
    Ok(())
}

/// 依次从 [`FFMPEG_ZIP_URLS`] 下载，前一个失败就换下一个，再解出 ffmpeg.exe
async fn download_ffmpeg(
    tools: &Path,
    on_progress: &(dyn Fn(Stage, u8) + Send + Sync),
) -> Result<(), AppError> {
    std::fs::create_dir_all(tools)?;
    let zip_path = tools.join("ffmpeg.zip.part");

    let mut result = Ok(());
    for url in FFMPEG_ZIP_URLS {
        result = download_zip(url, &zip_path, on_progress).await;
        match &result {
            Ok(()) => break,
            Err(e) => log::warn!("从 {url} 下载 ffmpeg 失败: {e}"),
        }
    }
    result?;

    // 解出 ffmpeg.exe（zip 里可能带一层目录，按文件名匹配）
    let target = bundled_exe(tools);
    let tmp_target = tools.join("ffmpeg.exe.part");
    {
        let reader = std::fs::File::open(&zip_path)?;
        let mut archive = zip::ZipArchive::new(reader)?;
        let mut extracted = false;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            let name = entry.name().replace('\\', "/");
            if name.rsplit('/').next() == Some("ffmpeg.exe") {
                let mut out = std::fs::File::create(&tmp_target)?;
                let mut buf = vec![0u8; 1 << 20];
                loop {
                    let n = entry.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    out.write_all(&buf[..n])?;
                }
                extracted = true;
                break;
            }
        }
        if !extracted {
            let _ = std::fs::remove_file(&zip_path);
            return Err(AppError::Custom("视频转换组件包内缺少 ffmpeg.exe".into()));
        }
    }
    std::fs::rename(&tmp_target, &target)?;
    let _ = std::fs::remove_file(&zip_path);
    log::info!("ffmpeg 已下载到 {}", target.display());
    Ok(())
}

/// 在 `src` 同目录给转码结果找一个不冲突的文件名：`<stem>-h264.mp4`、`<stem>-h264-1.mp4` …
pub fn output_path_for(src: &Path) -> PathBuf {
    let dir = src.parent().unwrap_or_else(|| Path::new("."));
    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "video".into());
    let mut candidate = dir.join(format!("{stem}-h264.mp4"));
    let mut i = 1;
    while candidate.exists() {
        candidate = dir.join(format!("{stem}-h264-{i}.mp4"));
        i += 1;
    }
    candidate
}

/// 估一个目标码率（bit/s）：H.264 同画质约需 HEVC 的 1.5～2 倍，按源整体码率 ×1.6，限制在 1.5～25 Mbps
fn target_bitrate(src: &Path, duration_secs: Option<f64>) -> u64 {
    const MIN: u64 = 1_500_000;
    const MAX: u64 = 25_000_000;
    let size = std::fs::metadata(src).map(|m| m.len()).unwrap_or(0);
    match duration_secs {
        Some(d) if d > 0.5 && size > 0 => {
            let src_bps = (size as f64 * 8.0 / d) as u64;
            (src_bps.saturating_mul(16) / 10).clamp(MIN, MAX)
        }
        _ => 6_000_000,
    }
}

fn encoder_args(encoder: &str, bitrate: u64) -> Vec<String> {
    let mut a: Vec<String> = vec!["-c:v".into(), encoder.into()];
    match encoder {
        // libx264 用 CRF 控质量更稳
        "libx264" => a.extend(
            ["-preset", "veryfast", "-crf", "22", "-pix_fmt", "yuv420p"]
                .iter()
                .map(|s| s.to_string()),
        ),
        // Media Foundation 只吃 nv12；10bit（如 iPhone HDR）在这里降到 8bit
        "h264_mf" => {
            a.extend(["-pix_fmt", "nv12", "-b:v"].iter().map(|s| s.to_string()));
            a.push(bitrate.to_string());
        }
        _ => {
            a.extend(["-pix_fmt", "yuv420p", "-b:v"].iter().map(|s| s.to_string()));
            a.push(bitrate.to_string());
        }
    }
    a
}

/// 把 `src` 转成 H.264 MP4 写到 `dst`。
///
/// 阻塞调用（内部起 ffmpeg 子进程），调用方放到 `spawn_blocking` 里。
/// 失败时不留半成品；所有编码器都失败则返回最后一个错误。
pub fn transcode_to_h264(
    ffmpeg: &Path,
    encoders: &[&str],
    src: &Path,
    dst: &Path,
    duration_secs: Option<f64>,
    on_progress: &(dyn Fn(Stage, u8) + Send + Sync),
) -> Result<(), AppError> {
    let bitrate = target_bitrate(src, duration_secs);
    // 先写到同目录临时文件，成功后再改名，避免半成品被当成正式视频
    let tmp = dst.with_extension("transcoding.mp4");
    let mut last_err = String::from("没有可用的 H.264 编码器");

    for encoder in encoders {
        let _ = std::fs::remove_file(&tmp);
        on_progress(Stage::Transcode, 0);
        let mut cmd = Command::new(ffmpeg);
        cmd.args(["-hide_banner", "-nostdin", "-y", "-i"])
            .arg(src)
            .args(["-map", "0:v:0", "-map", "0:a?"])
            .args(encoder_args(encoder, bitrate))
            .args(["-c:a", "aac", "-b:a", "160k"])
            .args(["-movflags", "+faststart"])
            .args(["-progress", "pipe:1", "-nostats", "-loglevel", "error"])
            .arg(&tmp)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        add_no_window(&mut cmd);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                last_err = format!("启动 ffmpeg 失败: {e}");
                break; // ffmpeg 本身起不来，换编码器也没用
            }
        };

        // stderr 单独线程收集，避免管道写满把 ffmpeg 卡住
        let stderr = child.stderr.take();
        let err_thread = std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(mut e) = stderr {
                let _ = e.read_to_string(&mut s);
            }
            s
        });

        if let Some(stdout) = child.stdout.take() {
            let mut last_percent = 0u8;
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                // -progress 输出 out_time_us=12345678（部分版本只有 out_time_ms，单位其实也是微秒）
                let us = line
                    .strip_prefix("out_time_us=")
                    .or_else(|| line.strip_prefix("out_time_ms="))
                    .and_then(|v| v.trim().parse::<u64>().ok());
                if let (Some(us), Some(d)) = (us, duration_secs) {
                    let p = ((us as f64 / 1_000_000.0 / d) * 100.0).clamp(0.0, 99.0) as u8;
                    if p != last_percent {
                        last_percent = p;
                        on_progress(Stage::Transcode, p);
                    }
                }
            }
        }

        let status = child.wait()?;
        let stderr_text = err_thread.join().unwrap_or_default();
        let ok = status.success()
            && std::fs::metadata(&tmp).map(|m| m.len() > 0).unwrap_or(false);
        if ok {
            std::fs::rename(&tmp, dst)?;
            on_progress(Stage::Transcode, 100);
            log::info!("视频已转为 H.264（{}）: {}", encoder, dst.display());
            return Ok(());
        }
        last_err = format!(
            "{} 编码失败: {}",
            encoder,
            stderr_text.lines().last().unwrap_or("未知错误")
        );
        log::warn!("视频转码失败，换下一个编码器：{last_err}\n{stderr_text}");
    }

    let _ = std::fs::remove_file(&tmp);
    Err(AppError::Custom(format!("视频转换失败：{last_err}")))
}

#[cfg(target_os = "windows")]
fn add_no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    // GUI 进程 spawn 子进程会弹黑窗
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(target_os = "windows"))]
fn add_no_window(_cmd: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_path_avoids_collision() {
        let dir = std::env::temp_dir().join("kb_video_transcode_test");
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("clip.mp4");
        let first = dir.join("clip-h264.mp4");
        let _ = std::fs::remove_file(&first);
        let _ = std::fs::remove_file(dir.join("clip-h264-1.mp4"));
        assert_eq!(output_path_for(&src), first);
        std::fs::write(&first, b"x").unwrap();
        assert_eq!(output_path_for(&src), dir.join("clip-h264-1.mp4"));
        let _ = std::fs::remove_file(&first);
    }

    #[test]
    fn bitrate_is_clamped() {
        let dir = std::env::temp_dir().join("kb_video_transcode_test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("br.mp4");
        std::fs::write(&p, vec![0u8; 1_000_000]).unwrap(); // 8 Mbit
        assert_eq!(target_bitrate(&p, Some(1.0)), 12_800_000);
        assert_eq!(target_bitrate(&p, Some(100.0)), 1_500_000);
        assert_eq!(target_bitrate(&p, None), 6_000_000);
    }

    /// 真下载约 56MB，平时跳过；换包或改下载地址后手动跑：
    /// `cargo test --lib 两个地址都能下载并通过校验 -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "要联网下载约 56MB"]
    async fn 两个地址都能下载并通过校验() {
        let dir = std::env::temp_dir().join("kb_ffmpeg_download_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for url in FFMPEG_ZIP_URLS {
            let start = std::time::Instant::now();
            download_zip(url, &dir.join("one.zip"), &|_, _| {}).await.unwrap();
            println!("{url} {:?}", start.elapsed());
        }
        // 完整流程：下载 + 解出可执行文件
        download_ffmpeg(&dir, &|_, _| {}).await.unwrap();
        assert!(bundled_exe(&dir).is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h264_mf_uses_nv12() {
        let a = encoder_args("h264_mf", 3_000_000);
        assert!(a.windows(2).any(|w| w == ["-pix_fmt", "nv12"]));
        assert!(a.windows(2).any(|w| w == ["-b:v", "3000000"]));
    }
}
