//! findany.toml：**唯一配置文件**（读写都在这里，无 config.json）。
//!
//! 同一份 toml 服务三件事：
//!   GUI  —— 启动加载、保存合并回写（保留注释与手工开关）
//!   自动化 —— run.auto_start / run.countdown_sec / run.auto_close 驱动「检测→回传→倒计时关」
//!   无窗口 —— findany --auto 直接读它

use crate::core::config::SearchConfig;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

// ---------- 当前配置文件路径（GUI 保存用；未设置时回落到程序目录 findany.toml） ----------

fn slot() -> &'static Mutex<Option<PathBuf>> {
    static SLOT: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

pub fn set_config_path(p: &Path) {
    if let Ok(mut g) = slot().lock() {
        *g = Some(p.to_path_buf());
    }
}

pub fn config_path() -> PathBuf {
    if let Ok(g) = slot().lock() {
        if let Some(p) = g.as_ref() {
            return p.clone();
        }
    }
    crate::core::app_dir::app_dir().join("findany.toml")
}

/// 命令行参数（对齐 Python argparse：只剩 --config）
#[derive(Debug, Default, Clone)]
pub struct CliArgs {
    pub config: String,
    /// `--auto` 一条命令直达：以下运行期覆盖（不写回配置文件；优先级 CLI 参数 > 环境变量 > findany.toml）
    pub root_dir: Option<String>,
    pub out_dir: Option<String>,
    /// SHJ 账号 / 口令（`--uname` / `--passwd`，别名 --username/--user、--password）
    pub uname: Option<String>,
    pub passwd: Option<String>,
    pub base_url: Option<String>,
    /// SHJ 凭证覆盖（token 或 用户:口令）：`--shj-secret` / `--shj-token`
    pub shj_secret: Option<String>,
    /// 视源客户服务器 SecretKey：`--secret-key` / `--intune-secret` / `--intune-key`
    pub intune_secret: Option<String>,
    pub lot_no: Option<String>,
    pub operator: Option<String>,
    pub station_name: Option<String>,
    pub station_code: Option<String>,
    pub target: Option<String>,
    /// 只处理/回传指定判型：`--type OA3`（同 --log-type/--types；auto/OA3/etest/e-autotest/海格旧测试2/3/视源测试3）
    pub log_type: Option<String>,
    pub work_mode: Option<String>,
    pub dry_run: Option<bool>,
    pub threads: Option<i64>,
    /// `--gui`：带 GUI 窗口执行（配合 --auto 或单独使用：按参数/配置文件自动开跑并在界面实时显示进度）
    pub gui: bool,
}

pub fn parse_args(argv: &[String]) -> CliArgs {
    let mut a = CliArgs::default();
    let mut i = 0;
    let mut take = |i: &mut usize| -> Option<String> {
        let v = argv.get(*i + 1).cloned();
        if v.is_some() {
            *i += 2;
        } else {
            *i += 1;
        }
        v
    };
    while i < argv.len() {
        match argv[i].as_str() {
            "--config" => {
                a.config = take(&mut i).unwrap_or_default();
            }
            "--dir" | "--root" | "--root-dir" | "--log-dir" => a.root_dir = take(&mut i),
            "--out" | "--out-dir" => a.out_dir = take(&mut i),
            "--uname" | "--username" | "--user" => a.uname = take(&mut i),
            "--passwd" | "--password" => a.passwd = take(&mut i),
            "--base" | "--base-url" | "--url" => a.base_url = take(&mut i),
            "--shj-secret" | "--shj-token" => a.shj_secret = take(&mut i),
            "--secret-key" | "--intune-secret" | "--intune-secret-key" | "--intune-key" => a.intune_secret = take(&mut i),
            "--lot" | "--lot-no" | "--lot-no-fallback" => a.lot_no = take(&mut i),
            "--operator" | "--op" => a.operator = take(&mut i),
            "--station" | "--station-name" => a.station_name = take(&mut i),
            "--station-code" => a.station_code = take(&mut i),
            "--target" | "--upload-target" => a.target = take(&mut i),
            "--type" | "--log-type" | "--types" => a.log_type = take(&mut i),
            "--mode" | "--work-mode" => a.work_mode = take(&mut i),
            "--dry-run" => {
                a.dry_run = Some(true);
                i += 1;
            }
            "--gui" => {
                a.gui = true;
                i += 1;
            }
            "--no-dry-run" | "--live" => {
                a.dry_run = Some(false);
                i += 1;
            }
            "--threads" => {
                if let Some(v) = take(&mut i) {
                    if let Ok(n) = v.trim().parse::<i64>() {
                        a.threads = Some(n);
                    }
                }
            }
            _ => i += 1,
        }
    }
    a
}

impl CliArgs {
    /// 是否带了运行期覆盖参数（用于「没有 findany.toml 也能一条命令跑」判断）
    pub fn has_runtime_overrides(&self) -> bool {
        self.root_dir.is_some()
            || self.out_dir.is_some()
            || self.uname.is_some()
            || self.passwd.is_some()
            || self.base_url.is_some()
            || self.shj_secret.is_some()
            || self.intune_secret.is_some()
            || self.lot_no.is_some()
            || self.operator.is_some()
            || self.station_name.is_some()
            || self.station_code.is_some()
            || self.target.is_some()
            || self.log_type.is_some()
            || self.work_mode.is_some()
            || self.dry_run.is_some()
            || self.threads.is_some()
    }
}

/// `--type/--log-type` 取值归一化（不区分大小写/空格；OA3 可写 OA3 / oa3 / etest(OA3)）
pub fn normalize_log_type_arg(v: &str) -> Option<&'static str> {
    let k = v.trim().to_ascii_lowercase().replace([' ', '_'], "");
    match k.as_str() {
        "auto" | "自动" | "自动识别" | "自动判型" => Some("auto"),
        "oa3" | "etest(oa3)" | "etestoa3" => Some("etest(OA3)"),
        "etest" => Some("etest"),
        "e-autotest" | "eautotest" => Some("e-autotest"),
        "海格旧测试2" => Some("海格旧测试2"),
        "海格旧测试3" => Some("海格旧测试3"),
        "视源测试3" => Some("视源测试3"),
        _ => None,
    }
}

/// 配置文件路径：显式 --config > 程序目录 findany.toml
pub fn resolve_path(cli: &CliArgs, app_dir: &str) -> std::path::PathBuf {
    if cli.config.is_empty() {
        std::path::Path::new(app_dir).join("findany.toml")
    } else {
        std::path::PathBuf::from(&cli.config)
    }
}

// ---------- 默认模板（与 justfile 的 toml_template 逐字一致） ----------

pub const DEFAULT_TOML: &str = r#"# findany 配置（唯一配置文件；GUI 与自动化共用，改完保存即生效）

[filter]
root_dir = ""                  # 方案一：SN 检索根目录；必填
log_type = "auto"              # auto | etest(OA3) | etest | e-autotest | 海格旧测试2 | 海格旧测试3 | 视源测试3
recursive = true
ui_refresh_ms = 200            # 界面实时渲染间隔(ms)：每满这么久推一批给表格；0=只在结束时出结果
name_filter = ""                # 文件名包含（子串，不分大小写）：空=不过滤（只挑名字带某段的文件）
mem_limit_mb = 0               # 内存上限(MB)：超过就主动安全停止（不会无声无息挂掉）；0=自动取物理内存的 90%
threads = 8                    # 并发线程 1~64：服务器上跑就调小（1~4），别抢生产任务
throttle_ms = 0                # 每批之间的休眠(ms, 0~5000)：给 CPU/磁盘/网络盘让路，服务器上建议 20~200
max_files = 0                  # 最多处理多少个文件(0=不限)：防目录跑飞
cache_capacity_rows = 100000    # 行缓存容量(0=不限，上限100000)：大批量首选；超过会淘汰最旧（不参与回传/导出）
batch_dirs = true              # 根目录下多个一级子目录时按子目录分批（每批单独产物/回传，内存只跟单批有关）

[run]
auto_start = false             # 改 true：启动即自动「检测→回传→倒计时关」
countdown_sec = 3              # 完成后倒计时，归零自动关程序
auto_close = false
process_priority = "below_normal"  # normal | below_normal | idle：服务器上用 below_normal（不抢生产资源，仅 Windows 生效）
work_mode = "upload"            # 上次用的工作模式：scan 通用扫描 | parse 日志解析 | upload 数据回传
                                # | retry 历史结果重传 | snquery SN 在线查询（按 SN 直查测试结果）
                                # 启动时直接进这个模式的界面（点保存配置时自动写回）

[upload]
enabled = true
target = "shj"                 # 回传目标（显式选择，可多选）：""=未选校验拦 | "intunehelper" 视源客户服务器 | "shj" SHJ服务器 | "intunehelper,shj"
                               # 视源客户服务器固定只接收 etest(OA3) 类型；SHJ 按下面 types 选择
operator = ""                  # 操作员（SHJ 专属：日志里没有 worker_no 时用）
lot_no = ""                    # 批次号（SHJ 专属：日志里没有 mo_lot_no 时用）
station_name = ""               # SHJ 工站名：留空=自动（OA3 判型→OA3；其它取日志工位任务/文件名前缀；填了强制用它）
station_code = ""               # SHJ 工站码：留空=不上报（平台不核对）；填了必须与平台「工站 → MES 连接映射」一致
dry_run = false                # 生产回传；首次试跑可改 true 演练（只组包不打网），确认无误再改回 false
types = ["auto"]                # SHJ 回传类型固定=自动识别全部已识别类型（etest(OA3)/etest/e-autotest/海格旧测试2/3/视源测试3）；只保留这一个选项，旧配置手选值加载时归一为 auto
cli_path = ""                  # 视源专属：空=程序目录下 intunehelper_cli.exe（SHJ 永远用内置 shj-oa3-upload.exe）
intune_secret_key = ""         # 视源客户服务器 SecretKey（正式回传必填；本文件可不存：findany --auto 可用环境变量 INTUNE_SECRET_KEY，环境优先；CLI 参数 --secret-key 优先）
shj_secret_key = ""            # SHJ 凭证覆盖（token / 用户:口令；普通留空用 [shj] 登录态；findany --auto 可用环境变量 SHJ_UPLOAD_SECRET；写入本文件勿提交仓库）
args = "upload --stdin --secret-key ~secret_key~"   # 视源专属参数模板
timeout_sec = 60
max_retries = 3

# SHJ 观星台在线查询（「SN 在线直查」模式用；五个模式共用这一段）
[shj]
base_url = "https://api.heg-shj.com"   # SHJ 服务端新域名（支持 http:// 与 https://）；findany --auto 可用 --base 或环境变量 SHJ_BASE 覆盖
username = ""                   # 登录账号：SHJ 账号或 MES 账号（认证方式 auto 时自动选入口）；findany --auto 可用环境变量 SHJ_USERNAME 覆盖（配置可不存账号）
password = ""                   # 登录口令；本文件勿提交仓库；findany --auto 可用环境变量 SHJ_PASSWORD 覆盖（配置可不存口令）
auth_mode = "auto"              # auto 按账号类型自动选 | shj 平台本地账号 | mes 客户 MES 账号
remember_password = true        # true = 保存口令并在下次启动时自动登录；false = 口令不落盘、每次手动登录
sn_list = ""                    # 检索词：SN / 批次号 / 工单号（一行一个；逗号/分号也可；支持 * 通配）
platform = ""                   # 查询类型-测试平台（空=全部；如 e-autotest / hg-autotest）
station = ""                    # 查询类型-工站（空=全部；如 IFT / OFT）
data_type = "test_data"         # 数据类型：test_data 测试数据 | full_logs 完整日志文件
auto_export = true              # 获取后自动导出（默认开）
limit = 50                      # 每次查询最多多少条记录（1~10000；批次查询建议 10000）
timeout_sec = 10                # 单次请求超时（秒）
offline_ok = false              # true = 查询失败不判 FAIL（断网只记日志、不拦产线）

# ---------- 各个模式自己的模版（左侧栏的数据按模式独立存这里，互不影响） ----------
# 上面 [filter]/[upload]/[run] = 「当前模式」的镜像（findany --auto 与老工具只认它们）；
# 下面这些段由「保存配置」写入：切模式读各自那份，改哪个模式只动哪个模式。
[modes.scan.filter]
[modes.scan.upload]
[modes.scan.run]

[modes.parse.filter]
[modes.parse.upload]
[modes.parse.run]

[modes.upload.filter]
[modes.upload.upload]
[modes.upload.run]

[modes.retry.filter]
[modes.retry.upload]
[modes.retry.run]

[modes.snquery.filter]
[modes.snquery.upload]
[modes.snquery.run]
"#;

/// 输出默认 toml；成功 true。已存在时不覆盖。
pub fn write_default(path: &Path) -> bool {
    if path.exists() {
        return false;
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    std::fs::write(path, DEFAULT_TOML).is_ok()
}

// ---------- 解析（toml 文本 → SearchConfig） ----------

fn table<'a>(doc: &'a toml::Value, key: &str) -> Option<&'a toml::Value> {
    // 段名支持点分路径（`modes.scan.filter` 这种嵌套段），老的单层段名照旧
    let mut cur = doc;
    for part in key.split('.') {
        cur = cur.get(part)?;
    }
    cur.is_table().then_some(cur)
}

fn str_of(doc: &toml::Value, section: &str, key: &str, def: &str) -> String {
    table(doc, section)
        .and_then(|t| t.get(key))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| def.to_string())
}

fn bool_of(doc: &toml::Value, section: &str, key: &str, def: bool) -> bool {
    table(doc, section).and_then(|t| t.get(key)).and_then(|v| v.as_bool()).unwrap_or(def)
}

fn int_of(doc: &toml::Value, section: &str, key: &str, def: i64) -> i64 {
    table(doc, section).and_then(|t| t.get(key)).and_then(|v| v.as_integer()).unwrap_or(def)
}

fn float_of(doc: &toml::Value, section: &str, key: &str, def: f64) -> f64 {
    table(doc, section)
        .and_then(|t| t.get(key))
        .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64)))
        .unwrap_or(def)
}

fn str_list_of(doc: &toml::Value, section: &str, key: &str, def: &[&str]) -> Vec<String> {
    match table(doc, section).and_then(|t| t.get(key)).and_then(|v| v.as_array()) {
        Some(arr) => arr.iter().map(|v| v.as_str().unwrap_or("").trim().to_string()).filter(|s| !s.is_empty()).collect(),
        None => def.iter().map(|s| s.to_string()).collect(),
    }
}

/// toml 文本 → SearchConfig（缺字段用默认；未知段/键忽略，兼容旧模板）
pub fn parse_config(text: &str) -> SearchConfig {
    let doc: toml::Value = text.parse().unwrap_or(toml::Value::Table(Default::default()));
    parse_at(&doc, "", &SearchConfig::default())
}

/// 解析某个模式的模版段：`[modes.<模式>.filter]` / `.upload` / `.run`。
/// 段不存在则整份回落到 base（老档升级后第一次：三个模式先都拿到顶层那份，之后各自独立）。
pub fn parse_mode(text: &str, mode_key: &str, base: &SearchConfig) -> SearchConfig {
    let doc: toml::Value = text.parse().unwrap_or(toml::Value::Table(Default::default()));
    parse_at(&doc, &format!("modes.{mode_key}"), base)
}

/// 段名前缀化：pre="" → `filter`；pre="modes.scan" → `modes.scan.filter`
fn sec(pre: &str, name: &str) -> String {
    if pre.is_empty() {
        name.to_string()
    } else {
        format!("{pre}.{name}")
    }
}

/// 按段前缀解析一份配置：pre="" 读顶层 [filter]/[upload]/[run]，
/// pre="modes.scan" 读 [modes.scan.*]（模式级没有 process_priority/work_mode，继承 base）
fn parse_at(doc: &toml::Value, pre: &str, base: &SearchConfig) -> SearchConfig {
    let f = sec(pre, "filter");
    let u = sec(pre, "upload");
    let r = sec(pre, "run");
    let j = sec(pre, "shj");
    // 老档 work_mode = "filter"：按「当时是否开了回传」拆成 upload / parse（未开回传=纯解析）
    let legacy_upload_on = bool_of(doc, &u, "enabled", base.enabled);
    let mut cfg = SearchConfig {
        root_dir: str_of(doc, &f, "root_dir", &base.root_dir),
        name_filter: str_of(doc, &f, "name_filter", &base.name_filter),
        mem_limit_mb: int_of(doc, &f, "mem_limit_mb", base.mem_limit_mb).max(0),
        batch_dirs: bool_of(doc, &f, "batch_dirs", base.batch_dirs),
        batch_name_filter: str_of(doc, &f, "batch_name_filter", &base.batch_name_filter),
        keyword: str_of(doc, &f, "keyword", &base.keyword),
        mode: str_of(doc, &f, "mode", &base.mode),
        threads: int_of(doc, &f, "threads", base.threads),
        extensions: str_list_of(
            doc,
            &f,
            "extensions",
            &base.extensions.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
        ),
        encoding: str_of(doc, &f, "encoding", &base.encoding),
        case_sensitive: bool_of(doc, &f, "case_sensitive", base.case_sensitive),
        recursive: bool_of(doc, &f, "recursive", base.recursive),
        copy_files: bool_of(doc, &f, "copy_files", base.copy_files),
        record_miss: bool_of(doc, &f, "record_miss", base.record_miss),
        max_file_mb: float_of(doc, &f, "max_file_mb", base.max_file_mb),
        out_dir: str_of(doc, &f, "out_dir", &base.out_dir),
        ui_refresh_ms: int_of(doc, &f, "ui_refresh_ms", base.ui_refresh_ms).clamp(0, 5000),
        throttle_ms: int_of(doc, &f, "throttle_ms", base.throttle_ms).clamp(0, 5000),
        max_files: int_of(doc, &f, "max_files", base.max_files).max(0),
        cache_capacity_rows: int_of(doc, &f, "cache_capacity_rows", base.cache_capacity_rows).clamp(0, 100_000),
        log_type: str_of(doc, &f, "log_type", &base.log_type),
        enabled: bool_of(doc, &u, "enabled", base.enabled),
        dry_run: bool_of(doc, &u, "dry_run", base.dry_run),
        // 2026-12-19 业主口径：SHJ 回传类型只保留一个——自动识别（全部类型）；旧配置里手选的单一判型也归一为 auto。
        types: vec!["auto".to_string()],
        cli_path: str_of(doc, &u, "cli_path", &base.cli_path),
        secret_key: str_of(doc, &u, "secret_key", &base.secret_key),
        intune_secret_key: str_of(doc, &u, "intune_secret_key", &base.intune_secret_key),
        shj_secret_key: str_of(doc, &u, "shj_secret_key", &base.shj_secret_key),
        args: str_of(doc, &u, "args", &base.args),
        // 回传目标：intunehelper / shj 逗号多选都合法；显式空/未知值 → 空（未选目标，校验会拦），不再静默回落 shj
        upload_target: {
            let t = str_of(doc, &u, "target", &base.upload_target);
            let mut v: Vec<String> = Vec::new();
            for x in t.split(',').map(|s| s.trim().to_ascii_lowercase()) {
                if matches!(x.as_str(), "intunehelper" | "shj") && !v.contains(&x) {
                    v.push(x);
                }
            }
            v.join(",")
        },
        upload_operator: str_of(doc, &u, "operator", &base.upload_operator),
        upload_lot: str_of(doc, &u, "lot_no", &base.upload_lot),
        upload_station_name: str_of(doc, &u, "station_name", &base.upload_station_name),
        upload_station_code: str_of(doc, &u, "station_code", &base.upload_station_code),
        timeout_sec: float_of(doc, &u, "timeout_sec", base.timeout_sec),
        max_retries: int_of(doc, &u, "max_retries", base.max_retries),
        shj_base_url: str_of(doc, &j, "base_url", &base.shj_base_url),
        shj_username: str_of(doc, &j, "username", &base.shj_username),
        shj_password: str_of(doc, &j, "password", &base.shj_password),
        shj_auth_mode: str_of(doc, &j, "auth_mode", &base.shj_auth_mode),
        remember_password: bool_of(doc, &j, "remember_password", base.remember_password),
        shj_sn_list: str_of(doc, &j, "sn_list", &base.shj_sn_list),
        shj_platform: str_of(doc, &j, "platform", &base.shj_platform),
        shj_station: str_of(doc, &j, "station", &base.shj_station),
        shj_data_type: str_of(doc, &j, "data_type", &base.shj_data_type),
        shj_auto_export: bool_of(doc, &j, "auto_export", base.shj_auto_export),
        shj_limit: int_of(doc, &j, "limit", base.shj_limit).clamp(1, 10_000),
        shj_timeout_sec: float_of(doc, &j, "timeout_sec", base.shj_timeout_sec),
        shj_offline_ok: bool_of(doc, &j, "offline_ok", base.shj_offline_ok),
        auto_start: bool_of(doc, &r, "auto_start", base.auto_start),
        countdown_sec: int_of(doc, &r, "countdown_sec", base.countdown_sec),
        auto_close: bool_of(doc, &r, "auto_close", base.auto_close),
        process_priority: str_of(doc, &r, "process_priority", &base.process_priority),
        // 上次用的工作模式：启动时直接进这个模式的界面（scan / parse / upload / retry / snquery）。
        // 老档 `filter`（日志筛选/回传合成一档）按当时是否开了回传迁移到 upload / parse；
        // 非法值回落默认，避免手改 toml 写错就进不去界面。
        work_mode: {
            let v = str_of(doc, &r, "work_mode", &base.work_mode);
            match v.as_str() {
                "scan" | "parse" | "upload" | "retry" | "snquery" => v,
                "filter" => (if legacy_upload_on { "upload" } else { "parse" }).to_string(),
                _ => base.work_mode.clone(),
            }
        },
    };
    // 旧字段 secret_key 迁移（2026-12-19 两目标凭证独立）：
    // 新字段都为空且旧 secret_key 非空 → 按目标归属迁移：含视源 → 视源 SecretKey；否则 → SHJ 凭证覆盖。
    // 迁移后运行时不再读旧 secret_key；保存时由 cfg_value("secret_key") 写空，避免二次迁移。
    if cfg.intune_secret_key.trim().is_empty()
        && cfg.shj_secret_key.trim().is_empty()
        && !cfg.secret_key.trim().is_empty()
    {
        let old = cfg.secret_key.trim().to_string();
        if cfg.upload_target_list().iter().any(|t| t == "intunehelper") {
            cfg.intune_secret_key = old;
        } else {
            cfg.shj_secret_key = old;
        }
    }
    // 运行时不再读旧字段；保存时写空，避免旧值残留导致将来再次迁移。
    cfg.secret_key.clear();
    // 旧 SHJ 域名迁移（2026-12-24 更新为 api.heg-shj.com）
    migrate_shj_domain(&mut cfg);
    cfg
}

/// 旧 SHJ 接口域名自动迁移到新域名（只迁移已知旧域名 api.shj.com，保留路径/端口；厂内 IP 或自定义地址不动）
pub fn migrate_shj_domain(cfg: &mut SearchConfig) {
    let raw = cfg.shj_base_url.trim().to_string();
    if raw.is_empty() {
        return;
    }
    let lower = raw.to_ascii_lowercase();
    for old in ["https://api.shj.com", "http://api.shj.com"] {
        if lower == old || lower.starts_with(&format!("{old}/")) || lower.starts_with(&format!("{old}:")) {
            let mut rest = raw[old.len()..].to_string();
            if rest == ":443" || rest == ":80" {
                rest.clear();
            }
            cfg.shj_base_url = format!("https://api.heg-shj.com{rest}");
            return;
        }
    }
}

/// 从文件加载（文件不存在/解析失败时返回默认）。
///
/// **只读**：老档缺哪个受管键，就按默认值补在内存里（GUI 里每个选项照样可用），
/// 绝不回写文件 —— 只有 toml 不存在时才新建默认模板（ensure_config_file）。
/// 落盘只发生在一种情况：用户在 GUI 里点了「保存配置」。
pub fn load_config(path: &Path) -> SearchConfig {
    set_config_path(path);
    let Ok(text) = std::fs::read_to_string(path) else {
        return SearchConfig::default();
    };
    let mut cfg = parse_config(&text);
    if cfg.out_dir.is_empty() {
        cfg.out_dir = crate::core::config::default_out_dir(&crate::core::app_dir::app_dir())
            .to_string_lossy()
            .to_string();
    }
    cfg
}


// ---------- 写回（合并受管键，保留注释 / auto_start / 其余键） ----------

/// 工作模式固定顺序（界面下标与 [modes.*] 段名都按这个来）：
/// **scan / parse / upload / retry / snquery**
pub const MODE_KEYS: [&str; 5] = ["scan", "parse", "upload", "retry", "snquery"];

/// 该模式在 toml 里有没有自己的模版段（任一子段存在即算有）
fn has_mode_sections(doc: &toml::Value, key: &str) -> bool {
    ["filter", "upload", "run"]
        .iter()
        .any(|s| table(doc, &format!("modes.{key}.{s}")).is_some())
}

/// 五个模式各自的模版（顺序固定：**scan / parse / upload / retry / snquery**）。
///
/// 左侧栏的数据按模式独立：切模式读各自那份、保存时各写各的，互不覆盖。
/// `[modes.<模式>.*]` 段不存在时，该模式整份回落到顶层（老档第一次升级就是这个状态）；
/// 老档只有 `[modes.filter.*]`（解析+回传合一），parse / upload 都先回落到它，
/// 再按各自语义钉住回传开关（解析档永不回传）。
pub fn load_mode_configs(path: &Path) -> [SearchConfig; 5] {
    let base = load_config(path);
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let doc: toml::Value = text.parse().unwrap_or(toml::Value::Table(Default::default()));
    let mut out = [base.clone(), base.clone(), base.clone(), base.clone(), base.clone()];
    for (i, key) in MODE_KEYS.iter().enumerate() {
        let mut c = if has_mode_sections(&doc, key) {
            parse_mode(&text, key, &base)
        } else if (*key == "parse" || *key == "upload") && has_mode_sections(&doc, "filter") {
            // 老档：一档拆两档 —— 先继承老 filter 那份，再由各自语义覆盖
            parse_mode(&text, "filter", &base)
        } else {
            parse_mode(&text, key, &base)
        };
        if c.out_dir.is_empty() {
            c.out_dir = base.out_dir.clone();
        }
        c.work_mode = (*key).to_string();
        // 解析档：只解析，回传开关恒关；回传档：恒开（界面不再给「启用回传」开关）
        if *key == "parse" {
            c.enabled = false;
        } else if *key == "upload" {
            c.enabled = true;
        }
        out[i] = c;
    }
    out
}


/// `filter` 段的受管键（检索条件 / 文件类型 / 资源控制）
fn filter_keys() -> Vec<(&'static str, &'static str)> {
    vec![
        ("root_dir", "root_dir"),
        ("log_type", "log_type"),
        ("keyword", "keyword"),
        ("mode", "mode"),
        ("extensions", "extensions"),
        ("encoding", "encoding"),
        ("threads", "threads"),
        ("case_sensitive", "case_sensitive"),
        ("recursive", "recursive"),
        ("copy_files", "copy_files"),
        ("record_miss", "record_miss"),
        ("max_file_mb", "max_file_mb"),
        ("out_dir", "out_dir"),
        ("ui_refresh_ms", "ui_refresh_ms"),
        ("name_filter", "name_filter"),
        ("mem_limit_mb", "mem_limit_mb"),
        ("batch_dirs", "batch_dirs"),
        ("batch_name_filter", "batch_name_filter"),
        ("throttle_ms", "throttle_ms"),
        ("max_files", "max_files"),
        ("cache_capacity_rows", "cache_capacity_rows"),
    ]
}

/// `upload` 段的受管键（回传参数）
fn upload_keys() -> Vec<(&'static str, &'static str)> {
    vec![
        ("enabled", "enabled"),
        ("dry_run", "dry_run"),
        ("types", "types"),
        ("cli_path", "cli_path"),
        ("secret_key", "secret_key"),
        ("intune_secret_key", "intune_secret_key"),
        ("shj_secret_key", "shj_secret_key"),
        ("args", "args"),
        ("target", "upload_target"),
        ("operator", "upload_operator"),
        ("lot_no", "upload_lot"),
        ("station_name", "upload_station_name"),
        ("station_code", "upload_station_code"),
        ("timeout_sec", "timeout_sec"),
        ("max_retries", "max_retries"),
    ]
}

/// `run` 段的受管键（自动化开关 / 倒计时 / 进程优先级）
fn run_keys() -> Vec<(&'static str, &'static str)> {
    vec![
        ("auto_start", "auto_start"),
        ("countdown_sec", "countdown_sec"),
        ("auto_close", "auto_close"),
        ("process_priority", "process_priority"),
        ("work_mode", "work_mode"),
    ]
}

/// `shj` 段的受管键（SHJ 在线查询：地址 / 账号 / 清单 / 上限）。
/// 与 filter/upload/run 不同：这一段**不分模式**（四个模式共用同一份服务端与账号配置）。
fn shj_keys() -> Vec<(&'static str, &'static str)> {
    vec![
        ("base_url", "shj_base_url"),
        ("username", "shj_username"),
        ("password", "shj_password"),
        ("auth_mode", "shj_auth_mode"),
        ("remember_password", "remember_password"),
        ("sn_list", "shj_sn_list"),
        ("platform", "shj_platform"),
        ("station", "shj_station"),
        ("data_type", "shj_data_type"),
        ("auto_export", "shj_auto_export"),
        ("limit", "shj_limit"),
        ("timeout_sec", "shj_timeout_sec"),
        ("offline_ok", "shj_offline_ok"),
    ]
}

/// 受管键表：[段] -> [(toml 键, SearchConfig 字段)]
///
/// 顶层三段 = **当前模式**的镜像（`findany --auto` 与老工具只认它们）；
/// `modes.<模式>.<段>` = 五个模式各自的模版（左侧栏数据按模式独立），互不影响。
fn managed_keys() -> Vec<(String, Vec<(&'static str, &'static str)>)> {
    let mut v: Vec<(String, Vec<(&'static str, &'static str)>)> = vec![
        ("filter".to_string(), filter_keys()),
        ("upload".to_string(), upload_keys()),
        ("run".to_string(), run_keys()),
        ("shj".to_string(), shj_keys()),
    ];
    for m in MODE_KEYS {
        v.push((format!("modes.{m}.filter"), filter_keys()));
        v.push((format!("modes.{m}.upload"), upload_keys()));
        v.push((format!("modes.{m}.run"), run_keys()));
    }
    v
}

fn cfg_value(cfg: &SearchConfig, key: &str) -> Value {
    match key {
        "root_dir" => Value::String(cfg.root_dir.clone()),
        "log_type" => Value::String(cfg.log_type.clone()),
        "keyword" => Value::String(cfg.keyword.clone()),
        "mode" => Value::String(cfg.mode.clone()),
        "extensions" => Value::Array(cfg.extensions.iter().map(|e| Value::String(e.clone())).collect()),
        "encoding" => Value::String(cfg.encoding.clone()),
        "threads" => Value::Number(cfg.threads.into()),
        "case_sensitive" => Value::Bool(cfg.case_sensitive),
        "recursive" => Value::Bool(cfg.recursive),
        "copy_files" => Value::Bool(cfg.copy_files),
        "record_miss" => Value::Bool(cfg.record_miss),
        "max_file_mb" => Value::Number(serde_json::Number::from_f64(cfg.max_file_mb).unwrap_or_else(|| 20.into())),
        "out_dir" => Value::String(cfg.out_dir.clone()),
        "ui_refresh_ms" => Value::Number(cfg.ui_refresh_ms.into()),
        "name_filter" => Value::String(cfg.name_filter.clone()),
        "mem_limit_mb" => Value::Number(cfg.mem_limit_mb.into()),
        "batch_dirs" => Value::Bool(cfg.batch_dirs),
        "batch_name_filter" => Value::String(cfg.batch_name_filter.clone()),
        "throttle_ms" => Value::Number(cfg.throttle_ms.into()),
        "max_files" => Value::Number(cfg.max_files.into()),
        "cache_capacity_rows" => Value::Number(cfg.cache_capacity_rows.into()),
        "process_priority" => Value::String(cfg.process_priority.clone()),
        "work_mode" => Value::String(cfg.work_mode.clone()),
        "enabled" => Value::Bool(cfg.enabled),
        "dry_run" => Value::Bool(cfg.dry_run),
        "types" => Value::Array(cfg.types.iter().map(|t| Value::String(t.clone())).collect()),
        "cli_path" => Value::String(cfg.cli_path.clone()),
        "secret_key" => Value::String(cfg.secret_key.clone()),
        "intune_secret_key" => Value::String(cfg.intune_secret_key.clone()),
        "shj_secret_key" => Value::String(cfg.shj_secret_key.clone()),
        "args" => Value::String(cfg.args.clone()),
        "upload_target" => Value::String(cfg.upload_target.clone()),
        "upload_operator" => Value::String(cfg.upload_operator.clone()),
        "upload_lot" => Value::String(cfg.upload_lot.clone()),
        "upload_station_name" => Value::String(cfg.upload_station_name.clone()),
        "upload_station_code" => Value::String(cfg.upload_station_code.clone()),
        "timeout_sec" => Value::Number(serde_json::Number::from_f64(cfg.timeout_sec).unwrap_or_else(|| 60.into())),
        "max_retries" => Value::Number(cfg.max_retries.into()),
        "auto_start" => Value::Bool(cfg.auto_start),
        "countdown_sec" => Value::Number(cfg.countdown_sec.into()),
        "auto_close" => Value::Bool(cfg.auto_close),
        "shj_base_url" => Value::String(cfg.shj_base_url.clone()),
        "shj_username" => Value::String(cfg.shj_username.clone()),
        "shj_password" => Value::String(cfg.shj_password.clone()),
        "shj_auth_mode" => Value::String(cfg.shj_auth_mode.clone()),
        "remember_password" => Value::Bool(cfg.remember_password),
        "shj_sn_list" => Value::String(cfg.shj_sn_list.clone()),
        "shj_platform" => Value::String(cfg.shj_platform.clone()),
        "shj_station" => Value::String(cfg.shj_station.clone()),
        "shj_data_type" => Value::String(cfg.shj_data_type.clone()),
        "shj_auto_export" => Value::Bool(cfg.shj_auto_export),
        "shj_limit" => Value::Number(cfg.shj_limit.into()),
        "shj_timeout_sec" => {
            Value::Number(serde_json::Number::from_f64(cfg.shj_timeout_sec).unwrap_or_else(|| 10.into()))
        }
        "shj_offline_ok" => Value::Bool(cfg.shj_offline_ok),
        _ => Value::Null,
    }
}

/// 值 → TOML 右值。字符串优先字面量串（Windows 路径免双反斜杠）。
fn toml_value(v: &Value) -> String {
    match v {
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else {
                n.as_f64().map(|f| format!("{f}")).unwrap_or_default()
            }
        }
        Value::Array(arr) => format!("[{}]", arr.iter().map(toml_value).collect::<Vec<_>>().join(", ")),
        Value::Null => "''".to_string(),
        other => {
            let s = other.as_str().map(|x| x.to_string()).unwrap_or_else(|| other.to_string());
            if !s.contains('\'') && !s.contains('\n') {
                format!("'{s}'")
            } else {
                let esc = s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
                format!("\"{esc}\"")
            }
        }
    }
}

fn set_last(v: &mut Vec<(String, usize)>, section: &str, idx: usize) {
    match v.iter_mut().find(|(s, _)| s == section) {
        Some((_, i)) => *i = idx,
        None => v.push((section.to_string(), idx)),
    }
}

/// 段名 → 用哪一份配置：`modes.<模式>.<段>` 用该模式的模版；顶层 filter/upload/run 用当前模式那份。
/// （顶层段名的第二段不存在 → 落到 current；老档遗留的 `modes.filter.*` 不在受管键里，不会被写）
fn cfg_for_section<'a>(sec: &str, current: &'a SearchConfig, modes: &'a [SearchConfig; 5]) -> &'a SearchConfig {
    if let Some(k) = sec.split('.').nth(1) {
        if let Some(i) = MODE_KEYS.iter().position(|m| *m == k) {
            return &modes[i];
        }
    }
    current
}

/// 把配置合并回 toml：受管键改右值，缺键补齐到对应段末尾；
/// 注释、空行、run.auto_start 与其它未管键原样保留。返回写入路径。
pub fn save_config(path: &Path, cfg: &SearchConfig) -> std::io::Result<String> {
    // 兼容入口（自动化 / 测试）：只按一份配置写，五个模式段与顶层取同一个值
    let modes = [cfg.clone(), cfg.clone(), cfg.clone(), cfg.clone(), cfg.clone()];
    save_config_all(path, cfg, &modes)
}

/// 保存：顶层三段 = `current`（当前模式）的镜像，另加五个模式各自的模版段。
pub fn save_config_all(path: &Path, current: &SearchConfig, modes: &[SearchConfig; 5]) -> std::io::Result<String> {
    if !path.exists() {
        write_default(path);
    }
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.split('\n').collect();

    let mut section = String::new();
    let mut out: Vec<String> = Vec::new();
    let mut written: Vec<(String, String)> = Vec::new();
    let mut last_idx: Vec<(String, usize)> = Vec::new();

    let value_for = |sec: &str, key: &str| -> Option<Value> {
        let cfg = cfg_for_section(sec, current, modes);
        for (s, keys) in managed_keys() {
            if s != sec {
                continue;
            }
            for (tk, ck) in keys {
                if tk == key {
                    return Some(cfg_value(cfg, ck));
                }
            }
        }
        None
    };

    for ln in &lines {
        let s = ln.trim();
        // 段头允许带行尾注释（`[shj]  # 说明`）：只取第一个 `]` 之前的段名。
        // 旧实现要求整行以 `]` 结尾，带注释的段头会被当成普通行 → 段名不切换，
        // 后面「缺键补齐」就会再补一个同名段（TOML 不允许重复段，整份配置直接解析失败）。
        if s.starts_with('[') {
            if let Some(end) = s.find(']') {
                section = s[1..end].trim().to_string();
            }
        }
        if !s.starts_with('#') {
            if let Some((key, _)) = s.split_once('=') {
                let key = key.trim().to_string();
                if let Some(v) = value_for(&section, &key) {
                    let comment = match s.find('#') {
                        Some(h) => format!("  {}", &s[h..]),
                        None => String::new(),
                    };
                    out.push(format!("{key} = {}{comment}", toml_value(&v)));
                    written.push((section.clone(), key));
                    set_last(&mut last_idx, &section, out.len() - 1);
                    continue;
                }
            }
        }
        out.push((*ln).to_string());
        if !section.is_empty() {
            set_last(&mut last_idx, &section, out.len() - 1);
        }
    }

    // 缺键补齐：插到该段最后一行之后（自下而上，索引不漂移）
    let mut missing: Vec<(Vec<String>, usize)> = Vec::new();
    let mut new_sections: Vec<(String, Vec<String>)> = Vec::new();
    for (sec, keys) in managed_keys() {
        let mut adds: Vec<String> = Vec::new();
        for (tk, _) in keys {
            if written.iter().any(|(s, k)| s == &sec && k == tk) {
                continue;
            }
            if let Some(v) = value_for(&sec, tk) {
                adds.push(format!("{tk} = {}", toml_value(&v)));
            }
        }
        if adds.is_empty() {
            continue;
        }
        match last_idx.iter().find(|(s, _)| s == &sec) {
            Some((_, i)) => missing.push((adds, *i)),
            // 整段缺失（老档没有 [upload] 这类）：在文件末尾补出整段
            None => new_sections.push((sec, adds)),
        }
    }
    missing.sort_by_key(|(_, i)| std::cmp::Reverse(*i));
    for (adds, idx) in missing {
        for (offset, line) in adds.into_iter().enumerate() {
            out.insert(idx + 1 + offset, line);
        }
    }
    for (sec, adds) in new_sections {
        if out.last().map(|l| !l.trim().is_empty()).unwrap_or(false) {
            out.push(String::new());
        }
        out.push(format!("[{sec}]"));
        out.extend(adds);
    }

    let joined = out.join("\n");
    std::fs::write(path, &joined)?;
    Ok(path.to_string_lossy().to_string())
}

/// 需要时生成默认模板（GUI 首次启动）
pub fn ensure_config_file(path: &Path) -> bool {
    if path.exists() {
        return false;
    }
    write_default(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 默认模板必须是**合法 TOML**，且「写默认 → 改值 → 保存 → 读回」要原样往返。
    ///
    /// 这个用例守的是两类低概率但致命的错：① 模板里写成非法 TOML（parse 全盘回落默认值，
    /// 界面看起来正常、实际一个设置都没生效）；② 受管键漏登记（改了保存后不生效）。
    #[test]
    fn default_template_is_valid_toml_and_roundtrips() {
        let dir = std::env::temp_dir().join("findany-cfg-roundtrip");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("findany.toml");
        assert!(write_default(&p), "默认模板没写出来");
        let text = std::fs::read_to_string(&p).unwrap();
        match text.parse::<toml::Value>() {
            Ok(_) => {}
            Err(e) => panic!("默认模板不是合法 TOML：{e}\n----\n{text}"),
        }
        let mut cfg = load_config(&p);
        cfg.keyword = "KW-X".into();
        cfg.threads = 16;
        cfg.out_dir = "D:/out-x".into();
        cfg.shj_username = "ro".into();
        cfg.shj_sn_list = "SN-A\nSN-B".into();
        save_config(&p, &cfg).unwrap();
        let saved_text = std::fs::read_to_string(&p).unwrap();
        if let Err(e) = saved_text.parse::<toml::Value>() {
            panic!("保存后的文件不是合法 TOML：{e}");
        }
        let back = load_config(&p);
        assert_eq!(back.threads, 16, "threads 没写回");
        assert_eq!(back.keyword, "KW-X", "keyword 没写回");
        assert_eq!(back.out_dir, "D:/out-x", "out_dir 没写回");
        assert_eq!(back.shj_username, "ro", "[shj] username 没写回");
        assert_eq!(back.shj_sn_list, "SN-A\nSN-B", "[shj] sn_list 没写回");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
