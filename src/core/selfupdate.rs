//! SHJ 观星台「客户端更新」对接（与 shj-client 同一套方案）：
//! - `GET /api/client/version?app_key=findany&os=&arch=&renderer=auto&chip_vendor=all`（需登录 token）
//! - 版本比较（SemVer，支持 -beta/-rc 预发布）、启动登录后首检 + 手动检查 + 自动检查间隔（update_prefs.json）
//! - 下载更新包（Bearer token）→ SHA-256 校验 → zip 解压暂存到 `<程序目录>/updates/staging-<版本>/`
//! - 独立 PowerShell 更新器：等主进程退出 → 备份 → 覆盖（跳过 findany.toml / logs / out / updates / update_prefs.json 等用户数据）→ 启动新版本；失败自动回滚
//! - 状态与显示：跟 shj-client 一样有「发现新版本」启动弹窗（强制更新不可跳过/可选稍后/下次不再提醒）、顶栏「有新版本 立即更新」、客户端更新页（本机/最新版本、检查更新、立即更新、进度条、更新说明）。

use crate::core::snquery::{SnClient, SnError};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const APP_KEY: &str = "findany";
pub const LOCAL_VERSION: &str = env!("CARGO_PKG_VERSION");
const PREFS_FILE: &str = "update_prefs.json";

#[derive(Clone)]
pub struct UpdateApi {
    pub base: String,
    pub token: String,
    pub timeout: Duration,
}

#[derive(Default, Clone, Debug)]
pub struct ReleaseInfo {
    pub app_key: String,
    pub version: String,
    pub channel: String,
    pub notes: String,
    pub pub_date: String,
    pub latest_json: String,
    pub download_url: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub mandatory: bool,
    pub source: String,
}

pub struct UpdateState {
    pub proc_dir: PathBuf,
    pub busy: bool,
    pub err: String,
    pub update_msg: String,
    pub latest: String,
    pub pub_date: String,
    pub notes: String,
    pub latest_json: String,
    pub checked_at: String,
    pub auto_tried: bool,
    pub auto_check: bool,
    pub interval_min: u32,
    pub last_check_epoch: i64,
    pub prefs_loaded: bool,
    pub download_url: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub mandatory: bool,
    pub channel: String,
    pub source: String,
    pub updating: bool,
    pub update_stage: String,
    pub update_progress: f32,
    pub staged_dir: String,
    pub target_version: String,
    pub upgrade_prompt: bool,
    pub auto_install_pending: bool,
    pub skip_version: String,
    startup_checked: bool,
    startup_pending: bool,
    auto_update_kicked: bool,
    pub close_now: bool,
    rx_check: Option<Receiver<Result<ReleaseInfo, String>>>,
    rx_update: Option<Receiver<Result<(String, String), String>>>,
    rx_progress: Option<Receiver<(u64, Option<u64>, String)>>,
}

fn now_epoch() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn safe_ver(v: &str) -> String {
    v.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect()
}

fn sha256_hex_bytes(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// 版本比较（与 SHJ 客户端同口径：支持 -rc.N/-beta.N 预发布；主版本相同则正式版 > 预发布版；预发布按数字比较）。
pub fn is_newer(latest: &str, local: &str) -> bool {
    fn split(v: &str) -> (Vec<u64>, Option<Vec<u64>>) {
        let v = v.trim().trim_start_matches('v');
        let (base, pre) = match v.split_once('-') {
            Some((b, p)) => (b, Some(p)),
            None => (v, None),
        };
        let base = base.split('.').map(|x| x.parse().unwrap_or(0)).collect();
        let pre = pre.map(|p| p.split(['.', '-']).map(|x| x.parse::<u64>().unwrap_or(0)).collect());
        (base, pre)
    }
    let (lb, lp) = split(latest);
    let (ob, op) = split(local);
    let n = lb.len().max(ob.len());
    for i in 0..n {
        let a = *lb.get(i).unwrap_or(&0);
        let b = *ob.get(i).unwrap_or(&0);
        if a != b { return a > b; }
    }
    match (lp, op) {
        (None, None) => false,
        (None, Some(_)) => true,
        (Some(_), None) => false,
        (Some(a), Some(b)) => {
            let n = a.len().max(b.len());
            for i in 0..n {
                let x = *a.get(i).unwrap_or(&0);
                let y = *b.get(i).unwrap_or(&0);
                if x != y { return x > y; }
            }
            false
        }
    }
}

impl UpdateState {
    pub fn new(proc_dir: PathBuf) -> Self {
        Self {
            proc_dir,
            busy: false,
            err: String::new(),
            update_msg: String::new(),
            latest: String::new(),
            pub_date: String::new(),
            notes: String::new(),
            latest_json: String::new(),
            checked_at: String::new(),
            auto_tried: false,
            auto_check: true,
            interval_min: 60,
            last_check_epoch: 0,
            prefs_loaded: false,
            download_url: String::new(),
            sha256: String::new(),
            size_bytes: 0,
            mandatory: false,
            channel: String::new(),
            source: String::new(),
            updating: false,
            update_stage: String::new(),
            update_progress: 0.0,
            staged_dir: String::new(),
            target_version: String::new(),
            upgrade_prompt: false,
            auto_install_pending: false,
            skip_version: String::new(),
            startup_checked: false,
            startup_pending: false,
            auto_update_kicked: false,
            close_now: false,
            rx_check: None,
            rx_update: None,
            rx_progress: None,
        }
    }

    fn prefs_path(&self) -> PathBuf {
        self.proc_dir.join(PREFS_FILE)
    }

    pub fn load_prefs(&mut self) {
        if self.prefs_loaded { return; }
        self.prefs_loaded = true;
        self.auto_check = true;
        self.interval_min = 60;
        let Ok(text) = std::fs::read_to_string(self.prefs_path()) else { return };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { return };
        if let Some(b) = v.get("auto_check").and_then(|x| x.as_bool()) { self.auto_check = b; }
        if let Some(n) = v.get("interval_min").and_then(|x| x.as_u64()) { self.interval_min = n.clamp(5, 24 * 60) as u32; }
        if let Some(e) = v.get("last_check_epoch").and_then(|x| x.as_i64()) { self.last_check_epoch = e; }
        if let Some(s) = v.get("skip_version").and_then(|x| x.as_str()) { self.skip_version = s.to_string(); }
    }

    pub fn save_prefs(&self) -> Result<(), String> {
        let v = serde_json::json!({
            "auto_check": self.auto_check,
            "interval_min": self.interval_min,
            "last_check_epoch": self.last_check_epoch,
            "skip_version": self.skip_version,
        });
        std::fs::write(self.prefs_path(), serde_json::to_string_pretty(&v).unwrap_or_default())
            .map_err(|e| format!("保存更新偏好失败：{e}"))
    }

    pub fn has_newer(&self) -> bool {
        !self.latest.trim().is_empty() && is_newer(&self.latest, LOCAL_VERSION)
    }

    pub fn is_active(&self) -> bool {
        self.busy || self.updating || self.upgrade_prompt || self.auto_install_pending || self.rx_check.is_some() || self.rx_update.is_some() || self.rx_progress.is_some()
    }

    /// 更新页进入时是否应自动检查（自动检查开 + 距上次检查超过间隔 + 本次打开页面未查过）
    pub fn should_auto_check(&self) -> bool {
        if !self.auto_check || self.auto_tried || self.busy { return false; }
        if self.last_check_epoch <= 0 { return true; }
        now_epoch().saturating_sub(self.last_check_epoch) >= (self.interval_min as i64) * 60
    }

    pub fn spawn_check(&mut self, api: UpdateApi) {
        if self.busy { return; }
        let (tx, rx) = mpsc::channel();
        self.rx_check = Some(rx);
        self.busy = true;
        self.err.clear();
        std::thread::spawn(move || {
            let res = (|| -> Result<ReleaseInfo, String> {
                let c = SnClient::with_token(&api.base, &api.token, api.timeout).map_err(|e| e.to_string())?;
                let v = c.get_client_version(APP_KEY).map_err(|e| e.to_string())?;
                let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                Ok(ReleaseInfo {
                    app_key: s("app_key"),
                    version: s("version"),
                    channel: s("channel"),
                    notes: s("notes"),
                    pub_date: s("pub_date"),
                    latest_json: s("latest_json"),
                    download_url: s("download_url"),
                    sha256: s("sha256"),
                    size_bytes: v.get("size_bytes").and_then(|x| x.as_u64()).unwrap_or(0),
                    mandatory: v.get("mandatory").and_then(|x| x.as_bool()).unwrap_or(false),
                    source: s("source"),
                })
            })();
            let _ = tx.send(res);
        });
    }

    pub fn quick_update(&mut self, api: UpdateApi) {
        self.upgrade_prompt = true;
        if self.updating { return; }
        if self.latest.trim().is_empty() || self.download_url.trim().is_empty() {
            self.spawn_check(api);
            return;
        }
        if !self.staged_dir.trim().is_empty() {
            self.auto_install_pending = true;
        } else {
            self.spawn_update(api);
        }
    }

    pub fn spawn_update(&mut self, api: UpdateApi) {
        if self.updating { return; }
        let url = self.download_url.clone();
        let want_sha = self.sha256.clone();
        let ver = self.latest.clone();
        if url.trim().is_empty() {
            self.err = "服务端未返回更新包下载地址（请先在观星台「客户端更新」上传并发布 findany 版本）".into();
            return;
        }
        let proc_dir = self.proc_dir.clone();
        self.updating = true;
        self.err.clear();
        self.update_msg.clear();
        self.auto_install_pending = false;
        self.update_progress = 0.0;
        self.update_stage = "download".into();
        self.update_msg = format!(
            "正在下载客户端更新包 v{ver}（{}）…",
            if self.size_bytes > 0 { format!("{:.1} MB", self.size_bytes as f64 / 1048576.0) } else { "未知大小".into() }
        );
        let (tx, rx) = mpsc::channel();
        self.rx_update = Some(rx);
        let (ptx, prx) = mpsc::channel();
        self.rx_progress = Some(prx);
        std::thread::spawn(move || {
            let res = download_and_stage(&api, &url, &want_sha, &ver, &proc_dir, |loaded, total, stage| {
                let _ = ptx.send((loaded, total, stage.to_string()));
            });
            let _ = tx.send(res);
        });
    }

    /// 启动独立 PowerShell 更新器：等主进程退出 → 备份 → 覆盖 → 启动新版本；失败回滚。
    pub fn start_installer(&mut self) -> Result<(), String> {
        if self.staged_dir.trim().is_empty() {
            return Err("还没有下载好的更新包，请先点「立即更新」".into());
        }
        #[cfg(not(target_os = "windows"))]
        {
            return Err("客户端自动安装目前只支持 Windows".into());
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            let exe = std::env::current_exe().map_err(|e| format!("获取当前程序路径失败: {e}"))?;
            let install_dir = exe.parent().ok_or("无法获取安装目录")?.to_path_buf();
            let staging = PathBuf::from(&self.staged_dir);
            if !staging.join("findany.exe").exists() {
                return Err("更新暂存目录缺少 findany.exe，请重新检查更新".into());
            }
            let updates_dir = install_dir.join("updates");
            std::fs::create_dir_all(&updates_dir).map_err(|e| format!("创建 updates 目录失败: {e}"))?;
            let script = updates_dir.join("apply-findany-update.ps1");
            let backup = updates_dir.join("backup-last");
            let log = updates_dir.join("apply-findany-update.log");
            std::fs::write(&script, format!("\u{feff}{APPLY_UPDATE_PS1}")).map_err(|e| format!("写更新脚本失败: {e}"))?;
            let mut cmd = std::process::Command::new("powershell.exe");
            cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-File"])
                .arg(&script)
                .arg("-ParentPid").arg(std::process::id().to_string())
                .arg("-Staging").arg(&staging)
                .arg("-InstallDir").arg(&install_dir)
                .arg("-ExePath").arg(&exe)
                .arg("-BackupDir").arg(&backup)
                .arg("-LogFile").arg(&log);
            // 脱离当前 Job Object（KILL_ON_JOB_CLOSE），否则主进程退出会把更新器一起杀掉
            cmd.creation_flags(0x08000000 | 0x01000000);
            cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            cmd.spawn().map_err(|e| format!("启动更新器失败: {e}"))?;
            self.close_now = true;
            Ok(())
        }
    }

    pub fn dismiss_later(&mut self) {
        if !self.mandatory { self.upgrade_prompt = false; }
    }

    pub fn skip_this_version(&mut self) {
        if self.mandatory { return; }
        self.skip_version = self.latest.clone();
        self.upgrade_prompt = false;
        if let Err(e) = self.save_prefs() { self.err = e; }
    }

    /// 每帧全局调用：轮询检查/下载结果；启动后（登录拿到 token）首检一次并对新版本弹窗；下载完自动启动更新器。
    pub fn tick(&mut self, api: Option<UpdateApi>, allow_install: bool) {
        // ---- 检查结果 ----
        if let Some(rx) = &self.rx_check {
            match rx.try_recv() {
                Ok(Ok(info)) => {
                    self.latest = info.version;
                    self.pub_date = info.pub_date;
                    self.notes = info.notes;
                    self.latest_json = info.latest_json;
                    self.download_url = info.download_url;
                    self.sha256 = info.sha256;
                    self.size_bytes = info.size_bytes;
                    self.mandatory = info.mandatory;
                    self.channel = info.channel;
                    self.source = info.source;
                    if self.target_version != self.latest {
                        self.staged_dir.clear();
                        self.update_msg.clear();
                    }
                    self.checked_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
                    self.last_check_epoch = now_epoch();
                    self.load_prefs();
                    let _ = self.save_prefs();
                    self.err.clear();
                    self.busy = false;
                    self.rx_check = None;
                    if self.startup_pending {
                        self.startup_pending = false;
                        let newer = is_newer(&self.latest, LOCAL_VERSION) || (self.mandatory && self.latest.trim() != LOCAL_VERSION.trim());
                        if newer && !self.download_url.trim().is_empty() {
                            let skipped = !self.mandatory && !self.skip_version.trim().is_empty() && self.skip_version.trim() == self.latest.trim();
                            if !skipped { self.upgrade_prompt = true; }
                        }
                    }
                }
                Ok(Err(e)) => {
                    self.err = e;
                    self.busy = false;
                    self.rx_check = None;
                    self.startup_pending = false;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.err = "检查更新线程异常结束".into();
                    self.busy = false;
                    self.rx_check = None;
                }
            }
        }
        // ---- 下载进度 ----
        if let Some(rx) = &self.rx_progress {
            loop {
                match rx.try_recv() {
                    Ok((loaded, total, stage)) => {
                        self.update_stage = stage.clone();
                        if stage == "download" {
                            let (frac, msg) = match total {
                                Some(t) if t > 0 => (
                                    loaded as f32 / t as f32,
                                    format!("正在下载客户端更新包：{:.1} / {:.1} MB（{:.0}%）", loaded as f64 / 1048576.0, t as f64 / 1048576.0, (loaded as f32 / t as f32 * 100.0).min(100.0)),
                                ),
                                _ => (self.update_progress, format!("正在下载客户端更新包：已下载 {:.1} MB", loaded as f64 / 1048576.0)),
                            };
                            self.update_progress = if frac.is_finite() { frac.clamp(0.0, 1.0) } else { self.update_progress };
                            self.update_msg = msg;
                        } else if stage == "verify" {
                            self.update_progress = 1.0;
                            self.update_msg = format!("下载完成（{:.1} MB），正在校验 SHA-256…", loaded as f64 / 1048576.0);
                        } else if stage == "extract" {
                            self.update_stage = "extract".into();
                            self.update_msg = "校验通过，正在解压更新包…".into();
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => { self.rx_progress = None; break; }
                }
            }
        }
        // ---- 下载/校验/解压结果 ----
        if let Some(rx) = &self.rx_update {
            match rx.try_recv() {
                Ok(Ok((stage, ver))) => {
                    self.updating = false;
                    self.staged_dir = stage;
                    self.target_version = ver.clone();
                    self.latest = ver.clone();
                    self.update_progress = 1.0;
                    self.update_stage = "done".into();
                    self.rx_progress = None;
                    self.update_msg = format!("更新包 v{ver} 已下载、校验并解压完成，正在自动安装并重启…");
                    self.auto_install_pending = true;
                    self.err.clear();
                    self.rx_update = None;
                }
                Ok(Err(e)) => {
                    self.updating = false;
                    self.auto_install_pending = false;
                    self.rx_progress = None;
                    self.err = e;
                    self.rx_update = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.updating = false;
                    self.auto_install_pending = false;
                    self.rx_progress = None;
                    self.err = "下载更新包线程异常结束".into();
                    self.rx_update = None;
                }
            }
        }
        // 仅本地验收钩子：FINDANY_AUTOTEST_AUTO_UPGRADE=1 时自动点「立即升级」，走完真实下载/校验/解压/安装链路
        if self.upgrade_prompt && !self.updating && self.staged_dir.is_empty() && !self.auto_update_kicked
            && std::env::var("FINDANY_AUTOTEST_AUTO_UPGRADE").map(|v| v == "1").unwrap_or(false)
        {
            self.auto_update_kicked = true;
            if let Some(a) = api.clone() { self.spawn_update(a); }
        }
        // ---- 下载完成自动安装并重启（运行中则等任务结束再安装）----
        if self.auto_install_pending && !self.updating && !self.staged_dir.trim().is_empty() {
            if allow_install {
                self.auto_install_pending = false;
                self.update_msg = format!("更新包 v{} 已就绪，正在自动安装并重启…", self.latest);
                match self.start_installer() {
                    Ok(()) => { self.err.clear(); }
                    Err(e) => {
                        self.err = format!("自动启动更新器失败：{e}");
                        self.auto_install_pending = false;
                    }
                }
            } else if self.update_msg.contains("正在自动安装") {
                self.update_msg = format!("更新包 v{} 已下载、校验并解压完成，当前任务结束后自动安装并重启…", self.latest);
            }
        }
        // ---- 启动后（有登录态时）首检一次 ----
        if !self.startup_checked && api.is_some() && !self.busy && !self.startup_pending {
            self.startup_checked = true;
            self.load_prefs();
            self.startup_pending = true;
            if let Some(a) = api.clone() { self.spawn_check(a); }
        }
    }
}

fn download_and_stage<F: FnMut(u64, Option<u64>, &str)>(
    api: &UpdateApi,
    url: &str,
    want_sha: &str,
    ver: &str,
    install_dir: &Path,
    mut on_progress: F,
) -> Result<(String, String), String> {
    let c = SnClient::with_token(&api.base, &api.token, Duration::from_secs(600)).map_err(|e: SnError| e.to_string())?;
    let bytes = c
        .download_client_release(url, |loaded, total| on_progress(loaded, total, "download"))
        .map_err(|e| e.to_string())?;
    let downloaded = bytes.len() as u64;
    if !want_sha.trim().is_empty() {
        on_progress(downloaded, None, "verify");
        let got = sha256_hex_bytes(&bytes);
        if !got.eq_ignore_ascii_case(want_sha.trim()) {
            return Err(format!("更新包校验失败：SHA-256 不匹配（期望 {want_sha}，实际 {got}）"));
        }
    }
    on_progress(downloaded, None, "extract");
    let stage = install_dir.join("updates").join(format!("staging-{}", safe_ver(ver)));
    if stage.exists() {
        std::fs::remove_dir_all(&stage).map_err(|e| format!("清理旧暂存目录失败: {e}"))?;
    }
    std::fs::create_dir_all(&stage).map_err(|e| format!("创建暂存目录失败: {e}"))?;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).map_err(|e| format!("更新包不是合法 zip: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("读取更新包条目失败: {e}"))?;
        let Some(rel) = entry.enclosed_name() else { return Err("更新包包含非法路径（zip slip）".into()); };
        let out = stage.join(&rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| format!("创建目录失败: {e}"))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
        }
        let mut f = std::fs::File::create(&out).map_err(|e| format!("创建文件失败: {e}"))?;
        std::io::copy(&mut entry, &mut f).map_err(|e| format!("解压失败: {e}"))?;
    }
    if !stage.join("findany.exe").exists() {
        return Err("更新包解压后根目录缺少 findany.exe（请把程序目录内容直接压缩，不要再套一层文件夹）".into());
    }
    on_progress(downloaded, None, "done");
    Ok((stage.to_string_lossy().to_string(), ver.to_string()))
}

const APPLY_UPDATE_PS1: &str = r#"param([int]$ParentPid,[string]$Staging,[string]$InstallDir,[string]$ExePath,[string]$BackupDir,[string]$LogFile)
$ErrorActionPreference = 'Stop'
function Write-Log([string]$m) { Add-Content -LiteralPath $LogFile -Value ("[" + (Get-Date -Format 'yyyy-MM-dd HH:mm:ss') + "] " + $m) -Encoding UTF8 }
function Start-Client {
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = $ExePath
  $psi.WorkingDirectory = $InstallDir
  $psi.UseShellExecute = $false
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $p = [System.Diagnostics.Process]::Start($psi)
  Write-Log ("started client pid=" + $p.Id)
}
function Copy-WithRetry([string]$Src,[string]$Dst,[string]$Label) {
  for ($i = 1; $i -le 60; $i++) {
    try { Copy-Item -LiteralPath $Src -Destination $Dst -Force -ErrorAction Stop; return }
    catch {
      if ($i -ge 60) { throw }
      if (($i -eq 1) -or (($i % 5) -eq 0)) { Write-Log ("copy locked (" + $Label + "), retry " + $i + " / 60: " + $_.Exception.Message) }
      Start-Sleep -Milliseconds 500
    }
  }
}
Write-Log ("waiting for parent pid " + $ParentPid + " exit")
$deadline = (Get-Date).AddSeconds(90)
while ((Get-Process -Id $ParentPid -ErrorAction SilentlyContinue) -and ((Get-Date) -lt $deadline)) { Start-Sleep -Milliseconds 300 }
Start-Sleep -Milliseconds 1500
try {
  if (Test-Path -LiteralPath $BackupDir) { Remove-Item -LiteralPath $BackupDir -Recurse -Force -ErrorAction SilentlyContinue }
  New-Item -ItemType Directory -Path $BackupDir -Force | Out-Null
  $files = Get-ChildItem -LiteralPath $Staging -Recurse -File
  foreach ($f in $files) {
    $rel = $f.FullName.Substring($Staging.Length).TrimStart('\\')
    $rl = $rel.ToLowerInvariant()
    if ($rl -eq 'findany.toml' -or $rl -eq 'update_prefs.json' -or $rl -like 'logs\\*' -or $rl -like 'out\\*' -or $rl -like 'updates\\*' -or $rl -like 'updates') { Write-Log ("skip protected " + $rel); continue }
    $dst = Join-Path $InstallDir $rel
    if (Test-Path -LiteralPath $dst) {
      $bak = Join-Path $BackupDir $rel
      $bd = Split-Path $bak -Parent
      if (-not (Test-Path -LiteralPath $bd)) { New-Item -ItemType Directory -Path $bd -Force | Out-Null }
      Copy-WithRetry $dst $bak ("backup " + $rel)
    }
    $dd = Split-Path $dst -Parent
    if (-not (Test-Path -LiteralPath $dd)) { New-Item -ItemType Directory -Path $dd -Force | Out-Null }
    Copy-WithRetry $f.FullName $dst ("update " + $rel)
  }
  Write-Log "files updated, starting new version"
  Start-Client
} catch {
  Write-Log ("update failed: " + $_.Exception.Message + "; rolling back")
  try {
    if (Test-Path -LiteralPath $BackupDir) {
      $bakFiles = Get-ChildItem -LiteralPath $BackupDir -Recurse -File
      foreach ($f in $bakFiles) {
        $rel = $f.FullName.Substring($BackupDir.Length).TrimStart('\\')
        $dst = Join-Path $InstallDir $rel
        $dd = Split-Path $dst -Parent
        if (-not (Test-Path -LiteralPath $dd)) { New-Item -ItemType Directory -Path $dd -Force | Out-Null }
        Copy-WithRetry $f.FullName $dst ("rollback " + $rel)
      }
    }
    Write-Log "rollback done, restarting old version"
    Start-Client
  } catch { Write-Log ("rollback failed: " + $_.Exception.Message) }
}
"#;

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn semver_compare_like_shj_client() {
        assert!(!is_newer("2.3.0", "2.3.0"));
        assert!(is_newer("2.4.0", "2.3.0"));
        assert!(!is_newer("2.3.0", "2.4.0"));
        assert!(is_newer("2.3.0", "2.3.0-rc.2"));
        assert!(!is_newer("2.3.0-rc.2", "2.3.0"));
        assert!(is_newer("2.3.0-rc.10", "2.3.0-rc.2"));
        assert!(is_newer("2.4.0-beta.1", "2.3.0"));
        assert!(is_newer("v2.4.0", "2.3.9"));
    }
}
