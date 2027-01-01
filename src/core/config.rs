//! 配置模型（唯一落盘形态：findany.toml；无 config.json）。
//!
//! 字段与分区对齐 Python 版 findany.toml 模板：findany.toml 既服务 GUI，
//! 也服务「检测 → 回传 → 倒计时关」自动化，一处改两处生效。
//! 不落盘的仅 `auto_start`（自动化开跑开关，在 [run]）；`work_mode` 会落盘，下次启动直接进上次的模式。

use serde::{Deserialize, Serialize};
use std::path::Path;

fn default_keyword() -> String {
    "IT6563".into()
}
fn default_threads() -> i64 {
    8
}
fn default_extensions() -> Vec<String> {
    ["txt", "log", "csv", "md", "xml", "json", "java", "cpp", "py", "ini", "cfg", "html"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}
fn default_encoding() -> String {
    "auto".into()
}
fn default_max_file_mb() -> f64 {
    20.0
}
fn default_work_mode() -> String {
    "scan".into()
}
fn default_log_type() -> String {
    "auto".into()
}
fn default_ui_refresh_ms() -> i64 {
    200
}
fn default_upload_types() -> Vec<String> {
    // "auto" = 自动识别全部已识别判型（OA3/etest/e-autotest/海格旧测试2/3）
    vec!["auto".into()]
}
fn default_upload_args() -> String {
    "upload --stdin --secret-key ~secret_key~".into()
}
fn default_upload_timeout() -> f64 {
    60.0
}
fn default_upload_retries() -> i64 {
    3
}
fn default_countdown() -> i64 {
    3
}
fn default_cache_capacity_rows() -> i64 {
    5000
}
fn default_true() -> bool {
    true
}
fn default_shj_base_url() -> String {
    "https://api.heg-shj.com".into()
}
fn default_shj_auth_mode() -> String {
    crate::core::snquery::AUTH_AUTO.into()
}
fn default_shj_limit() -> i64 {
    50
}
fn default_shj_timeout() -> f64 {
    10.0
}

/// 一次扫描 / 筛选的完整配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchConfig {
    // ---------- [filter] ----------
    /// 扫描根目录；指向单个文件时按单文件处理
    pub root_dir: String,
    pub keyword: String,
    /// inc 包含 | exc 不包含
    pub mode: String,
    /// 并发线程 1..64
    pub threads: i64,
    pub extensions: Vec<String>,
    /// auto | utf-8 | gbk | gb2312 | utf-16 | latin-1 | ascii
    pub encoding: String,
    pub case_sensitive: bool,
    pub recursive: bool,
    /// 是否将命中文件复制到 out（筛选模式下 = 留存命中日志）
    pub copy_files: bool,
    /// 是否在 Excel 记录未命中文件
    pub record_miss: bool,
    /// 超过此大小视为二进制/超大，跳过
    pub max_file_mb: f64,
    /// 输出根目录，空=程序目录下的 out
    pub out_dir: String,
    /// auto | etest(OA3) | etest | e-autotest | 海格旧测试2 | 海格旧测试3
    pub log_type: String,
    /// 界面实时渲染间隔（毫秒）：每满这么久推一批结果给表格；0=不推送（仅结束时一次）
    pub ui_refresh_ms: i64,
    /// 文件名包含（子串，不分大小写）：空=不过滤。用来在目录里只挑名字带某段的文件
    pub name_filter: String,
    /// 内存上限（MB）：超过就主动安全停止；0=自动取物理内存的 90%
    pub mem_limit_mb: i64,
    /// 按 root_dir 的一级子目录分批跑（大目录推荐：内存只跟最大子目录有关）
    pub batch_dirs: bool,
    /// 只挑名字含这段的一级子目录（空=全部）
    pub batch_name_filter: String,
    /// 每批之间的休眠（毫秒）：服务器上跑时用它在 CPU/磁盘/网络盘之间让路；0=不让
    pub throttle_ms: i64,
    /// 最多处理多少个文件（0=不限）：防目录跑飞，超了记警告并按上限收尾
    pub max_files: i64,
    /// 行缓存容量（单位：条）：worker 与 UI 共同遵守的内存门限。
    /// 0=不限（保留全部）；>0 时插入超出立即淘汰最旧（FIFO），被淘汰的行暂留「LRU 池」，
    /// UI 表格底部「加载更多」可从池里拉回来查看（一次性全部拉回，不是逐条）。
    /// 默认 5000：百万级目录也不会让内存失控，UI 同时保持流畅。
    pub cache_capacity_rows: i64,

    // ---------- [upload] ----------
    pub enabled: bool,
    pub dry_run: bool,
    /// 参与回传的判型（自动模式下仅这些类型回传）
    pub types: Vec<String>,
    pub cli_path: String,
    /// 旧字段：两目标曾共用。仅作旧配置兼容读取，运行时不再使用（迁移到 intune_secret_key / shj_secret_key）。
    pub secret_key: String,
    /// 视源客户服务器 SecretKey（旧字段 `secret_key` 的语义迁移到这里）
    pub intune_secret_key: String,
    /// SHJ 凭证覆盖（token / 用户:口令；普通情况留空，用 [shj] 登录态）
    pub shj_secret_key: String,
    pub args: String,
    /// 回传目标：`intunehelper` 视源客户服务器（通用 CLI）/ `shj` SHJ服务器（OA3 过站）。
    /// 非法值加载时回落到 `shj`。
    pub upload_target: String,
    /// 操作员兜底（SHJ 目标：日志里没有 worker_no 时用这个）
    pub upload_operator: String,
    /// 批次号兜底（SHJ 目标：日志里没有 mo_lot_no 时用这个）
    pub upload_lot: String,
    /// SHJ 工站名（默认 OA3 = OA3 回传固定工站；清空=取日志「工位任务」task_tag，缺失回落 OA3）
    pub upload_station_name: String,
    /// SHJ 工站码（默认 SHJ001，必须与平台「工站 → MES 连接映射」一致；清空=不上报）
    pub upload_station_code: String,
    pub timeout_sec: f64,
    pub max_retries: i64,

    // ---------- [shj] 在线查询（SHJ 观星台） ----------
    /// 服务端地址（支持 http:// 与 https://；新域名 https://api.heg-shj.com，也可填厂内地址）
    pub shj_base_url: String,
    /// 登录账号：SHJ 账号或 MES 账号（由 `shj_auth_mode` / 服务端提示决定走哪个入口）
    pub shj_username: String,
    /// 登录口令（明文存本机 findany.toml，与既有 `secret_key` 同口径：本文件勿提交仓库）
    pub shj_password: String,
    /// 认证方式：auto（按账号类型自动选入口）| shj（平台本地账号）| mes（客户 MES 账号）
    pub shj_auth_mode: String,
    /// 保存口令并在下次启动时自动登录（取消勾选则口令不落盘、需手动登录）
    pub remember_password: bool,
    /// 待查询 SN 清单（换行/逗号/分号分隔；一行一个）
    pub shj_sn_list: String,
    /// 测试平台过滤（空=全部；按 test_platform 子串匹配，如 e-autotest / hg-autotest）
    pub shj_platform: String,
    /// 工站过滤（空=全部；精确匹配 station_name，如 IFT / OFT）
    pub shj_station: String,
    /// 数据类型：`test_data` 测试数据 / `full_logs` 完整日志文件
    pub shj_data_type: String,
    /// 获取后自动导出（默认开）
    pub shj_auto_export: bool,
    /// 每次查询最多取多少条记录（1~10000）
    pub shj_limit: i64,
    /// 单次请求超时（秒）
    pub shj_timeout_sec: f64,
    /// 查询失败不判 FAIL（断网只记日志、不拦产线；默认 false = 失败就要有人看到）
    pub shj_offline_ok: bool,

    // ---------- [run] ----------
    /// 启动即自动开跑（GUI 与 --auto 共用）
    pub auto_start: bool,    pub countdown_sec: i64,
    /// 倒计时归零自动关程序；关时只收提示
    pub auto_close: bool,
    /// 进程优先级：normal | below_normal | idle（服务器上别抢生产任务的资源；仅 Windows 生效）
    pub process_priority: String,

    // ---------- 界面 ----------
    /// 上次选择的工作模式：`scan` 通用扫描 | `parse` 日志解析 | `upload` 数据回传 |
    /// `retry` 历史结果重传 | `snquery` SN 在线查询（老档的 `filter` 会按「是否开了回传」
    /// 自动迁移成 `upload` / `parse`）。
    /// **落盘**（不再是运行期字段）：下次启动直接进上次用的那个模式的界面。
    pub work_mode: String,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            root_dir: String::new(),
            keyword: default_keyword(),
            mode: "inc".into(),
            threads: default_threads(),
            extensions: default_extensions(),
            encoding: default_encoding(),
            case_sensitive: false,
            recursive: true,
            copy_files: false,
            record_miss: true,
            max_file_mb: default_max_file_mb(),
            out_dir: String::new(),
            log_type: default_log_type(),
            ui_refresh_ms: default_ui_refresh_ms(),
            name_filter: String::new(),
            mem_limit_mb: 0,
            batch_dirs: false,
            batch_name_filter: String::new(),
            throttle_ms: 0,
            max_files: 0,
            cache_capacity_rows: default_cache_capacity_rows(),
            enabled: false,
            dry_run: true,
            types: default_upload_types(),
            cli_path: String::new(),
            secret_key: String::new(),
            intune_secret_key: String::new(),
            shj_secret_key: String::new(),
            args: default_upload_args(),
            upload_target: "shj".into(),
            upload_operator: String::new(),
            upload_lot: String::new(),
            // 工站留空 = 自动：OA3 判型用 OA3；其它取日志 task_tag / 文件名前缀；
            // 工站码留空 = 不上报（平台只校验「已填但不等」；需要核对时再显式配置）。
            upload_station_name: String::new(),
            upload_station_code: String::new(),
            timeout_sec: default_upload_timeout(),
            max_retries: default_upload_retries(),
            shj_base_url: default_shj_base_url(),
            shj_username: String::new(),
            shj_password: String::new(),
            shj_auth_mode: default_shj_auth_mode(),
            remember_password: true,
            shj_sn_list: String::new(),
            shj_platform: String::new(),
            shj_station: String::new(),
            shj_data_type: "test_data".into(),
            shj_auto_export: true,
            shj_limit: default_shj_limit(),
            shj_timeout_sec: default_shj_timeout(),
            shj_offline_ok: false,
            auto_start: false,
            countdown_sec: default_countdown(),
            auto_close: false,
            process_priority: "normal".into(),
            work_mode: default_work_mode(),
        }
    }
}

impl SearchConfig {
    /// 校验，返回错误列表（空=通过）。与 Python 版逐条对齐。
    /// 回传目标列表：`upload_target` 支持逗号分隔多选（如 `intunehelper,shj`）。
    /// 未知值忽略；**全空返回空列表（未选目标）**——不静默回落 SHJ。
    pub fn upload_target_list(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for t in self.upload_target.split(',').map(|s| s.trim().to_ascii_lowercase()) {
            if matches!(t.as_str(), "intunehelper" | "shj") && !v.contains(&t) {
                v.push(t);
            }
        }
        v
    }

    pub fn validate(&self) -> Vec<String> {
        let mut errs = Vec::new();
        // 在线检索档不扫目录：**跳过扫描目录校验**（这里曾把「扫描目录/文件不存在」
        // 放在 snquery 分支之前，导致在线查询点开始直接报这个错、根本跑不起来）
        if self.work_mode != "snquery" {
            let root = Path::new(&self.root_dir);
            if !self.root_dir.is_empty() && root.is_file() {
                // 单文件模式：指向文件即合法
            } else if self.root_dir.is_empty() || !root.is_dir() {
                errs.push("扫描目录/文件不存在".to_string());
            }
        }
        if !(1..=64).contains(&self.threads) {
            errs.push("线程数需在 1~64 之间".to_string());
        }
        if !(0..=5000).contains(&self.throttle_ms) {
            errs.push("每批休眠需在 0~5000 毫秒之间".to_string());
        }
        if self.max_files < 0 {
            errs.push("文件数上限不能为负（0=不限）".to_string());
        }
        if !(0..=100_000).contains(&self.cache_capacity_rows) {
            errs.push("缓存行数需在 0~100000 之间（0=不限）".to_string());
        }
        if self.work_mode == "snquery" {
            // 在线查询档：不扫目录，只校验「服务端 + 账号 + SN 清单」
            if !self.shj_base_url.trim().starts_with("http://") && !self.shj_base_url.trim().starts_with("https://") {
                errs.push(format!(
                    "SHJ 服务端地址要以 http:// 或 https:// 开头（当前：{}）",
                    if self.shj_base_url.trim().is_empty() { "(空)" } else { self.shj_base_url.trim() }
                ));
            }
            if self.shj_username.trim().is_empty() {
                errs.push("SHJ 登录账号不能为空".to_string());
            }
            if self.shj_password.is_empty() {
                errs.push("SHJ 登录口令不能为空".to_string());
            }
            if crate::core::snquery::parse_sn_list(&self.shj_sn_list).is_empty() {
                errs.push("检索词为空：填 SN / 批次号 / 工单号（逗号或换行分隔，支持 * 通配）".to_string());
            }
            if !(1..=10_000).contains(&self.shj_limit) {
                errs.push("每次查询条数需在 1~10000 之间".to_string());
            }
            if self.shj_timeout_sec <= 0.0 || self.shj_timeout_sec > 600.0 {
                errs.push("在线查询超时需在 0~600 秒之间".to_string());
            }
            if !["auto", "shj", "mes"].contains(&self.shj_auth_mode.as_str()) {
                errs.push("认证方式需是 auto / shj / mes".to_string());
            }
            if !["test_data", "full_logs"].contains(&self.shj_data_type.as_str()) {
                errs.push("数据类型需是 test_data（测试数据）/ full_logs（完整日志文件）".to_string());
            }
            return errs;
        }
        if self.work_mode == "scan" {
            if self.keyword.trim().is_empty() {
                errs.push("关键字不能为空".to_string());
            }
            if self.mode != "inc" && self.mode != "exc" {
                errs.push("匹配模式不合法".to_string());
            }
            if self.encoding == "ascii" && self.keyword.chars().any(|c| c as u32 > 127) {
                errs.push("ASCII 编码无法匹配非 ASCII 关键字".to_string());
            }
        } else {
            // 非扫描档：日志解析 / 数据回传 / 历史结果重传（老档 filter 兼容）
            let wm = self.work_mode.as_str();
            if !["parse", "upload", "retry", "filter"].contains(&wm) {
                errs.push("工作模式不合法".to_string());
            }
            // 只有「真会回传」的档才校验回传参数：日志解析档不联网，凭证留空也能跑。
            // 历史结果重传（retry）也真回传 → 同样校验目标/凭证（重传只支持 etest(OA3)）。
            let uploads = self.is_upload_mode() || wm == "retry" || (wm == "filter" && self.enabled);
            if uploads {
                // 回传目标支持多选（逗号分隔）：intunehelper,shj
                let targets = self.upload_target_list();
                let is_shj = targets.iter().any(|t| t == "shj");
                let is_int = targets.iter().any(|t| t == "intunehelper");
                if targets.is_empty() {
                    errs.push("回传目标至少选一个（视源客户服务器 / SHJ服务器）".to_string());
                }
                // 视源客户服务器：正式回传必须有自己的 SecretKey（dry-run 可留空）
                if is_int && !self.dry_run && self.intune_secret_key.trim().is_empty() {
                    errs.push("正式回传需填写视源客户服务器的 SecretKey（dry-run 可留空）".to_string());
                }
                // SHJ 目标：服务端 + 账号（账号口令在 [shj] 段，与 SN 在线查询共用）
                if is_shj {
                    if !self.shj_base_url.trim().starts_with("http://") && !self.shj_base_url.trim().starts_with("https://") {
                        errs.push("SHJ 回传的服务端地址要以 http:// 或 https:// 开头".to_string());
                    }
                    let has_account = !self.shj_username.trim().is_empty() && !self.shj_password.is_empty();
                    if !has_account && self.shj_secret_key.trim().is_empty() {
                        errs.push("SHJ 回传需要 [shj] 账号口令（或直接填 SHJ 凭证 token）".to_string());
                    }
                    // SHJ 回传类型只保留一个：自动识别（全部类型）。types 由加载时归一为 ["auto"]，无需再校验。
                }
                if self.timeout_sec <= 0.0 {
                    errs.push("回传超时需大于 0 秒".to_string());
                }
                if !(0..=10).contains(&self.max_retries) {
                    errs.push("回传重试次数需在 0~10 之间".to_string());
                }
            }
            if !(3..=3600).contains(&self.countdown_sec) {
                errs.push("倒计时需在 3~3600 秒之间".to_string());
            }
            if !["normal", "below_normal", "idle"].contains(&self.process_priority.as_str()) {
                errs.push("进程优先级需是 normal / below_normal / idle".to_string());
            }
        }
        errs
    }

    /// 模板占位符决定 payload 走参数还是 stdin（内含 ~payload~ 走参数；intunehelper 目标用）
    pub fn use_stdin(&self) -> bool {
        !self.args.contains("~payload~")
    }

    /// 数据回传档：解析 .log 后逐台回传（等于老「日志筛选 / 回传」的回传半边）
    pub fn is_upload_mode(&self) -> bool {
        self.work_mode == "upload"
    }

    /// 程序目录下的默认输出根
    pub fn resolve_out_dir(&mut self, app_dir: &Path) {
        if self.out_dir.trim().is_empty() {
            self.out_dir = crate::core::config::default_out_dir(app_dir).to_string_lossy().to_string();
        }
    }
}

/// 输出根目录：程序目录下的 out。
pub fn default_out_dir(app_dir: &Path) -> std::path::PathBuf {
    app_dir.join("out")
}

#[allow(dead_code)]
fn _keep_default_true() -> bool {
    default_true()
}
