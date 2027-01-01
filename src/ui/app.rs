//! egui 主界面（1:1 对齐 Python 版 PySide6 布局与流程）：
//! 顶栏 / 左侧配置面板（440px，可收放）/ 右侧统计+结果表 / 底部日志条 / 完成倒计时。
//!
//! v2 约定：
//!   - 唯一配置文件 findany.toml；任何设置变动 500ms 后自动落盘（按钮另有即时反馈）
//!   - 整体字号走 theme::SIZE_*，不再硬编码
//!   - 已移除 SN 关联 / 单文件筛选方案（不需要）

use crate::core::config::SearchConfig;
use crate::core::logfilter::engine::{self as fengine, FilterEvent, FilterSummary};
use crate::core::logfilter::types::LogType;
use crate::core::scanner::ScanItem;
use crate::ui::theme::{self, Palette, BTN_H, ROW_H, SIZE_BODY, SIZE_HEAD, SIZE_SMALL, SIZE_STAT, SIZE_TITLE};
use eframe::egui;
use egui::{Color32, Rangef, RichText};
use serde_json::{Map, Value};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PANEL_W: f32 = 440.0;
const PANEL_W_FOLDED: f32 = 76.0;
const FLASH_MS: u64 = 1200;

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkMode {
    Scan,
    /// **日志解析**：扫目录 → 判型 + 字段提取 → 表格 / Excel / 审计 CSV。
    /// **只解析，不联网、不回传**（回传参数在这一档完全不显示）。
    Parse,
    /// **数据回传**：扫目录 → 解析 .log → 逐台调第三方 CLI 回传（老「日志筛选 / 回传」的回传半边）。
    /// 这一档必然回传，所以不再有「启用数据回传」开关。
    Upload,
    /// **独立模式**：历史结果重传 —— 选目录、递归解析 filter_result.xlsx、逐文件回传。
    /// 不跑文件遍历/字段提取（数据来自历史产物），所以单独成一档，不与扫描/解析混在一起。
    Retry,
    /// **独立模式**：SHJ 在线查询 —— 给 SN 清单，直接向观星台要测试结果（不扫目录、不读日志）。
    /// 与「解析/回传/重传」共用同一张表与同一套导出（不另起界面），数据来源换成平台 HTTP 接口。
    SnQuery,
}

impl WorkMode {
    /// 对应的 `cfg.work_mode` 字符串
    fn key(self) -> &'static str {
        match self {
            WorkMode::Scan => "scan",
            WorkMode::Parse => "parse",
            WorkMode::Upload => "upload",
            WorkMode::Retry => "retry",
            WorkMode::SnQuery => "snquery",
        }
    }
    fn from_key(s: &str) -> Self {
        match s {
            "scan" => WorkMode::Scan,
            "upload" => WorkMode::Upload,
            "retry" => WorkMode::Retry,
            "snquery" => WorkMode::SnQuery,
            // 老档 `filter`（解析+回传合一）：autoconfig 加载时已按「是否开了回传」迁移成
            // parse / upload；这里兜底走解析档（安全：不会因为读错档位就静默回传）
            "parse" | "filter" => WorkMode::Parse,
            _ => WorkMode::Parse,
        }
    }
    /// 顶栏下拉的显示名
    fn label(self) -> &'static str {
        match self {
            WorkMode::Scan => "通用扫描（包含 / 不包含）",
            WorkMode::Parse => "日志解析（etest 系）",
            WorkMode::Upload => "数据回传（解析日志后逐台回传）",
            WorkMode::Retry => "历史结果重传（解析 filter_result.xlsx）",
            WorkMode::SnQuery => "SN 在线查询（SHJ 观星台测试结果）",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SaveState {
    Idle,
    Saved,
    Failed,
}

/// 模式数组下标（顺序与 `autoconfig::MODE_KEYS` 一致：scan / parse / upload / retry / snquery）
fn mode_idx(m: WorkMode) -> usize {
    match m {
        WorkMode::Scan => 0,
        WorkMode::Parse => 1,
        WorkMode::Upload => 2,
        WorkMode::Retry => 3,
        WorkMode::SnQuery => 4,
    }
}

/// 一个模式自己的**结果数据**（切模式时整份换过去）：
/// 表格行、行索引、缓存池、汇总、抬底状态 —— 都按模式独立，两个模式的结果不混在一张表里。
#[derive(Default)]
struct ModeData {
    items: Vec<Map<String, Value>>,
    index: std::collections::HashMap<String, usize>,
    pool: Option<std::sync::Arc<crate::core::lru_pool::RowPool<Map<String, Value>>>>,
    summary: FilterSummary,
    /// SN 在线查询的结论（只有 snquery 模式用；按模式独立保存，切回来还能看到上次的统计）
    sn_out: Option<crate::core::snquery::SnOutcome>,
    last_row_count: usize,
    rows_changed: bool,
    ui_truncated_note: bool,
    scan_out_dir: String,
}

enum Running {
    Idle,
    /// **两个模式共用同一个运行态**（通用扫描 / 日志筛选回传是同一条管道，
    /// 差异只在 `cfg.work_mode` 决定的 process_one 策略）。
    /// 之前分成 Scan/Filter 两个变体，导致事件类型、表格数据、池、统计全都要写两套。
    Filter {
        /// 实时计数 + 取消都在句柄里（不受分批节流影响）
        handle: Arc<fengine::FilterHandle>,
        rx: Receiver<FilterEvent>,
        t0: Instant,
        up_index: usize,
        up_total: usize,
        up_pct: f64,
        sn: String,
        status: String,
    },
    /// **SHJ 在线查询**（独立执行体）：不遍历目录、不解析日志，逐台调平台接口。
    SnQuery {
        handle: Arc<crate::core::snquery::SnHandle>,
        rx: Receiver<crate::core::snquery::SnEvent>,
        t0: Instant,
    },
}

/// 待主上裁决的「续跑询问」：点开始时读到上次未完成的任务节点，先问「继续上次 / 从头开始」。
struct ResumePrompt {
    /// 上次留下的进度节点（`<out_dir>/_resume.json`）
    node: crate::core::logfilter::resume::ResumeNode,
    /// 已经准备好的配置（选「继续」就直接拿它启动，不再重新组装）
    rcfg: fengine::FilterRunCfg,
    /// 本次要跑的模式是扫描吗（决定按钮文案）
    scan_mode: bool,
}

/// SHJ 登录态：「配置」界面登录一次拿到 token，在线检索与回传共用（不再每轮重新登录）。
#[derive(Clone)]
struct ShjSession {
    base_url: String,
    username: String,
    token: String,
    account_type: String,
    login_path: String,
    at: Instant,
}

/// 顶层页面：主界面（搜索）/ 统一登录 / 项目配置（整页）
#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Main,
    Login,
    Config,
}

/// 配置页要渲染的部分：模式专属（扫描目标 + 该模式配置）/ 通用（自动运行 / 运行参数 / 输出）
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsPart {
    Mode,
    Common,
}

impl ShjSession {
    /// 当前配置（服务端 + 账号）与登录态是否匹配：改了口令不影响会话，改了地址/账号就得重登
    fn matches(&self, cfg: &SearchConfig) -> bool {
        self.base_url.trim_end_matches('/') == cfg.shj_base_url.trim().trim_end_matches('/')
            && self.username == cfg.shj_username.trim()
    }
}

pub struct FindanyApp {
    cfg: SearchConfig,
    /// 五个模式各自的模版（顺序 scan / parse / upload / retry / snquery）：左侧栏的数据（含扫描目标目录）
    /// 按模式独立，切模式互不覆盖。`cfg` 永远是「当前模式」那一份，切模式时与对应槽互换。
    cfg_modes: [SearchConfig; 5],
    /// 五个模式各自的结果数据（表格 / 汇总 / 缓存池）：切模式时整份换，互不串用
    mode_data: [ModeData; 5],
    /// 上次落盘时的配置快照（用于顶栏「有改动，点保存配置」提示）
    snapshot: SearchConfig,
    mode: WorkMode,
    dark: bool,
    panel_open: bool,
    running: Running,
    /// 待主上裁决的续跑询问（点开始时发现上次没跑完时挂起）
    resume_prompt: Option<ResumePrompt>,
    /// 表格行数据 —— **两个模式共用这一份**（通用扫描与日志筛选回传是同一条管道，
    /// 行结构也统一为 Map）。之前这里还有一份 `items: Vec<ScanItem>` 是扫描专用的，
    /// 正是"两套分离"的残留。
    filter_items: Vec<Map<String, Value>>,
    /// UI 端行缓存池：worker 推过来的行超过 cache_capacity_rows 时，把最旧的移到这里
    /// （表格底部「加载更多」可从池里拉回）。
    row_pool: Option<std::sync::Arc<crate::core::lru_pool::RowPool<Map<String, Value>>>>,
    /// 行索引（rel_path -> filter_items 下标）：upsert 从 O(N) 线性扫描降到 O(1)。
    /// **淘汰 / 头部插入后下标会整体偏移** ── 那些位置必须调 rebuild_filter_index()。
    filter_index: std::collections::HashMap<String, usize>,
    /// 两个模式共用的汇总（统一管道产出；扫描模式的命中/未命中也在 FilterSummary 里）
    summary: FilterSummary,
    /// SN 在线查询的结论（只有 snquery 模式用；切模式时整份跟着 ModeData 走）
    sn_out: Option<crate::core::snquery::SnOutcome>,
    logs: Vec<(String, String, String)>,
    log_open: bool,
    countdown: Option<u32>,
    last_tick: Option<Instant>,
    auto_mode: bool,
    auto_close_window: bool,
    need_repaint: bool,
    save_state: SaveState,
    save_flash_at: Option<Instant>,
    /// 本帧事件未消费完（数据量大时正常出现）
    events_backlogged: bool,
    /// 日志去抖状态：(消息前缀, 最后时间, 累计条数)
    log_last: Option<(String, Instant, usize)>,
    /// 操作反馈（任何操作都必须有反馈：文字 + 级别）
    status: (String, &'static str),
    /// 「启动中」：点击开始后到首批结果到达之间的过渡态（按钮立刻变，不等 worker）
    starting: bool,
    /// 结果表抬底跟随最新一行（运行中开启，滚动条被用户拖动后关闭）
    follow_tail: bool,
    /// 上一帧的行数（用于判断"本帧有新内容"→ 抬底）
    last_row_count: usize,
    /// 本帧是否有新行
    rows_changed: bool,
    /// 上一次配置变更检测时间（dirty 检测本身要序列化配置，别每帧都做）
    last_dirty_check: Option<Instant>,
    /// 配置与已落盘内容是否不一致（顶栏提示用；节流每 250ms 更新一次）
    dirty_now: bool,
    /// 扫描目标识别结果缓存：(被检测的路径, 结果)。检测走后台线程，UI 线程只读它
    root_kind: std::sync::Arc<std::sync::Mutex<(String, PathKind)>>,
    /// 待落盘的界面日志（攒一批交给写线程：每行都开关文件会把 UI 线程拖卡）
    log_pending: Vec<(String, String)>,
    log_flush_at: Option<Instant>,
    /// 表格截断提示只出一次
    ui_truncated_note: bool,
    /// 日志写线程的队列（UI 线程只 send，不碰文件）
    log_tx: std::sync::mpsc::Sender<Vec<(String, String)>>,
    /// 后台任务（导出 / 打开目录）结果：(给人看的消息, 产物目录)。UI 线程只 try_recv
    job_rx: Option<Receiver<(String, String)>>,
    /// 后台任务开始时间（用于超时兜底：网络盘上 exists/create_dir_all 可能阻塞几十秒）
    job_started: Option<Instant>,
    scan_out_dir: String,
    font_note: String,
    proc_dir: std::path::PathBuf,
    /// SHJ 登录态（配置界面登录一次，在线检索与回传共用）
    shj_session: Option<ShjSession>,
    /// 登录中（后台线程结果）
    login_rx: Option<Receiver<std::result::Result<ShjSession, String>>>,
    /// 顶层页面：主界面 / 统一登录 / 项目配置
    view: View,
    /// 配置页左侧选中的项（0..5 = 模式；5 = 运行参数/自动运行）
    cfg_sel: usize,
    /// 启动自动登录只尝试一次（避免登录失败后每帧重试）
    auto_login_tried: bool,
    /// 自动开跑只触发一次（--gui / auto_start；需等 SHJ 自动登录完成后再开跑）
    auto_started: bool,
    /// CLI `--type` 指定的回传类型（非 auto 时锁定，界面不再把它重置为「自动识别（全部类型）」）
    forced_upload_type: Option<String>,
    /// SHJ 观星台客户端自动更新状态（与 shj-client 同方案）
    update: crate::core::selfupdate::UpdateState,
}

impl FindanyApp {
    pub fn new(cfg: SearchConfig, proc_dir: std::path::PathBuf, font_note: String, auto_mode: bool) -> Self {
        let start_mode = WorkMode::from_key(&cfg.work_mode);
        let forced_upload_type = {
            let non_auto: Vec<String> = cfg.types.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && s != "auto").collect();
            if non_auto.len() == 1 { Some(non_auto[0].clone()) } else { None }
        };
        // 没显式装载模版时，五个模式先都拿到这一份（之后各自独立演化）
        let cfg_modes = [cfg.clone(), cfg.clone(), cfg.clone(), cfg.clone(), cfg.clone()];
        let mut logs = Vec::new();
        logs.push((
            chrono::Local::now().format("%H:%M:%S").to_string(),
            "info".to_string(),
            format!("配置文件：{}", crate::core::logfilter::autoconfig::config_path().display()),
        ));
        let app = Self {
            snapshot: cfg.clone(),
            cfg,
            cfg_modes,
            mode_data: Default::default(),
            mode: start_mode,
            dark: true,
            panel_open: true,
            running: Running::Idle,
            resume_prompt: None,
            filter_items: Vec::new(),
            row_pool: None,
            filter_index: std::collections::HashMap::new(),
            summary: FilterSummary::default(),
            sn_out: None,
            logs,
            log_open: false,
            countdown: None,
            last_tick: None,
            auto_mode,
            auto_close_window: false,
            need_repaint: false,
            save_state: SaveState::Idle,
            save_flash_at: None,
            events_backlogged: false,
            log_last: None,
            status: ("就绪：选好目录后点「开始扫描」".to_string(), "info"),
            starting: false,
            follow_tail: true,
            last_row_count: 0,
            rows_changed: false,
            last_dirty_check: None,
            dirty_now: false,
            root_kind: std::sync::Arc::new(std::sync::Mutex::new((String::new(), PathKind::Missing))),
            ui_truncated_note: false,
            log_pending: Vec::new(),
            log_flush_at: None,
            log_tx: make_log_writer(),
            job_rx: None,
            job_started: None,
            scan_out_dir: String::new(),
            font_note,
            update: crate::core::selfupdate::UpdateState::new(proc_dir.clone()),
            proc_dir,
            shj_session: None,
            login_rx: None,
            view: View::Main,
            cfg_sel: 0,
            auto_login_tried: false,
            auto_started: false,
            forced_upload_type,
        };
        app
    }

    fn palette(&self) -> Palette {
        if self.dark { theme::dark() } else { theme::light() }
    }

    /// 统一反馈入口：状态条 + 日志，一次调用两处都有（不允许"点了没反应"）
    fn feedback(&mut self, lvl: &'static str, msg: impl Into<String>) {
        let msg = msg.into();
        self.status = (msg.clone(), lvl);
        self.push_log(lvl, &msg);
    }

    fn push_log(&mut self, lvl: &str, msg: &str) {
        // 日志去抖：数据量大时同一类消息（"跳过 xxx"）会刷出上万条，界面日志区与日志文件都受不了。
        // 同前缀消息 3 秒内的重复只累加计数，最后一行改成"…（同类 N 条）"。
        const LOG_BUDGET: usize = 600;
        let key: String = msg.chars().take(24).collect();
        let now = Instant::now();
        if let Some((last_key, at, n)) = self.log_last.as_mut() {
            if *last_key == key && at.elapsed() < Duration::from_secs(3) {
                *n += 1;
                *at = now;
                let dup = *n;
                if let Some(last) = self.logs.last_mut() {
                    last.2 = format!("{msg}　（同类 {dup} 条）");
                }
                self.log_pending.push((lvl.to_string(), msg.to_string()));
                return;
            }
        }
        self.log_last = Some((key, now, 1));
        let t = chrono::Local::now().format("%H:%M:%S").to_string();
        self.logs.push((t, lvl.to_string(), msg.to_string()));
        if self.logs.len() > LOG_BUDGET {
            // 一次砍掉四分之一：摊还 O(1)，避免每帧都 drain
            let cut = LOG_BUDGET / 4;
            self.logs.drain(0..cut);
        }
        // 文件落盘走批量缓冲（见 flush_logs）：每条都 open/append/close 会把 UI 线程拖卡
        self.log_pending.push((lvl.to_string(), msg.to_string()));
        if self.log_pending.len() >= 64 {
            self.flush_logs();
        }
    }

    /// 把缓冲的日志交给写线程（最多每 250ms 一次；超过 69 条立刻投，别让日志迟到）。
    /// UI 线程只做 send，不碰文件。
    fn flush_logs(&mut self) {
        if self.log_pending.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.log_pending);
        let _ = self.log_tx.send(batch);
        self.log_flush_at = Some(Instant::now());
    }

    /// 有任务在跑（含「已点击、worker 尚未出首批」的过渡态）
    fn running(&self) -> bool {
        !matches!(self.running, Running::Idle) || self.starting
    }

    /// 真正在跑（过渡态不算）——用于判断按钮该显示"启动中"还是"停止"
    fn busy(&self) -> bool {
        !matches!(self.running, Running::Idle)
    }

    /// 已请求停止（句柄取消标志已置位）——按钮切"正在停止…"，避免"点了没反应"
    fn cancelling(&self) -> bool {
        match &self.running {
            Running::Filter { handle, .. } => handle.cancel.load(Ordering::Relaxed),
            Running::SnQuery { handle, .. } => handle.cancel.load(Ordering::Relaxed),
            Running::Idle => false,
        }
    }

    // ---------- 配置：单一文件 findany.toml ----------

    fn cfg_dirty(&self) -> bool {
        serde_json::to_value(&self.cfg).ok() != serde_json::to_value(&self.snapshot).ok()
    }


    /// 载入五个模式的模版（启动时由 main 传进来；不调用则五份都等于当前 cfg）
    pub fn set_mode_cfgs(&mut self, modes: [SearchConfig; 5]) {
        self.cfg_modes = modes;
        // 当前模式这一份以 self.cfg 为准：顶层 [filter]/[upload]/[run] 就是它的镜像
        let i = mode_idx(self.mode);
        self.cfg_modes[i] = self.cfg.clone();
        // [shj] 全局：启动时把顶层 [shj] 的登录配置铺到所有模式槽
        for slot in self.cfg_modes.iter_mut() {
            slot.shj_base_url = self.cfg.shj_base_url.clone();
            slot.shj_username = self.cfg.shj_username.clone();
            slot.shj_password = self.cfg.shj_password.clone();
            slot.shj_auth_mode = self.cfg.shj_auth_mode.clone();
            slot.remember_password = self.cfg.remember_password;
        }
    }

    /// 把当前 cfg 存回它对应的模式槽（切模式 / 保存配置前都要做）
    fn store_mode_cfg(&mut self) {
        let i = mode_idx(self.mode);
        self.cfg_modes[i] = self.cfg.clone();
    }

    /// 切模式：当前这份先存回旧槽，再载入新槽 —— 左侧栏数据（含扫描目标目录）各模式独立
    fn switch_mode(&mut self, m: WorkMode) {
        if self.mode == m {
            return;
        }
        // 运行中不许切：worker 的结果是按「当前模式」写进表格的，切了会把两轮数据混在一张表里
        if self.running() || self.starting {
            self.feedback("warn", "正在运行：先「停止」再切模式（免得两个模式的结果混在一张表里）");
            return;
        }
        self.store_mode_cfg();
        // 结果数据也按模式独立：当前这份整份存回本模式槽，再取出目标模式那份
        let cur = mode_idx(self.mode);
        let dst = mode_idx(m);
        self.mode_data[cur] = self.take_mode_data();
        self.mode = m;
        self.cfg = self.cfg_modes[dst].clone();
        self.cfg.work_mode = m.key().into();
        // [shj] 是**全局**登录配置（服务端 / 账号 / 口令 / 认证方式 / 记住密码），
        // 不属于任何模式：切模式必须沿用当前登录态，否则会被当成「没登录」要求重登。
        let shj_prev = (
            self.cfg_modes[cur].shj_base_url.clone(),
            self.cfg_modes[cur].shj_username.clone(),
            self.cfg_modes[cur].shj_password.clone(),
            self.cfg_modes[cur].shj_auth_mode.clone(),
            self.cfg_modes[cur].remember_password,
        );
        self.cfg.shj_base_url = shj_prev.0.clone();
        self.cfg.shj_username = shj_prev.1.clone();
        self.cfg.shj_password = shj_prev.2.clone();
        self.cfg.shj_auth_mode = shj_prev.3.clone();
        self.cfg.remember_password = shj_prev.4;
        // 把全局 SHJ 配置写回目标模式槽，保存时 [shj] 与各模式镜像一致
        self.store_mode_cfg();
        // 各档语义在这里钉死：解析档永不回传；回传档必然回传（不再给「启用回传」开关）
        match m {
            WorkMode::Parse => self.cfg.enabled = false,
            WorkMode::Upload => self.cfg.enabled = true,
            _ => {}
        }
        self.restore_mode_data(dst);
        // 换模式不是配置改动：快照跟着走，别让顶栏一直提示「有改动」
        self.snapshot = self.cfg.clone();
        self.dirty_now = false;
        // 挂着的续跑询问是上一个模式的，不能带到新模式来
        self.resume_prompt = None;
    }

    /// 走「日志管道」的档（解析 / 回传 / 重传）：共用同一张表、同一套产物写出
    fn is_log_mode(&self) -> bool {
        matches!(self.mode, WorkMode::Parse | WorkMode::Upload | WorkMode::Retry)
    }

    /// 这一档会不会真回传（数据回传 / 历史结果重传）
    fn upload_on(&self) -> bool {
        matches!(self.mode, WorkMode::Upload | WorkMode::Retry)
    }

    /// 把当前结果数据整份取出（切模式用）
    fn take_mode_data(&mut self) -> ModeData {
        ModeData {
            items: std::mem::take(&mut self.filter_items),
            index: std::mem::take(&mut self.filter_index),
            pool: self.row_pool.take(),
            summary: std::mem::take(&mut self.summary),
            sn_out: self.sn_out.take(),
            last_row_count: std::mem::replace(&mut self.last_row_count, 0),
            rows_changed: std::mem::replace(&mut self.rows_changed, false),
            ui_truncated_note: std::mem::replace(&mut self.ui_truncated_note, false),
            scan_out_dir: std::mem::take(&mut self.scan_out_dir),
        }
    }

    /// 把某模式的结果数据整份装回当前字段
    fn restore_mode_data(&mut self, i: usize) {
        let d = std::mem::take(&mut self.mode_data[i]);
        self.filter_items = d.items;
        self.filter_index = d.index;
        self.row_pool = d.pool;
        self.summary = d.summary;
        self.sn_out = d.sn_out;
        self.last_row_count = d.last_row_count;
        self.rows_changed = d.rows_changed;
        self.ui_truncated_note = d.ui_truncated_note;
        self.scan_out_dir = d.scan_out_dir;
    }

    /// 写回 findany.toml（**只有用户点「保存配置」会走到这里** —— 不再有自动保存）
    fn save_now(&mut self) -> bool {
        let path = crate::core::logfilter::autoconfig::config_path();
        self.store_mode_cfg();
        self.apply_common_to_all_modes();
        // 未勾「保存密码」：口令不落盘（内存里保留，本次登录态照用）
        let mut saved_cfg = self.cfg.clone();
        let mut modes = self.cfg_modes.clone();
        if !self.cfg.remember_password {
            saved_cfg.shj_password.clear();
            for m in modes.iter_mut() {
                m.shj_password.clear();
            }
        }
        match crate::core::logfilter::autoconfig::save_config_all(&path, &saved_cfg, &modes) {
            Ok(p) => {
                self.snapshot = self.cfg.clone();
                self.dirty_now = false;
                self.push_log("ok", &format!("配置已保存：{p}"));
                true
            }
            Err(e) => {
                self.push_log("err", &format!("配置保存失败：{e}"));
                false
            }
        }
    }

    fn mark_saved(&mut self, ok: bool) {
        self.save_state = if ok { SaveState::Saved } else { SaveState::Failed };
        self.save_flash_at = Some(Instant::now());
    }

    /// 通用配置对所有模式生效：保存时把共用项刷到其余模式，
    /// 免得「通用配置」里改的值只落在最后切过的那个模式上
    fn apply_common_to_all_modes(&mut self) {
        let c = self.cfg.clone();
        for slot in self.cfg_modes.iter_mut() {
            slot.auto_start = c.auto_start;
            slot.countdown_sec = c.countdown_sec;
            slot.auto_close = c.auto_close;
            slot.threads = c.threads;
            slot.encoding = c.encoding.clone();
            slot.max_file_mb = c.max_file_mb;
            slot.ui_refresh_ms = c.ui_refresh_ms;
            slot.recursive = c.recursive;
            slot.copy_files = c.copy_files;
            slot.record_miss = c.record_miss;
            slot.throttle_ms = c.throttle_ms;
            slot.max_files = c.max_files;
            slot.cache_capacity_rows = c.cache_capacity_rows;
            slot.mem_limit_mb = c.mem_limit_mb;
            slot.batch_dirs = c.batch_dirs;
            slot.batch_name_filter = c.batch_name_filter.clone();
            slot.process_priority = c.process_priority.clone();
            slot.out_dir = c.out_dir.clone();
            // [shj] 全局：登录配置不属于任何模式，保存时同步到所有槽（切模式不丢登录）
            slot.shj_base_url = c.shj_base_url.clone();
            slot.shj_username = c.shj_username.clone();
            slot.shj_password = c.shj_password.clone();
            slot.shj_auth_mode = c.shj_auth_mode.clone();
            slot.remember_password = c.remember_password;
        }
    }

    /// 只做两件事：手动保存按钮的状态闪回 + 「配置是不是和文件不一致」的检测。
/// **不做自动落盘**：配置只在用户点「保存配置」时写回 findany.toml（用户明确要求）。
    fn tick_save(&mut self, ctx: &egui::Context) {
        // 手动保存按钮的反馈还原（1.2s）
        if let Some(t) = self.save_flash_at {
            if t.elapsed() >= Duration::from_millis(FLASH_MS) {
                self.save_state = SaveState::Idle;
                self.save_flash_at = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        }
        // 脏检测要序列化整份配置，别每帧做：250ms 一次足够（顶栏那个「有改动待保存」提示用）
        let due_check = match self.last_dirty_check {
            Some(t) => t.elapsed() >= Duration::from_millis(250),
            None => true,
        };
        if !due_check {
            ctx.request_repaint_after(Duration::from_millis(200));
            return;
        }
        self.last_dirty_check = Some(Instant::now());
        self.dirty_now = self.cfg_dirty();
        // 日志批量落盘：最多 250ms 一次（启动/收尾时也要保证最终都写下去）
        let flush_due = match self.log_flush_at {
            Some(t) => t.elapsed() >= Duration::from_millis(250),
            None => true,
        };
        if flush_due && !self.log_pending.is_empty() {
            self.flush_logs();
        } else if !self.log_pending.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        if self.dirty_now {
            // 有改动就别让界面睡太久：顶栏提示要实时跟着变
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    // ---------- 启动 / 停止 ----------

    fn start_scan(&mut self) {
        if self.running() || self.starting {
            self.feedback("warn", "已在运行中，忽略重复点击");
            return;
        }
        self.cfg.resolve_out_dir(&self.proc_dir);
        // 校验失败也要有反馈：状态条 + 日志写明原因（原来是"没反应"）
        let errs = self.cfg.validate();
        if !errs.is_empty() {
            let joined = errs.join("；");
            self.feedback("err", format!("无法开始扫描：{joined}"));
            for e in errs {
                self.push_log("err", &e);
            }
            return;
        }
        // 不在这里回写 toml：那会让「自动开跑」的机器每次启动都重建一遍配置文件。
        // 配置落盘只由用户点「保存配置」负责。
        let app_dir = self.proc_dir.to_string_lossy().to_string();
        // **和筛选走同一条管道**：同一个 spawn、同一套事件、同一个表格与按钮。
        // 唯一差异是 mode="scan" —— 管道里的 process_one 据此走「按关键字匹配」策略。
        let mut rcfg = crate::core::auto_run::filter_cfg_from_cfg(&self.cfg, &app_dir);
        rcfg.mode = "scan".into();
        // 起跑入口两个模式共用：先查有没有上次没跑完的任务（有就先问主上）
        self.begin_run_with_resume(rcfg, true);
    }

    /// **起跑前的共同入口**（扫描 / 筛选都用）：先读「上一次的任务节点」。
    ///
    /// 有未完成的节点 → 不直接开跑，挂起询问（`resume_prompt`），等主上选「继续上次 / 从头开始」。
    /// 节点由 engine 在跑的过程中每批刷新（`<out_dir>/_resume.json`），跑完自动清除。
    fn begin_run_with_resume(&mut self, mut rcfg: fengine::FilterRunCfg, scan_mode: bool) {
        let fp = crate::core::logfilter::resume::task_fingerprint(&rcfg);
        rcfg.progress_path = crate::core::logfilter::resume::progress_path(&rcfg.out_dir, &fp);
        match crate::core::logfilter::resume::load_node(&rcfg.out_dir, &rcfg.mode) {
            Some(node) => {
                self.feedback(
                    "warn",
                    format!(
                        "发现上次未完成的任务（{}，已处理 {}/{}）。请选择「继续上次」或「从头开始」",
                        crate::core::logfilter::resume::mode_label(&node.mode),
                        node.done,
                        node.total
                    ),
                );
                self.resume_prompt = Some(ResumePrompt { node, rcfg, scan_mode });
            }
            None => self.launch_run(rcfg, scan_mode, None),
        }
    }

    /// 真正启动 worker。`resume` 有值时：把上次的行载回表格 + 跳过已处理文件（断点续扫）。
    fn launch_run(
        &mut self,
        rcfg: fengine::FilterRunCfg,
        scan_mode: bool,
        resume: Option<&crate::core::logfilter::resume::ResumeNode>,
    ) {
        let root_dir = rcfg.root_dir.clone();
        // 有界通道（背压）：worker 结果堆在通道里的量封顶，满了 worker 停下等 UI。
        let (tx, rx) = std::sync::mpsc::sync_channel(CHANNEL_BOUND);
        // **按模式分派执行体**：retry 走「历史结果重传」（不遍历文件、数据来自历史 xlsx），
        // 其余两个模式走统一管道（差异只在 process_one 策略）。
        let handle = if rcfg.mode == "retry" {
            crate::core::logfilter::retry::spawn_retry(
                root_dir.clone(),
                rcfg.out_dir.clone(),
                if rcfg.profiles.is_empty() {
                    vec![rcfg.profile.clone()]
                } else {
                    rcfg.profiles.clone()
                },
                rcfg.dry_run,
                tx,
            )
        } else {
            fengine::spawn_filter(rcfg, tx)
        };
        self.reset_for_new_run();
        if let Some(node) = resume {
            // 把上次已落盘的行载回表格（主上要求：续跑时要看到全量，不是只看新增）。
            // 行数据在节点指向的 JSONL 里（节点本身只有指针，避免 json 膨胀到几十 MB）。
            if !node.data_file.is_empty() {
                if let Some(p) = crate::core::logfilter::resume::load_rows(&node.data_file) {
                    self.filter_items = p.rows.clone();
                    self.rebuild_filter_index();
                }
            }
        }
        if scan_mode {
            self.scan_out_dir.clear();
            self.feedback(
                "info",
                if resume.is_some() {
                    format!("继续上次扫描：{}（已跳过已处理的文件）", root_dir)
                } else {
                    format!("正在启动扫描：{root_dir}…（后台统计文件，稍候）")
                },
            );
        } else {
            let head = if resume.is_some() {
                format!("继续上次筛选：{root_dir}（已跳过已处理的文件）")
            } else {
                format!(
                    "正在启动筛选：{}  类型「{}」  回传{}{}",
                    root_dir,
                    self.cfg.log_type,
                    if self.cfg.enabled { "开" } else { "关" },
                    if self.cfg.enabled && self.cfg.dry_run { "（dry-run）" } else { "" }
                )
            };
            self.feedback("info", head);
        }
        self.running = Running::Filter {
            handle,
            rx,
            t0: Instant::now(),
            up_index: 0,
            up_total: 0,
            up_pct: 0.0,
            sn: String::new(),
            status: String::new(),
        };
    }

    /// **一轮起跑前的共同准备**：通用扫描与日志筛选回传都调这里。
    ///
    /// 之所以抽出来：两个模式此前各写一份「清表 + 建池」，结果分叉了 ——
    /// 筛选侧接了 cache_capacity_rows、扫描侧还在用固定 5 万行上限，内存策略根本不是一套。
    /// 现在两边都走这一处：清表 + **两个池都按本轮缓存行数重建**，天然一致。
    ///
    /// 注意用新的空容器**替换**而不是 `clear()`：clear() 只清元素、保留容量，
    /// 上一轮撑到几万行时那份堆会一直挂着不还给分配器（「跑完内存降不回去」的原因之一）。
    fn reset_for_new_run(&mut self) {
        let cap = self.cfg.cache_capacity_rows.max(0) as usize;
        self.starting = true;
        self.filter_items = Vec::new();
        self.filter_index = std::collections::HashMap::new();
        self.row_pool = Some(std::sync::Arc::new(crate::core::lru_pool::RowPool::new(cap)));
        self.follow_tail = true;
    }

    /// 启动「历史结果重传」（**独立模式**）：选目录 → 递归解析 `filter_result.xlsx` → 逐文件回传。
    /// 进度节点与扫描/筛选同一套（`<out_dir>/_resume.json` 记 `done_files`），中断后可续。
    fn start_retry(&mut self) {
        if self.running() || self.starting {
            self.feedback("warn", "已在运行中，忽略重复点击");
            return;
        }
        self.cfg.resolve_out_dir(&self.proc_dir);
        let errs = self.cfg.validate();
        if !errs.is_empty() {
            let joined = errs.join("；");
            self.feedback("err", format!("无法开始重传：{joined}"));
            for e in errs {
                self.push_log("err", &e);
            }
            return;
        }
        if self.cfg.upload_target_list().iter().any(|t| t == "shj") && self.shj_token().is_none() {
            self.open_config();
            self.feedback("warn", "回传目标是 SHJ服务器：请先在「配置」里登录 SHJ（登录一次，检索与回传共用）");
            self.push_log("warn", "未登录 SHJ：已打开配置窗口，登录后再开始重传");
            return;
        }
        // 重传的「根」就用上面「扫描目标」里的路径（不再另弹选目录框）：递归找里面的 filter_result.xlsx
        let app_dir = self.proc_dir.to_string_lossy().to_string();
        let mut rcfg = crate::core::auto_run::filter_cfg_from_cfg(&self.cfg, &app_dir);
        rcfg.mode = "retry".into();
        // SHJ 目标用「配置」里的登录态（不再每轮用账号口令登录）
        if let Some(t) = self.shj_token() {
            for p in rcfg.profiles.iter_mut() {
                if p.target_key == "shj" {
                    p.secret_key = t.clone();
                }
            }
            if rcfg.profile.target_key == "shj" {
                rcfg.profile.secret_key = t;
            }
        }
        // 重传是真调 SHJ 上传程序的：找不到就别开跑（否则每个文件都「程序不存在」，白等一轮还全红）
        if !rcfg.dry_run && !std::path::Path::new(&rcfg.profile.cli_path).is_file() {
            let got = if rcfg.profile.cli_path.is_empty() {
                "(空)".to_string()
            } else {
                rcfg.profile.cli_path.clone()
            };
            self.feedback(
                "err",
                format!(
                    "找不到回传程序（{got}）：视源目标放 intunehelper_cli.exe、SHJ 目标放 shj-oa3-upload.exe 到程序目录；留空时按程序目录 {} 找",
                    self.proc_dir.display()
                ),
            );
            return;
        }
        // 与其他两个模式**同一个起跑入口**：先读上次的进度节点决定要不要问
        self.push_log(
            "info",
            &format!(
                "重传回传 CLI：{}  类型：{}  SecretKey：{}  {}",
                rcfg.profile.cli_path,
                rcfg.upload_types.join(","),
                if self.cfg.intune_secret_key.trim().is_empty() && self.cfg.shj_secret_key.trim().is_empty() { "空" } else { "已填" },
                if rcfg.dry_run { "dry-run（不真调 CLI）" } else { "正式回传" }
            ),
        );
        self.begin_run_with_resume(rcfg, false);
    }

    /// 启动「日志管道」：`upload=false` = 日志解析（只解析出表/出 Excel）；
    /// `upload=true` = 数据回传（解析 .log 后逐台调第三方 CLI 回传）。
    /// 两档跑的是同一条引擎，差异只有「要不要回传」以及界面上显示哪一组配置。
    fn start_filter(&mut self, upload: bool) {
        if self.running() || self.starting {
            self.feedback("warn", "已在运行中，忽略重复点击");
            return;
        }
        // 与档位语义对齐：解析档恒关回传、回传档恒开（保存后 --auto 也按这个跑）
        self.cfg.enabled = upload;
        self.cfg.resolve_out_dir(&self.proc_dir);
        let errs = self.cfg.validate();
        if !errs.is_empty() {
            let joined = errs.join("；");
            let what = if upload { "回传" } else { "解析" };
            self.feedback("err", format!("无法开始{what}：{joined}"));
            for e in errs {
                self.push_log("err", &e);
            }
            return;
        }
        if upload && self.cfg.upload_target_list().iter().any(|t| t == "shj") && self.shj_token().is_none() {
            self.open_config();
            self.feedback("warn", "回传目标是 SHJ服务器：请先在「配置」里登录 SHJ（登录一次，检索与回传共用）");
            self.push_log("warn", "未登录 SHJ：已打开配置窗口，登录后再开始回传");
            return;
        }
        self.starting = true;
        let app_dir = self.proc_dir.to_string_lossy().to_string();
        let mut rcfg = crate::core::auto_run::filter_cfg_from_cfg(&self.cfg, &app_dir);
        // 显式钉住模式：进度节点与指纹都按它取，别让配置里的旧 work_mode 把节点指到别的模式去
        rcfg.mode = if upload { "upload" } else { "parse" }.into();
        rcfg.upload_enabled = upload;
        // SHJ 目标用「配置」里的登录态（不再每轮用账号口令登录）
        if upload {
            if let Some(t) = self.shj_token() {
                for p in rcfg.profiles.iter_mut() {
                    if p.target_key == "shj" {
                        p.secret_key = t.clone();
                    }
                }
                if rcfg.profile.target_key == "shj" {
                    rcfg.profile.secret_key = t;
                }
            }
        }
        // 起跑入口两个模式共用：先查有没有上次没跑完的任务（有就先问主上）
        self.begin_run_with_resume(rcfg, false);
    }

    /// 启动「SN 在线查询」（第 4 档）：校验 → 后台登录 + 逐台查 → 结果按行回填**现有表格**。
    ///
    /// 共用同一套运行态（开始/停止/倒计时/导出），不新建窗口、不新建程序；
    /// 数据来源从「本地目录」换成「观星台 HTTP 接口」，所以走独立执行体（不经过文件管道）。
    fn start_snquery(&mut self) {
        if self.running() || self.starting {
            self.feedback("warn", "已在运行中，忽略重复点击");
            return;
        }
        self.cfg.resolve_out_dir(&self.proc_dir);
        let errs = self.cfg.validate();
        if !errs.is_empty() {
            let joined = errs.join("；");
            self.feedback("err", format!("无法开始在线查询：{joined}"));
            for e in errs {
                self.push_log("err", &e);
            }
            return;
        }
        // 账号口令在「配置」界面登录一次；这里只认登录态（不再每轮重新登录）
        let Some(token) = self.shj_token() else {
            self.open_config();
            self.feedback(
                "warn",
                "请先在「配置」里登录 SHJ（服务端 / 账号 / 口令在配置界面填，登录后检索与回传共用）",
            );
            self.push_log("warn", "未登录 SHJ：已打开配置窗口，登录后再开始检索");
            return;
        };
        let mut qcfg = crate::core::snquery::SnQueryCfg::from_cfg(&self.cfg);
        qcfg.token = Some(token);
        if qcfg.keywords.is_empty() {
            self.feedback("err", "检索词为空：在左侧填 SN / 批次号 / 工单号（逗号或换行分隔，支持 * 通配）");
            return;
        }
        self.reset_for_new_run();
        self.sn_out = None;
        self.summary = FilterSummary::default();
        let (tx, rx) = std::sync::mpsc::sync_channel(64);
        let handle = crate::core::snquery::spawn(qcfg.clone(), tx);
        self.feedback(
            "info",
            format!(
                "正在检索 {} 个词：{}（账号 {}，{}；数据类型 {}）…",
                qcfg.keywords.len(),
                qcfg.base_url,
                qcfg.username,
                if qcfg.auth_mode == "auto" { "自动识别账号类型" } else { &qcfg.auth_mode },
                if qcfg.wants_logs() { "完整日志文件" } else { "测试数据" }
            ),
        );
        self.running = Running::SnQuery { handle, rx, t0: Instant::now() };
    }

    /// SN 在线查询的事件轮询（独立事件源；每帧最多消费 512 条，界面不会被一次灌爆）
    fn poll_snquery(&mut self) {
        use crate::core::snquery::SnEvent;
        let mut events: Vec<SnEvent> = Vec::new();
        if let Running::SnQuery { rx, .. } = &self.running {
            while events.len() < 512 {
                match rx.try_recv() {
                    Ok(ev) => events.push(ev),
                    Err(_) => break,
                }
            }
        }
        let mut done = None;
        let mut row_added = false;
        for ev in events {
            match ev {
                SnEvent::Log(lvl, msg) => self.push_log(&lvl, &msg),
                SnEvent::Progress => {}
                SnEvent::Item(row) => {
                    self.upsert_filter_row(&row);
                    row_added = true;
                }
                SnEvent::Done(out) => done = Some(out),
            }
        }
        if row_added && self.starting {
            self.starting = false;
            self.feedback("info", format!("在线查询进行中：已出 {} 行", self.filter_items.len()));
        }
        if let Some(out) = done {
            self.finish_snquery(out);
        }
        self.need_repaint = true;
    }

    /// 在线查询收尾：判 PASS/FAIL + 打 R 结论 + 弹完成/倒计时（与另三档同一套收尾习惯）
    fn finish_snquery(&mut self, out: crate::core::snquery::SnOutcome) {
        self.running = Running::Idle;
        self.starting = false;
        let (content, ok) = crate::core::snquery::verdict(&out, self.cfg.shj_offline_ok);
        self.summary.elapsed = out.elapsed;
        let empty = out.keywords == 0;
        let has_records = out.records > 0;
        self.sn_out = Some(out);
        self.push_log(if ok { "ok" } else { "err" }, &format!("{content}"));
        crate::core::result::emit(&content, ok, "snquery");
        let mark = if ok { "PASS" } else { "FAIL" };
        self.feedback(
            if ok { "ok" } else { "err" },
            format!("在线查询完成（{mark}）：{content}"),
        );
        // 「获取后自动导出」：查到记录就落产物（默认开；完整日志已经在查询过程中落盘）
        if has_records && self.cfg.shj_auto_export {
            self.export_sn_now();
        }
        // 与 finish_ui 同口径：有数据才弹完成；auto_close 开且判定 PASS 才倒计时关
        if empty {
            self.countdown = None;
        } else if self.cfg.auto_close && ok {
            self.countdown = Some(self.cfg.countdown_sec.max(1) as u32);
        } else {
            self.countdown = Some(0);
        }
    }

    /// 「导出当前数据」的在线查询分支：批次目录 + `sn_query_result.xlsx`（后台线程写）
    fn export_sn_now(&mut self) {
        let Some(out) = self.sn_out.clone() else {
            self.feedback("warn", "还没有查询结论，先跑一轮再导出");
            return;
        };
        if self.filter_items.is_empty() {
            self.feedback("warn", "表格里还没有数据，先跑一次再导出");
            return;
        }
        self.cfg.resolve_out_dir(&self.proc_dir);
        let cfg = self.cfg.clone();
        let rows = self.filter_items.clone();
        let q = crate::core::snquery::SnQueryCfg::from_cfg(&cfg);
        // 完整日志模式在查询过程中已经建好批次目录：清单 xlsx 直接放进去，不再新建一个
        let reuse_batch = out.batch_dir.clone();
        self.spawn_job("正在导出在线查询结果", move || {
            let batch = if !reuse_batch.is_empty() {
                reuse_batch
            } else {
                match crate::core::exporter::make_batch_dir(&cfg.out_dir) {
                    Ok(b) => b.path,
                    Err(e) => return (format!("创建产物目录失败：{e}"), String::new()),
                }
            };
            let path = std::path::Path::new(&batch).join("sn_query_result.xlsx");
            let summary: Vec<(&str, String)> = vec![
                ("模式", "在线检索（SHJ 观星台）".to_string()),
                ("服务端", q.base_url.clone()),
                ("登录账号", q.username.clone()),
                ("认证方式", q.auth_mode.clone()),
                ("检索词", q.keywords.join("，")),
                ("测试平台", if q.platform.is_empty() { "全部".into() } else { q.platform.clone() }),
                ("工站", if q.station.is_empty() { "全部".into() } else { q.station.clone() }),
                ("数据类型", if q.wants_logs() { "完整日志文件".into() } else { "测试数据".into() }),
                ("记录数 / SN 台数", format!("{} / {}", out.records, out.sns)),
                ("通过 / 未通过", format!("{} / {}", out.passed, out.failed)),
                ("未找到 / 查询失败", format!("{} / {}", out.missing, out.errors)),
                ("日志 下载 / 缺失", format!("{} / {}", out.logs_ok, out.logs_missing)),
                ("耗时(秒)", format!("{:.2}", out.elapsed)),
                ("导出时间", chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()),
                ("说明", "一条 = 一个工站的一次过站记录".to_string()),
            ];
            match crate::core::logfilter::report::export_sn_excel(&path.to_string_lossy(), &rows, &summary) {
                Ok(p) => (format!("已导出 {} 条 → {p}", rows.len()), batch),
                Err(e) => (format!("导出失败：{e}"), String::new()),
            }
        });
    }

    fn stop(&mut self) {
        match &self.running {
            Running::Filter { handle, .. } => handle.cancel.store(true, Ordering::SeqCst),
            Running::SnQuery { handle, .. } => handle.cancel.store(true, Ordering::SeqCst),
            Running::Idle => {}
        }
        let tail = if self.mode == WorkMode::SnQuery {
            "已请求停止：正在收尾（已查到的结果保留在表格里，点「导出当前数据」可落盘）"
        } else if self.is_log_mode() {
            // 解析/回传中途停止不写产物（流程被中断，产物不完整）；数据都在表格里，一键导出即可留档
            "已请求停止：正在收尾（结果保留在表格里，点「导出当前数据」可落盘）"
        } else {
            "已请求停止：正在收尾（已完成的部分会导出到输出目录）"
        };
        self.feedback("warn", tail);
    }

    // ---------- 一键导出 / 打开输出目录 ----------

    /// 把表格里现有的数据写成正式产物：中途停止、或想单独留档时用。
    /// 走的是和正常跑完全一样的那条产物写出路径（批次目录 + Excel + 审计 CSV）。
    /// **在后台线程里写**：几万行的 Excel 可能写好几秒，压在 UI 线程上就是「点一下导出就卡死」。
    fn export_now(&mut self) {
        if self.job_rx.is_some() {
            self.feedback("warn", "上一个后台任务（导出/打开目录）还没结束，稍等再点");
            return;
        }
        // 在线查询的行结构与日志不同，走自己的 Excel 列与摘要
        if self.mode == WorkMode::SnQuery {
            self.export_sn_now();
            return;
        }
        let n = self.filter_items.len();
        if n == 0 {
            self.feedback("warn", "表格里还没有数据，先跑一次（或等结果出现）再导出");
            return;
        }
        self.cfg.resolve_out_dir(&self.proc_dir);
        let mut cfg = self.cfg.clone();
        let app_dir = self.proc_dir.to_string_lossy().to_string();
        // 两个模式共用同一份行数据与同一条产物写出路径（差异只在 mode）
        let rows = self.filter_items.clone();
        let fsum = self.summary.clone();
        cfg.work_mode = self.mode.key().into();
        self.spawn_job("正在导出当前数据", move || {
            let fc = crate::core::auto_run::filter_cfg_from_cfg(&cfg, &app_dir);
            // 用这次运行的真实耗时回推 t0：导出的「耗时(秒)」和跑完时是同一个数
            let t0 = Instant::now() - Duration::from_secs_f64(fsum.elapsed.max(0.0));
            match fengine::export_products(&fc, &rows, &fsum, t0) {
                Ok((dir, _excel, _audit, _kept)) => {
                    // 提示条数要与产物一致：扫描不记录未命中时只导出命中行
                    let n = if fc.mode == "scan" && !fc.record_miss {
                        rows.iter()
                            .filter(|r| r.get("hit").and_then(|v| v.as_bool()) == Some(true))
                            .count()
                    } else {
                        rows.len()
                    };
                    (format!("已导出 {n} 条 → {dir}"), dir)
                }
                Err(e) => (format!("导出失败：{e}"), String::new()),
            }
        });
    }

    /// 起一个后台任务：UI 线程立即返回，结果通过 job_rx 回来（导出 Excel、建目录、唤 explorer 都不许压在 UI 线程上）
    fn spawn_job<F>(&mut self, desc: &str, f: F)
    where
        F: FnOnce() -> (String, String) + Send + 'static,
    {
        let (tx, rx) = channel();
        self.job_rx = Some(rx);
        self.job_started = Some(Instant::now());
        self.feedback("info", format!("{desc}…（后台进行，界面不会卡）"));
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
    }

    /// 后台任务收尾（每帧非阻塞看一眼）。
    /// 加超时兜底：目标目录在网络盘/UNC 上时 `exists()`/`create_dir_all` 可能阻塞几十秒，
    /// 旧实现会让 job_rx 一直挂着 → 「导出」「打开目录」按钮永久失效（看着像卡死）。
    /// 超过 JOB_TIMEOUT_SECS 就丢弃句柄并提示（后台线程自己会跑完，只是结果不再回填）。
    const JOB_TIMEOUT_SECS: u64 = 15;

    fn poll_job(&mut self) {
        let Some(rx) = &self.job_rx else { return };
        // 超时兜底：先看时间，再收结果
        if let Some(t0) = self.job_started {
            if t0.elapsed().as_secs() >= Self::JOB_TIMEOUT_SECS {
                self.job_rx = None;
                self.job_started = None;
                self.feedback("warn", "后台任务超时未返回（目录可能不可达），已解除占用，可重试");
                self.need_repaint = true;
                return;
            }
        }
        match rx.try_recv() {
            Ok((msg, dir)) => {
                let bad = msg.contains("失败") || msg.contains("打不开") || msg.contains("无法");
                if !dir.is_empty() {
                    if self.is_log_mode() {
                        self.summary.batch_dir = dir;
                    } else {
                        self.scan_out_dir = dir;
                    }
                }
                self.feedback(if bad { "err" } else { "ok" }, msg);
                self.job_rx = None;
                self.job_started = None;
                self.need_repaint = true;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                // 还在跑：让界面继续转，状态条上的进度条会动
                self.need_repaint = true;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.job_rx = None;
                self.job_started = None;
            }
        }
    }

    /// 表格截断只提示一次（避免刷屏）
    fn note_ui_truncated(&mut self) {
        if !self.ui_truncated_note {
            self.ui_truncated_note = true;
            let msg = format!(
                "表格只保留最近 {UI_ROW_CAP} 行（防内存翻倍）；明细与导出仍是全量，不受影响"
            );
            self.push_log("warn", &msg);
        }
    }

    /// 按 rel_path 就地更新：同一份日志只留一行，状态类字段直接改这一行（etest 那种状态刷新）。
    /// 走 filter_index 定位（O(1)）── 旧实现是每个行扫全表（O(N)），
    /// 一帧 2000 行 × 5000 行表 = 1000 万次字符串比较，这就是界面卡死的第二个原因。
    fn upsert_filter_row(&mut self, row: &Map<String, Value>) {
        let key = row.get("rel_path").and_then(|v| v.as_str()).unwrap_or_default().to_string();
        if let Some(&i) = self.filter_index.get(&key) {
            if let Some(slot) = self.filter_items.get_mut(i) {
                *slot = row.clone();
                return;
            }
            // 索引指向的位置已失效（理论上不该发生：淘汰/插头都会 rebuild）── 兜底重建
            self.rebuild_filter_index();
        }
        self.filter_index.insert(key, self.filter_items.len());
        self.filter_items.push(row.clone());
    }

    /// 淘汰（尾部截断 / 头部移除）或头部插入后下标整体偏移 ── 必须重建索引。
    /// 批量淘汰只调一次，O(N)；比每行扫全表便宜一个数量级。
    fn rebuild_filter_index(&mut self) {
        self.filter_index.clear();
        self.filter_index.reserve(self.filter_items.len());
        for (i, r) in self.filter_items.iter().enumerate() {
            if let Some(k) = r.get("rel_path").and_then(|v| v.as_str()) {
                self.filter_index.insert(k.to_string(), i);
            }
        }
    }


    /// 「打开输出目录」的真实目标：优先本次产物的批次目录，其次配置的输出根
    fn out_dir_for_open(&self) -> String {
        if !self.summary.batch_dir.is_empty() {
            return self.summary.batch_dir.clone();
        }
        if !self.scan_out_dir.is_empty() {
            return self.scan_out_dir.clone();
        }
        self.cfg.out_dir.clone()
    }

    /// 从历史结果重传：**选一个目录**（输出根或某个批次目录），**递归**找里面所有
    /// `filter_result.xlsx`，逐个只重传「上次失败 / 未回传 / dry-run」的台，
    /// 结果写回各自的原表（写前自动备份）。回传参数用**当前界面配置**（xlsx 不存凭据）。
    ///
    /// 为什么是目录：输出根下是一堆批次目录，主上选根就能一次把历次批次全重传一遍；
    /// 目录递归在**后台线程**做（网络盘上遍历可能很慢，压在 UI 线程就是卡死）。
    fn retry_from_history(&mut self) {
        if self.job_rx.is_some() {
            self.feedback("warn", "上一个后台任务（导出/打开目录/重传）还没结束，稍等再点");
            return;
        }
        if self.running() || self.starting {
            self.feedback("warn", "正在跑任务，等结束再重传（避免同时写同一批产物）");
            return;
        }
        let Some(dir) = pick_folder() else { return };
        let dir_s = dir.to_string_lossy().to_string();
        let app_dir = self.proc_dir.to_string_lossy().to_string();
        let mut rcfg = crate::core::auto_run::filter_cfg_from_cfg(&self.cfg, &app_dir);
        let mut profiles = if rcfg.profiles.is_empty() {
            vec![rcfg.profile.clone()]
        } else {
            rcfg.profiles.clone()
        };
        if let Some(t) = self.shj_token() {
            for p in profiles.iter_mut() {
                if p.target_key == "shj" {
                    p.secret_key = t.clone();
                }
            }
        }
        let _ = &mut rcfg;
        let dry_run = self.cfg.dry_run;
        self.spawn_job("正在从历史结果重传（递归扫描目录）", move || {
            // 递归展开目录：找 filter_result.xlsx
            let files = collect_filter_xlsx(std::path::Path::new(&dir_s));
            if files.is_empty() {
                return (
                    format!("{dir_s} 下没找到 filter_result.xlsx（要选 findany 的输出根，或某个批次目录）"),
                    String::new(),
                );
            }
            match run_retry_job(&files, &profiles, dry_run) {
                Ok(msg) => (msg, String::new()),
                Err(e) => (format!("重传失败：{e}"), String::new()),
            }
        });
    }

    fn open_out_dir(&mut self) {
        let mut dir = self.out_dir_for_open();
        if dir.trim().is_empty() {
            self.cfg.resolve_out_dir(&self.proc_dir);
            dir = self.cfg.out_dir.clone();
        }
        if dir.trim().is_empty() {
            self.feedback("err", "输出目录未配置：先在「输出」里选一个目录");
            return;
        }
        // 建目录 + 唤 explorer 都甩后台：输出目录在网络盘上时，create_dir_all 一样会阻塞 UI
        self.spawn_job("正在打开输出目录", move || {
            // 还没跑过时目录可能不存在：先建出来再打开，否则 explorer 会打开别的地方（看着像「映射不对」）
            if !std::path::Path::new(&dir).exists() {
                if let Err(e) = std::fs::create_dir_all(&dir) {
                    return (format!("输出目录不存在且无法创建：{dir}（{e}）"), String::new());
                }
            }
            if open_path(&dir) {
                (format!("已打开输出目录：{dir}"), String::new())
            } else {
                (format!("打不开目录：{dir}"), String::new())
            }
        });
    }

    // ---------- 事件轮询 ----------

    fn poll(&mut self) {
        // SN 在线查询是独立事件源（SnEvent ≠ FilterEvent）：先分流，别让下面的管道分支去匹配它
        if let Running::SnQuery { .. } = &self.running {
            self.poll_snquery();
            return;
        }
        // 单帧事件预算：数据量大时通道里可能堆着几万条事件，一帧全消费会把界面卡死；
        // 超预算就留到下一帧（try_recv 队列不会丢事件）。
        let budget = Instant::now() + Duration::from_millis(6);
        // **按「行数」而非「事件数」限额**：一个 Batch 事件最多含 64 行、每行含 4000 字符
        // HardwareHash（真样本整行 ~13KB）。旧上限 2000 事件 = 最多 12.8 万行 ≈ 1.6GB 一次性
        // 拉进内存 —— 这就是「界面卡死 + 内存从 170MB 冲到 1400MB」的直接原因之一。
        // 2000 行 × 13KB ≈ 26MB：安全，且一帧足以消化。
        const MAX_ROWS_PER_FRAME: usize = 2000;
        let mut rows_in_frame = 0usize;

        // 事件轮询：**两个模式共用这一条分支**（扫描/筛选是同一条管道，事件类型也同一个）
        let filter_shot = if let Running::Filter { rx, .. } = &mut self.running {
            let mut evs: Vec<FilterEvent> = Vec::new();
            loop {
                if rows_in_frame >= MAX_ROWS_PER_FRAME || Instant::now() > budget {
                    self.events_backlogged = true;
                    break;
                }
                match rx.try_recv() {
                    Ok(ev) => {
                        if let FilterEvent::Batch(b) = &ev {
                            rows_in_frame += b.items.len();
                        }
                        evs.push(ev);
                    }
                    Err(_) => break,
                }
            }
            let mut done = None;
            let mut evicted_any = false;
            for ev in evs {
                match ev {
                    FilterEvent::Log(lvl, msg) => self.push_log(&lvl, &msg),
                    FilterEvent::Progress { .. } => {}
                    FilterEvent::Batch(batch) => {
                        // 逐行 upsert（走 filter_index，O(1)/行）── 同一行只留一份，
                        // 状态刷新（回传改状态）就地把那一行换掉，不新增行。
                        for it in batch.items {
                            self.upsert_filter_row(&it);
                        }
                        // 「启动中」的结束时机：首批结果到达就切到运行态。
                        // 旧实现只在 Done 时才清 starting ── filter 模式整个运行期都显示
                        // 「启动中…（点此取消）」，用户看不到「进行中」也不知道能不能停。
                        if self.starting {
                            self.starting = false;
                            self.feedback("info", format!("筛选进行中：已出 {} 行", self.filter_items.len()));
                        }
                        // UI 端 LRU：超 cache_capacity_rows 把最旧的移到 row_pool
                        // （表格底部「加载更多」可拉回）。批量 drain 后重建索引（下标整体偏移）。
                        if let Some(pool) = self.row_pool.clone() {
                            let cap = self.cfg.cache_capacity_rows.max(0) as usize;
                            if cap > 0 && self.filter_items.len() > cap {
                                let excess = self.filter_items.len() - cap;
                                let moved: Vec<Map<String, Value>> = self.filter_items.drain(0..excess).collect();
                                for it in moved {
                                    pool.push(it);
                                }
                                evicted_any = true;
                            }
                        }
                        if trim_rows(&mut self.filter_items) {
                            self.note_ui_truncated();
                            evicted_any = true;
                        }
                    }
                    FilterEvent::Row(row) => self.upsert_filter_row(&row),
                    FilterEvent::Upload { index, total, sn, status, pct } => {
                        if let Running::Filter { up_index, up_total, up_pct, sn: s, status: st, .. } = &mut self.running {
                            *up_index = index;
                            *up_total = total;
                            *up_pct = pct;
                            *s = sn;
                            *st = status;
                        }
                    }
                    FilterEvent::Done(outcome, note) => done = Some((outcome, note)),
                }
            }
            if evicted_any {
                self.rebuild_filter_index();
            }
            done
        } else {
            None
        };

        // 收尾：**两个模式共用这一条**（扫描 / 筛选都是这条管道），结论按 self.mode 分派
        if let Some((outcome, note)) = filter_shot {
            // 就地归并（upsert 走 filter_index，O(1)/行；收尾这几万行也不会再卡）
            for r in &outcome.items {
                self.upsert_filter_row(r);
            }
            // 收尾后按缓存上限淘汰（最旧的移到 row_pool，索引随后重建）
            let mut evicted_tail = false;
            if let Some(pool) = self.row_pool.clone() {
                let cap = self.cfg.cache_capacity_rows.max(0) as usize;
                if cap > 0 && self.filter_items.len() > cap {
                    let excess = self.filter_items.len() - cap;
                    let moved: Vec<Map<String, Value>> = self.filter_items.drain(0..excess).collect();
                    for it in moved {
                        pool.push(it);
                    }
                    evicted_tail = true;
                }
            }
            if trim_rows(&mut self.filter_items) {
                self.note_ui_truncated();
                evicted_tail = true;
            }
            if evicted_tail {
                self.rebuild_filter_index();
            }
            self.summary = outcome.summary.clone();
            self.starting = false;
            // 先取出需要的标量/字符串（避免后面 &self.summary 与 &mut self 冲突）
            let (s_hit, s_miss, s_skipped, s_total, s_elapsed, s_batch, s_excel) = {
                let s = &self.summary;
                (s.hit, s.miss, s.skipped, s.total, s.elapsed, s.batch_dir.clone(), s.excel_path.clone())
            };
            let target = if s_batch.is_empty() { String::new() } else { format!("{s_batch}  ->  {s_excel}") };
            if self.mode == WorkMode::Scan {
                // —— 通用扫描结论（与筛选同一套收尾，只是文案/判定不同）——
                self.push_log("ok", &format!("完成：命中 {s_hit} / 未命中 {s_miss} / 跳过 {s_skipped}，耗时 {s_elapsed}s"));
                self.push_log("info", &format!("输出：{target}"));
                self.scan_out_dir = s_batch.clone();
                let ok = s_hit > 0
                    && (self.summary.batches_total <= 1
                        || self.summary.batches_pass == self.summary.batches_total);
                let content = format!(
                    "扫描 命中 {}/{}（未命中 {}，跳过 {}），耗时 {}s，产物 {}",
                    s_hit, s_total, s_miss, s_skipped, s_elapsed, target
                );
                crate::core::result::emit(&content, ok, "scan");
                let mark = if ok { "PASS" } else { "FAIL" };
                self.feedback(if ok { "ok" } else { "warn" }, format!("扫描完成（{mark}）：{content}"));
                // 与筛选模式一致：允许走 auto_close 倒计时（旧实现传 false → 扫描永不倒计时）
                self.finish_ui(true);
                let _ = note;
                return;
            }
            {
                // 收尾也走就地归并：表里已经是这些行，只更新字段（不再整表替换 -> 不会出现「最后清空重建」）
                // 逐行 upsert 走 filter_index，收尾这几万行也不会再卡（旧的 O(N) 扫描在这里最痛）
                for r in &outcome.items {
                    self.upsert_filter_row(r);
                }
                // 收尾后同样按缓存上限淘汰（把最旧的移到 row_pool，索引随后重建）
                let mut evicted_tail = false;
                if let Some(pool) = self.row_pool.clone() {
                    let cap = self.cfg.cache_capacity_rows.max(0) as usize;
                    if cap > 0 && self.filter_items.len() > cap {
                        let excess = self.filter_items.len() - cap;
                        let moved: Vec<Map<String, Value>> = self.filter_items.drain(0..excess).collect();
                        for it in moved {
                            pool.push(it);
                        }
                        evicted_tail = true;
                    }
                }
                if trim_rows(&mut self.filter_items) {
                    self.note_ui_truncated();
                    evicted_tail = true;
                }
                if evicted_tail {
                    self.rebuild_filter_index();
                }
                self.summary = outcome.summary.clone();
                let line = {
                    let s = &self.summary;
                    let excl = if s.upload_excluded > 0 { format!("，不适用 {}", s.upload_excluded) } else { String::new() };
                    if self.mode == WorkMode::Retry {
                        format!(
                            "重传完成：文件 {}/{}，回传 成功 {} / 冲突 {} / 失败 {}{}{}",
                            s.extracted, s.total, s.upload_ok, s.upload_conflict, s.upload_fail,
                            if s.upload_dry > 0 { format!(" / dry-run {}", s.upload_dry) } else { String::new() },
                            excl
                        )
                    } else if self.mode == WorkMode::Parse {
                        format!(
                            "解析完成：提取 {}/{}（未知类型 {}，跳过 {}），产物 {}",
                            s.extracted, s.total, s.unknown, s.skipped, s.batch_dir
                        )
                    } else {
                        format!(
                            "回传完成：提取 {}/{}（未知类型 {}），回传 成功 {} / 冲突 {} / 失败 {}{}{}",
                            s.extracted, s.total, s.unknown, s.upload_ok, s.upload_conflict, s.upload_fail,
                            if s.upload_dry > 0 { format!(" / dry-run {}", s.upload_dry) } else { String::new() },
                            excl
                        )
                    }
                };
                self.push_log("ok", &line);
                // 重传是「必然回传」：判定只看实际跑了多少（整目录都无需重传 = 正常，不算异常）
                let upload_on = if self.mode == WorkMode::Retry {
                    self.summary.upload_ok + self.summary.upload_conflict + self.summary.upload_fail > 0
                } else {
                    self.upload_on()
                };
                // 拦截（都不判 PASS、不倒计时不关，自动化跑歪了必须有人看到）：
                //  ① 数据为空；② 开了正式回传却没真的回传（定向类型一台没匹配到 / 一台都没回传 / 有失败冲突）
                // ② 的判定与 R 结论共用 upload_anomaly，界面与验收输出不会各说一套。
                let empty = self.summary.total == 0 || self.summary.extracted == 0;
                if empty {
                    let what = if self.mode == WorkMode::Retry { "filter_result.xlsx" } else { "可处理日志" };
                    // 剩余为 0（续跑时全被跳过）= 上次其实已经跑到末尾了：清掉本模式的节点，
                    // 免得下次点开始又被问一遍「继续上次」，问完还是什么都不跑。
                    crate::core::logfilter::resume::clear_node(&self.cfg.out_dir, self.mode.key());
                    self.push_log(
                        "err",
                        &format!("数据为空拦截：本次没有需要处理的{what}（文件 {}，提取 {}），程序保持打开", self.summary.total, self.summary.extracted),
                    );
                    self.finish_ui(false);
                } else if let Some(why) = fengine::upload_anomaly(&self.summary, upload_on, self.cfg.dry_run) {
                    self.push_log("err", &format!("回传拦截：{why}；程序保持打开待处理"));
                    self.finish_ui(false);
                } else {
                    let _ = note;
                    self.finish_ui(true);
                }
                // 验收输出：R<{content,status,opts}>R（与 --auto 同一套结论）
                self.starting = false;
                // 结论：重传 / 解析 / 回传各用各的口径（同一份 summary，界面与 --auto 判的是同一套）
                let (content, ok) = if self.mode == WorkMode::Retry {
                    crate::core::logfilter::retry::retry_verdict(&self.summary, self.cfg.dry_run)
                } else if self.mode == WorkMode::Parse {
                    fengine::parse_verdict(&self.summary)
                } else {
                    fengine::filter_verdict(&self.summary, upload_on, self.cfg.dry_run)
                };
                crate::core::result::emit(&content, ok, self.mode.key());
                let mark = if ok { "PASS" } else { "FAIL" };
                let what = match self.mode {
                    WorkMode::Retry => "重传",
                    WorkMode::Parse => "解析",
                    _ => "回传",
                };
                self.feedback(if ok { "ok" } else { "err" }, format!("{what}完成（{mark}）：{content}"));
            }
            let _ = note;
        }

        if self.running() {
            self.need_repaint = true;
        }
    }

    fn finish_ui(&mut self, allow_countdown: bool) {
        self.running = Running::Idle;
        self.last_tick = None;
        let empty = self.summary.total == 0 || self.summary.extracted == 0;
        let upload_on = self.upload_on() && !self.cfg.dry_run;
        let ran = (self.summary.upload_ok + self.summary.upload_conflict + self.summary.upload_fail) > 0;
        let all_ok = ran && self.summary.upload_fail == 0 && self.summary.upload_conflict == 0;
        // **两个模式同一套完成弹窗规则**（主上要求同步）：
        //   auto_close 开 + 允许倒计时 + 有数据 + （筛选侧）回传没有异常
        //   → 倒计时并自动关；否则只弹提示不倒计时。
        // 旧实现按 mode 分支：筛选受 auto_close 控制、扫描无条件 Some(0) —— 同样的操作
        // 在两个模式下的弹窗/倒计时行为不一样。
        let upload_bad = self.mode == WorkMode::Upload && upload_on && ran && !all_ok;
        if empty {
            // 本次一个结果都没有（续跑时剩余已被跳完 / 目录里没有可处理的文件）：
            // **不弹「完成」窗口** —— 否则看起来就是「明明没运行却提示完成」。
            // 原因已经写在日志与状态条里（数据为空拦截那一条）。
            self.countdown = None;
            return;
        }
        if self.cfg.auto_close && allow_countdown && !upload_bad {
            self.countdown = Some(self.cfg.countdown_sec.max(1) as u32);
        } else {
            self.countdown = Some(0); // 只弹提示，不自动关
        }
    }

    fn tick_countdown(&mut self) {
        let Some(sec) = self.countdown else { return };
        // 与 finish_ui 同口径：不再限制只有筛选模式才倒计时
        if sec == 0 || !self.cfg.auto_close {
            self.last_tick = None;
            return;
        }
        match self.last_tick {
            None => self.last_tick = Some(Instant::now()),
            Some(t) if t.elapsed() >= Duration::from_secs(1) => {
                self.last_tick = Some(Instant::now());
                let next = sec.saturating_sub(1);
                self.countdown = Some(next);
                if next == 0 {
                    self.push_log("info", "倒计时归零，自动关闭程序");
                    self.auto_close_window = true;
                }
            }
            _ => {}
        }
    }

    // ---------- 顶栏 ----------

    fn top_bar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        // 登录页 / 配置页：统一用一条简单标题栏（不显示「开始」）
        if self.view != View::Main {
            ui.horizontal(|ui| {
                ui.label(RichText::new("findany").size(SIZE_TITLE).strong().color(p.brand));
                ui.label(theme::dim(format!("v{}", env!("CARGO_PKG_VERSION")), p));
                ui.separator();
                ui.label(
                    RichText::new(if self.view == View::Login { "统一登录" } else { "项目配置" })
                        .size(SIZE_BODY)
                        .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.view == View::Config
                        && ui
                            .add(egui::Button::new(theme::body("退出登录", p)).min_size(egui::vec2(96.0, BTN_H)))
                            .clicked()
                    {
                        self.shj_session = None;
                        self.view = View::Login;
                        self.feedback("info", "已退出 SHJ 登录");
                    }
                    // 保存配置：与主界面顶栏同一个按钮、同一套状态（已保存 ✓ / 保存失败）
                    if self.view == View::Config {
                        let (label, accent) = match self.save_state {
                            SaveState::Saved => ("已保存 ✓", p.ok),
                            SaveState::Failed => ("保存失败", p.err),
                            SaveState::Idle => ("保存配置", p.brand),
                        };
                        let size = egui::vec2(118.0, BTN_H);
                        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
                        if ui.is_rect_visible(rect) {
                            let fill = match self.save_state {
                                SaveState::Idle => {
                                    if resp.hovered() {
                                        p.brand.gamma_multiply(0.20)
                                    } else {
                                        p.panel2
                                    }
                                }
                                _ => accent.gamma_multiply(0.18),
                            };
                            ui.painter().rect(
                                rect,
                                egui::CornerRadius::same(theme::RADIUS),
                                fill,
                                egui::Stroke::new(1.0, accent),
                                egui::StrokeKind::Inside,
                            );
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                label,
                                egui::FontId::proportional(SIZE_BODY),
                                accent,
                            );
                        }
                        if resp.clicked() {
                            let ok = self.save_now();
                            self.mark_saved(ok);
                        }
                        // 与主界面相同的「有改动/已同步」提示
                        if self.dirty_now {
                            ui.label(RichText::new("● 有改动，点「保存配置」写回").size(SIZE_SMALL).color(p.warn));
                        } else {
                            ui.label(RichText::new("● 已同步 findany.toml").size(SIZE_SMALL).color(p.ok));
                        }
                    }
                    if ui
                        .add(egui::Button::new(theme::body("返回主界面", p)).min_size(egui::vec2(110.0, BTN_H)))
                        .clicked()
                    {
                        self.view = View::Main;
                    }
                    if let Some(s) = &self.shj_session {
                        ui.label(theme::dim(format!("已登录：{}", s.username), p));
                    }
                });
            });
            return;
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("findany").size(SIZE_TITLE).strong().color(p.brand));
            ui.label(theme::dim(format!("v{}", env!("CARGO_PKG_VERSION")), p));
            ui.add_space(6.0);
            // 工作模式：三档（通用扫描 / 日志筛选回传 / 历史结果重传）
            egui::ComboBox::from_id_salt("work_mode")
                .width(290.0)
                .selected_text(self.mode.label())
                .show_ui(ui, |ui| {
                    for m in [WorkMode::Scan, WorkMode::Parse, WorkMode::Upload, WorkMode::Retry, WorkMode::SnQuery] {
                        if ui.selectable_label(self.mode == m, m.label()).clicked() && self.mode != m {
                            self.switch_mode(m);
                        }
                    }
                });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // 主按钮：开始 / 启动中 / 正在停止 / 停止 —— 顶栏固定宽度，不被左侧面板压缩
                self.start_button(ui, p);
                // 保存配置：固定尺寸 + 状态配色，悬停不改任何几何量（不会抖）
                let (label, accent) = match self.save_state {
                    SaveState::Saved => ("已保存 ✓", p.ok),
                    SaveState::Failed => ("保存失败", p.err),
                    SaveState::Idle => ("保存配置", p.brand),
                };
                let size = egui::vec2(118.0, BTN_H);
                let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
                if ui.is_rect_visible(rect) {
                    let fill = match self.save_state {
                        SaveState::Idle => {
                            if resp.hovered() {
                                p.brand.gamma_multiply(0.20)
                            } else {
                                p.panel2
                            }
                        }
                        _ => accent.gamma_multiply(0.18),
                    };
                    ui.painter().rect(
                        rect,
                        egui::CornerRadius::same(theme::RADIUS),
                        fill,
                        egui::Stroke::new(1.0, accent),
                        egui::StrokeKind::Inside,
                    );
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        label,
                        egui::FontId::proportional(SIZE_BODY),
                        accent,
                    );
                }
                if resp.clicked() {
                    let ok = self.save_now();
                    self.mark_saved(ok);
                }
                // 客户端自动更新：顶栏版本状态 / 有新版本「立即更新」快捷入口（与 SHJ 客户端同操作）
                if self.shj_session.is_some() {
                    let has_latest = !self.update.latest.trim().is_empty();
                    let newer = self.update.has_newer();
                    let updating = self.update.updating;
                    if newer {
                        let label = if updating { "正在更新中…" } else { "有新版本 立即更新" };
                        let b = ui.add_enabled(!updating, egui::Button::new(theme::body(label, p)).min_size(egui::vec2(0.0, BTN_H)));
                        if b.on_hover_text(format!("发现新版本 v{}，点击立即下载并自动安装重启", self.update.latest)).clicked() {
                            if let Some(api) = self.update_api() { self.update.quick_update(api); }
                        }
                    } else if has_latest {
                        if ui.add(egui::Button::new(theme::body("版本已是最新", p)).min_size(egui::vec2(0.0, BTN_H))).on_hover_text("打开：项目配置 → 客户端更新").clicked() {
                            self.view = View::Config;
                            self.cfg_sel = 6;
                        }
                    } else if self.update.busy {
                        ui.label(theme::dim("检查更新中…", p));
                    } else if ui.add(egui::Button::new(theme::body("检查更新", p)).min_size(egui::vec2(0.0, BTN_H))).clicked() {
                        if let Some(api) = self.update_api() { self.update.spawn_check(api); }
                    }
                }
                // 配置：SHJ 账号口令在这里登录一次，在线检索与回传共用登录态
                let cfg_label = if self.shj_session.is_some() { "项目配置" } else { "登录" };
                if ui
                    .add(egui::Button::new(theme::body(cfg_label, p)).min_size(egui::vec2(86.0, BTN_H)))
                    .on_hover_text("SHJ 服务端 / 账号 / 口令：登录一次，检索与回传共用")
                    .clicked()
                {
                    self.open_config();
                }
                // 同步状态：配置只在点「保存配置」时写回 toml（没有自动保存）
                if self.dirty_now {
                    ui.label(RichText::new("● 有改动，点「保存配置」写回").size(SIZE_SMALL).color(p.warn));
                } else {
                    ui.label(RichText::new("● 已同步 findany.toml").size(SIZE_SMALL).color(p.ok));
                }
                // 后台任务（导出/打开目录）进行中：顶栏转圈，一眼知道还在忙
                if self.job_rx.is_some() {
                    ui.spinner();
                }
                // 最近一次操作的结果就地显示在顶栏（就在你点「开始」的地方）：
                // 校验失败、启动中、停止、导出结果都在这里出字。
                // 以前只有左侧面板底部和日志里有，面板一滚下去就什么都看不到 —— 点了像没反应。
                let (text, lvl) = self.status.clone();
                if !text.is_empty() {
                    let color = match lvl {
                        "err" => p.err,
                        "warn" => p.warn,
                        "ok" => p.ok,
                        _ => p.text2,
                    };
                    let icon = match lvl {
                        "err" => "✖",
                        "warn" => "▲",
                        "ok" => "✔",
                        _ => "●",
                    };
                    ui.add(
                        egui::Label::new(RichText::new(format!("{icon} {}", truncate(&text, 96))).size(SIZE_SMALL).color(color))
                            .truncate(),
                    )
                    .on_hover_text(&text);
                }
            });
        });
    }

    /// 固定 168px 宽、位置在顶栏右端，永不因左侧面板收放或文字变化被压缩。
    fn start_button(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let size = egui::vec2(168.0, BTN_H + 4.0);
        if self.cancelling() {
            let _ = ui.add_enabled(
                false,
                egui::Button::new(RichText::new("正在停止…").size(SIZE_BODY).strong().color(p.warn))
                    .fill(p.warn.gamma_multiply(0.12))
                    .min_size(size),
            );
            return;
        }
        if self.starting {
            let btn = egui::Button::new(RichText::new("启动中…（点此取消）").size(SIZE_BODY).strong().color(p.warn))
                .fill(p.warn.gamma_multiply(0.15))
                .min_size(size);
            if ui.add(btn).clicked() {
                self.stop();
            }
            return;
        }
        if self.busy() {
            // 「停止」= 红色（主上指定）：危险/终止动作要一眼看到，区别于中性的常规按钮。
            let btn = egui::Button::new(RichText::new("停止").size(SIZE_BODY).strong().color(p.err))
                .fill(p.err.gamma_multiply(0.15))
                .stroke(egui::Stroke::new(1.0, p.err))
                .min_size(size);
            if ui.add(btn).clicked() {
                self.stop();
            }
            return;
        }
        let btn = egui::Button::new(RichText::new("开始").size(SIZE_BODY).strong().color(Color32::WHITE))
            .fill(p.brand)
            .min_size(size);
        if ui.add(btn).clicked() {
            // 三档模式各自的启动入口
            match self.mode {
                WorkMode::Scan => self.start_scan(),
                WorkMode::Parse => self.start_filter(false),
                WorkMode::Upload => self.start_filter(true),
                WorkMode::Retry => self.start_retry(),
                WorkMode::SnQuery => self.start_snquery(),
            }
        }
    }

    // ---------- 左侧配置面板 ----------

    // ---------- 配置界面 / SHJ 登录态 ----------

    /// 后台登录 SHJ（不阻塞 UI）：登录一次，在线检索与回传共用这个登录态
    fn start_shj_login(&mut self) {
        if self.login_rx.is_some() {
            self.feedback("warn", "正在登录，稍等…");
            return;
        }
        let base = self.cfg.shj_base_url.trim().to_string();
        let user = self.cfg.shj_username.trim().to_string();
        let pass = self.cfg.shj_password.clone();
        let mode = self.cfg.shj_auth_mode.clone();
        if !base.starts_with("http://") && !base.starts_with("https://") {
            self.feedback("err", "服务端地址要以 http:// 或 https:// 开头");
            return;
        }
        if user.is_empty() || pass.is_empty() {
            self.feedback("err", "先填 SHJ 账号和口令，再点登录");
            return;
        }
        let (tx, rx) = channel();
        self.login_rx = Some(rx);
        self.feedback("info", format!("正在登录 SHJ：{base}（账号 {user}）…"));
        std::thread::spawn(move || {
            use std::time::Duration as D;
            let r = crate::core::snquery::SnClient::new(&base, D::from_secs(10))
                .and_then(|mut c| {
                    let info = c.login(&user, &pass, &mode)?;
                    let account_type = {
                        let t = info
                            .user
                            .as_ref()
                            .map(|u| if u.account_type.is_empty() { u.source.clone() } else { u.account_type.clone() })
                            .unwrap_or_default();
                        if t.is_empty() {
                            c.account_type()
                        } else {
                            t
                        }
                    };
                    Ok(ShjSession {
                        base_url: base.clone(),
                        username: user.clone(),
                        token: info.token.clone(),
                        account_type,
                        login_path: c.login_path().to_string(),
                        at: Instant::now(),
                    })
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(r);
        });
    }

    fn poll_login(&mut self) {
        let Some(rx) = &self.login_rx else { return };
        match rx.try_recv() {
            Ok(Ok(s)) => {
                self.push_log(
                    "ok",
                    &format!(
                        "SHJ 登录成功：{}（{}，{}）",
                        s.username,
                        if s.account_type.is_empty() { "账号类型未知" } else { &s.account_type },
                        s.login_path
                    ),
                );
                self.feedback("ok", format!("SHJ 已登录：{}（{}）", s.username, s.login_path));
                self.shj_session = Some(s);
                self.login_rx = None;
                // 登录成功：普通流程切到项目配置；--gui 自动执行模式直接进主界面看进度/结果（不跳配置页）
                self.view = if self.auto_mode { View::Main } else { View::Config };
                self.need_repaint = true;
            }
            Ok(Err(e)) => {
                self.push_log("err", &format!("SHJ 登录失败：{e}"));
                self.feedback("err", format!("SHJ 登录失败：{e}"));
                self.login_rx = None;
                self.need_repaint = true;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.need_repaint = true;
            }
            Err(_) => {
                self.login_rx = None;
                self.feedback("warn", "登录任务中断，请重试");
            }
        }
    }

    /// 当前可用的 SHJ token：服务端 + 账号与配置一致才算（改了就得重登）
    fn shj_token(&self) -> Option<String> {
        self.shj_session.as_ref().filter(|s| s.matches(&self.cfg)).map(|s| s.token.clone())
    }

    /// 客户端更新 API（复用 SHJ 登录态；未登录/登录信息已变更时返回 None）
    fn update_api(&self) -> Option<crate::core::selfupdate::UpdateApi> {
        let token = self.shj_token()?;
        Some(crate::core::selfupdate::UpdateApi {
            base: self.cfg.shj_base_url.trim().to_string(),
            token,
            timeout: std::time::Duration::from_secs_f64(self.cfg.shj_timeout_sec.max(3.0)),
        })
    }

    /// 统一入口：已登录 → 项目配置页；未登录 → 登录页
    fn open_config(&mut self) {
        self.view = if self.shj_token().is_some() {
            self.cfg_sel = 1;
            View::Config
        } else {
            View::Login
        };
    }

    /// 统一登录页：账号口令在这里登录一次，成功后整页切到项目配置
    fn login_form(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.add_space(24.0);
        ui.label(RichText::new("SHJ 登录").size(SIZE_TITLE).strong());
        ui.label(theme::dim(
            "统一登录点：登录后整个页面进入项目配置；在线检索与「SHJ服务器」回传共用这个登录态。",
            p,
        ));
        ui.add_space(12.0);
        egui::Grid::new("login_grid").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
            ui.label(RichText::new("服务端").size(SIZE_BODY).color(p.text2));
            ui.add(
                egui::TextEdit::singleline(&mut self.cfg.shj_base_url)
                    .desired_width(380.0)
                    .hint_text("https://api.heg-shj.com"),
            );
            ui.end_row();
            ui.label(RichText::new("账号").size(SIZE_BODY).color(p.text2));
            ui.add(
                egui::TextEdit::singleline(&mut self.cfg.shj_username)
                    .desired_width(380.0)
                    .hint_text("SHJ 账号 或 MES 账号"),
            );
            ui.end_row();
            ui.label(RichText::new("口令").size(SIZE_BODY).color(p.text2));
            ui.add(
                egui::TextEdit::singleline(&mut self.cfg.shj_password)
                    .password(true)
                    .desired_width(380.0)
                    .hint_text("登录口令（只存本机 findany.toml）"),
            );
            ui.end_row();
            ui.label(RichText::new("认证方式").size(SIZE_BODY).color(p.text2));
            egui::ComboBox::from_id_salt("login_auth_mode")
                .width(240.0)
                .selected_text(match self.cfg.shj_auth_mode.as_str() {
                    "shj" => "SHJ 账号（平台本地）",
                    "mes" => "MES 账号（客户 MES）",
                    _ => "自动（按账号类型选入口）",
                })
                .show_ui(ui, |ui| {
                    for (label, val) in [
                        ("自动（按账号类型选入口）", "auto"),
                        ("SHJ 账号（平台本地）", "shj"),
                        ("MES 账号（客户 MES）", "mes"),
                    ] {
                        ui.selectable_value(&mut self.cfg.shj_auth_mode, val.to_string(), label);
                    }
                });
            ui.end_row();
        });
        ui.label(theme::dim("支持 http:// 与 https://（新域名 https://api.heg-shj.com）；两类账号互斥，用错入口服务端会 400 提示该换的接口", p));
        let mut remember = self.cfg.remember_password;
        if ui
            .checkbox(&mut remember, RichText::new("保存密码，下次自动登录").size(SIZE_BODY))
            .on_hover_text("勾上：口令随 findany.toml 保存，下次启动自动登录；取消：保存时清掉口令，每次手动登录")
            .changed()
        {
            self.cfg.remember_password = remember;
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let logging = self.login_rx.is_some();
            if ui
                .add_enabled(
                    !logging,
                    egui::Button::new(theme::body(if logging { "登录中…" } else { "登录" }, p))
                        .min_size(egui::vec2(110.0, BTN_H + 2.0)),
                )
                .clicked()
            {
                self.start_shj_login();
            }
            if logging {
                ui.spinner();
            }
            if ui
                .add(egui::Button::new(theme::body("返回主界面", p)).min_size(egui::vec2(110.0, BTN_H)))
                .clicked()
            {
                self.view = View::Main;
            }
            if self.shj_session.is_some()
                && ui
                    .add(egui::Button::new(theme::body("退出登录", p)).min_size(egui::vec2(96.0, BTN_H)))
                    .clicked()
            {
                self.shj_session = None;
                self.feedback("info", "已退出 SHJ 登录");
            }
        });
        let (txt, color) = match &self.shj_session {
            Some(s) if s.matches(&self.cfg) => (
                format!(
                    "已登录：{}（{}，{} 秒前）—— 可直接进入项目配置",
                    s.username,
                    if s.account_type.is_empty() { "账号类型未知" } else { &s.account_type },
                    s.at.elapsed().as_secs()
                ),
                p.ok,
            ),
            Some(_) => ("已登录，但服务端/账号改过了：需重新登录".to_string(), p.warn),
            None => ("未登录：登录成功后自动进入项目配置".to_string(), p.text2),
        };
        ui.label(RichText::new(txt).size(SIZE_SMALL).color(color));
        ui.add_space(6.0);
        ui.label(theme::dim("提示：回传目标选「视源客户服务器」时不用 SHJ 登录，那个目标用自己的 SecretKey", p));
    }

    /// 配置页左侧：通用配置 + 每个模式逐项配置（点一下切一个，右侧只显示该部分）
    fn mode_list(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.add_space(6.0);
        ui.label(RichText::new("配置项").size(SIZE_BODY).strong());
        ui.add_space(4.0);
        let items: [Option<WorkMode>; 7] = [
            None,
            Some(WorkMode::Scan),
            Some(WorkMode::Parse),
            Some(WorkMode::Upload),
            Some(WorkMode::Retry),
            Some(WorkMode::SnQuery),
            None,
        ];
        for (i, m) in items.iter().enumerate() {
            let label = if i == 6 {
                "客户端更新".to_string()
            } else {
                m.map(|x| x.label().to_string()).unwrap_or_else(|| "通用配置".to_string())
            };
            let selected = self.cfg_sel == i;
            if ui
                .add(
                    egui::Button::new(theme::body(label, p))
                        .selected(selected)
                        .min_size(egui::vec2(ui.available_width(), BTN_H)),
                )
                .clicked()
                && !selected
            {
                self.cfg_sel = i;
                if let Some(m) = m {
                    self.switch_mode(*m);
                }
            }
            ui.add_space(2.0);
        }
        ui.add_space(8.0);
        ui.separator();
        ui.label(theme::dim("逐个模式改，改完点右上「保存配置」写回 findany.toml", p));
        ui.label(theme::dim("自动运行 / 运行参数 / 输出这类共用项在「通用配置」里，不再散落在每个模式里", p));
    }

    /// 配置页右侧：按左侧选中项渲染（模式配置 / 通用配置）
    fn config_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.add_space(4.0);
        if self.cfg_sel == 6 {
            ui.label(RichText::new("项目配置 · 客户端更新").size(SIZE_HEAD).strong());
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                self.update_page(ui, p);
            });
            return;
        }
        let title = if self.cfg_sel == 0 {
            "项目配置 · 通用配置".to_string()
        } else {
            format!("项目配置 · {}", self.mode.label())
        };
        // 保存/返回统一在顶栏（与主界面同一个按钮、同一套「已保存/有改动」状态），页面里不再重复
        ui.label(RichText::new(title).size(SIZE_HEAD).strong());
        ui.separator();
        let part = if self.cfg_sel == 0 {
            SettingsPart::Common
        } else {
            SettingsPart::Mode
        };
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            self.settings_body(ui, p, part);
        });
    }

    /// 回传目标 + 回传类型（主界面左侧与「配置 → 数据回传/历史结果重传」共用同一组件）：
    /// - 目标复选框可多选、可全不选：取消全部时保持未选（upload_target=""），**不静默回落 SHJ**；校验会拦住「请至少选择一个回传目标」。
    /// - 视源客户服务器固定只接收 `etest(OA3)`（只读）；SHJ 的 `types` 独立选择（自动识别全部类型 / 单个已知判型）。
    /// - 历史结果重传同样按目标显示：SHJ=自动识别（全部类型）；只勾视源=固定只读 etest(OA3)。历史 xlsx 里各判型的行按目标各自路由。
    fn upload_target_and_type_ui(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.horizontal_wrapped(|ui| {
            row_label(ui, p, "回传目标");
            let list = self.cfg.upload_target_list();
            let mut has_int = list.iter().any(|t| t == "intunehelper");
            let mut has_shj = list.iter().any(|t| t == "shj");
            let mut changed = false;
            if ui
                .checkbox(&mut has_int, RichText::new("视源客户服务器").size(SIZE_BODY))
                .changed()
            {
                changed = true;
            }
            if ui
                .checkbox(&mut has_shj, RichText::new("SHJ服务器").size(SIZE_BODY))
                .changed()
            {
                changed = true;
            }
            if changed {
                let mut v: Vec<&str> = Vec::new();
                if has_int {
                    v.push("intunehelper");
                }
                if has_shj {
                    v.push("shj");
                }
                // 取消全部目标时保持未选（upload_target=""），不自动改回 shj；点开始时由校验拦住
                self.cfg.upload_target = v.join(",");
            }
        });
        let targets = self.cfg.upload_target_list();
        let has_shj = targets.iter().any(|t| t == "shj");
        let has_int = targets.iter().any(|t| t == "intunehelper");
        ui.label(theme::dim(
            "可多选：各目标按自身接收类型独立回传（视源仅接收 etest(OA3)）",
            p,
        ));
        if targets.is_empty() {
            ui.colored_label(egui::Color32::from_rgb(0xB4, 0x53, 0x09), "请至少选择一个回传目标");
        }
        if has_shj {
            // SHJ 专属：默认自动识别（全部类型）；用 CLI `--type` 指定过判型时保持该限制（GUI --gui 同样只回传指定类型）
            self.cfg.types = vec![self.forced_upload_type.clone().unwrap_or_else(|| "auto".to_string())];
            ui.horizontal(|ui| {
                row_label(ui, p, "SHJ 回传类型");
                let label = match self.forced_upload_type.as_deref() {
                    Some(t) => format!("{t}（--type 指定）"),
                    None => "自动识别（全部类型）".to_string(),
                };
                ui.label(theme::body(&label, p));
            });
        } else if has_int {
            // 只勾视源：固定只读 OA3，不显示 SHJ 的自动识别下拉
            ui.horizontal(|ui| {
                row_label(ui, p, "回传类型");
                ui.label(theme::body("etest(OA3)", p));
            });
        }
    }

    fn config_panel(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if !self.panel_open {
            if ui.add(egui::Button::new(theme::body("展开", p)).min_size(egui::vec2(56.0, BTN_H))).clicked() {
                self.panel_open = true;
            }
            return;
        }
        // 视图控制（非配置项，留在主界面）
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(egui::Button::new(theme::body(if self.panel_open { "收起面板" } else { "展开面板" }, p)).min_size(egui::vec2(0.0, BTN_H)))
                .clicked()
            {
                self.panel_open = !self.panel_open;
            }
            if ui
                .add(egui::Button::new(theme::body(if self.dark { "浅色主题" } else { "深色主题" }, p)).min_size(egui::vec2(0.0, BTN_H)))
                .clicked()
            {
                self.dark = !self.dark;
            }
            if ui
                .add(egui::Button::new(theme::body(if self.log_open { "收起日志" } else { "运行日志" }, p)).min_size(egui::vec2(0.0, BTN_H)))
                .clicked()
            {
                self.log_open = !self.log_open;
            }
            if ui
                .add(egui::Button::new(theme::body("重新载入", p)).min_size(egui::vec2(0.0, BTN_H)))
                .clicked()
            {
                let path = crate::core::logfilter::autoconfig::config_path();
                self.cfg = crate::core::logfilter::autoconfig::load_config(&path);
                self.snapshot = self.cfg.clone();
                self.feedback("ok", format!("已重新载入配置：{}", path.display()));
            }
        });
        ui.add_space(6.0);

        // ---- 必要搜索（其余都在「配置」里）----
        match self.mode {
            WorkMode::SnQuery => {
                ui.label(theme::dim("检索：SN / 批次号 / 工单号（逗号分隔，支持 * 通配）", p));
                ui.add(
                    egui::TextEdit::singleline(&mut self.cfg.shj_sn_list)
                        .desired_width(f32::INFINITY)
                        .hint_text("SN / 批次号 / 工单号"),
                );
                ui.horizontal(|ui| {
                    row_label(ui, p, "工站");
                    ui.add(egui::TextEdit::singleline(&mut self.cfg.shj_station).desired_width(104.0).hint_text("全部"));
                    row_label(ui, p, "平台");
                    ui.add(egui::TextEdit::singleline(&mut self.cfg.shj_platform).desired_width(f32::INFINITY).hint_text("全部"));
                });
            }
            WorkMode::Retry => {
                ui.label(theme::dim("目录：递归找 filter_result.xlsx", p));
                ui.add(
                    egui::TextEdit::singleline(&mut self.cfg.root_dir)
                        .desired_width(f32::INFINITY)
                        .hint_text("目录 / 文件路径"),
                );
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(theme::body("浏览目录…", p)).min_size(egui::vec2(96.0, BTN_H))).clicked() {
                        if let Some(d) = pick_folder() {
                            self.cfg.root_dir = d.to_string_lossy().to_string();
                        }
                    }
                    if ui.add(egui::Button::new(theme::body("打开目录", p)).min_size(egui::vec2(88.0, BTN_H))).clicked() {
                        let _ = open_path(&self.cfg.root_dir);
                    }
                });
            }
            _ => {
                ui.label(theme::dim("目录：扫日志（也可直接选单个文件）", p));
                ui.add(
                    egui::TextEdit::singleline(&mut self.cfg.root_dir)
                        .desired_width(f32::INFINITY)
                        .hint_text("目录 / 文件路径"),
                );
                ui.horizontal_wrapped(|ui| {
                    if ui.add(egui::Button::new(theme::body("浏览目录…", p)).min_size(egui::vec2(96.0, BTN_H))).clicked() {
                        if let Some(d) = pick_folder() {
                            self.cfg.root_dir = d.to_string_lossy().to_string();
                        }
                    }
                    if ui.add(egui::Button::new(theme::body("浏览文件…", p)).min_size(egui::vec2(96.0, BTN_H))).clicked() {
                        if let Some(f) = pick_file() {
                            self.cfg.root_dir = f.to_string_lossy().to_string();
                        }
                    }
                    if ui.add(egui::Button::new(theme::body("打开目录", p)).min_size(egui::vec2(88.0, BTN_H))).clicked() {
                        let _ = open_path(&self.cfg.root_dir);
                    }
                });
                if self.mode == WorkMode::Scan {
                    ui.horizontal(|ui| {
                        row_label(ui, p, "关键字");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.cfg.keyword)
                                .desired_width((ui.available_width() - 4.0).max(80.0))
                                .hint_text("如 IT6563"),
                        );
                    });
                    ui.horizontal(|ui| {
                        let inc = self.cfg.mode == "inc";
                        if ui.add(egui::Button::new(theme::body("包含", p)).selected(inc).min_size(egui::vec2(76.0, BTN_H))).clicked() {
                            self.cfg.mode = "inc".into();
                        }
                        if ui
                            .add(egui::Button::new(theme::body("不包含", p)).selected(!inc).min_size(egui::vec2(76.0, BTN_H)))
                            .clicked()
                        {
                            self.cfg.mode = "exc".into();
                        }
                    });
                } else {
                    log_type_combo(ui, p, &mut self.cfg.log_type);
                }
            }
        }

        // 回传档：左侧直接给「回传目标 + 回传类型」（与配置页共用同一组件），不用进配置页也能改
        if matches!(self.mode, WorkMode::Upload | WorkMode::Retry) {
            ui.add_space(6.0);
            self.upload_target_and_type_ui(ui, p);
        }

    }

    /// 全部项目配置（在「配置」窗口里、登录后显示）
    fn settings_body(&mut self, ui: &mut egui::Ui, p: &Palette, part: SettingsPart) {
        let app_dir = self.proc_dir.to_string_lossy().to_string();
        let _ = app_dir;
        ui.add_space(2.0);
        ui.add_space(6.0);

        // ---- 扫描目标（SN 在线查询不扫目录，这一组整块不显示）----
        if part != SettingsPart::Common && self.mode != WorkMode::SnQuery {
        group(ui, p, "扫描目标", "目录或单个文件均可", |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.cfg.root_dir).desired_width(f32::INFINITY).hint_text("目录 / 文件路径"));
            });
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(theme::body("浏览目录…", p)).min_size(egui::vec2(96.0, BTN_H))).clicked() {
                    if let Some(d) = pick_folder() {
                        self.cfg.root_dir = d.to_string_lossy().to_string();
                    }
                }
                if ui.add(egui::Button::new(theme::body("浏览文件…", p)).min_size(egui::vec2(96.0, BTN_H))).clicked() {
                    if let Some(f) = pick_file() {
                        self.cfg.root_dir = f.to_string_lossy().to_string();
                    }
                }
                if ui.add(egui::Button::new(theme::body("打开目录", p)).min_size(egui::vec2(88.0, BTN_H))).clicked() {
                    let _ = open_path(&self.cfg.root_dir);
                }
            });
            // 搜索框：按文件名子串筛（不分大小写），留空=不过滤。和「文件类型」是「与」关系
            let mut enter_start = false;
            ui.horizontal(|ui| {
                ui.label(RichText::new("🔍").size(SIZE_BODY).color(p.text2));
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.cfg.name_filter)
                        .desired_width(f32::INFINITY)
                        .hint_text("搜索文件名包含（留空=不过滤，回车=开始）"),
                );
                resp.clone().on_hover_text("只处理文件名里含这段文字的文件，不分大小写；和下面的「文件类型」同时生效；按回车直接开始");
                // 回车 = 开始（和顶栏那颗按钮同一条路）
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    enter_start = true;
                }
            });
            if enter_start {
                match self.mode {
                    WorkMode::Scan => self.start_scan(),
                    WorkMode::Parse => self.start_filter(false),
                    WorkMode::Upload => self.start_filter(true),
                    WorkMode::Retry => self.start_retry(),
                    WorkMode::SnQuery => self.start_snquery(),
                }
            }
            // 一眼看出填的是「文件」还是「目录」——两种走的是不同分支，选错了要当场知道。
            // 关键：**绝不在 UI 线程做 stat**。扫描目标是 UNC/网络盘时，一次 stat 就是一次网络往返，
            // 每帧 stat 会把界面卡死（用户报的「启动中界面卡死」）。路径变了才发一次后台检测。
            let t = self.cfg.root_dir.trim().to_string();
            {
                let settled = self.root_kind.lock().map(|g| g.0 == t).unwrap_or(true);
                if !settled && !t.is_empty() {
                    if let Ok(mut g) = self.root_kind.lock() {
                        g.0 = t.clone();
                        g.1 = PathKind::Checking;
                    }
                    let slot = std::sync::Arc::clone(&self.root_kind);
                    let probe = t.clone();
                    std::thread::spawn(move || {
                        let k = path_kind(&probe);
                        if let Ok(mut g) = slot.lock() {
                            g.0 = probe;
                            g.1 = k;
                        }
                    });
                }
            }
            let kind = self.root_kind.lock().map(|g| g.1).unwrap_or(PathKind::Missing);
            let (txt, col) = if t.is_empty() {
                ("未选：填/选一个目录，也可以直接选单个文件".to_string(), p.text2)
            } else {
                match kind {
                    // 重传找的是历史结果文件，不提「扩展名过滤」（那套只对日志有意义）
                    PathKind::File => (
                        if self.mode == WorkMode::Retry {
                            "识别：单个结果文件（只处理这一个）".to_string()
                        } else {
                            "识别：单个文件（只处理这一个，不走扩展名过滤）".to_string()
                        },
                        p.ok,
                    ),
                    PathKind::Dir => {
                        let scope = if self.cfg.recursive { "含子目录" } else { "仅本层" };
                        let what = if self.mode == WorkMode::Retry { "找 filter_result.xlsx" } else { "按扩展名过滤" };
                        (format!("识别：目录（{scope}，{what}）"), p.ok)
                    }
                    PathKind::Checking => ("识别中…（网络盘可能要等一下）".to_string(), p.text2),
                    PathKind::Missing => (format!("识别：路径不存在 —— {t}"), p.err),
                }
            };
            ui.label(RichText::new(txt).size(SIZE_SMALL).color(col));
            ui.add_space(2.0);
            // ---- 文件类型过滤（只扫 log / txt 这类）----
            // 点标签就切换进 cfg.extensions（唯一的真源，写回 findany.toml）；「全部」= 空列表 = 不筛
            if self.mode == WorkMode::Retry {
                // 重传不按扩展名扫目录，只认历史结果文件 —— 类型就固定成 xlsx（选择仍在「扫描目标」这一处）
                ui.horizontal_wrapped(|ui| {
                    row_label(ui, p, "文件类型");
                    let _ = ui.selectable_label(true, RichText::new("xlsx").size(SIZE_BODY));
                });
                ui.label(theme::dim("当前：只处理 filter_result.xlsx（xlsx）", p));
            } else {
                ui.horizontal_wrapped(|ui| {
                    row_label(ui, p, "文件类型");
                    let all_on = self.cfg.extensions.is_empty();
                    if ui.selectable_label(all_on, RichText::new("全部").size(SIZE_BODY)).clicked() {
                        self.cfg.extensions.clear();
                    }
                    for t in ["log", "txt", "csv", "json", "xml", "md", "ini"] {
                        let on = self.cfg.extensions.iter().any(|e| e.eq_ignore_ascii_case(t));
                        if ui.selectable_label(on, RichText::new(t).size(SIZE_BODY)).clicked() {
                            if on {
                                self.cfg.extensions.retain(|e| !e.eq_ignore_ascii_case(t));
                            } else {
                                self.cfg.extensions.push(t.to_string());
                                self.cfg.extensions.sort();
                            }
                        }
                    }
                });
                ui.horizontal(|ui| {
                    row_label(ui, p, "自定义");
                    let mut exts = self.cfg.extensions.join(",");
                    if ui
                        .add(egui::TextEdit::singleline(&mut exts).desired_width(f32::INFINITY).hint_text("留空=全部；逗号分隔，如 log,txt"))
                        .changed()
                    {
                        self.cfg.extensions = exts.split(',').map(|s| s.trim().trim_start_matches('.').to_string()).filter(|s| !s.is_empty()).collect();
                    }
                });
                ui.label(theme::dim(if self.cfg.extensions.is_empty() { "当前：全部文件（不按类型过滤）".to_string() } else { format!("当前：只处理 {} 这些类型", self.cfg.extensions.join(" / ")) }, p));
            }
        });
        }

        // ---- 自动运行（左侧独立成组，一眼能看到）----
        if part != SettingsPart::Mode {
        group(ui, p, "自动运行", "改完点「保存配置」写回 findany.toml", |ui| {
            let on = self.cfg.auto_start;
            let mut enable = on;
            // 只在「指针点击」时才接受变更：避免窗口获得焦点时被合成事件/键盘误翻开关
            let resp = ui
                .add(egui::Checkbox::new(&mut enable, RichText::new("启动后自动运行").size(SIZE_BODY).strong()))
                .on_hover_text("勾上后：下次双击打开程序即自动开始（按当前工作模式跑扫描或筛选），跑完按倒计时自动关");
            let user_clicked = resp.clicked() && ui.input(|i| i.pointer.any_click());
            if user_clicked && enable != on {
                self.cfg.auto_start = enable;
                if enable {
                    let mode_txt = if self.mode == WorkMode::Scan { "扫描" } else { "筛选 / 回传" };
                    self.feedback("warn", format!("已开启「启动后自动运行」：下次打开程序将自动{mode_txt}（配置已写入 findany.toml）"));
                } else {
                    self.feedback("info", "已关闭「启动后自动运行」");
                }
            }
            // 「执行完倒计时自动关闭」统一放这里（模式配置里不再重复）
            ui.horizontal(|ui| {
                let mut close = self.cfg.auto_close;
                if ui
                    .checkbox(&mut close, RichText::new("执行完倒计时自动关闭").size(SIZE_BODY))
                    .changed()
                {
                    self.cfg.auto_close = close;
                }
                row_label(ui, p, "倒计时");
                ui.add(egui::DragValue::new(&mut self.cfg.countdown_sec).range(3..=3600).suffix(" s"));
            });
            ui.label(theme::dim(
                if on {
                    "下次启动生效：打开程序即自动开跑，跑完按上面的倒计时关程序"
                } else {
                    "当前关闭启动自动跑：打开程序后停在界面，点顶栏「开始」才跑；跑完按上面的倒计时关程序"
                },
                p,
            ));
        });
        }

        // ---- 通用扫描专属 ----
        if part != SettingsPart::Common {
        if self.mode == WorkMode::Scan {
            group(ui, p, "检索条件", "关键字/包含不包含在主界面，这里只留开关", |ui| {
                ui.checkbox(&mut self.cfg.case_sensitive, RichText::new("关键字大小写敏感").size(SIZE_BODY));
            });
        } else if self.mode == WorkMode::SnQuery {
            // ---- SHJ 在线查询专属 ----
            group(ui, p, "在线检索参数", "检索词/工站/平台在主界面", |ui| {
                ui.horizontal(|ui| {
                    row_label(ui, p, "数据类型");
                    egui::ComboBox::from_id_salt("shj_data_type")
                        .width(170.0)
                        .selected_text(if self.cfg.shj_data_type == crate::core::snquery::DATA_LOG {
                            "完整日志文件"
                        } else {
                            "测试数据"
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.cfg.shj_data_type,
                                crate::core::snquery::DATA_TEST.to_string(),
                                "测试数据",
                            );
                            ui.selectable_value(
                                &mut self.cfg.shj_data_type,
                                crate::core::snquery::DATA_LOG.to_string(),
                                "完整日志文件",
                            );
                        });
                });
                ui.checkbox(&mut self.cfg.shj_auto_export, RichText::new("获取后自动导出").size(SIZE_BODY))
                    .on_hover_text("默认开：查到记录就写 out\\<批次>\\sn_query_result.xlsx（完整日志另外逐条落 logs\\）");
                ui.label(theme::dim(
                    "完整日志文件：逐条下载平台存的原始 .log 到 out\\<批次>\\logs\\；测试数据：只出记录表",
                    p,
                ));
                ui.horizontal_wrapped(|ui| {
                    row_label(ui, p, "最多记录数");
                    ui.add(egui::DragValue::new(&mut self.cfg.shj_limit).range(1..=10_000))
                        .on_hover_text("每个检索词最多取多少条过站记录（1~10000；批次查询建议 10000）");
                    row_label(ui, p, "超时");
                    ui.add(
                        egui::DragValue::new(&mut self.cfg.shj_timeout_sec)
                            .speed(1.0)
                            .range(1.0..=600.0)
                            .suffix(" s"),
                    );
                });
                ui.checkbox(
                    &mut self.cfg.shj_offline_ok,
                    RichText::new("查询失败不判 FAIL（断网只记日志、不拦产线）").size(SIZE_BODY),
                )
                .on_hover_text("默认关闭：查询失败要有人看到。产线无人值守场景可打开，失败只落日志与表格。");
            });
        } else if self.mode == WorkMode::Parse {
            // 日志解析没有额外配置项：判型在主界面，倒计时在「通用配置」
        } else {
            // ---- 数据回传 / 历史结果重传专属：判型 + 回传参数（不显示「启用回传」开关：这两档必然回传）----
            let is_retry = self.mode == WorkMode::Retry;
            let (gtitle, ghint) = if is_retry {
                ("历史结果重传", "filter_result.xlsx")
            } else {
                ("数据回传", "解析 .log 后逐台回传")
            };
            group(ui, p, gtitle, ghint, |ui| {
                // 回传目标 + 回传类型：与主界面左侧共用同一个组件（目标可多选/可全不选不回落；视源固定只读 OA3）
                self.upload_target_and_type_ui(ui, p);
                let has_shj = self.cfg.upload_target_list().iter().any(|t| t == "shj");
                let has_int = self.cfg.upload_target_list().iter().any(|t| t == "intunehelper");
                let _ = is_retry;
                ui.checkbox(&mut self.cfg.dry_run, RichText::new("dry-run（只组包校验，不调 CLI）").size(SIZE_BODY));
                if has_shj {
                    ui.separator();
                    ui.label(theme::body("SHJ服务器", p));
                    // SHJ 观星台：服务端 / 账号在「登录」里；这里配置工站名 / 工站码 / 兜底
                    ui.horizontal(|ui| {
                        row_label(ui, p, "工站名");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.cfg.upload_station_name)
                                .desired_width(140.0)
                                .hint_text("留空=取日志（如 FFT / IFT / OA3）"),
                        )
                        .on_hover_text(
                            "上报的 station_name：必须命中平台「工站 → MES 连接映射」（OA3/IFT/FFT/BFT/BATTERY/PC外观/PC包装1…）。\n\
                             留空 = 自动识别：OA3 判型用 OA3；其它类型取日志「工位任务」（task_tag），缺失取文件名前缀（如 BATTERY）。",
                        );
                        row_label(ui, p, "工站码");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.cfg.upload_station_code)
                                .desired_width(f32::INFINITY)
                                .hint_text("如 OA3→SHJ001（留空=不上报）"),
                        )
                        .on_hover_text(
                            "上报的 details.legacy.station_code：留空不上报（平台不核对）；\n\
                             填了就必须与平台映射里该工站的 station_code 一致，否则被 300 拦截。",
                        );
                    });
                    ui.label(theme::dim(
                        "工站名留空=自动（OA3 判型→OA3；其它取日志工位任务/文件名前缀）；工站码留空=不上报。批次 / 操作员取日志，缺失时用下面兜底",
                        p,
                    ));
                    ui.horizontal(|ui| {
                        row_label(ui, p, "批次号兜底");
                        ui.add(egui::TextEdit::singleline(&mut self.cfg.upload_lot).desired_width(f32::INFINITY))
                            .on_hover_text("日志里没有 mo_lot_no 时用这个值（可留空）");
                    });
                    ui.horizontal(|ui| {
                        row_label(ui, p, "操作员兜底");
                        ui.add(egui::TextEdit::singleline(&mut self.cfg.upload_operator).desired_width(f32::INFINITY))
                            .on_hover_text("日志里没有 worker_no 时用这个值（可留空）");
                    });
                    ui.horizontal(|ui| {
                        row_label(ui, p, "凭证覆盖");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.cfg.shj_secret_key)
                                .password(true)
                                .desired_width(f32::INFINITY)
                                .hint_text("可留空：留空=用登录态；也可填 token"),
                        );
                    });
                }
                if has_int {
                    ui.separator();
                    ui.label(theme::body("视源客户服务器", p));
                    // 接收类型固定只读：视源客户服务器只接收 OA3 数据，其他判型不会发给视源
                    ui.horizontal(|ui| {
                        row_label(ui, p, "接收类型");
                        ui.label(theme::body("etest(OA3)", p));
                    });
                    ui.label(theme::dim("视源客户服务器只接收 OA3 数据，其他判型不会发给视源", p));
                    // 视源客户服务器：通用 CLI（intunehelper_cli.exe）+ SecretKey + 参数模板
                    ui.horizontal(|ui| {
                        row_label(ui, p, "CLI 路径");
                        // 输入框不能吃掉全部宽度：右边还有个「…」选文件按钮
                        let btn_w = 38.0 + ui.spacing().item_spacing.x;
                        let field_w = (ui.available_width() - btn_w).max(80.0);
                        ui.add(
                            egui::TextEdit::singleline(&mut self.cfg.cli_path)
                                .desired_width(field_w)
                                .hint_text("留空=程序目录 intunehelper_cli.exe"),
                        );
                        if ui.add(egui::Button::new(theme::body("…", p)).min_size(egui::vec2(38.0, BTN_H))).clicked() {
                            if let Some(f) = pick_file() {
                                self.cfg.cli_path = f.to_string_lossy().to_string();
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        row_label(ui, p, "SecretKey");
                        ui.add(egui::TextEdit::singleline(&mut self.cfg.intune_secret_key).password(true).desired_width(f32::INFINITY));
                    });
                    ui.horizontal(|ui| {
                        row_label(ui, p, "参数模板");
                        let te = egui::TextEdit::singleline(&mut self.cfg.args)
                            .desired_width(f32::INFINITY)
                            .hint_text("~secret_key~ / ~payload~ / ~sn~");
                        ui.add(te).on_hover_text(
                            "占位符 ~key~：~secret_key~ / ~payload~ / 提取字段。含 ~payload~ 时走参数传 JSON，否则 payload 写 stdin",
                        );
                    });
                }
                ui.horizontal(|ui| {
                    row_label(ui, p, "超时");
                    ui.add(egui::DragValue::new(&mut self.cfg.timeout_sec).speed(1.0).range(5.0..=600.0).suffix(" s"));
                    row_label(ui, p, "重试");
                    ui.add(egui::DragValue::new(&mut self.cfg.max_retries).range(0..=10));
                });
            });
        }
        }

        // ---- 运行参数（并发/编码/内存这些是「扫目录」的旋钮，在线查询用不到）----
        if part != SettingsPart::Mode && self.mode != WorkMode::SnQuery {
        group(ui, p, "运行参数", "", |ui| {
            ui.horizontal(|ui| {
                row_label(ui, p, "并发线程");
                ui.add(egui::Slider::new(&mut self.cfg.threads, 1..=64).show_value(false));
                ui.add(egui::DragValue::new(&mut self.cfg.threads).range(1..=64));
            });
            // 窄面板（360px）下「编码」下拉 + 「超大跳过」一行放不下会把卡片顶出面板，所以可换行
            ui.horizontal_wrapped(|ui| {
                row_label(ui, p, "编码");
                egui::ComboBox::from_id_salt("enc")
                    .width(190.0)
                    .selected_text(match self.cfg.encoding.as_str() {
                        "auto" => "自动探测 (UTF-8 / GBK)",
                        "utf-8" => "UTF-8",
                        "gbk" => "GBK / GB2312",
                        "utf-16" => "UTF-16",
                        "ascii" => "ASCII",
                        other => other,
                    })
                    .show_ui(ui, |ui| {
                        for (label, val) in [
                            ("自动探测 (UTF-8 / GBK)", "auto"),
                            ("UTF-8", "utf-8"),
                            ("GBK / GB2312", "gbk"),
                            ("UTF-16", "utf-16"),
                            ("ASCII", "ascii"),
                        ] {
                            ui.selectable_value(&mut self.cfg.encoding, val.to_string(), label);
                        }
                    });
                row_label(ui, p, "超大跳过");
                ui.add(egui::DragValue::new(&mut self.cfg.max_file_mb).range(1.0..=2048.0).suffix(" MB"));
            });
            // 注意：上面这行是 horizontal_wrapped —— 面板窄到 360px 时「编码」下拉 + 「超大跳过」
            // 一行放不下会把整张卡片顶出面板（右边到顶），换行才是正确处置
            ui.horizontal(|ui| {
                row_label(ui, p, "界面刷新");
                let mut ms = self.cfg.ui_refresh_ms;
                let slider = egui::Slider::new(&mut ms, 0..=2000)
                    .suffix(" ms")
                    .custom_formatter(|v, _| if v == 0.0 { "仅结束时出表".to_string() } else { format!("{v:.0} ms") });
                if ui.add(slider).changed() {
                    self.cfg.ui_refresh_ms = ms;
                }
            })
            .response
            .on_hover_text("扫描/筛选时每隔多久把新结果推一批给表格：数值小=更实时、数值大=更省 CPU；0=只在结束时一次性出表");
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.cfg.recursive, RichText::new("递归子目录").size(SIZE_BODY));
                let copy_label = if self.mode == WorkMode::Scan { "复制命中文件到 out" } else { "留存命中日志" };
                ui.checkbox(&mut self.cfg.copy_files, RichText::new(copy_label).size(SIZE_BODY));
                if self.mode == WorkMode::Scan {
                    ui.checkbox(&mut self.cfg.record_miss, RichText::new("Excel 记录未命中").size(SIZE_BODY));
                }
            });
            ui.separator();
            ui.label(theme::dim("资源控制（服务器上跑就靠这几项压住占用）", p));
            // 每批休眠 + 文件数上限：服务器上跑时的让路与保险丝
            ui.horizontal_wrapped(|ui| {
                row_label(ui, p, "每批休眠");
                ui.add(egui::DragValue::new(&mut self.cfg.throttle_ms).range(0..=5000).suffix(" ms"),
                )
                .on_hover_text("每处理完一批就睡这么久：给 CPU / 磁盘 / 网络盘让路（服务器建议 20~200ms，0=不让）");
                row_label(ui, p, "文件数上限");
                let mut cap = self.cfg.max_files;
                let dv = egui::DragValue::new(&mut cap)
                    .range(0..=100_000_000)
                    .custom_formatter(|v, _| if v == 0.0 { "不限".to_string() } else { format!("{v:.0}") });
                if ui.add(dv).changed() {
                    self.cfg.max_files = cap;
                }
                row_label(ui, p, "缓存行数");
                let mut rows = self.cfg.cache_capacity_rows;
                let dv = egui::DragValue::new(&mut rows)
                    .range(0..=100_000)
                    .custom_formatter(|v, _| if v == 0.0 { "不限".to_string() } else { format!("{v:.0} 行") });
                if ui.add(dv).changed() {
                    self.cfg.cache_capacity_rows = rows;
                }
            })
            .response
            .on_hover_text(
                "文件数上限：最多处理多少个文件，0=不限（防目录跑飞的保险丝）。\n\
                 缓存行数：内存里最多留多少行结果，超出立即淘汰最旧（被淘汰的行可从表格底部「加载更多」拉回）；0=不限。\n\
                 这一项直接决定内存占用 —— 十万份日志按 5000 行缓存的常驻内存约 60MB，不限则会到 GB 级。",
            );
            // 内存上限：百万级目录最怕被系统挤爆（那种死法没有 panic、没有弹窗、日志停在半截）
            ui.horizontal_wrapped(|ui| {
                row_label(ui, p, "内存上限");
                let mut mem = self.cfg.mem_limit_mb;
                let dv = egui::DragValue::new(&mut mem)
                    .range(0..=1_000_000)
                    .suffix(" MB")
                    .custom_formatter(|v, _| if v == 0.0 { "自动(物理内存90%)".to_string() } else { format!("{v:.0} MB") });
                if ui.add(dv).changed() {
                    self.cfg.mem_limit_mb = mem;
                }
                ui.label(theme::dim("到上限主动安全停止（不会被系统挤爆）", p));
            });
            // 分批模式：root_dir 下每个一级子目录各跑一批（百万级目录推荐：内存只跟最大子目录有关）
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.cfg.batch_dirs, RichText::new("按子目录分批").size(SIZE_BODY));
                ui.label(theme::dim("批次名含", p));
                let mut bf = self.cfg.batch_name_filter.clone();
                if ui
                    .add(egui::TextEdit::singleline(&mut bf).desired_width(120.0).hint_text("空=全部"))
                    .changed()
                {
                    self.cfg.batch_name_filter = bf;
                }
            })
            .response
            .on_hover_text("勾上：root_dir 下每个一级子目录各跑一批（整轮一条 R 结论，带批次汇总）；右框只挑名字含该段的子目录");
            ui.horizontal_wrapped(|ui| {
                row_label(ui, p, "进程优先级");
                egui::ComboBox::from_id_salt("prio")
                    .width(150.0)
                    .selected_text(match self.cfg.process_priority.as_str() {
                        "below_normal" => "低于正常",
                        "idle" => "最低（idle）",
                        _ => "正常",
                    })
                    .show_ui(ui, |ui| {
                        for (label, val) in [("正常", "normal"), ("低于正常", "below_normal"), ("最低（idle）", "idle")] {
                            ui.selectable_value(&mut self.cfg.process_priority, val.to_string(), label);
                        }
                    });
                ui.label(theme::dim("重启程序后生效（仅 Windows）", p));
            });
        });
        }

        // ---- 输出 ----
        if part != SettingsPart::Mode {
        group(ui, p, "输出", "批次目录 out/<时间>/", |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.cfg.out_dir).desired_width(f32::INFINITY).hint_text("留空=程序目录 out/"));
            });
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(theme::body("浏览…", p)).min_size(egui::vec2(80.0, BTN_H))).clicked() {
                    if let Some(d) = pick_folder() {
                        self.cfg.out_dir = d.to_string_lossy().to_string();
                    }
                }
                if ui.add(egui::Button::new(theme::body("打开输出目录", p)).min_size(egui::vec2(120.0, BTN_H))).clicked() {
                    self.open_out_dir();
                }
            });
        });
        }

        // ---- 动作 ----
        // 操作反馈条：任何操作（点击/校验失败/启动中/完成/失败）都在这里出字，带级别配色
        {
            let (text, lvl) = self.status.clone();
            let color = match lvl {
                "err" => p.err,
                "warn" => p.warn,
                "ok" => p.ok,
                _ => p.text2,
            };
            let icon = match lvl {
                "err" => "✖",
                "warn" => "▲",
                "ok" => "✔",
                _ => "●",
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(icon).size(SIZE_BODY).color(color));
                ui.label(RichText::new(&text).size(SIZE_SMALL).color(color));
            });
        }
        // 程序目录 / 字体 / 操作反馈：环境信息，只在「通用配置」出现（各模式页不重复）
        if part != SettingsPart::Mode {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                // 开始/停止已移到顶栏（固定宽度，不被面板压缩）；这里只留次要动作
                if ui.add(egui::Button::new(theme::body("打开程序目录", p)).min_size(egui::vec2(130.0, BTN_H + 2.0))).clicked() {
                    let _ = open_path(&self.proc_dir.to_string_lossy());
                }
            });
            ui.add_space(4.0);
            ui.label(theme::dim(format!("程序目录：{}", self.proc_dir.display()), p));
            if !self.font_note.is_empty() {
                ui.label(theme::dim(format!("中文字体：{}", self.font_note), p));
            }
        }
    }
}

impl FindanyApp {
    // ---------- 右侧结果区 ----------

    fn result_area(&mut self, ui: &mut egui::Ui, p: &Palette) {
        // 在线查询的行/统计口径与日志不同（没有文件、没有回传），单独一块渲染，
        // 但用的仍是同一个 result_area 位置与同一套 stat/表格实现 —— 界面还是一套。
        if self.mode == WorkMode::SnQuery {
            self.sn_result_area(ui, p);
            return;
        }
        // 实时计数从共享句柄读（不受分批节流影响，进度条与统计数字始终跟手）
        // **两个模式共用这一条**：同一个句柄、同一份 progress
        let (live_done, live_total, live_pct, live_extracted, live_unknown, live_hit, live_miss, live_skip, running_secs) =
            match &self.running {
                Running::Filter { t0, handle, .. } => {
                    let p = handle.progress();
                    (
                        p.done,
                        p.total,
                        p.pct,
                        p.extracted,
                        p.unknown,
                        p.hit,
                        p.miss,
                        p.skipped,
                        t0.elapsed().as_secs_f64(),
                    )
                }
                Running::Idle => (0, 0, 0.0, 0, 0, 0, 0, 0, 0.0),
                // 在线查询在上面已经单独渲染（sn_result_area），这里只是让 match 合法
                Running::SnQuery { .. } => (0, 0, 0.0, 0, 0, 0, 0, 0, 0.0),
            };
        // 重传是「每个 xlsx 一行」，计数口径与筛选一致（回传成功 / 失败），跟扫描的命中 / 未命中不搭边
        let is_retry = self.mode == WorkMode::Retry;
        let is_filter = self.is_log_mode();
        let running = self.running();
        // 运行中读实时计数；结束后读 summary（三个模式的计数都在同一个 FilterSummary 里）
        let (a, b, c) = if running {
            if is_filter {
                (live_extracted, live_unknown, live_skip)
            } else {
                (live_hit, live_miss, live_skip)
            }
        } else if is_filter {
            (self.summary.extracted, self.summary.unknown, self.summary.skipped)
        } else {
            (self.summary.hit, self.summary.miss, self.summary.skipped)
        };
        let elapsed = self.summary.elapsed;
        // 回传成功 / 冲突 / 失败：运行中直接从 handle 的 Atomic 读（跟手），结束后读 summary
        let (up_ok, up_conflict, up_fail) = match &self.running {
            Running::Filter { handle, .. } => (
                handle.upload_ok.load(Ordering::Relaxed),
                handle.upload_conflict.load(Ordering::Relaxed),
                handle.upload_fail.load(Ordering::Relaxed),
            ),
            _ => (self.summary.upload_ok, self.summary.upload_conflict, self.summary.upload_fail),
        };

        ui.horizontal(|ui| {
            if is_retry {
                // 重传没有「命中」这回事，看的就是回传结果本身
                stat(ui, p, "回传成功", &up_ok.to_string(), p.ok);
                stat(ui, p, "回传失败", &up_fail.to_string(), if up_fail > 0 { p.err } else { p.text2 });
                stat(ui, p, "冲突(人工)", &up_conflict.to_string(), p.warn);
            } else {
                stat(ui, p, if is_filter { "提取成功" } else { "命中" }, &a.to_string(), p.ok);
                stat(ui, p, if is_filter { "未知类型" } else { "未命中" }, &b.to_string(), p.text2);
                stat(ui, p, "跳过", &c.to_string(), p.warn);
            }
            let total_files = if running { live_total } else { self.summary.total };
            // 遍历阶段总数还是 0：显式提示「正在统计」，避免看着像卡住
            let total_txt = if running && total_files == 0 { "统计中…".to_string() } else { total_files.to_string() };
            stat(ui, p, "文件总数", &total_txt, p.text);
            // 目录统计（统计阶段落到索引里；completed 后下次复用、不再重新遍历）
            let (idx_dirs, idx_subs, idx_ready) = match &self.running {
                Running::Filter { handle, .. } => (
                    handle.idx_dirs.load(Ordering::Relaxed),
                    handle.idx_sub_dirs.load(Ordering::Relaxed),
                    handle.idx_ready.load(Ordering::Relaxed),
                ),
                Running::Idle => (self.summary.idx_dirs, self.summary.idx_sub_dirs, self.summary.idx_dirs > 0),
                Running::SnQuery { .. } => (0, 0, false),
            };
            if idx_dirs > 0 || idx_subs > 0 {
                stat(
                    ui,
                    p,
                    if idx_ready { "目录（已统计）" } else { "目录（统计中）" },
                    &format!("{}（子目录 {}）", idx_dirs, idx_subs),
                    if idx_ready { p.text } else { p.warn },
                );
            }
            // 回传成功 / 失败：只在数据回传档重复显示（扫描没有回传概念；重传上面已经显示过）
            if self.mode == WorkMode::Upload {
                stat(ui, p, "回传成功", &up_ok.to_string(), p.ok);
                stat(ui, p, "回传失败", &up_fail.to_string(), if up_fail > 0 { p.err } else { p.text2 });
            }
            stat(ui, p, if running { "已用时" } else { "耗时" }, &format!("{:.2}s", if running { running_secs } else { elapsed }), p.info);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Running::Filter { handle, up_total, up_index, up_pct, sn, status, .. } = &self.running {
                    // 实时累计：直接读 worker 的 AtomicUsize（每帧都是最新值）──
                    // 不必等 Done 事件就能看到「成功 / 冲突 / 失败 / dry-run」当场在变。
                    let ok = handle.upload_ok.load(Ordering::Relaxed);
                    let conflict = handle.upload_conflict.load(Ordering::Relaxed);
                    let fail = handle.upload_fail.load(Ordering::Relaxed);
                    let dry = handle.upload_dry.load(Ordering::Relaxed);
                    let ran = ok + conflict + fail + dry;
                    if *up_total > 0 {
                        ui.label(theme::dim(format!("回传 {}/{}  {}  {}", up_index, up_total, sn, status), p));
                        ui.add(egui::ProgressBar::new((*up_pct as f32 / 100.0).clamp(0.0, 1.0)).desired_width(140.0));
                    }
                    if ran > 0 {
                        ui.label(theme::dim(
                            format!(
                                "已回传 {}：✓{} ⚠{} ✗{}{}",
                                ran, ok, conflict, fail,
                                if dry > 0 { format!(" / dry-run {}", dry) } else { String::new() }
                            ),
                            p,
                        ));
                    }
                }
                let bar = if live_total > 0 { format!("{live_done}/{live_total}") } else { String::new() };
                ui.add(egui::ProgressBar::new((live_pct as f32 / 100.0).clamp(0.0, 1.0)).desired_width(180.0).text(bar));
            });
        });
        ui.add_space(6.0);
        // 结果表跟随最新一行（运行中默认开；用户自己拖滚动条就自动关掉，不抢操作）
        ui.horizontal(|ui| {
            let mut follow = self.follow_tail;
            if ui.checkbox(&mut follow, RichText::new("跟随最新（自动滚到底）").size(SIZE_SMALL)).changed() {
                self.follow_tail = follow;
            }
            ui.label(theme::dim(
                if self.running() {
                    "运行中：表格边跑边增长"
                } else {
                    "结束后可自由滚动/排序"
                },
                p,
            ));
            // 中途停止 / 想留档时：把表格里现有的数据直接落盘（走的还是正式产物那条路）
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let n = self.filter_items.len();
                let tip = if n == 0 {
                    "表格里还没有数据"
                } else {
                    "把当前表格里的数据写成产物（批次目录 + Excel + 审计 CSV），中途停止也能留档"
                };
                if ui
                    .add_enabled(n > 0, egui::Button::new(theme::body("导出当前数据", p)).min_size(egui::vec2(130.0, BTN_H)))
                    .on_hover_text(tip)
                    .clicked()
                {
                    self.export_now();
                }
                if ui.add(egui::Button::new(theme::body("打开输出目录", p)).min_size(egui::vec2(130.0, BTN_H))).clicked() {
                    self.open_out_dir();
                }
                // 历史结果重传：**选目录 + 递归**（输出根→历次批次一次全跑）。
                // 只重传「回传状态为空/失败/dry-run」的行；已过站、已存在记录（含重复过站）等成功行跳过，结果写回各自原 xlsx（写前自动备份）。
                if self.mode == WorkMode::Upload
                    && ui
                        .add(egui::Button::new(theme::body("从历史结果重传", p)).min_size(egui::vec2(140.0, BTN_H)))
                        .on_hover_text(
                            "选一个目录（输出根 / 某个批次目录），递归找里面所有 filter_result.xlsx：\n\
                             只重传「回传状态为空 / 失败 / dry-run」的行；已过站、已存在记录（含重复过站）等成功行跳过。\n\
                             回传参数用当前界面配置；结果写回各自原文件（写前自动备份 .bak-时间戳）。",
                        )
                        .clicked()
                {
                    self.retry_from_history();
                }
            });
        });
        ui.separator();
        if is_filter {
            if self.upload_on() {
                let s = &self.summary;
                let ran = (s.upload_ok + s.upload_conflict + s.upload_fail) > 0;
                let txt = if !self.running() && ran {
                    format!("回传结果：成功 {} / 冲突 {} / 失败 {}{}", s.upload_ok, s.upload_conflict, s.upload_fail, if s.upload_dry > 0 { format!(" / dry-run {}", s.upload_dry) } else { String::new() })
                } else if self.running() {
                    "回传进行中…".to_string()
                } else {
                    format!("回传：{}", if self.cfg.dry_run { "dry-run 演练" } else { "等待开始" })
                };
                let color = if !self.running() && ran && s.upload_fail == 0 && s.upload_conflict == 0 { p.ok } else if s.upload_fail > 0 { p.err } else { p.text2 };
                ui.label(RichText::new(txt).size(SIZE_SMALL).color(color));
            }
            let changed = self.rows_changed;
            if self.mode == WorkMode::Retry {
                // 独立模式：结果是「每个 xlsx 一行」
                retry_table(ui, p, &self.filter_items, self.follow_tail, "retry_table", changed);
            } else {
                filter_table(ui, p, &self.filter_items, self.follow_tail, "filter_table", changed);
            }
        } else {
            // 扫描与筛选**同一条管道、同一份行数据**（Vec<Map>），只是这里的列定义不同
            let changed = self.rows_changed;
            scan_table(ui, p, &self.filter_items, self.follow_tail, "scan_table", changed);
        }
        // 表格底部「加载更多」：两个模式**共用同一个池与同一段渲染** ──
        // 池里有被缓存上限淘汰的旧行时露出按钮，点了拉回插到表头（下标整体偏移，须重建索引）。
        if let Some(pool) = self.row_pool.clone() {
            let pool_len = pool.pool_len();
            if pool_len > 0 {
                ui.horizontal(|ui| {
                    let step = pool_len.min(self.cfg.cache_capacity_rows.max(1) as usize);
                    let label = load_more_label(pool_len, step);
                    if ui
                        .add(egui::Button::new(theme::body(&label, p)).min_size(egui::vec2(220.0, BTN_H)))
                        .clicked()
                    {
                        let moved = pool.take_more(step);
                        if !moved.is_empty() {
                            self.filter_items.splice(0..0, moved);
                            self.rebuild_filter_index();
                            self.rows_changed = true;
                            self.need_repaint = true;
                        }
                    }
                });
            }
        }
    }

    /// 「SN 在线查询」的结果区：统计条 + 进度 + 表格 + 导出（与另三档同一版式）。
    ///
    /// 统计直接按表格行数现算（行 = 一个 SN），所以「运行中」也在实时变，不需要额外的原子计数；
    /// 进度条与当前 SN 从 worker 句柄读（不受事件通道堆积影响）。
    fn sn_result_area(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let running = self.running();
        let (done, total, cur_sn, cur_st, running_secs) = match &self.running {
            Running::SnQuery { handle, t0, .. } => {
                let (d, t, s, st) = handle.progress();
                (d, t, s, st, t0.elapsed().as_secs_f64())
            }
            _ => (0, 0, String::new(), String::new(), 0.0),
        };
        // 行状态现算：已过站 / 未找到 / 查询失败；过站里再分通过 / 未通过
        let (mut c_rec, mut c_none, mut c_err, mut c_pass, mut c_fail) = (0usize, 0usize, 0usize, 0usize, 0usize);
        for r in &self.filter_items {
            match sval(r, "state").as_str() {
                "已过站" => {
                    c_rec += 1;
                    match sval(r, "result").as_str() {
                        "通过" => c_pass += 1,
                        "未通过" => c_fail += 1,
                        _ => {}
                    }
                }
                "未找到" => c_none += 1,
                "查询失败" => c_err += 1,
                _ => {}
            }
        }
        let kw_total = crate::core::snquery::parse_sn_list(&self.cfg.shj_sn_list).len();
        let elapsed = self.sn_out.as_ref().map(|o| o.elapsed).unwrap_or(0.0);
        let (logs_ok, logs_missing, sns) = self
            .sn_out
            .as_ref()
            .map(|o| (o.logs_ok, o.logs_missing, o.sns))
            .unwrap_or((0, 0, 0));
        ui.horizontal(|ui| {
            stat(ui, p, "记录数", &c_rec.to_string(), p.ok);
            stat(ui, p, "通过 / 未通过", &format!("{c_pass} / {c_fail}"), if c_fail > 0 { p.warn } else { p.ok });
            stat(ui, p, "SN 台数", &sns.to_string(), p.info);
            stat(ui, p, "未找到", &c_none.to_string(), p.text2);
            stat(ui, p, "查询失败", &c_err.to_string(), if c_err > 0 { p.err } else { p.text2 });
            if logs_ok + logs_missing > 0 {
                stat(
                    ui,
                    p,
                    "日志 下载/缺失",
                    &format!("{logs_ok} / {logs_missing}"),
                    if logs_missing > 0 { p.warn } else { p.ok },
                );
            }
            stat(
                ui,
                p,
                if running { "检索词 / 已完成" } else { "检索词" },
                &if running { format!("{kw_total} / {done}") } else { kw_total.to_string() },
                p.info,
            );
            stat(
                ui,
                p,
                if running { "已用时" } else { "耗时" },
                &format!("{:.2}s", if running { running_secs } else { elapsed }),
                p.info,
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if running {
                    if !cur_sn.is_empty() {
                        ui.label(theme::dim(format!("当前：{cur_sn} {cur_st}"), p));
                    }
                    let pct = if total > 0 { done as f32 / total as f32 } else { 0.0 };
                    ui.add(
                        egui::ProgressBar::new(pct.clamp(0.0, 1.0))
                            .desired_width(180.0)
                            .text(format!("{done}/{total}")),
                    );
                } else if let Some(out) = &self.sn_out {
                    // 收尾后把结论摆出来（与 R 行同口径）
                    let (content, ok) = crate::core::snquery::verdict(out, self.cfg.shj_offline_ok);
                    let _ = content;
                    ui.label(
                        RichText::new(if ok { "结论：PASS" } else { "结论：FAIL" })
                            .size(SIZE_SMALL)
                            .strong()
                            .color(if ok { p.ok } else { p.err }),
                    );
                }
            });
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let mut follow = self.follow_tail;
            if ui.checkbox(&mut follow, RichText::new("跟随最新（自动滚到底）").size(SIZE_SMALL)).changed() {
                self.follow_tail = follow;
            }
            ui.label(theme::dim(
                if running { "查询中：一行一个 SN，边查边出" } else { "结束后可自由滚动查看" },
                p,
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let n = self.filter_items.len();
                if ui
                    .add_enabled(n > 0, egui::Button::new(theme::body("导出当前数据", p)).min_size(egui::vec2(130.0, BTN_H)))
                    .on_hover_text("写成批次目录 + sn_query_result.xlsx（列与界面表格一致）")
                    .clicked()
                {
                    self.export_now();
                }
                if ui.add(egui::Button::new(theme::body("打开输出目录", p)).min_size(egui::vec2(130.0, BTN_H))).clicked() {
                    self.open_out_dir();
                }
            });
        });
        ui.separator();
        let changed = self.rows_changed;
        sn_table(ui, p, &self.filter_items, self.follow_tail, "sn_table", changed);
    }

    // ---------- 底部日志条 ----------

    fn log_bar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.horizontal(|ui| {
            let (lvl, msg) = self.logs.last().map(|(_, l, m)| (l.clone(), m.clone())).unwrap_or(("info".into(), "(无日志)".into()));
            let color = match lvl.as_str() {
                "err" => p.err,
                "warn" => p.warn,
                "ok" => p.ok,
                _ => p.info,
            };
            ui.label(RichText::new("●").size(SIZE_SMALL).color(color));
            ui.label(RichText::new(truncate(&msg, 150)).size(SIZE_SMALL).color(p.text2));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("清空").clicked() {
                    self.logs.clear();
                }
                if ui.small_button(if self.log_open { "收起" } else { "展开" }).clicked() {
                    self.log_open = !self.log_open;
                }
            });
        });
    }

    /// 启动/登录后检查到新版本时的升级弹窗（与 SHJ 客户端同显示操作：立即升级/稍后/下次不再提醒；强制更新不可跳过）
    fn update_prompt_window(&mut self, ctx: &egui::Context, p: &Palette) {
        if !self.update.upgrade_prompt { return; }
        let mut do_update = false;
        let mut do_install = false;
        let mut later = false;
        let mut skip = false;
        egui::Window::new("发现新版本")
            .id(egui::Id::new("findany_startup_upgrade_prompt"))
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(540.0)
            .show(ctx, |ui| {
                ui.label(RichText::new(format!("发现新版本 v{}", self.update.latest)).size(18.0).strong());
                if self.update.mandatory {
                    ui.colored_label(p.err, "此版本为强制更新：请立即升级，升级完成后才能继续使用");
                } else {
                    ui.label("有新版本可用，是否现在在线升级？点「立即升级」将自动下载、安装并重启；也可点「稍后」或「下次不再提醒」跳过（稍后可在「项目配置 → 客户端更新」手动更新）");
                }
                if !self.update.channel.is_empty() || self.update.size_bytes > 0 {
                    ui.label(RichText::new(format!(
                        "通道：{}  大小：{}",
                        if self.update.channel.is_empty() { "-" } else { &self.update.channel },
                        if self.update.size_bytes > 0 { format!("{:.1} MB", self.update.size_bytes as f64 / 1048576.0) } else { "-".into() }
                    )).size(SIZE_SMALL).color(p.text2));
                }
                if !self.update.notes.is_empty() {
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(&self.update.notes).size(SIZE_SMALL)).wrap().selectable(true));
                    });
                }
                if !self.update.err.is_empty() {
                    ui.add_space(4.0);
                    ui.colored_label(p.err, format!("✖ {}", self.update.err));
                }
                if self.update.updating || (self.update.update_progress > 0.0 && self.update.update_progress < 1.0) {
                    ui.add_space(6.0);
                    let frac = if self.update.update_progress.is_finite() { self.update.update_progress.clamp(0.0, 1.0) } else { 0.0 };
                    ui.add(egui::ProgressBar::new(frac).desired_width(f32::INFINITY).desired_height(16.0).animate(self.update.updating).text(format!("{:.0}%", frac * 100.0)));
                    if !self.update.update_msg.is_empty() {
                        ui.label(RichText::new(&self.update.update_msg).size(SIZE_SMALL).color(p.text2));
                    }
                } else if !self.update.update_msg.is_empty() && self.update.staged_dir.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new(&self.update.update_msg).size(SIZE_SMALL).color(p.text2));
                }
                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    if !self.update.staged_dir.is_empty() {
                        if self.update.auto_install_pending {
                            ui.spinner();
                            ui.label(RichText::new("正在自动安装并重启客户端…").size(SIZE_SMALL).color(p.text2));
                        } else if ui.button(RichText::new(format!("重启并安装 v{}", self.update.latest)).color(p.ok)).clicked() && !self.update.updating {
                            do_install = true;
                        }
                    } else if !self.update.updating {
                        if ui.add_enabled(!self.update.busy, egui::Button::new(RichText::new("立即升级").color(p.ok)).fill(p.ok.gamma_multiply(0.15))).clicked() {
                            do_update = true;
                        }
                    }
                    if self.update.updating {
                        ui.spinner();
                        ui.label(RichText::new(format!("正在处理（{}）…", if self.update.update_stage.is_empty() { "下载" } else { &self.update.update_stage })).size(SIZE_SMALL).color(p.text2));
                    }
                    if !self.update.mandatory {
                        if ui.add_enabled(!self.update.updating, egui::Button::new("稍后")).clicked() { later = true; }
                        if ui.add_enabled(!self.update.updating, egui::Button::new("下次不再提醒")).on_hover_text("忽略此版本的启动弹窗；观星台发布更新版本或强制更新时会再次提示").clicked() { skip = true; }
                    }
                });
            });
        if do_update {
            if let Some(api) = self.update_api() { self.update.spawn_update(api); }
        }
        if do_install {
            if let Err(e) = self.update.start_installer() { self.update.err = e; }
        }
        if later { self.update.dismiss_later(); }
        if skip { self.update.skip_this_version(); }
    }

    /// 项目配置 → 客户端更新页（与 SHJ 客户端同一套显示/操作：本机版本、最新版本、自动检查间隔、检查更新、立即更新、进度条、更新说明）
    fn update_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        use crate::core::selfupdate::{is_newer, APP_KEY, LOCAL_VERSION};
        self.update.load_prefs();
        let api = self.update_api();
        if api.is_some() && self.update.should_auto_check() {
            self.update.auto_tried = true;
            if let Some(a) = api.clone() { self.update.spawn_check(a); }
        }
        let server = if self.update_api().is_some() { Some(self.cfg.shj_base_url.trim().to_string()) } else { None };
        let has_newer = self.update.has_newer();
        egui::Grid::new("findany_update_versions").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            row_label(ui, p, "本机版本：");
            ui.label(RichText::new(LOCAL_VERSION).strong());
            ui.end_row();
            row_label(ui, p, "本机类型：");
            let os = if cfg!(target_os = "windows") { "windows" } else if cfg!(target_os = "macos") { "macos" } else { "linux" };
            let arch = match std::env::consts::ARCH { "x86_64" => "x86_64", "aarch64" => "arm64", "x86" => "x86", "loongarch64" => "loongarch", _ => "all" };
            ui.label(RichText::new(format!("{APP_KEY} / {os} / {arch} / auto / all")).color(p.text2));
            ui.end_row();
            row_label(ui, p, "观星台：");
            ui.label(server.clone().unwrap_or_else(|| "（未登录 / 未连接）".into()));
            ui.end_row();
            row_label(ui, p, "最新版本：");
            if self.update.latest.is_empty() {
                ui.label(RichText::new("—（点「检查更新」）").color(p.text2));
            } else {
                ui.label(RichText::new(format!("{}  {}", self.update.latest, if has_newer { "← 有新版本" } else { "（已是最新）" })).color(if has_newer { p.warn } else { p.ok }).strong());
            }
            ui.end_row();
            if !self.update.pub_date.is_empty() {
                row_label(ui, p, "发布时间：");
                ui.label(&self.update.pub_date);
                ui.end_row();
            }
            if !self.update.checked_at.is_empty() {
                row_label(ui, p, "上次检查：");
                ui.label(RichText::new(&self.update.checked_at).color(p.text2));
                ui.end_row();
            }
        });
        ui.add_space(4.0);
        let mut changed = false;
        let mut auto = self.update.auto_check;
        ui.horizontal(|ui| {
            if ui.checkbox(&mut auto, "自动检查更新").changed() { self.update.auto_check = auto; changed = true; }
            ui.add_space(12.0);
            ui.label("间隔");
            let mut iv = self.update.interval_min as i64;
            if ui.add(egui::DragValue::new(&mut iv).range(5..=(24 * 60)).suffix(" 分钟").speed(5.0)).changed() {
                self.update.interval_min = iv.clamp(5, 24 * 60) as u32;
                changed = true;
            }
            ui.label(RichText::new("（本地偏好，存于程序目录 update_prefs.json）").size(SIZE_SMALL).color(p.text2));
        });
        if changed {
            if let Err(e) = self.update.save_prefs() { self.update.err = e; }
        }
        ui.add_space(4.0);
        let mut check = false;
        let mut do_update = false;
        let mut do_install = false;
        let mut open_site = false;
        let has_api = self.update_api().is_some();
        let staged = !self.update.staged_dir.is_empty();
        let updating = self.update.updating;
        let busy = self.update.busy;
        let download_url_empty = self.update.download_url.trim().is_empty();
        let latest_json = self.update.latest_json.clone();
        ui.horizontal(|ui| {
            if ui.add_enabled(has_api && !busy, egui::Button::new("检查更新")).clicked() { check = true; }
            if has_newer && !download_url_empty {
                if staged {
                    if ui.add_enabled(!updating, egui::Button::new(format!("重启并安装 v{}", self.update.latest))).clicked() { do_install = true; }
                } else if ui.add_enabled(!updating, egui::Button::new("立即更新")).clicked() {
                    do_update = true;
                }
            } else if !latest_json.is_empty() && ui.button("打开更新站").clicked() {
                open_site = true;
            }
            if busy { ui.spinner(); ui.label("检查中…"); }
            if updating { ui.spinner(); ui.label(RichText::new(&self.update.update_msg).size(SIZE_SMALL)); }
        });
        if updating || (self.update.update_progress > 0.0 && self.update.update_progress < 1.0) {
            let frac = if self.update.update_progress.is_finite() { self.update.update_progress.clamp(0.0, 1.0) } else { 0.0 };
            ui.add_space(4.0);
            ui.add(egui::ProgressBar::new(frac).desired_width(420.0).desired_height(16.0).animate(updating).text(format!("{:.0}%", frac * 100.0)));
            if !self.update.update_msg.is_empty() {
                ui.label(RichText::new(&self.update.update_msg).size(SIZE_SMALL).color(p.text2));
            }
        }
        if !has_api {
            ui.label(RichText::new("未登录 SHJ：请先登录后再点「检查更新」").color(p.warn));
        }
        if !self.update.latest.is_empty() && !has_newer {
            let same = self.update.latest.trim() == LOCAL_VERSION.trim();
            if !same && is_newer(LOCAL_VERSION, &self.update.latest) {
                ui.label(RichText::new("注意：服务端发布的版本号比本机低 —— 请在观星台「客户端更新」上传不低于本机版本的 findany 更新包。").size(SIZE_SMALL).color(p.warn));
            }
        }
        if check {
            if let Some(a) = self.update_api() { self.update.auto_tried = true; self.update.spawn_check(a); }
        }
        if do_update {
            if let Some(a) = self.update_api() { self.update.spawn_update(a); }
        }
        if do_install {
            if let Err(e) = self.update.start_installer() { self.update.err = e; }
        }
        if open_site {
            let url = latest_json.trim_end_matches('/').to_string();
            let url = url.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or(url);
            ui.ctx().open_url(egui::OpenUrl::new_tab(&url));
        }
        if !self.update.update_msg.is_empty() && !updating && staged == false {
            ui.add_space(6.0);
            ui.label(RichText::new(format!("● {}", self.update.update_msg)).size(SIZE_SMALL).color(p.ok));
        }
        if !self.update.notes.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new("更新说明").strong());
            ui.label(&self.update.notes);
        }
        if !self.update.err.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new(format!("✖ {}", self.update.err)).color(p.err));
        }
        ui.add_space(8.0);
        ui.label(RichText::new("说明：观星台「客户端更新」上传并发布 findany 新版本后，本页/启动登录后自动检查到新版本；点「立即更新」显示下载进度条，自动完成 SHA-256 校验、解压暂存，并由独立更新器自动备份旧文件、替换并重启（失败自动回滚，保留 findany.toml、logs、out、update_prefs.json 等本机数据）。").size(SIZE_SMALL).color(p.text2));
    }

    fn log_window(&mut self, ctx: &egui::Context, p: &Palette) {
        if !self.log_open {
            return;
        }
        let mut open = true;
        egui::Window::new("运行日志")
            .open(&mut open)
            .default_size([820.0, 420.0])
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                    for (t, lvl, msg) in &self.logs {
                        let color = match lvl.as_str() {
                            "err" => p.err,
                            "warn" => p.warn,
                            "ok" => p.ok,
                            _ => p.text2,
                        };
                        ui.label(RichText::new(format!("{t} [{}] {msg}", lvl.to_uppercase())).size(SIZE_SMALL).color(color));
                    }
                });
            });
        if !open {
            self.log_open = false;
        }
    }

    /// 续跑询问窗口：点开始时发现上次没跑完 → 让主上定「继续上次」还是「从头开始」。
    /// 每次问（主上定的），不自动续也不自动清。
    fn resume_window(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(prompt) = self.resume_prompt.take() else { return };
        let mut decided: Option<bool> = None; // Some(true)=继续 Some(false)=从头
        egui::Window::new("发现未完成的任务")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(RichText::new("上次的任务没跑完").size(SIZE_HEAD).strong());
                ui.label(
                    RichText::new(format!(
                        "{}：已处理 {}/{}",
                        crate::core::logfilter::resume::mode_label(&prompt.node.mode),
                        prompt.node.done,
                        prompt.node.total
                    ))
                    .size(SIZE_SMALL)
                    .color(p.text2),
                );
                if !prompt.node.root_dir.is_empty() {
                    ui.label(theme::dim(format!("目录：{}", prompt.node.root_dir), p));
                }
                if !prompt.node.updated_at.is_empty() {
                    ui.label(theme::dim(format!("最后更新：{}", prompt.node.updated_at), p));
                }
                if !prompt.node.done_dirs.is_empty() {
                    ui.label(theme::dim(
                        format!(
                            "已跑完 {} 个文件夹（续跑时整份跳过；没跑完的那个会重跑一遍）",
                            prompt.node.done_dirs.len()
                        ),
                        p,
                    ));
                }
                ui.label(theme::dim("继续：把上次的行载回表格，只跑剩下的文件夹（已跑完的跳过）", p));
                ui.label(theme::dim("从头开始：丢掉旧进度，所有文件重新跑一遍", p));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(egui::Button::new(theme::body("继续上次", p)).min_size(egui::vec2(120.0, BTN_H)))
                        .clicked()
                    {
                        decided = Some(true);
                    }
                    if ui
                        .add(egui::Button::new(theme::body("从头开始", p)).min_size(egui::vec2(120.0, BTN_H)))
                        .clicked()
                    {
                        decided = Some(false);
                    }
                });
            });
        match decided {
            Some(true) => {
                // 续跑：行数据在节点指向的 JSONL 里（节点只有指针），跳过已处理文件
                let mut rcfg = prompt.rcfg.clone();
                // 跳过粒度 = **文件夹**：上次跑完的文件夹整份跳过（没跑完的那个会重跑一遍）
                rcfg.skip_dirs = prompt.node.done_dirs.iter().cloned().collect();
                self.push_log(
                    "info",
                    &format!(
                        "继续上次任务（{}）：已处理 {}/{}，跳过已完成的文件",
                        crate::core::logfilter::resume::mode_label(&prompt.node.mode),
                        prompt.node.done,
                        prompt.node.total
                    ),
                );
                let node = prompt.node.clone();
                self.launch_run(rcfg, prompt.scan_mode, Some(&node));
            }
            Some(false) => {
                // 从头：节点与数据文件都清掉；目录统计（索引）也清掉，下次重新统计
                crate::core::logfilter::resume::clear_node(&prompt.rcfg.out_dir, &prompt.rcfg.mode);
                let fp = crate::core::logfilter::resume::task_fingerprint(&prompt.rcfg);
                crate::core::logfilter::treeindex::clear_index(&prompt.rcfg.out_dir, &fp);
                if !prompt.node.data_file.is_empty() {
                    let _ = std::fs::remove_file(&prompt.node.data_file);
                }
                self.push_log("warn", "已丢弃上次的进度，从头开始跑");
                self.launch_run(prompt.rcfg, prompt.scan_mode, None);
            }
            None => {
                // 还没点：放回去，下一帧继续显示
                self.resume_prompt = Some(prompt);
            }
        }
    }

    fn countdown_window(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(sec) = self.countdown else { return };
        let mut close_now = false;
        let is_retry = self.mode == WorkMode::Retry;
        let is_filter = self.is_log_mode();
        let is_snq = self.mode == WorkMode::SnQuery;
        egui::Window::new("完成")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let title = if is_snq {
                    "在线检索完成"
                } else if is_retry {
                    "历史结果重传完成"
                } else if self.mode == WorkMode::Parse {
                    "日志解析完成"
                } else if self.mode == WorkMode::Upload {
                    "数据回传完成"
                } else {
                    "扫描完成"
                };
                let sub = if is_snq {
                    // 在线检索没有「命中/回传」，结论看「记录 / SN / 未找到 / 失败 / 日志」
                    match &self.sn_out {
                        Some(o) => format!(
                            "记录 {} 条（通过 {} / 未通过 {}），SN {} 台，未找到 {} / 查询失败 {}{}",
                            o.records,
                            o.passed,
                            o.failed,
                            o.sns,
                            o.missing,
                            o.errors,
                            if o.logs_ok + o.logs_missing > 0 {
                                format!("，日志 下载 {} / 缺失 {}", o.logs_ok, o.logs_missing)
                            } else {
                                String::new()
                            }
                        ),
                        None => "在线检索完成".to_string(),
                    }
                } else if is_retry {
                    format!(
                        "回传 成功 {} / 冲突 {} / 失败 {}",
                        self.summary.upload_ok, self.summary.upload_conflict, self.summary.upload_fail
                    )
                } else if is_filter {
                    format!("产物：{}", self.summary.batch_dir)
                } else {
                    format!("命中 {}，未命中 {}，跳过 {}", self.summary.hit, self.summary.miss, self.summary.skipped)
                };
                ui.label(RichText::new(title).size(SIZE_HEAD).strong());
                ui.label(RichText::new(sub).size(SIZE_SMALL).color(p.text2));
                // 倒计时提示两个模式都显示（与 finish_ui 同口径）
                if self.cfg.auto_close && sec > 0 {
                    ui.label(RichText::new(format!("{sec} 秒后自动关闭程序")).size(SIZE_SMALL).color(p.warn));
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(theme::body("打开输出目录", p)).min_size(egui::vec2(130.0, BTN_H))).clicked() {
                        self.open_out_dir();
                    }
                    // 「延时」只在真的在倒计时时才给（auto_close 关着的时候点了也不会动）
                    if self.cfg.auto_close && sec > 0
                        && ui.add(egui::Button::new(theme::body("延时 30s", p)).min_size(egui::vec2(100.0, BTN_H))).clicked()
                    {
                        self.countdown = Some(sec + 30);
                    }
                    let cancel_label = if sec == 0 { "关闭提示" } else { "取消自动关" };
                    if ui.add(egui::Button::new(theme::body(cancel_label, p)).min_size(egui::vec2(110.0, BTN_H))).clicked() {
                        if sec == 0 {
                            close_now = true;
                        } else {
                            self.countdown = None;
                        }
                    }
                });
            });
        if close_now {
            self.countdown = None;
        }
        // 倒计时在走：保持 500ms 重绘（两个模式一致）
        if self.cfg.auto_close && sec > 0 {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }
    }

/// 行内标签（自由函数：避免与 self.cfg 的借用冲突）
fn row_label(ui: &mut egui::Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).size(SIZE_BODY).color(p.text2));
}

/// 「判型」下拉（日志解析 / 数据回传两档共用；自由函数，避免与 self 借用冲突）
fn log_type_combo(ui: &mut egui::Ui, p: &Palette, cur: &mut String) {
    ui.horizontal(|ui| {
        row_label(ui, p, "判型");
        egui::ComboBox::from_id_salt("log_type")
            .width(220.0)
            .selected_text(match cur.as_str() {
                "auto" => "自动识别",
                other => other,
            })
            .show_ui(ui, |ui| {
                for (label, val) in [
                    ("自动识别", LogType::Auto.as_str()),
                    ("etest(OA3)", LogType::EtestOa3.as_str()),
                    ("etest", LogType::Etest.as_str()),
                    ("e-autotest", LogType::Eautotest.as_str()),
                    ("海格旧测试2", LogType::HegAutotest2.as_str()),
                    ("海格旧测试3", LogType::HegAutotest3.as_str()),
                    ("视源测试3", LogType::FactoryAutoTestVer3.as_str()),
                ] {
                    ui.selectable_value(cur, val.to_string(), label);
                }
            });
    });
}

/// --uitest 的自证开关（每帧查环境变量太浪费，缓存一次）
fn uitest_debug() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("FINDANY_UITEST_DEBUG").is_ok())
}

/// 回归自证入口（--uitest 用）：造 3 行数据跑一次「导出当前数据」，等后台任务收尾，返回状态消息。
/// 证明「导出这种重活确实在后台线程跑、UI 线程只 try_recv」——卡死根治的那道闸门。
pub fn export_probe(app: &mut FindanyApp, dir: &std::path::Path) -> String {
    app.mode = WorkMode::Scan;
    app.cfg.out_dir = dir.to_string_lossy().to_string();
    // 造 3 行测试数据（统一管道的行结构 = Map）
    app.filter_items = (0..3)
        .map(|i| {
            let mut m = Map::new();
            m.insert("rel_path".into(), Value::String(format!("f{i}.log")));
            m.insert("filename".into(), Value::String(format!("f{i}.log")));
            m.insert("dir_name".into(), Value::String(".".into()));
            m.insert("hit".into(), Value::Bool(true));
            m.insert("hit_line_text".into(), Value::String("x".into()));
            m.insert("size_str".into(), Value::String("1.0 KB".into()));
            m.insert("mtime_str".into(), Value::String("2026-09-22 00:00:00".into()));
            m.insert("encoding".into(), Value::String("utf-8".into()));
            m.insert("extract_ok".into(), Value::Bool(true));
            m
        })
        .collect();
    app.rebuild_filter_index();
    app.export_now();
    let mut waited = 0u32;
    while app.job_rx.is_some() && waited < 200 {
        std::thread::sleep(Duration::from_millis(25));
        app.poll_job();
        waited += 1;
    }
    app.status.0.clone()
}

/// 日志写线程：UI 线程只把批量日志丢进队列，落盘全在后台（UI 线程零 I/O）
fn make_log_writer() -> std::sync::mpsc::Sender<Vec<(String, String)>> {
    let (tx, rx) = channel::<Vec<(String, String)>>();
    std::thread::spawn(move || {
        while let Ok(batch) = rx.recv() {
            crate::core::app_dir::log_lines("findany-gui.log", &batch);
        }
    });
    tx
}

/// 表格保留的最近行数：界面那一份复制要有界。
/// 产物/导出不受影响 —— 明细是引擎侧自己写的（scan/export 在交界面之前就落盘了），
/// 这里只裁「显示用的那一份」，几十万行也不会再把内存翻倍。
pub const UI_ROW_CAP: usize = 50_000;

/// worker -> UI 事件通道的**有界**容量（背压）。
/// 无界通道下 worker 跑得比 UI 渲染快时，结果会在通道里堆到几十万行
/// （每行含 4000 字符 HardwareHash ≈ 13KB，十万行 ≈ 1.3GB）—— 这是运行中内存
/// 峰值远超实际数据量的主因。有界后队列最多这么多个批次，满了 worker 就阻塞等 UI。
/// 32 个批次 × 每批最多 64 行 ≈ 2048 行 ≈ 27MB 封顶。
pub const CHANNEL_BOUND: usize = 32;

/// 超过上限就丢掉最旧的（返回 true=发生了截断）
fn trim_rows<T>(rows: &mut Vec<T>) -> bool {
    if rows.len() > UI_ROW_CAP {
        let cut = rows.len() - UI_ROW_CAP;
        rows.drain(0..cut);
        true
    } else {
        false
    }
}

/// 扫描目标的类型（识别在后台线程做，UI 线程只读缓存结果）
#[derive(Clone, Copy, PartialEq)]
pub enum PathKind {
    Checking,
    File,
    Dir,
    Missing,
}

/// 判定路径类型（文件/目录/不存在）。**只能从后台线程调**：UNC/网络盘上这是阻塞的网络往返。
fn path_kind(p: &str) -> PathKind {
    let path = std::path::Path::new(p);
    if path.is_file() {
        PathKind::File
    } else if path.is_dir() {
        PathKind::Dir
    } else {
        PathKind::Missing
    }
}

/// 卡片式分组：标题 + 提示 + 内容
fn group(ui: &mut egui::Ui, p: &Palette, title: &str, hint: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(p.card)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            // 卡片右边界锁在面板内：标题+提示这一行超宽会把整张卡顶出去（右圆角/边框被面板切掉，
            // 用户看到的就是「右边到顶」）。所以标题行必须能换行，宽度也钉住。
            let w = ui.available_width();
            ui.set_max_width(w);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(title).size(SIZE_HEAD).strong().color(p.text));
                if !hint.is_empty() {
                    ui.label(RichText::new(hint).size(SIZE_SMALL).color(p.text2));
                }
            });
            ui.add_space(4.0);
            body(ui);
            if uitest_debug() {
                println!("[panel] 组「{title}」内容宽 {:.0} / 可用 {:.0}", ui.min_rect().width(), w);
            }
        });
    ui.add_space(8.0);
}
/// 回归自证入口（--uitest 用）：按给定宽度画一遍左侧面板，返回内容实际宽度。
/// 任何一行超宽（输入框没留按钮位置、标题+提示太长）都会把卡片/按钮顶出面板，
/// 用户看到的就是「按键看不全」「右边到顶」。
pub fn measure_config_panel(app: &mut FindanyApp, ui: &mut egui::Ui, width: f32) -> f32 {
    app.panel_open = true;
    let p = app.palette();
    let mut got = 0.0f32;
    ui.allocate_ui_with_layout(egui::vec2(width, 700.0), egui::Layout::top_down(egui::Align::Min), |ui| {
        app.config_panel(ui, &p);
        got = ui.min_rect().width();
    });
    got
}

/// 回归自证入口（--uitest 用）：铺满屏幕的 Area 里跑一段 UI（拿到根 Ui 的最简公开办法）
pub fn with_central_test_ui(ctx: &eframe::egui::Context, add: impl FnOnce(&mut egui::Ui)) {
    let rect = ctx.input(|i| i.viewport().inner_rect.unwrap_or(i.content_rect()));
    let min = rect.min;
    let size = if rect.width().is_finite() && rect.height().is_finite() {
        rect.size().max(egui::vec2(1.0, 1.0))
    } else {
        egui::vec2(1.0, 1.0)
    };
    egui::Area::new(egui::Id::new("uitest_root"))
        .fixed_pos(min)
        .show(ctx, |ui| {
            ui.set_min_size(size);
            // 夹成有限高度：Area 的 max_rect 是"要多大给多大"，表格视口会跟着变成无界，
            // 虚拟化/滚动范围就都不是真实几何了。真实界面里表格在 Panel 内，高度有界。
            ui.set_max_height(size.y);
            add(ui);
        });
}

/// 回归自证入口（--uitest 用）：用 egui 的 central 层画一遍表格，
/// 覆盖「首帧/0 尺寸/极小窗口」等历史上会喂出 NaN 的布局。
/// 内部把测试用 ScanItem 转成管道的 Row(Map)，走的正是运行时那条渲染路径。
pub fn render_scan_table_for_test(ui: &mut egui::Ui, items: &[ScanItem], follow: bool) -> (f32, f32, f32, f32) {
    // 一帧只画一张表：表格在 Ui 里是竖着排的，画两张时第二张会被挤出可视区，
    // 布局会被 egui 裁剪掉，量到的几何就不是真实值了。
    // follow=true 走「本帧有新行 → 钉到底」那条分支（历史上正是在这里 NaN 崩溃）。
    let p = theme::dark();
    let salt = if follow { "uitest_table_follow" } else { "uitest_table" };
    let rows: Vec<Map<String, Value>> = items.iter().map(scan_item_to_row).collect();
    scan_table(ui, &p, &rows, follow, salt, true)
}

/// 回归自证：登录态属于全局，**切模式不得要求重新登录**。
pub fn mode_switch_keeps_login_probe() -> bool {
    let mut app = FindanyApp::new(SearchConfig::default(), std::path::PathBuf::from("."), String::new(), false);
    app.cfg.shj_base_url = "http://127.0.0.1:18081".into();
    app.cfg.shj_username = "shj".into();
    app.shj_session = Some(ShjSession {
        base_url: "http://127.0.0.1:18081".into(),
        username: "shj".into(),
        token: "shj_mock".into(),
        account_type: "shj".into(),
        login_path: "/api/auth/shj-login".into(),
        at: Instant::now(),
    });
    let mut ok = app.shj_token().is_some();
    for m in [
        WorkMode::Parse,
        WorkMode::Upload,
        WorkMode::Retry,
        WorkMode::SnQuery,
        WorkMode::Scan,
    ] {
        app.switch_mode(m);
        ok = ok && app.shj_token().is_some();
    }
    ok
}

/// 回归自证入口（--uitest 用）：渲染「统一登录页」与「项目配置页」（都不许 panic）。
pub fn render_config_window_probe() {
    for (view, logged_in) in [(View::Login, false), (View::Config, true)] {
        let mut app = FindanyApp::new(
            SearchConfig::default(),
            std::path::PathBuf::from("."),
            String::new(),
            false,
        );
        app.view = view;
        app.cfg.shj_base_url = "http://127.0.0.1:18081".into();
        app.cfg.shj_username = "shj".into();
        if logged_in {
            app.shj_session = Some(ShjSession {
                base_url: "http://127.0.0.1:18081".into(),
                username: "shj".into(),
                token: "mock-token".into(),
                account_type: "shj".into(),
                login_path: "/api/auth/shj-login".into(),
                at: Instant::now(),
            });
        }
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1360.0, 800.0))),
            ..Default::default()
        };
        ctx.begin_pass(input);
        let p = theme::dark();
        egui::Window::new("probe")
            .fixed_size([1200.0, 800.0])
            .show(&ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    if view == View::Login {
                        app.login_form(ui, &p);
                    } else {
                        app.config_page(ui, &p);
                        // 通用配置 / 模式配置两种页面都过一遍
                        app.cfg_sel = 1;
                        app.config_page(ui, &p);
                    }
                });
            });
        let mut out = ctx.end_pass();
        out.textures_delta.clear();
    }
}

/// 回归自证入口（--uitest 用）：画一遍**历史结果重传**的结果表。
/// 重传以前只是筛选模式里的一个按钮（走的是筛选表），独立成模式后这张表第一次真正上屏，
/// 这里连同首帧 / 0 尺寸 / NaN 布局一起锁住。
pub fn render_retry_table_for_test(ui: &mut egui::Ui, follow: bool) -> (f32, f32, f32, f32) {
    let p = theme::dark();
    let mk = |file: &str, target: i64, ok: i64, fail: i64, state: &str| {
        let mut m = Map::new();
        m.insert("file_name".into(), Value::String(file.into()));
        m.insert("dir".into(), Value::String("out/2026-09-23_10-00".into()));
        m.insert("rows_total".into(), Value::Number(12.into()));
        m.insert("retry_targets".into(), Value::Number(target.into()));
        m.insert("ok".into(), Value::Number(ok.into()));
        m.insert("conflict".into(), Value::Number(0.into()));
        m.insert("fail".into(), Value::Number(fail.into()));
        m.insert("state".into(), Value::String(state.into()));
        m
    };
    // 三行覆盖三种着色分支：完成（绿）/ 无需重传（灰）/ 读取失败（红，error 键缺失走 None 分支）
    let mut rows = vec![
        mk("filter_result.xlsx", 3, 3, 0, "完成（写回 12 格）"),
        mk("filter_result.xlsx", 0, 0, 0, "无需重传"),
        mk("filter_result.xlsx", 2, 0, 2, "读取失败"),
    ];
    // 第四种着色：跳过（缺字段）—— 非 OA3 判型的行，不算失败
    rows[2].insert("skipped".into(), Value::Number(2.into()));
    retry_table(ui, &p, &rows, follow, "uitest_retry_table", true)
}

/// 回归自证入口（--uitest 用）：切模式时左侧栏数据必须**按模式独立**。
/// 做法：给三个模式各自设一个专属目录 → 逐一切过去改成「本模式改过的值」→ 再切一轮，
/// 返回第二轮读到的目录。期望 ["D:/edited-scan","D:/edited-filter","D:/edited-retry"]。
pub fn mode_switch_probe(app: &mut FindanyApp) -> Vec<String> {
    // 第 5 槽（snquery）不参与这个探针：它没有「扫描目标目录」这一项，
    // 但仍要把数组补齐 5 份（切模式用的槽位与 mode_idx 一一对应）。
    let mut modes = [
        app.cfg.clone(),
        app.cfg.clone(),
        app.cfg.clone(),
        app.cfg.clone(),
        app.cfg.clone(),
    ];
    for (i, key) in ["scan", "parse", "upload", "retry"].iter().enumerate() {
        modes[i].root_dir = format!("D:/only-{key}");
        modes[i].work_mode = (*key).to_string();
    }
    app.set_mode_cfgs(modes);
    for m in [WorkMode::Scan, WorkMode::Parse, WorkMode::Upload, WorkMode::Retry] {
        app.switch_mode(m);
        app.cfg.root_dir = format!("D:/edited-{}", m.key());
    }
    let mut seen = Vec::new();
    for m in [WorkMode::Scan, WorkMode::Parse, WorkMode::Upload, WorkMode::Retry] {
        app.switch_mode(m);
        seen.push(app.cfg.root_dir.clone());
    }
    // 结果数据也要按模式独立：给「日志解析」塞两行 → 切到扫描必须为空 → 切回来两行还在
    app.switch_mode(WorkMode::Parse);
    app.filter_items = vec![mode_probe_row("D:/probe-a.log"), mode_probe_row("D:/probe-b.log")];
    app.rebuild_filter_index();
    app.switch_mode(WorkMode::Scan);
    let scan_rows = app.filter_items.len();
    app.switch_mode(WorkMode::Parse);
    let back_rows = app.filter_items.len();
    seen.push(format!("rows_scan={scan_rows}_parse={back_rows}"));
    seen
}

fn mode_probe_row(path: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("rel_path".into(), Value::String(path.into()));
    m
}

/// ScanItem → 管道 Row（仅 uitest 构造测试数据用；运行时由 engine::scan_one 产出）
fn scan_item_to_row(it: &ScanItem) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("rel_path".into(), Value::String(it.rel_path.clone()));
    m.insert("dir_name".into(), Value::String(it.dir_name.clone()));
    m.insert("filename".into(), Value::String(it.filename.clone()));
    m.insert("hit".into(), Value::Bool(it.hit));
    m.insert(
        "hit_lines".into(),
        Value::String(it.hit_lines.iter().take(6).map(|x| x.to_string()).collect::<Vec<_>>().join(",")),
    );
    m.insert("hit_line_text".into(), Value::String(it.hit_line_text.clone()));
    m.insert("hit_count".into(), Value::Number(it.hit_count.into()));
    m.insert("size_str".into(), Value::String(it.size_str()));
    m.insert("mtime_str".into(), Value::String(it.mtime_str()));
    m.insert("encoding".into(), Value::String(it.encoding.clone()));
    m
}

fn stat(ui: &mut egui::Ui, p: &Palette, label: &str, value: &str, color: Color32) {
    ui.vertical(|ui| {
        ui.label(RichText::new(label).size(SIZE_SMALL).color(p.text2));
        ui.label(RichText::new(value).size(SIZE_STAT).strong().color(color));
    });
    ui.add_space(16.0);
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

/// 同步文件对话框（rfd 走异步 API，这里用一次性运行时阻塞取结果）
fn pick_folder() -> Option<std::path::PathBuf> {
    rt().block_on(e_utils::dialog::a_sync::folder())
}

/// 后台跑「历史结果重传」：**逐个文件**读表 → 筛目标 → 逐台回传 → 写回原 xlsx。
/// 返回给人看的一句话（进状态栏与日志）；行级结果已写回各自的 Excel。
///
/// 在后台线程执行：逐台调 CLI 可能几十秒到几分钟，压在 UI 线程就是「点一下卡死」。
/// 单个文件失败不中断其余（末尾把失败的文件名列出来），否则一个坏表就挡住整批。
fn run_retry_job(
    paths: &[String],
    profiles: &[crate::core::logfilter::uploader::UploadProfile],
    dry_run: bool,
) -> anyhow::Result<String> {
    use crate::core::logfilter::retry;
    use crate::core::logfilter::uploader::{UploadProfile, ST_CONFLICT, ST_DRY_RUN, ST_EXISTS, ST_FAIL, ST_OK};
    let mut files_ok = 0usize;
    let mut files_fail: Vec<String> = Vec::new();
    let mut files_no_target = 0usize;
    let mut total_targets = 0usize;
    let mut total_skipped = 0usize;
    let mut ok = 0usize;
    let mut fail = 0usize;
    let mut conflict = 0usize;
    let mut dry = 0usize;
    let mut cells_written = 0usize;
    let mut backups = 0usize;

    for path in paths {
        let sheet = match retry::read_history(path) {
            Ok(s) => s,
            Err(e) => {
                files_fail.push(format!("{}（{e}）", file_basename(path)));
                continue;
            }
        };
        // 2026-12-30：只重传失败/未回传/dry-run 的行；已过站、已存在记录（幂等重放/重复过站黄色放行）等成功行跳过、原表不写回。
        // 逐行按目标判断接收类型（SHJ=自动识别全部已识别判型；视源只接收 etest(OA3)）——与 engine 共用 target_accepts_type。
        let (targets, skipped_rows) = retry::retry_plan(profiles, &sheet);
        let target_map: std::collections::HashMap<u32, Vec<usize>> = targets.iter().cloned().collect();
        let pending_skipped: Vec<(u32, String)> = skipped_rows.iter().filter(|(_, w)| !w.contains("上次已上传")).cloned().collect();
        if targets.is_empty() {
            files_no_target += 1;
            total_skipped += pending_skipped.len();
            continue;
        }
        total_targets += targets.len();
        total_skipped += pending_skipped.len();
        // 只写回真正回传过的行；跳过的行（已上传/字段不全/不适用）不动原表
        let mut updates: Vec<(u32, serde_json::Map<String, serde_json::Value>)> = Vec::new();
        for row in sheet.rows.iter() {
            let Some(eligible) = target_map.get(&row.excel_row) else { continue };
            // 多选目标：同一台依次发给每个目标，任一失败即整体失败
            let mut merged: Option<serde_json::Map<String, serde_json::Value>> = None;
            let mut statuses: Vec<String> = Vec::new();
            let mut errs: Vec<String> = Vec::new();
            for &pi in eligible {
                let p = &profiles[pi];
                let f = retry::retry_one(p, row, dry_run, &|_, _| {});
                let st = f.get("_status").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if st != ST_OK && st != ST_DRY_RUN && st != ST_CONFLICT && st != ST_EXISTS && st != retry::ST_SKIP {
                    let e = f.get("upload_error").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if !e.is_empty() {
                        errs.push(format!("{}：{}", p.target_label, e));
                    }
                }
                statuses.push(st);
                if merged.is_none() {
                    merged = Some(f);
                }
            }
            let mut fields = merged.unwrap_or_default();
            let final_status = if statuses.iter().any(|s| s == ST_FAIL) {
                ST_FAIL.to_string()
            } else if statuses.iter().any(|s| s == ST_CONFLICT) {
                ST_CONFLICT.to_string()
            } else if statuses.iter().any(|s| s == ST_EXISTS) {
                ST_EXISTS.to_string()
            } else if !statuses.is_empty() && statuses.iter().all(|s| s == ST_DRY_RUN) {
                ST_DRY_RUN.to_string()
            } else if !statuses.is_empty() && statuses.iter().all(|s| s == retry::ST_SKIP) {
                retry::ST_SKIP.to_string()
            } else {
                ST_OK.to_string()
            };
            fields.insert("_status".into(), Value::String(final_status));
            if !errs.is_empty() {
                fields.insert("upload_error".into(), Value::String(errs.join("；")));
            }
            match fields.get("_status").and_then(|v| v.as_str()).unwrap_or("") {
                ST_OK | ST_EXISTS => ok += 1,
                ST_CONFLICT => conflict += 1,
                ST_DRY_RUN => dry += 1,
                _ => fail += 1,
            }
            updates.push((row.excel_row, fields));
        }
        match retry::write_back(path, &updates) {
            Ok((bak, cells)) => {
                files_ok += 1;
                cells_written += cells;
                if !bak.is_empty() {
                    backups += 1;
                }
            }
            Err(e) => files_fail.push(format!("{}（写回失败：{e}）", file_basename(path))),
        }
    }

    if total_targets == 0 && files_fail.is_empty() {
        return Ok(format!(
            "扫描了 {} 个 filter_result.xlsx：没有「目标接收且数据完整」的行可回传（跳过 {total_skipped} 台）",
            paths.len()
        ));
    }
    Ok(format!(
        "历史结果重传完成：{} 个文件 / 共 {} 台（成功 {ok} / 冲突 {conflict} / 失败 {fail}{}）{}；写回 {cells_written} 个单元格，{backups} 个文件已备份{}{}",
        files_ok,
        total_targets,
        if dry > 0 { format!(" / dry-run {dry}") } else { String::new() },
        if total_skipped > 0 { format!("，跳过 {total_skipped} 台（不适用或字段不全）") } else { String::new() },
        if files_no_target > 0 { format!("；{files_no_target} 个文件无需重传") } else { String::new() },
        if files_fail.is_empty() {
            String::new()
        } else {
            format!("；失败 {} 个：{}", files_fail.len(), files_fail.join("、"))
        }
    ))
}

/// 取文件名（错误提示里用）
fn file_basename(p: &str) -> String {
    crate::core::logfilter::retry::file_basename(p)
}

fn pick_file() -> Option<std::path::PathBuf> {
    rt().block_on(e_utils::dialog::a_sync::file())
}

/// **递归**收集目录下所有 findany 产出的 `filter_result.xlsx`（实现见 core::logfilter::retry）。
fn collect_filter_xlsx(root: &std::path::Path) -> Vec<String> {
    crate::core::logfilter::retry::collect_filter_xlsx(root)
}

fn rt() -> &'static tokio::runtime::Runtime {
    use std::sync::OnceLock;
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime"))
}

/// 打开目录；成功 true。失败必须让调用方反馈出来（不允许点了没反应）
fn open_path(path: &str) -> bool {
    if path.trim().is_empty() {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        // 用 `cmd /c start "" "<dir>"` 而不是直接 spawn explorer.exe：
        // · `start` 是 cmd 内建，会立刻返回（不等待资源管理器窗口就绪）；
        // · 直接 spawn explorer 时，目标在网络盘/UNC 上会卡在 CreateProcess 的路径解析上，
        //   调用线程被占住几秒到几十秒（「打开目录就卡死」的成因之一）。
        // 空标题参数 "" 不能省：否则路径带引号时 start 会把它当窗口标题。
        return std::process::Command::new("cmd")
            .args(["/c", "start", "", &path.replace('/', "\\")])
            .spawn()
            .is_ok();
    }
    #[cfg(not(target_os = "windows"))]
    {
        return std::process::Command::new("xdg-open").arg(path).spawn().is_ok();
    }
}

fn ext(name: &str) -> String {
    match name.rfind('.') {
        Some(i) => name[i + 1..].to_lowercase(),
        None => String::new(),
    }
}

/// 表格视口定高：egui_extras 用「可用高度」算可见行范围，不封顶它就会把全部行每帧画一遍
/// （几万行时正是界面卡死的根因）。这里用 Frame 夹出确定高度，虚拟化才真正生效。
fn table_viewport(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> egui::Vec2) -> egui::Vec2 {
    // 视口尺寸必须**确定且有限**：表格的表头/行布局用「可用尺寸」算列宽行高，
    // 拿到非有限值就会在 egui 的 debug_assert 上崩（崩溃 backtrace 已定位到
    // scan_table -> TableBuilder::header -> StripLayout::add -> Ui::set_min_height）。
    let sane = |v: f32, fallback: f32, min: f32| -> f32 {
        if v.is_finite() {
            v.max(min)
        } else {
            fallback
        }
    };
    let w = sane(ui.available_width(), 640.0, 120.0);
    let h = sane(ui.available_height() - 2.0, 320.0, 120.0);
    let size = egui::vec2(w, h);
    egui::Frame::new().show(ui, |ui| {
        ui.set_min_size(size);
        ui.set_max_size(size);
        let _ = add(ui);
    });
    size
}

#[allow(clippy::type_complexity)]
/// 「加载更多」按钮的共用文案（通用扫描与日志筛选回传用同一套渲染）。
fn load_more_label(pool_len: usize, step: usize) -> String {
    if pool_len <= step {
        format!("加载更多（剩 {} 行）", pool_len)
    } else {
        format!("加载更多（剩 {} 行，点一次拉 {}）", pool_len, step)
    }
}

/// 通用结果表渲染：通用扫描与日志筛选回传共用这一份渲染实现。
/// 两个模式此前各有一份几乎逐行重复的表格代码 —— 这正是「筛选修了、扫描没修」的根源
/// （例如虚拟化、跟随最新、行缓存策略，改一处漏一处）。现在只保留这一份：
/// 调用方只提供「列定义」和「每格取什么文本/颜色」，其余（定高视口、横向滚动、
/// 纵向交给表格自身滚动区、跟随最新、虚拟化、uitest 探针）全部共用。
///
/// `cols`: (表头, 初始列宽, 最小列宽)
/// `cell(row, col, palette) -> (文本, 颜色)`
#[allow(clippy::type_complexity)]
fn rows_table(
    ui: &mut egui::Ui,
    p: &Palette,
    cols: &[(&str, f32, f32)],
    row_count: usize,
    follow: bool,
    scroll_id: &str,
    rows_changed: bool,
    // 这一列渲染成可点链接（点一下就用资源管理器打开该格的文本 = 目录路径）；None = 普通列
    link_col: Option<usize>,
    // 鼠标悬浮时显示的明细（返回空串=不弹）
    hover: Option<&dyn Fn(usize, usize) -> String>,
    cell: &dyn Fn(usize, usize, &Palette) -> (String, Color32),
) -> (f32, f32, f32, f32) {
    // 供 --uitest 断言「跟随最新时每帧都精确贴底、且 offset 单调不减」
    let mut probe = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut rendered = 0usize;
    table_viewport(ui, |ui| {
        let vp = ui.max_rect().size();
        // 外层滚动区只管横向（列比窗口宽）；**纵向滚动必须用表格自己的滚动区**——
        // TableBuilder::body() 内部本身就是一个 ScrollArea（管行）。把纵向也交给外面这层时，
        // 外面那层的内容高恰好等于一屏，纵向范围恒为 0：
        //   · 每批新行都会把整张表顶上去再被夹回来 -> 画面一闪一闪
        //   · 表格永远不跟随最新行 -> 看不到实时预览
        let sa = egui::ScrollArea::horizontal().id_salt(scroll_id).auto_shrink([false, false]);
        sa.show(ui, |ui| {
            let mut tb = egui_extras::TableBuilder::new(ui)
                .vscroll(true)
                // 程序化滚动立即生效：平滑追赶动画 + 每 200ms 一批的刷新率 = 肉眼看到的"来回追"
                .animate_scrolling(false)
                .auto_shrink([false, false])
                .striped(true)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
            for (_, w, min_w) in cols {
                tb = tb.column(egui_extras::Column::initial(*w).at_least(*min_w).clip(true));
            }
            if follow {
                tb = tb.stick_to_bottom(true);
                if rows_changed && row_count > 0 {
                    // 本帧有新行：把表格自己的滚动区钉到最后一行的底部
                    tb = tb.scroll_to_row(row_count - 1, Some(egui::Align::BOTTOM));
                }
            }
            let out = tb
                .header(ROW_H, |mut header| {
                    for (h, _, _) in cols {
                        header.col(|ui| {
                            ui.label(RichText::new(*h).size(SIZE_SMALL).strong().color(p.text2));
                        });
                    }
                })
                .body(|body| {
                    body.rows(ROW_H, row_count, |mut row| {
                        rendered += 1;
                        let i = row.index();
                        for c in 0..cols.len() {
                            row.col(|ui| {
                                let (txt, color) = cell(i, c, p);
                                // 目录列 = 可点链接：点一下直接用资源管理器打开这个目录
                                if link_col == Some(c) && !txt.trim().is_empty() {
                                    let r = ui.add(
                                        egui::Label::new(
                                            RichText::new(txt.clone()).size(SIZE_BODY).color(p.brand).underline(),
                                        )
                                        .sense(egui::Sense::click()),
                                    );
                                    if r.clicked() {
                                        let _ = open_path(&txt);
                                    }
                                    r.on_hover_text("点击打开这个目录");
                                } else {
                                    let resp = ui.label(RichText::new(txt).size(SIZE_BODY).color(color));
                                    if let Some(h) = hover {
                                        let detail = h(i, c);
                                        if !detail.trim().is_empty() {
                                            resp.on_hover_text(detail);
                                        }
                                    }
                                }
                            });
                        }
                    });
                });
            // 探针：--uitest 用「跟随最新时每帧精确贴底 + 位置单调不减」锁住这个行为
            probe = (out.state.offset.y, (out.content_size.y - out.inner_rect.height()).max(0.0), out.content_size.y, out.inner_rect.height());
            if uitest_debug() {
                println!(
                    "[dbg] rows={} rendered={} vp={:?} offset={:?} content={:?} inner={:?}",
                    row_count, rendered, vp, out.state.offset, out.content_size, out.inner_rect.size()
                );
            }
        });
        vp
    });
    probe
}

/// Map 取字符串（空/缺省都返回空串，与既有取值口径一致）
fn sval(row: &Map<String, Value>, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// 通用扫描结果表：**数据来自与筛选完全相同的那条管道**（Row = Map），
/// 只是列定义与取值不同。渲染本身走 rows_table（同一个实现）。
#[allow(clippy::type_complexity)]
fn scan_table(ui: &mut egui::Ui, p: &Palette, rows: &[Map<String, Value>], follow: bool, scroll_id: &str, rows_changed: bool) -> (f32, f32, f32, f32) {
    const COLS: [(&str, f32, f32); 11] = [
        ("序号", 52.0, 52.0),
        ("相对路径", 280.0, 140.0),
        ("目录", 130.0, 70.0),
        ("扩展名", 66.0, 54.0),
        ("包含状态", 78.0, 54.0),
        ("命中行号", 120.0, 54.0),
        ("命中行内容", 340.0, 54.0),
        ("匹配计数", 76.0, 54.0),
        ("大小", 86.0, 54.0),
        ("修改时间", 160.0, 54.0),
        ("编码", 96.0, 54.0),
    ];
    rows_table(ui, p, &COLS, rows.len(), follow, scroll_id, rows_changed, Some(2), None, &|i, c, p| {
        let r = &rows[i];
        match c {
            0 => ((i + 1).to_string(), p.text),
            1 => (sval(r, "rel_path"), p.text),
            2 => (sval(r, "dir_name"), p.text),
            3 => (ext(&sval(r, "filename")), p.text),
            4 => {
                let hit = r.get("hit").and_then(|v| v.as_bool()).unwrap_or(false);
                let skip = sval(r, "skip_reason");
                if !skip.is_empty() {
                    ("跳过".to_string(), p.warn)
                } else if hit {
                    ("命中".to_string(), p.ok)
                } else {
                    ("未命中".to_string(), p.text2)
                }
            }
            5 => (sval(r, "hit_lines"), p.text),
            6 => (sval(r, "hit_line_text"), p.text),
            7 => (sval(r, "hit_count"), p.text),
            8 => (sval(r, "size_str"), p.text),
            9 => (sval(r, "mtime_str"), p.text),
            10 => (sval(r, "encoding"), p.text),
            _ => (String::new(), p.text),
        }
    })
}

/// 把 (表头, 取值键, 列宽) 的列定义转成 rows_table 需要的 (表头, 初始宽, 最小宽)
fn layout_of<'a>(cols: &[(&'a str, &str, f32)]) -> Vec<(&'a str, f32, f32)> {
    cols.iter().map(|(h, _, w)| (*h, *w, 54.0)).collect()
}

/// **历史结果重传**的结果表：每行 = 一个 `filter_result.xlsx` 文件的处理结果。
/// 与扫描/筛选同一套渲染（rows_table），只是列不同。
#[allow(clippy::type_complexity)]
fn retry_table(ui: &mut egui::Ui, p: &Palette, rows: &[Map<String, Value>], follow: bool, scroll_id: &str, rows_changed: bool) -> (f32, f32, f32, f32) {
    const COLS: [(&str, &str, f32); 11] = [
        ("序号", "idx", 52.0),
        ("文件", "file_name", 250.0),
        ("目录", "dir", 300.0),
        ("总行数", "rows_total", 76.0),
        ("待重传", "retry_targets", 76.0),
        ("成功", "ok", 62.0),
        ("冲突", "conflict", 62.0),
        ("失败", "fail", 62.0),
        ("跳过", "skipped", 62.0),
        ("状态", "state", 150.0),
        ("错误", "error", 260.0),
    ];
    rows_table(ui, p, &layout_of(&COLS), rows.len(), follow, scroll_id, rows_changed, Some(2), None, &|i, c, p| {
        if c == 0 {
            return ((i + 1).to_string(), p.text);
        }
        let key = COLS[c].1;
        let it = &rows[i];
        let v = match it.get(key) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        // 状态/计数着色：成功绿、失败红、跳过（缺字段）黄、无需重传灰
        let color = match key {
            "state" => {
                if v.starts_with("完成") {
                    p.ok
                } else if v.contains("无需") {
                    p.text2
                } else {
                    p.err
                }
            }
            "fail" if v != "0" && !v.is_empty() => p.err,
            "ok" if v != "0" && !v.is_empty() => p.ok,
            "skipped" if v != "0" && !v.is_empty() => p.warn,
            _ => p.text,
        };
        (truncate(&v, 80), color)
    })
}

#[allow(clippy::type_complexity)]
fn filter_table(ui: &mut egui::Ui, p: &Palette, items: &[Map<String, Value>], follow: bool, scroll_id: &str, rows_changed: bool) -> (f32, f32, f32, f32) {
    // (表头, 取值键, 初始列宽)；渲染全部走 rows_table（与通用扫描同一份实现）
    const COLS: [(&str, &str, f32); 16] = [
        ("序号", "idx", 52.0),
        ("文件", "log_file", 260.0),
        ("判型", "detected_type", 110.0),
        ("SN", "sn", 420.0),
        ("批次号", "mo_lot_no", 250.0),
        ("ProductKeyID", "product_key_id", 150.0),
        ("Hash长度", "hardware_hash_len", 86.0),
        ("Baseboard", "baseboard_product", 130.0),
        ("JSON状态", "json_state", 86.0),
        ("提取状态", "extract_state", 86.0),
        ("回传状态", "upload_state", 96.0),
        ("退出码", "upload_code", 74.0),
        ("request_id", "request_id", 170.0),
        ("提取错误", "error", 200.0),
        ("回传错误", "upload_error", 240.0),
        ("回传明细", "upload_detail", 260.0),
    ];
    let mut layout: Vec<(&str, f32, f32)> = layout_of(&COLS);
    // SN / 批次号不省略、不压缩：给足初始宽与最小宽（超宽时表格外层横向滚动查看完整内容）
    if let Some(c) = layout.iter_mut().find(|(h, _, _)| *h == "SN") {
        c.1 = 420.0;
        c.2 = 380.0;
    }
    if let Some(c) = layout.iter_mut().find(|(h, _, _)| *h == "批次号") {
        c.1 = 250.0;
        c.2 = 220.0;
    }
    // 鼠标悬浮单元格时显示回传明细（服务器返回的 record_id / log_status / message 等）
    let hover_detail = |i: usize, _c: usize| sval(&items[i], "upload_detail");
    rows_table(ui, p, &layout, items.len(), follow, scroll_id, rows_changed, None, Some(&hover_detail), &|i, c, p| {
        if c == 0 {
            return ((i + 1).to_string(), p.text);
        }
        let key = COLS[c].1;
        let it = &items[i];
        let v = match it.get(key) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        let color = match key {
            "upload_state" | "extract_state" => match v.as_str() {
                "成功" | "PASS" | "已过站" => p.ok,
                "失败" | "FAIL" | "过站失败" => p.err,
                "已存在记录" => p.warn,
                "冲突(人工)" => p.warn,
                _ => p.text,
            },
            _ => p.text,
        };
        // SN / 批次号必须完整显示：不做字符截断（列宽已给足，外层 ScrollArea 可横向滚动）
        let shown = if matches!(key, "sn" | "mo_lot_no") { v } else { truncate(&v, 64) };
        (shown, color)
    })
}

/// **SN 在线查询**结果表：一行 = 一个 SN。
///
/// 列定义与 Excel 导出共用 `core::snquery::sn_cols()`（改列只改那一处，界面与产物不会对不上）；
/// 渲染复用 `rows_table`（与扫描/筛选/重传同一份实现，滚动、跟随最新、探针行为都一致）。
#[allow(clippy::type_complexity)]
fn sn_table(
    ui: &mut egui::Ui,
    p: &Palette,
    rows: &[Map<String, Value>],
    follow: bool,
    scroll_id: &str,
    rows_changed: bool,
) -> (f32, f32, f32, f32) {
    let cols = crate::core::snquery::sn_cols();
    let widths: Vec<(&str, f32, f32)> = cols
        .iter()
        .map(|(h, _)| {
            let w = match *h {
                "SN" => 250.0,
                "工站" => 170.0,
                "说明" => 240.0,
                "方案版本" => 190.0,
                "最近时间" => 150.0,
                _ => 92.0,
            };
            (*h, w, 54.0)
        })
        .collect();
    rows_table(ui, p, &widths, rows.len(), follow, scroll_id, rows_changed, None, None, &|i, c, p| {
        if c == 0 {
            return ((i + 1).to_string(), p.text);
        }
        let key = cols[c].1;
        let v = sval(&rows[i], key);
        let color = match key {
            "state" => match v.as_str() {
                "已测" => p.ok,
                "查询失败" => p.err,
                "未测" => p.text2,
                _ => p.text,
            },
            "result" => match v.as_str() {
                "通过" => p.ok,
                "未通过" => p.err,
                _ => p.text,
            },
            "sn" => p.brand,
            "error" if !v.is_empty() => p.warn,
            _ => p.text,
        };
        (truncate(&v, 64), color)
    })
}

impl eframe::App for FindanyApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // 帧级兜底：极少数情况下（首帧 / 极端布局）父级 max_rect 可能是非有限值，
        // 一旦它泄漏进 Panel / ScrollArea / TableBuilder，egui 的 debug_assert 就会崩。
        // 这里先把根 Ui 的约束夹成有限值，让整棵树都拿到干净数字。
        {
            let mr = ui.max_rect();
            let w_bad = !mr.width().is_finite();
            let h_bad = !mr.height().is_finite();
            if w_bad || h_bad {
                let w = if w_bad { 1024.0 } else { mr.width().max(1.0) };
                let h = if h_bad { 720.0 } else { mr.height().max(1.0) };
                ui.set_max_size(egui::vec2(w, h));
                ui.set_min_size(egui::vec2(w * 0.5, h * 0.5));
            }
        }
        let p = self.palette();
        theme::apply(&ctx, &p, self.dark);
        self.poll();
        // 本帧行数变化 -> 结果表抬底（只在有新内容那一帧抬，不跟用户抢滚动条）
        let rows_now = self.filter_items.len();
        self.rows_changed = rows_now != self.last_row_count;
        self.last_row_count = rows_now;
        self.tick_save(&ctx);
        self.tick_countdown();
        if self.need_repaint {
            self.need_repaint = false;
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        // **运行中必须持续醒来消费事件**（死锁根治）：
        // worker 用有界通道推送（通道满就阻塞等 UI 取走）；如果 UI 因为「这一帧没新数据」
        // 就不再要求重绘、egui 进入空闲，那就变成「worker 等 UI 消费 / UI 等 worker 出数据」——
        // 表现就是整个界面卡死、CPU 0%、所有线程 Wait（长时间跑必然撞上，跟数据量无关）。
        if self.running() || self.starting {
            ctx.request_repaint_after(Duration::from_millis(self.cfg.ui_refresh_ms.max(20) as u64));
        }

        // UI 线程登记一次：后台 I/O 辅助函数靠它把「在 UI 线程里做 I/O」当场断言出来
        crate::core::app_dir::mark_ui_thread();
        self.poll_job();
        self.poll_login();
        // 客户端自动更新：轮询检查/下载结果、启动登录后首检、下载完自动安装并重启（运行中则延迟到任务结束）
        let upd_api = self.update_api();
        let allow_install = !self.running() && !self.starting;
        self.update.tick(upd_api, allow_install);
        if self.update.close_now {
            self.update.close_now = false;
            self.flush_logs();
            std::thread::sleep(Duration::from_millis(80));
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if self.update.is_active() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        // 勾了「保存密码，下次自动登录」：启动时自动登一次（失败就停在主界面，可手动登录）
        if !self.auto_login_tried {
            self.auto_login_tried = true;
            // --gui 命令行模式即使没勾「记住密码」也用本次传入的账号口令自动登录一次（仅内存，不写回）
            let ready = (self.cfg.remember_password || self.auto_mode)
                && !self.cfg.shj_base_url.trim().is_empty()
                && !self.cfg.shj_username.trim().is_empty()
                && !self.cfg.shj_password.is_empty();
            if ready && self.shj_session.is_none() && self.login_rx.is_none() {
                self.push_log("info", if self.auto_mode { "自动登录 SHJ（--gui 自动执行）…" } else { "记住口令：启动自动登录 SHJ…" });
                self.start_shj_login();
            }
        }
        egui::Panel::top("topbar").show(ui, |ui| {
            ui.add_space(2.0);
            self.top_bar(ui, &p);
            ui.add_space(2.0);
        });
        egui::Panel::bottom("logbar").show(ui, |ui| {
            self.log_bar(ui, &p);
        });
        match self.view {
            View::Main => {
                let panel_w = if self.panel_open { PANEL_W } else { PANEL_W_FOLDED };
                egui::Panel::left("cfg")
                    .resizable(self.panel_open)
                    .default_size(panel_w)
                    .size_range(Rangef::new(
                        if self.panel_open { 360.0 } else { PANEL_W_FOLDED },
                        if self.panel_open { 680.0 } else { PANEL_W_FOLDED },
                    ))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                            self.config_panel(ui, &p);
                        });
                    });
                egui::CentralPanel::default().show(ui, |ui| {
                    self.result_area(ui, &p);
                });
            }
            View::Login => {
                egui::CentralPanel::default().show(ui, |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        self.login_form(ui, &p);
                    });
                });
            }
            View::Config => {
                egui::Panel::left("cfglist")
                    .resizable(false)
                    .default_size(260.0)
                    .size_range(Rangef::new(240.0, 320.0))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                            self.mode_list(ui, &p);
                        });
                    });
                egui::CentralPanel::default().show(ui, |ui| {
                    self.config_page(ui, &p);
                });
            }
        }
        self.log_window(&ctx, &p);
        self.countdown_window(&ctx, &p);
        self.resume_window(&ctx, &p);
        self.update_prompt_window(&ctx, &p);

        // 自开始 / 自动化：只触发一次；需要 SHJ 登录时先等后台自动登录完成（--gui 命令行带 --uname/--passwd 会自动登录）
        if (self.cfg.auto_start || self.auto_mode) && !self.auto_started && !self.running() && !self.starting {
            let needs_shj_login = matches!(self.mode, WorkMode::Upload | WorkMode::Retry | WorkMode::SnQuery)
                && self.cfg.upload_target_list().iter().any(|t| t == "shj");
            if needs_shj_login && self.shj_token().is_none() && self.login_rx.is_some() {
                // 后台自动登录进行中：本帧先不启动任务，等 poll_login 拿到 token 后下一帧自动开跑
            } else {
                self.auto_started = true;
                // --gui 自动执行：确保当前就是主（测试）界面，实时显示进度/日志/结果表，而不是停在配置页
                if self.auto_mode {
                    self.view = View::Main;
                }
                self.push_log("info", if self.auto_mode { "自动化模式：启动即开跑" } else { "run.auto_start=true，自动开跑" });
                if self.mode == WorkMode::Scan {
                    self.start_scan();
                } else if self.mode == WorkMode::Retry {
                    self.start_retry();
                } else if self.mode == WorkMode::SnQuery {
                    self.start_snquery();
                } else if self.mode == WorkMode::Parse {
                    self.start_filter(false);
                } else {
                    // 数据回传档：解析 .log 后逐台回传（--auto/--gui / auto_start 也要真的回传）
                    self.start_filter(true);
                }
            }
        }
        // 倒计时归零：关窗退出
        if self.auto_close_window {
            self.auto_close_window = false;
            // 关窗前把缓冲日志交给写线程，并给它一点时间落盘（UI 线程自己不写文件）
            self.flush_logs();
            std::thread::sleep(Duration::from_millis(80));
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// 从多个候选位置找 assets/icon.png 作为窗口图标(覆盖 .exe 资源图标的运行时 HICON):
/// 1. exe 同级 assets/icon.png(zip 解压布局: findany.exe 与 assets/ 同目录)
/// 2. exe 同级 assets/etest-256.png(etest 品牌 fallback —— 不依赖 icon.png 是否就位)
/// 3. cwd/assets/icon.png(产机从快捷方式/服务方式启动时 cwd 可能不是 exe 目录)
/// 全部找不到 → 返回 None(viewport.with_icon 不调用 → 用 .exe 资源图标,即 winres 嵌入的 etest.ico,
/// 已经是新品牌图标 —— 保证窗口标题栏始终是新的)
fn load_window_icon() -> Option<eframe::egui::IconData> {
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;
    let cwd = std::env::current_dir().ok();
    let candidates: [std::path::PathBuf; 4] = [
        exe_dir.join("assets").join("icon.png"),
        exe_dir.join("assets").join("etest-256.png"),
        cwd.as_deref().map(|c| c.join("assets").join("icon.png")).unwrap_or_default(),
        cwd.as_deref().map(|c| c.join("assets").join("etest-256.png")).unwrap_or_default(),
    ];
    for path in &candidates {
        if path.as_os_str().is_empty() { continue; }
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(icon) = eframe::icon_data::from_png_bytes(&bytes) {
                return Some(icon);
            }
        }
    }
    None
}

/// 启动 GUI（auto_mode=true 时首帧自动开跑并按 TOML 倒计时关窗）
pub fn run(cfg: SearchConfig, proc_dir: std::path::PathBuf, auto_mode: bool) -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1360.0, 860.0])
        .with_min_inner_size([1040.0, 660.0])
        .with_title("findany — 目录内容扫描器");
    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "findany",
        native_options,
        Box::new(move |cc| {
            let font_note = theme::install_fonts(&cc.egui_ctx);
            let mut app = FindanyApp::new(cfg, proc_dir, font_note, auto_mode);
            // 三个模式的模版：左侧栏数据按模式独立（读文件里各自的 [modes.<模式>.*] 段）
            let path = crate::core::logfilter::autoconfig::config_path();
            app.set_mode_cfgs(crate::core::logfilter::autoconfig::load_mode_configs(&path));
            Ok(Box::new(app))
        }),
    )
}
