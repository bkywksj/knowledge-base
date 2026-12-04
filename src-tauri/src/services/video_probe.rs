//! MP4 / MOV 视频编码探测（纯 Rust，不依赖 ffprobe）
//!
//! 只为回答一个问题：**这个视频的画面轨是不是 H.265/HEVC**。
//! Windows 的 WebView2 默认解不了 HEVC（没装「HEVC 视频扩展」或显卡不支持时只有声音、画面全黑），
//! 插入视频时要据此决定是否转成 H.264（见 `video_transcode`）。
//!
//! 做法：按 ISO BMFF box 结构走 `moov → trak → mdia → (hdlr=vide) → minf → stbl → stsd`，
//! 取第一个画面轨的 sample entry fourcc（`hvc1` / `hev1` = HEVC，`avc1` = H.264 …）；
//! 顺带从 `mvhd` 读时长，给转码进度百分比用。
//!
//! - 只读 box 头 + moov（通常几十 KB），`mdat` 直接 seek 跳过，GB 级视频也是毫秒级
//! - moov 在文件尾（未 faststart）也能找到
//! - 非 MP4/MOV 容器（mkv / webm / avi）返回 `video_codec = None`，调用方按「不转码」处理

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// moov 体积上限：正常视频的 moov 只有几十 KB～几 MB，超过说明文件异常，不读进内存
const MAX_MOOV_BYTES: u64 = 64 * 1024 * 1024;

/// 视频探测结果
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mp4Probe {
    /// 第一个画面轨的 sample entry fourcc，如 `hvc1` / `hev1` / `avc1`；没有画面轨或非 MP4 容器为 None
    pub video_codec: Option<String>,
    /// 影片时长（秒），读不到为 None
    pub duration_secs: Option<f64>,
}

impl Mp4Probe {
    /// 画面轨是否为 HEVC（含杜比视界的 dvh1 / dvhe，同样是 HEVC 码流）
    pub fn is_hevc(&self) -> bool {
        matches!(
            self.video_codec.as_deref(),
            Some("hvc1") | Some("hev1") | Some("dvh1") | Some("dvhe")
        )
    }
}

/// 探测视频文件。读失败 / 不是 MP4 容器时返回 `Ok(Mp4Probe::default())`，只有 IO 打不开才报错。
pub fn probe_file(path: &Path) -> std::io::Result<Mp4Probe> {
    let mut f = File::open(path)?;
    let file_len = f.metadata()?.len();
    match read_moov(&mut f, file_len)? {
        Some(moov) => Ok(parse_moov(&moov)),
        None => Ok(Mp4Probe::default()),
    }
}

/// 在顶层 box 里找 moov，返回它的 payload（不含 box 头）
fn read_moov(f: &mut File, file_len: u64) -> std::io::Result<Option<Vec<u8>>> {
    let mut pos: u64 = 0;
    // 顶层 box 数量很少（ftyp / free / mdat / moov / udta …），给个上限防异常文件死循环
    for _ in 0..1024 {
        if pos + 8 > file_len {
            return Ok(None);
        }
        f.seek(SeekFrom::Start(pos))?;
        let mut hdr = [0u8; 8];
        f.read_exact(&mut hdr)?;
        let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let kind = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let (box_size, header_len) = match size32 {
            0 => (file_len - pos, 8), // 延伸到文件尾
            1 => {
                let mut big = [0u8; 8];
                f.read_exact(&mut big)?;
                (u64::from_be_bytes(big), 16)
            }
            n => (n, 8),
        };
        if box_size < header_len {
            return Ok(None); // 结构损坏
        }
        // 第一个顶层 box 必须是常见类型，否则不是 MP4/MOV（避免把 mkv 等随机字节当 box 解析）
        if pos == 0 && !is_plausible_top_level(&kind) {
            return Ok(None);
        }
        if &kind == b"moov" {
            let payload_len = box_size - header_len;
            if payload_len > MAX_MOOV_BYTES || pos + box_size > file_len {
                return Ok(None);
            }
            let mut buf = vec![0u8; payload_len as usize];
            f.read_exact(&mut buf)?;
            return Ok(Some(buf));
        }
        pos = pos.saturating_add(box_size);
    }
    Ok(None)
}

fn is_plausible_top_level(kind: &[u8; 4]) -> bool {
    matches!(
        kind,
        b"ftyp" | b"moov" | b"mdat" | b"free" | b"skip" | b"wide" | b"pnot" | b"uuid"
    )
}

/// 遍历一段 payload 里的子 box，回调 (类型, 子 payload)
fn for_each_box<'a>(mut data: &'a [u8], mut f: impl FnMut(&[u8; 4], &'a [u8])) {
    while data.len() >= 8 {
        let size32 = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
        let kind = [data[4], data[5], data[6], data[7]];
        let (size, hdr) = match size32 {
            0 => (data.len(), 8),
            1 => {
                if data.len() < 16 {
                    return;
                }
                let big = u64::from_be_bytes([
                    data[8], data[9], data[10], data[11], data[12], data[13], data[14], data[15],
                ]);
                (usize::try_from(big).unwrap_or(usize::MAX), 16)
            }
            n => (n, 8),
        };
        if size < hdr || size > data.len() {
            return;
        }
        f(&kind, &data[hdr..size]);
        data = &data[size..];
    }
}

fn find_box<'a>(data: &'a [u8], want: &[u8; 4]) -> Option<&'a [u8]> {
    let mut found = None;
    for_each_box(data, |k, p| {
        if found.is_none() && k == want {
            found = Some(p);
        }
    });
    found
}

fn parse_moov(moov: &[u8]) -> Mp4Probe {
    let mut probe = Mp4Probe::default();
    if let Some(mvhd) = find_box(moov, b"mvhd") {
        probe.duration_secs = parse_mvhd_duration(mvhd);
    }
    for_each_box(moov, |k, trak| {
        if probe.video_codec.is_some() || k != b"trak" {
            return;
        }
        if let Some(codec) = video_codec_of_trak(trak) {
            probe.video_codec = Some(codec);
        }
    });
    probe
}

fn parse_mvhd_duration(mvhd: &[u8]) -> Option<f64> {
    let version = *mvhd.first()?;
    let (timescale, duration) = if version == 1 {
        // ver/flags 4 + ctime 8 + mtime 8 → timescale 4 + duration 8
        let ts = u32::from_be_bytes(mvhd.get(20..24)?.try_into().ok()?);
        let du = u64::from_be_bytes(mvhd.get(24..32)?.try_into().ok()?);
        (ts, du)
    } else {
        // ver/flags 4 + ctime 4 + mtime 4 → timescale 4 + duration 4
        let ts = u32::from_be_bytes(mvhd.get(12..16)?.try_into().ok()?);
        let du = u32::from_be_bytes(mvhd.get(16..20)?.try_into().ok()?) as u64;
        (ts, du)
    };
    if timescale == 0 || duration == 0 || duration == u64::MAX || duration == u32::MAX as u64 {
        return None;
    }
    Some(duration as f64 / timescale as f64)
}

/// trak 是画面轨时返回其 sample entry fourcc
fn video_codec_of_trak(trak: &[u8]) -> Option<String> {
    let mdia = find_box(trak, b"mdia")?;
    let hdlr = find_box(mdia, b"hdlr")?;
    // hdlr: ver/flags 4 + pre_defined 4 → handler_type 4
    if hdlr.get(8..12)? != b"vide" {
        return None;
    }
    let stsd = find_box(find_box(find_box(mdia, b"minf")?, b"stbl")?, b"stsd")?;
    // stsd: ver/flags 4 + entry_count 4 → 第一个 entry（size 4 + format 4）
    let fourcc = stsd.get(12..16)?;
    Some(String::from_utf8_lossy(fourcc).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut v = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(payload);
        v
    }

    fn trak(handler: &[u8; 4], fourcc: &[u8; 4]) -> Vec<u8> {
        let mut hdlr = vec![0u8; 8];
        hdlr.extend_from_slice(handler);
        hdlr.extend_from_slice(&[0u8; 12]);
        let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend_from_slice(&bx(fourcc, &[0u8; 16]));
        let stbl = bx(b"stbl", &bx(b"stsd", &stsd));
        let minf = bx(b"minf", &stbl);
        let mut mdia = bx(b"hdlr", &hdlr);
        mdia.extend(minf);
        bx(b"trak", &bx(b"mdia", &mdia))
    }

    fn mvhd_v0(timescale: u32, duration: u32) -> Vec<u8> {
        let mut p = vec![0u8; 12];
        p.extend_from_slice(&timescale.to_be_bytes());
        p.extend_from_slice(&duration.to_be_bytes());
        p.extend_from_slice(&[0u8; 80]);
        bx(b"mvhd", &p)
    }

    fn write_tmp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("kb_video_probe_test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn sample_file(fourcc: &[u8; 4], moov_first: bool) -> Vec<u8> {
        let mut moov_payload = mvhd_v0(1000, 16_000);
        moov_payload.extend(trak(b"soun", b"mp4a")); // 音频轨在前，不能误判
        moov_payload.extend(trak(b"vide", fourcc));
        let moov = bx(b"moov", &moov_payload);
        let mdat = bx(b"mdat", &[0xAB; 4096]);
        let mut file = bx(b"ftyp", b"isom\0\0\0\0isomiso2");
        if moov_first {
            file.extend(moov);
            file.extend(mdat);
        } else {
            file.extend(mdat);
            file.extend(moov);
        }
        file
    }

    #[test]
    fn detects_hevc_with_moov_at_end() {
        let p = write_tmp("hevc_tail.mp4", &sample_file(b"hvc1", false));
        let probe = probe_file(&p).unwrap();
        assert_eq!(probe.video_codec.as_deref(), Some("hvc1"));
        assert!(probe.is_hevc());
        assert_eq!(probe.duration_secs, Some(16.0));
    }

    #[test]
    fn detects_h264_faststart() {
        let p = write_tmp("avc_head.mp4", &sample_file(b"avc1", true));
        let probe = probe_file(&p).unwrap();
        assert_eq!(probe.video_codec.as_deref(), Some("avc1"));
        assert!(!probe.is_hevc());
    }

    #[test]
    fn hev1_counts_as_hevc() {
        let p = write_tmp("hev1.mov", &sample_file(b"hev1", true));
        assert!(probe_file(&p).unwrap().is_hevc());
    }

    #[test]
    fn non_mp4_container_is_unknown() {
        // mkv 的 EBML 头
        let p = write_tmp("x.mkv", &[0x1A, 0x45, 0xDF, 0xA3, 0, 0, 0, 0, 1, 2, 3, 4]);
        let probe = probe_file(&p).unwrap();
        assert_eq!(probe, Mp4Probe::default());
        assert!(!probe.is_hevc());
    }

    /// 手动验证真实视频：`KB_PROBE_FILE=<路径> cargo test --lib probe_real_file -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn probe_real_file() {
        let path = std::env::var("KB_PROBE_FILE").expect("设置 KB_PROBE_FILE");
        println!("{:?}", probe_file(Path::new(&path)).unwrap());
    }

    #[test]
    fn truncated_file_does_not_panic() {
        let mut bytes = sample_file(b"hvc1", false);
        bytes.truncate(bytes.len() - 20);
        let p = write_tmp("trunc.mp4", &bytes);
        assert!(!probe_file(&p).unwrap().is_hevc());
    }
}
