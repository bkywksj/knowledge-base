//! 局域网同步（主机端编排）：开关 / 配对 / 本机中转同步源 / 租约。
//!
//! 整体方案见 docs/tasks/lan-sync-tasks.md。电脑常驻当主机；手机也能当主机（只在「当主机」页面开着时），
//! 让别的手机直接同步，不用电脑。主机做两件事：
//! 1. 「本机中转」同步源：一个指向 `<数据目录>/lan-vault` 的普通「本地目录」同步源，
//!    电脑照常把笔记同步进去（同步列表里看得到，自动同步默认开）
//! 2. 局域网服务（lan_server）：把同一个目录按同步接口暴露给手机
//!
//! 两边写同一个目录，靠 [`LanSyncState::lease`] 互斥：手机写之前经网络申请，
//! 电脑同步这个中转源之前在进程内申请（见 [`acquire_host_lease`]）。
//!
//! 配置都存在 app_config：证书 / 令牌换了，已配对的手机就要重新扫码。

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use tokio::sync::Mutex;

use crate::database::Database;
use crate::error::AppError;
use crate::models::{SyncBackendInput, SyncBackendKind};
use crate::services::lan_server::{self, LanIdentity, RunningLanServer, VaultLease};
use crate::services::sync_v1::lan_protocol::{cert_fingerprint, LEASE_TTL_SECS};

pub const KEY_ENABLED: &str = "lan_sync.enabled";
pub const KEY_PORT: &str = "lan_sync.port";
pub const KEY_TOKEN: &str = "lan_sync.token";
pub const KEY_CERT: &str = "lan_sync.cert_der";
pub const KEY_KEY: &str = "lan_sync.key_der";
pub const KEY_BACKEND_ID: &str = "lan_sync.backend_id";
/// 最近一次收到手机改动的时间（本地时间）。中转源自己每 5 分钟也会同步，不能拿它的时间当「手机同步时间」
pub const KEY_LAST_CLIENT_SYNC: &str = "lan_sync.last_client_sync";
/// 用户指定的网卡名（空 = 自动）。存网卡名不存 IP：DHCP 换了地址网卡名不变，选择依然有效
pub const KEY_IFACE: &str = "lan_sync.iface";
/// 来同步过的设备列表（JSON 数组，见 [`LanClient`]）
pub const KEY_CLIENTS: &str = "lan_sync.clients";
/// 最多记多少台设备（按最近连接时间保留）
const MAX_CLIENTS: usize = 20;
/// 同一台设备多久内重复来连不再写库（申请租约忙时每秒重试一次）
const CLIENT_RECORD_THROTTLE: Duration = Duration::from_secs(30);

/// 默认端口：避开常见开发端口；被占用时用户可在设置里改
pub const DEFAULT_PORT: u16 = 47321;

/// 中转库目录名（在数据目录下）
const VAULT_DIR: &str = "lan-vault";

/// 电脑同步中转源时，手机正拿着租约的话最多等多久
const HOST_LEASE_WAIT: Duration = Duration::from_secs(30);

/// 局域网同步运行时状态（放在 AppState 里）
pub struct LanSyncState {
    server: Mutex<Option<RunningLanServer>>,
    /// mDNS 广播（和服务同生命周期；广播失败不影响服务，这里就是 None）
    advertiser: Mutex<Option<crate::services::lan_discovery::Advertiser>>,
    /// 中转库目录的写租约：服务端和电脑端同步共用这一把
    pub lease: VaultLease,
}

impl Default for LanSyncState {
    fn default() -> Self {
        Self {
            server: Mutex::new(None),
            advertiser: Mutex::new(None),
            lease: VaultLease::new(Duration::from_secs(LEASE_TTL_SECS)),
        }
    }
}

/// 给前端的状态
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanSyncStatus {
    pub enabled: bool,
    pub running: bool,
    pub port: u16,
    /// 本机局域网地址（手机连这些）
    pub hosts: Vec<String>,
    pub device_name: String,
    /// 证书指纹，用户可与手机上显示的核对
    pub fingerprint: Option<String>,
    /// 「本机中转」同步源 id
    pub backend_id: Option<i64>,
    /// 最近一次收到手机改动的时间；从没同步过为 None
    pub last_client_sync: Option<String>,
    /// 「本机中转」源最近一次同步失败的错误（合并手机改动失败时用户在这里能看到）
    pub host_last_error: Option<String>,
    /// 来同步过的设备，最近连接的在前
    pub clients: Vec<LanClient>,
    /// 本机所有可选的 IPv4 网卡（自动模式下的推荐顺序）
    pub interfaces: Vec<LanInterface>,
    /// 用户指定的网卡名；None = 自动
    pub selected_iface: Option<String>,
    /// 指定的网卡当前不在（拔了网线 / 关了虚拟机），已临时退回自动
    pub selected_iface_missing: bool,
}

/// 一块带 IPv4 的网卡（给设置页下拉框用）
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanInterface {
    pub name: String,
    pub ip: String,
    /// 按网卡名判断的虚拟网卡（虚拟机 / WSL / Docker / VPN 等），自动模式下排在后面
    pub is_virtual: bool,
    /// 私网地址（10/8、172.16/12、192.168/16）。自动模式只用私网地址；手动可以选非私网（如 Tailscale 100.x）
    pub is_private: bool,
    /// 出口网卡（默认路由）
    pub is_default_route: bool,
}

/// 一台来同步过的设备。令牌是共用的，这里只是「谁来过」的记录，不是逐台授权
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanClient {
    /// 对方的设备名（手机是机型名）；旧版客户端不带，为空串，按 IP 区分
    pub name: String,
    pub ip: String,
    /// 本地时间 `YYYY-MM-DD HH:MM:SS`
    pub first_seen: String,
    pub last_seen: String,
}

pub fn list_clients(db: &Database) -> Vec<LanClient> {
    serde_json::from_str(&get(db, KEY_CLIENTS)).unwrap_or_default()
}

fn save_clients(db: &Database, list: &[LanClient]) -> Result<(), AppError> {
    db.set_config(KEY_CLIENTS, &serde_json::to_string(list).map_err(|e| AppError::Custom(e.to_string()))?)
}

/// 同一设备：有名字按名字认（换了 IP 还是它），没名字（旧版）按 IP 认
fn same_client(c: &LanClient, name: &str, ip: &str) -> bool {
    if name.is_empty() {
        c.name.is_empty() && c.ip == ip
    } else {
        c.name == name
    }
}

/// 记一次来连：已有就更新 IP 和最近时间，没有就加上；超过上限丢掉最久没来的
pub fn record_client(db: &Database, name: &str, ip: &str, now: &str) -> Result<(), AppError> {
    let mut list = list_clients(db);
    match list.iter_mut().find(|c| same_client(c, name, ip)) {
        Some(c) => {
            c.ip = ip.to_string();
            c.last_seen = now.to_string();
        }
        None => list.push(LanClient {
            name: name.to_string(),
            ip: ip.to_string(),
            first_seen: now.to_string(),
            last_seen: now.to_string(),
        }),
    }
    list.sort_by(|a, b| b.last_seen.cmp(&a.last_seen));
    list.truncate(MAX_CLIENTS);
    save_clients(db, &list)
}

/// 从列表里移除（只是不显示；要让它连不上得重新生成配对码）
pub fn forget_client(db: &Database, name: &str, ip: &str) -> Result<(), AppError> {
    let mut list = list_clients(db);
    list.retain(|c| !same_client(c, name, ip));
    save_clients(db, &list)
}

fn get(db: &Database, key: &str) -> String {
    db.get_config(key).ok().flatten().unwrap_or_default()
}

pub fn vault_root(data_dir: &Path) -> PathBuf {
    data_dir.join(VAULT_DIR)
}

/// 主机名：配对码里给对方看、mDNS 实例名里用
pub fn device_name() -> String {
    // 安卓的 hostname 是 localhost 之类，对方看不出是哪台手机：取机型名
    #[cfg(target_os = "android")]
    if let Some(name) = android_model_name() {
        return name;
    }
    hostname::get()
        .ok()
        .and_then(|h| h.into_string().ok())
        .filter(|s| !s.trim().is_empty() && s != "localhost")
        .unwrap_or_else(|| if cfg!(mobile) { "我的手机".into() } else { "我的电脑".into() })
}

/// 安卓机型名：先取营销名（如「Xiaomi 15 Ultra」），没有再取型号。应用进程可直接执行 getprop
#[cfg(target_os = "android")]
fn android_model_name() -> Option<String> {
    ["ro.product.marketname", "ro.product.model"].iter().find_map(|prop| {
        let out = std::process::Command::new("getprop").arg(prop).output().ok()?;
        let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!name.is_empty()).then_some(name)
    })
}

pub fn port(db: &Database) -> u16 {
    get(db, KEY_PORT).parse().unwrap_or(DEFAULT_PORT)
}

/// 取证书身份，没有就生成并持久化（换证书 = 所有手机要重新配对，所以只在缺失时生成）
fn ensure_identity(db: &Database) -> Result<LanIdentity, AppError> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let (cert, key) = (get(db, KEY_CERT), get(db, KEY_KEY));
    if !cert.is_empty() && !key.is_empty() {
        if let (Ok(cert_der), Ok(key_der)) = (b64.decode(&cert), b64.decode(&key)) {
            return Ok(LanIdentity { cert_der, key_der });
        }
        log::warn!("[lan-sync] 存的证书解码失败，重新生成（已配对的手机需重新扫码）");
    }
    let id = lan_server::generate_identity()?;
    db.set_config(KEY_CERT, &b64.encode(&id.cert_der))?;
    db.set_config(KEY_KEY, &b64.encode(&id.key_der))?;
    Ok(id)
}

fn ensure_token(db: &Database) -> Result<String, AppError> {
    let t = get(db, KEY_TOKEN);
    if !t.trim().is_empty() {
        return Ok(t);
    }
    let t = crate::services::sync_v1::lan_protocol::random_token();
    db.set_config(KEY_TOKEN, &t)?;
    Ok(t)
}

/// 「本机中转」同步源 id（只读，不创建）。供同步流程判断要不要拿租约
pub fn host_backend_id(db: &Database) -> Option<i64> {
    get(db, KEY_BACKEND_ID).parse().ok()
}

/// 确保「本机中转」同步源存在：用户删了就重建，指向的目录不对就不动它（用户自己改的尊重用户）
fn ensure_host_backend(db: &Database, vault: &Path) -> Result<i64, AppError> {
    if let Some(id) = host_backend_id(db) {
        if db.get_sync_backend(id)?.is_some() {
            return Ok(id);
        }
    }
    let path = vault.to_str().ok_or_else(|| AppError::Custom("数据目录路径不是 UTF-8".into()))?;
    let id = db.create_sync_backend(&SyncBackendInput {
        kind: SyncBackendKind::Local,
        name: "局域网同步（本机中转）".into(),
        config_json: serde_json::json!({ "path": path }).to_string(),
        enabled: Some(true),
        // 默认自动同步：电脑上的改动定时进中转库，手机连上就能拉到
        auto_sync: Some(true),
        sync_interval_min: Some(5),
    })?;
    db.set_config(KEY_BACKEND_ID, &id.to_string())?;
    Ok(id)
}

impl LanSyncState {
    /// 按库里的配置起服务（已在跑就先停）。开关 / 自动启动 / 重置令牌后都走这里。
    /// `on_client_wrote`：手机同步写过数据并归还租约后调用，一般传 [`merge_trigger`]
    pub async fn start(
        &self,
        db: &Database,
        data_dir: &Path,
        on_client_wrote: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
        on_client_seen: Option<lan_server::ClientSeenFn>,
    ) -> Result<(), AppError> {
        self.stop().await;
        let vault = vault_root(data_dir);
        ensure_host_backend(db, &vault)?;
        let identity = ensure_identity(db)?;
        let fingerprint = cert_fingerprint(&identity.cert_der);
        let params = lan_server::StartParams {
            vault_root: vault,
            // 监听所有网卡：手机从局域网连进来。首次监听 Windows 会弹防火墙询问，需用户允许
            bind: ([0, 0, 0, 0], port(db)).into(),
            token: ensure_token(db)?,
            device_name: device_name(),
            identity,
            lease: self.lease.clone(),
            on_client_wrote,
            on_client_seen,
        };
        let running = lan_server::start(params).await?;
        let bound_port = running.addr.port();
        *self.server.lock().await = Some(running);

        // 广播本机，手机换 IP 后按指纹找回来；失败只记日志（服务照常可用，换 IP 后重新扫码即可）
        match crate::services::lan_discovery::advertise(&device_name(), &fingerprint, bound_port) {
            Ok(a) => *self.advertiser.lock().await = Some(a),
            Err(e) => log::warn!("[lan-sync] mDNS 广播失败（不影响同步）: {e}"),
        }
        Ok(())
    }

    pub async fn stop(&self) {
        // 先停广播再停服务：别让手机找到一个已经关掉的地址
        self.advertiser.lock().await.take();
        if let Some(s) = self.server.lock().await.take() {
            s.shutdown().await;
        }
    }

    pub async fn status(&self, db: &Database) -> LanSyncStatus {
        // 在跑就报实际监听的端口（改了配置还没重启时，以正在用的为准）
        let running_port = self.server.lock().await.as_ref().map(|s| s.addr.port());
        let running = running_port.is_some();
        let fingerprint = base64::engine::general_purpose::STANDARD
            .decode(get(db, KEY_CERT))
            .ok()
            .filter(|d| !d.is_empty())
            .map(|d| cert_fingerprint(&d));
        let host_last_error = host_backend_id(db)
            .and_then(|id| db.get_sync_backend(id).ok().flatten())
            .and_then(|b| b.last_error);
        let interfaces = lan_interfaces();
        let selected_iface = selected_iface(db);
        let selected_iface_missing =
            selected_iface.as_ref().is_some_and(|n| !interfaces.iter().any(|i| &i.name == n));
        LanSyncStatus {
            enabled: get(db, KEY_ENABLED) == "1",
            running,
            port: running_port.unwrap_or_else(|| port(db)),
            hosts: hosts_for(&interfaces, selected_iface.as_deref()),
            device_name: device_name(),
            fingerprint,
            backend_id: host_backend_id(db),
            last_client_sync: Some(get(db, KEY_LAST_CLIENT_SYNC)).filter(|s| !s.is_empty()),
            host_last_error,
            clients: list_clients(db),
            interfaces,
            selected_iface,
            selected_iface_missing,
        }
    }
}

/// 手机同步完的回调：立即在后台同步一次「本机中转」源，把手机的改动合并进电脑的库
/// （不等 5 分钟的定时同步）。电脑正在同步这个源时 trigger 自己会跳过
pub fn merge_trigger(app: tauri::AppHandle) -> std::sync::Arc<dyn Fn() + Send + Sync> {
    std::sync::Arc::new(move || {
        use tauri::Manager;
        let Some(state) = app.try_state::<crate::state::AppState>() else { return };
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        if let Err(e) = state.db.set_config(KEY_LAST_CLIENT_SYNC, &now) {
            log::warn!("[lan-sync] 记录手机同步时间失败: {e}");
        }
        if let Some(id) = host_backend_id(&state.db) {
            if state.sync_v1_gate.is_busy(id) {
                return;
            }
            log::info!("[lan-sync] 手机同步完成，合并到本机（同步源 #{id}）");
            crate::services::sync_v1_scheduler::trigger_background_sync(&app, id);
        }
    })
}

/// 有设备来连时记进「已配对设备」列表。同一设备 [`CLIENT_RECORD_THROTTLE`] 内只写一次库
pub fn client_recorder(app: tauri::AppHandle) -> lan_server::ClientSeenFn {
    let recent: std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>> = Default::default();
    std::sync::Arc::new(move |name: &str, ip: &str| {
        use tauri::Manager;
        let key = format!("{name}\u{0}{ip}");
        if let Ok(mut m) = recent.lock() {
            if m.get(&key).is_some_and(|t| t.elapsed() < CLIENT_RECORD_THROTTLE) {
                return;
            }
            m.insert(key, std::time::Instant::now());
        }
        let Some(state) = app.try_state::<crate::state::AppState>() else { return };
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        if let Err(e) = record_client(&state.db, name, ip, &now) {
            log::warn!("[lan-sync] 记录来连的设备失败: {e}");
        }
    })
}

/// 配对二维码内容（手机扫码后保存）。含令牌 —— 只在界面上显示给用户扫，不写日志
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct PairingPayload {
    /// 固定 "kb-lan"，手机端据此认出是配对码
    pub t: String,
    pub v: u32,
    pub name: String,
    pub hosts: Vec<String>,
    pub port: u16,
    pub fp: String,
    pub token: String,
}

pub fn pairing_payload(db: &Database) -> Result<String, AppError> {
    let id = ensure_identity(db)?;
    let p = PairingPayload {
        t: "kb-lan".into(),
        v: 1,
        name: device_name(),
        hosts: lan_ipv4_hosts(db),
        port: port(db),
        fp: cert_fingerprint(&id.cert_der),
        token: ensure_token(db)?,
    };
    serde_json::to_string(&p).map_err(|e| AppError::Custom(e.to_string()))
}

/// 换令牌：所有已配对设备立即失效（服务在跑的话调用方要重启服务才生效）
pub fn reset_token(db: &Database) -> Result<(), AppError> {
    db.set_config(KEY_TOKEN, &crate::services::sync_v1::lan_protocol::random_token())?;
    // 旧令牌全部失效，之前的设备都得重新扫码，列表跟着清空
    save_clients(db, &[])?;
    Ok(())
}

fn selected_iface(db: &Database) -> Option<String> {
    Some(get(db, KEY_IFACE)).filter(|s| !s.trim().is_empty())
}

/// 指定网卡；None 或空串 = 自动。只存不校验存在性：网卡暂时不在时退回自动，回来了自动恢复
pub fn set_selected_iface(db: &Database, name: Option<&str>) -> Result<(), AppError> {
    db.set_config(KEY_IFACE, name.map(str::trim).unwrap_or(""))
}

/// 配对二维码 / 界面上给手机的地址：用户指定了网卡就只给那块网卡的地址（手机不用挨个试、等超时），
/// 没指定或指定的网卡当前不在就按自动规则给全部私网地址
pub fn lan_ipv4_hosts(db: &Database) -> Vec<String> {
    hosts_for(&lan_interfaces(), selected_iface(db).as_deref())
}

fn hosts_for(interfaces: &[LanInterface], selected: Option<&str>) -> Vec<String> {
    if let Some(name) = selected {
        let picked: Vec<String> = interfaces.iter().filter(|i| i.name == name).map(|i| i.ip.clone()).collect();
        if !picked.is_empty() {
            return picked;
        }
    }
    interfaces.iter().filter(|i| i.is_private).map(|i| i.ip.clone()).collect()
}

/// 本机所有 IPv4 网卡（去掉回环 / 169.254 自动地址 / 手机移动数据），按自动模式的推荐顺序排
pub fn lan_interfaces() -> Vec<LanInterface> {
    let all: Vec<(String, std::net::Ipv4Addr)> = if_addrs::get_if_addrs()
        .map(|ifs| {
            ifs.into_iter()
                // 手机当主机：移动数据网卡拿到的运营商地址也是 10.x 私网段，放进二维码对方会先试它、等超时
                .filter(|i| !is_cellular_iface(&i.name))
                .filter_map(|i| match i.ip() {
                    std::net::IpAddr::V4(v4) => Some((i.name, v4)),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    order_interfaces(default_route_ipv4(), all)
}

/// 安卓移动数据网卡（高通 rmnet、联发科 ccmni 等）。真机实测 Xiaomi 15 Ultra 上 rmnet 拿到 10.95.x.x，
/// 按私网段过滤拦不住，只能按网卡名排除。电脑上没有这些名字，不受影响
fn is_cellular_iface(name: &str) -> bool {
    ["rmnet", "ccmni", "pdp", "v4-rmnet", "clat"].iter().any(|p| name.starts_with(p))
}

/// 虚拟网卡：虚拟机 / WSL / Docker / VPN / 代理 TUN 等。这些网卡常带 192.168.x / 172.x 私网地址，
/// 手机却连不到；自动模式下排到物理网卡后面（不剔除：少数人就是要用它，比如 VPN 组网）。
/// 只能按网卡名猜：Windows 是「友好名」（如「vEthernet (WSL)」「VMware Network Adapter VMnet8」），
/// macOS / Linux 是 utun0、docker0、veth… 之类
fn is_virtual_iface(name: &str) -> bool {
    let n = name.to_lowercase();
    const KEYWORDS: &[&str] = &[
        "vethernet", "hyper-v", "vmware", "vmnet", "virtualbox", "vbox", "docker", "wsl", "virbr",
        "veth", "zerotier", "tailscale", "wireguard", "radmin", "hamachi", "openvpn", "vpn",
        "tap-", "tap0", "tun", "clash", "mihomo", "meta", "sing-box", "npcap", "loopback",
        "bluetooth", "蓝牙", "sangfor", "easyconnect", "bridge", "awdl", "llw", "anpi",
    ];
    KEYWORDS.iter().any(|k| n.contains(k))
        || n.starts_with("br-")
        || n.starts_with("wg")
}

/// 出口网卡地址：UDP connect 到公网地址只选路、不真的发包，断网时只要有默认路由也能拿到
fn default_route_ipv4() -> Option<std::net::Ipv4Addr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("223.5.5.5:53").ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(v4) => Some(v4),
        _ => None,
    }
}

/// 过滤并排序：去掉回环 / 169.254 自动地址 / 0.0.0.0，同一地址去重。排序（即自动模式的优先级）：
/// 私网 > 非私网，物理网卡 > 虚拟网卡，出口网卡 > 其它，最后按地址。
/// 出口网卡（默认路由）只在本来就在 `all` 里时才算：手机只开移动数据时默认路由走 rmnet，
/// 它已被按网卡名排除，不能从这里又塞回去。开着 VPN / 代理 TUN 时出口可能是虚拟网卡，
/// 所以「物理」优先级比「出口」高
fn order_interfaces(
    default: Option<std::net::Ipv4Addr>,
    all: Vec<(String, std::net::Ipv4Addr)>,
) -> Vec<LanInterface> {
    let mut seen = std::collections::HashSet::new();
    let mut v: Vec<(String, std::net::Ipv4Addr)> = all
        .into_iter()
        .filter(|(_, ip)| !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified())
        .filter(|(_, ip)| seen.insert(*ip))
        .collect();
    v.sort_by_key(|(name, ip)| {
        (!ip.is_private(), is_virtual_iface(name), Some(*ip) != default, *ip, name.clone())
    });
    v.into_iter()
        .map(|(name, ip)| LanInterface {
            is_virtual: is_virtual_iface(&name),
            is_private: ip.is_private(),
            is_default_route: Some(ip) == default,
            ip: ip.to_string(),
            name,
        })
        .collect()
}

/// 电脑同步「本机中转」源时持有的租约；Drop 自动释放
pub struct HostLeaseGuard {
    lease: VaultLease,
    id: String,
}

impl Drop for HostLeaseGuard {
    fn drop(&mut self) {
        self.lease.release(&self.id);
    }
}

/// 同步某个同步源前调用：是「本机中转」源就拿租约（手机正在同步则最多等 30 秒），否则返回 None。
/// 在阻塞线程里调用（同步流程本身就跑在 spawn_blocking 里）
pub fn acquire_host_lease(
    state: &LanSyncState,
    db: &Database,
    backend_id: i64,
) -> Result<Option<HostLeaseGuard>, String> {
    if host_backend_id(db) != Some(backend_id) {
        return Ok(None);
    }
    let deadline = std::time::Instant::now() + HOST_LEASE_WAIT;
    loop {
        if let Some(id) = state.lease.try_acquire("desktop") {
            return Ok(Some(HostLeaseGuard { lease: state.lease.clone(), id }));
        }
        if std::time::Instant::now() >= deadline {
            return Err("手机正在通过局域网同步，稍后会自动重试".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Database {
        Database::init(":memory:").unwrap()
    }

    fn ip(s: &str) -> std::net::Ipv4Addr {
        s.parse().unwrap()
    }

    fn auto_hosts(default: Option<std::net::Ipv4Addr>, all: Vec<(&str, std::net::Ipv4Addr)>) -> Vec<String> {
        let ifs = order_interfaces(default, all.into_iter().map(|(n, i)| (n.to_string(), i)).collect());
        hosts_for(&ifs, None)
    }

    #[test]
    fn hosts_keep_private_lan_only_with_default_route_first() {
        let all = vec![
            ("lo", ip("127.0.0.1")),
            ("eth1", ip("169.254.3.4")),
            ("wlan0", ip("192.168.1.23")),
            ("eth0", ip("10.8.0.2")),
            ("ppp0", ip("8.8.8.8")),
            ("eth2", ip("172.20.1.5")),
            ("wlan0", ip("192.168.1.23")),
        ];
        assert_eq!(
            auto_hosts(Some(ip("192.168.1.23")), all.clone()),
            vec!["192.168.1.23", "10.8.0.2", "172.20.1.5"]
        );
        // 默认路由不是私网地址（比如直接拨号拿到公网 IP）就不放进来
        assert_eq!(auto_hosts(Some(ip("8.8.8.8")), all), vec!["10.8.0.2", "172.20.1.5", "192.168.1.23"]);
        assert!(auto_hosts(None, vec![("lo", ip("127.0.0.1"))]).is_empty());
        // 默认路由地址不在候选里（手机只开移动数据，rmnet 已按网卡名排除）→ 不塞回去
        assert_eq!(
            auto_hosts(Some(ip("10.95.156.27")), vec![("wlan0", ip("192.168.31.53"))]),
            vec!["192.168.31.53"]
        );
    }

    #[test]
    fn virtual_adapters_go_after_physical_even_if_default_route() {
        // 多网卡电脑：VMware / WSL 的 192.168.x、172.x 排在真实网卡前面会让手机先试错地址；
        // 开着 VPN 时出口是虚拟网卡，也要让物理网卡优先
        let all = vec![
            ("VMware Network Adapter VMnet8", ip("192.168.10.1")),
            ("vEthernet (WSL)", ip("172.25.16.1")),
            ("以太网 2", ip("192.168.31.20")),
            ("OpenVPN Data Channel Offload", ip("10.8.0.6")),
            ("WLAN", ip("192.168.1.5")),
        ];
        let ifs = order_interfaces(Some(ip("10.8.0.6")), all.iter().map(|(n, i)| (n.to_string(), *i)).collect());
        let names: Vec<&str> = ifs.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["WLAN", "以太网 2", "OpenVPN Data Channel Offload", "vEthernet (WSL)", "VMware Network Adapter VMnet8"]
        );
        assert!(ifs[2].is_default_route && ifs[2].is_virtual);
        assert!(!ifs[0].is_virtual && !ifs[1].is_virtual);
    }

    #[test]
    fn selected_iface_wins_and_falls_back_to_auto_when_missing() {
        let ifs = order_interfaces(
            Some(ip("192.168.1.5")),
            vec![
                ("WLAN".into(), ip("192.168.1.5")),
                ("以太网 2".into(), ip("192.168.31.20")),
                ("Tailscale".into(), ip("100.101.1.2")),
            ],
        );
        assert_eq!(hosts_for(&ifs, Some("以太网 2")), vec!["192.168.31.20"]);
        // 手动可以选非私网地址（如 Tailscale 组网），自动模式不会用它
        assert_eq!(hosts_for(&ifs, Some("Tailscale")), vec!["100.101.1.2"]);
        assert_eq!(hosts_for(&ifs, None), vec!["192.168.1.5", "192.168.31.20"]);
        assert_eq!(hosts_for(&ifs, Some("拔掉的网卡")), vec!["192.168.1.5", "192.168.31.20"]);
    }

    #[test]
    fn virtual_iface_names() {
        for name in [
            "vEthernet (Default Switch)",
            "VMware Network Adapter VMnet1",
            "VirtualBox Host-Only Network",
            "docker0",
            "br-3f2a",
            "veth12ab",
            "utun3",
            "Meta",
            "ZeroTier One [abc]",
            "蓝牙网络连接",
            "wg0",
        ] {
            assert!(is_virtual_iface(name), "{name}");
        }
        for name in ["以太网", "以太网 2", "WLAN", "Wi-Fi", "eth0", "en0", "wlan0", "enp3s0"] {
            assert!(!is_virtual_iface(name), "{name}");
        }
    }

    #[test]
    fn selected_iface_persisted() {
        let db = db();
        assert!(selected_iface(&db).is_none());
        set_selected_iface(&db, Some(" 以太网 2 ")).unwrap();
        assert_eq!(selected_iface(&db).as_deref(), Some("以太网 2"));
        set_selected_iface(&db, None).unwrap();
        assert!(selected_iface(&db).is_none());
    }

    #[test]
    fn cellular_interfaces_excluded_by_name() {
        for name in ["rmnet_data0", "rmnet1", "ccmni0", "v4-rmnet_data0", "clat4"] {
            assert!(is_cellular_iface(name), "{name}");
        }
        for name in ["wlan0", "swlan0", "ap0", "eth0", "以太网", "Wi-Fi"] {
            assert!(!is_cellular_iface(name), "{name}");
        }
    }

    #[test]
    fn identity_and_token_are_stable_until_reset() {
        let db = db();
        let a = ensure_identity(&db).unwrap();
        let b = ensure_identity(&db).unwrap();
        assert_eq!(a.cert_der, b.cert_der, "已有证书不能每次重新生成，否则手机要反复配对");
        let t1 = ensure_token(&db).unwrap();
        assert_eq!(t1, ensure_token(&db).unwrap());
        reset_token(&db).unwrap();
        assert_ne!(t1, ensure_token(&db).unwrap());
    }

    #[test]
    fn host_backend_created_once_and_recreated_if_deleted() {
        let db = db();
        let vault = std::env::temp_dir().join("kb-lan-vault-test");
        let id = ensure_host_backend(&db, &vault).unwrap();
        assert_eq!(ensure_host_backend(&db, &vault).unwrap(), id);
        let b = db.get_sync_backend(id).unwrap().unwrap();
        assert!(b.auto_sync);
        db.delete_sync_backend(id).unwrap();
        let id2 = ensure_host_backend(&db, &vault).unwrap();
        assert_ne!(id, id2);
    }

    #[test]
    fn status_reports_last_phone_sync_and_merge_error() {
        let db = db();
        let state = LanSyncState::default();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let s = rt.block_on(state.status(&db));
        assert!(s.last_client_sync.is_none() && s.host_last_error.is_none());

        let id = ensure_host_backend(&db, &std::env::temp_dir().join("kb-lan-vault-test3")).unwrap();
        db.set_config(KEY_LAST_CLIENT_SYNC, "2026-11-15 11:21:31").unwrap();
        db.set_sync_backend_error(id, Some("pull 失败: 磁盘满")).unwrap();
        let s = rt.block_on(state.status(&db));
        assert_eq!(s.last_client_sync.as_deref(), Some("2026-11-15 11:21:31"));
        assert_eq!(s.host_last_error.as_deref(), Some("pull 失败: 磁盘满"));
    }

    #[test]
    fn clients_recorded_by_name_and_cleared_on_reset() {
        let db = db();
        record_client(&db, "Xiaomi 15", "192.168.1.20", "2026-12-24 10:00:00").unwrap();
        record_client(&db, "", "192.168.1.30", "2026-12-24 10:05:00").unwrap();
        // 同一台手机换了 IP：更新原记录，不新增
        record_client(&db, "Xiaomi 15", "192.168.1.21", "2026-12-24 11:00:00").unwrap();
        let l = list_clients(&db);
        assert_eq!(l.len(), 2);
        assert_eq!((l[0].name.as_str(), l[0].ip.as_str()), ("Xiaomi 15", "192.168.1.21"));
        assert_eq!(l[0].first_seen, "2026-12-24 10:00:00");
        assert_eq!(l[0].last_seen, "2026-12-24 11:00:00");
        // 没名字的旧版客户端按 IP 区分
        record_client(&db, "", "192.168.1.31", "2026-12-24 11:01:00").unwrap();
        assert_eq!(list_clients(&db).len(), 3);
        forget_client(&db, "", "192.168.1.30").unwrap();
        assert_eq!(list_clients(&db).len(), 2);
        reset_token(&db).unwrap();
        assert!(list_clients(&db).is_empty(), "重新生成配对码后旧设备都失效");
    }

    #[test]
    fn clients_capped() {
        let db = db();
        for i in 0..(MAX_CLIENTS + 5) {
            record_client(&db, &format!("p{i}"), "10.0.0.1", &format!("2026-12-24 10:{i:02}:00")).unwrap();
        }
        let l = list_clients(&db);
        assert_eq!(l.len(), MAX_CLIENTS);
        assert_eq!(l[0].name, format!("p{}", MAX_CLIENTS + 4), "保留最近来的");
    }

    #[test]
    fn pairing_payload_has_everything_phone_needs() {
        let db = db();
        let p: PairingPayload = serde_json::from_str(&pairing_payload(&db).unwrap()).unwrap();
        assert_eq!(p.t, "kb-lan");
        assert_eq!(p.port, DEFAULT_PORT);
        assert_eq!(p.fp.split(':').count(), 32);
        assert_eq!(p.token, ensure_token(&db).unwrap());
    }

    #[test]
    fn host_lease_only_for_host_backend_and_waits_out_phone() {
        let db = db();
        let state = LanSyncState::default();
        let id = ensure_host_backend(&db, &std::env::temp_dir().join("kb-lan-vault-test2")).unwrap();
        assert!(acquire_host_lease(&state, &db, id + 100).unwrap().is_none(), "别的同步源不拿租约");
        {
            let g = acquire_host_lease(&state, &db, id).unwrap();
            assert!(g.is_some());
            assert!(state.lease.try_acquire("phone").is_none(), "电脑同步期间手机拿不到");
        }
        assert!(state.lease.try_acquire("phone").is_some(), "守卫释放后可用");
    }
}
