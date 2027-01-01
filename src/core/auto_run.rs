//! 自动化运行（对齐 Python 版 TOML 流程：检测 → 回传 → 倒计时关）。
//!
//! 入口两条：
//!   findany --auto [--config x.toml]   无窗口跑完即退（产线无人值守）
//!   findany.toml 里 run.auto_start=true  GUI 起来即自动开跑

use crate::core::config::SearchConfig;
use crate::core::logfilter::engine::{self as fengine, FilterRunCfg};
use crate::core::logfilter::uploader::{resolve_cli_named, UploadProfile};

use crate::core::logfilter::autoconfig::CliArgs;

/// 按「回传目标」组装上传画像：
/// - `intunehelper`：视源客户服务器，通用 CLI（intunehelper_cli.exe，参数模板可配）；
/// - `shj`（默认）：SHJ服务器（OA3 过站），内置 `shj-oa3-upload.exe`，站点固定 `OA3`，
///   凭证优先显式 `secret_key`，否则用 `[shj]` 账号口令。
///
/// CLI 路径与参数只在这里解析一次：日志回传 / 历史重传 / 导出 / 无窗口模式全部走这一处，
/// 避免某条路忘了兜底（历史重传曾因此一开跑就「CLI 不存在」，整批全红）。
pub fn build_upload_profiles(cfg: &SearchConfig, app_dir: &str) -> Vec<UploadProfile> {
    cfg.upload_target_list()
        .iter()
        .map(|t| build_profile_for(t, cfg, app_dir))
        .collect()
}

/// 单个目标的上传画像（多选目标时每个目标一份，同一批逐目标同步回传）
fn build_profile_for(target: &str, cfg: &SearchConfig, app_dir: &str) -> UploadProfile {
    let mut p = UploadProfile {
        timeout_sec: cfg.timeout_sec,
        max_retries: cfg.max_retries,
        lot_fallback: cfg.upload_lot.clone(),
        operator_fallback: cfg.upload_operator.clone(),
        target_label: if target == "shj" { "SHJ服务器".into() } else { "视源客户服务器".into() },
        target_key: target.to_string(),
        ..Default::default()
    };
    if target == "shj" {
        // SHJ 永远用内置 shj-oa3-upload.exe，不读视源专属的 cfg.cli_path（两目标配置互不串用）
        p.cli_path = resolve_cli_named("", app_dir, "shj-oa3-upload.exe");
        // --log-dir ~log_dir~：把每台日志的原始 .log 一起上传（CLI 从该目录找 payload.log_file）
        // 工站：配置了「工站名」就用它（station_override 覆盖 payload.station）；
        // 留空则用日志自己的工位任务（task_tag，如 FFT / IFT / OA3），缺失才回落到 --station OA3。
        // 工站码：配置了才上报（details.legacy.station_code，平台会与映射核对）；留空不上报。
        // 2026-12-19 自识别类型：不再硬编码 `--station OA3`；工站由 CLI 按判型/日志字段自动解析
        // （OA3 判型仍落 OA3；其它类型取 payload.station＝日志 task_tag，缺失取文件名前缀）。
        // 若配置了工站名，仍通过 station_override 覆盖到 payload.station 强制生效。
        p.args = "upload --stdin --secret-key ~secret_key~ --base ~base_url~ --log-dir ~log_dir~".to_string();
        p.use_stdin = true;
        p.station_override = {
            let s = cfg.upload_station_name.trim();
            if s.is_empty() { None } else { Some(s.to_string()) }
        };
        p.station_code = cfg.upload_station_code.trim().to_string();
        // SHJ 专属凭证：shj_secret_key（token / 用户:口令）优先，留空才回退 [shj] 账号口令；不读视源 SecretKey。
        // 凭证：配置里的 shj_secret_key > [shj] 账号口令；两者都没有时留空（不要把 ":" 传给 CLI）——
        // CLI 参数为空会回退它自己的环境变量 SHJ_UPLOAD_SECRET / SHJ_USERNAME+SHJ_PASSWORD（CLI 优先使用）。
        let sk = cfg.shj_secret_key.trim();
        let u = cfg.shj_username.trim();
        p.secret_key = if !sk.is_empty() {
            sk.to_string()
        } else if !u.is_empty() || !cfg.shj_password.is_empty() {
            format!("{}:{}", u, cfg.shj_password)
        } else {
            String::new()
        };
        p.extra_vars = vec![("base_url".to_string(), cfg.shj_base_url.trim().to_string())];
    } else {
        // 视源客户服务器：通用 CLI（默认 intunehelper_cli.exe）+ 参数模板
        p.cli_path = resolve_cli_named(&cfg.cli_path, app_dir, "intunehelper_cli.exe");
        p.args = cfg.args.clone();
        p.use_stdin = cfg.use_stdin();
        // 视源专属 SecretKey（旧 secret_key 已在加载时迁移到 intune_secret_key）；不读 SHJ 字段。
        p.secret_key = cfg.intune_secret_key.clone();
    }
    p
}

/// 由 SearchConfig 组装筛选配置（GUI 与无窗口模式共用）
pub fn filter_cfg_from_cfg(cfg: &SearchConfig, app_dir: &str) -> FilterRunCfg {
    let profiles = build_upload_profiles(cfg, app_dir);
    let mut rcfg = FilterRunCfg {
        root_dir: cfg.root_dir.clone(),
        out_dir: cfg.out_dir.clone(),
        log_type: cfg.log_type.clone(),
        recursive: cfg.recursive,
        extensions: cfg.extensions.clone(),
        encoding: cfg.encoding.clone(),
        max_file_mb: cfg.max_file_mb,
        threads: cfg.threads,
        keep_logs: cfg.copy_files,
        record_miss: cfg.record_miss,
        // 解析档恒不回传；回传档恒回传（界面上已经不再给「启用回传」开关）；
        // 老档 filter 与重传沿用配置里的开关（重传本身不看这个字段）
        upload_enabled: match cfg.work_mode.as_str() {
            "parse" => false,
            "upload" => true,
            _ => cfg.enabled,
        },
        upload_types: cfg.types.clone(),
        dry_run: cfg.dry_run,
        profile: profiles.first().cloned().unwrap_or_default(),
        profiles,
        app_dir: app_dir.to_string(),
        ui_refresh_ms: cfg.ui_refresh_ms,
        name_filter: cfg.name_filter.clone(),
        mem_limit_mb: cfg.mem_limit_mb,
        batch_dirs: cfg.batch_dirs,
        batch_name_filter: cfg.batch_name_filter.clone(),
        throttle_ms: cfg.throttle_ms,
        max_files: cfg.max_files,
        cache_capacity_rows: cfg.cache_capacity_rows,
        // 统一管道的策略选择：TOML 的 work_mode 决定跑扫描 / 解析 / 回传 / 重传（差异只在这里）。
        // retry 必须原样透传：run_headless 靠它分流去「历史结果重传」，落成 filter 会静默变成日志筛选。
        // parse / upload = 老 filter 拆出来的两档（流程同一条日志管道，区别只在要不要回传）。
        mode: match cfg.work_mode.as_str() {
            "scan" | "retry" | "parse" | "upload" => cfg.work_mode.clone(),
            _ => "filter".into(),
        },
        keyword: cfg.keyword.clone(),
        match_mode: cfg.mode.clone(),
        case_sensitive: cfg.case_sensitive,
        // 断点续扫：进度文件路径稍后按任务指纹补（无窗口模式也落 —— 中断后能续）
        progress_path: String::new(),
        skip_dirs: Default::default(),
    };
    // 指纹依赖 root/mode/扩展名/名过滤，上面都填好了，这里补进度文件路径
    let fp = crate::core::logfilter::resume::task_fingerprint(&rcfg);
    rcfg.progress_path = crate::core::logfilter::resume::progress_path(&rcfg.out_dir, &fp);
    rcfg
}

/// CLI（--auto）凭证/地址的环境变量覆盖（运行期，仅内存；不写回 findany.toml）：
/// 配置文件里可以不保存 SHJ 账号口令、视源 SecretKey；启动 findany --auto 前用环境变量提供即可，
/// 且环境变量优先于配置文件（CLI 参数/环境 > 配置文件）。支持的变量：
/// - SHJ 地址：SHJ_BASE / FINDANY_SHJ_BASE
/// - SHJ 账号口令：SHJ_USERNAME / FINDANY_SHJ_USERNAME、SHJ_PASSWORD / FINDANY_SHJ_PASSWORD
/// - SHJ 凭证（token 或 用户:口令，等价 CLI --secret-key）：SHJ_UPLOAD_SECRET / FINDANY_SHJ_SECRET_KEY
/// - 视源客户服务器 SecretKey：INTUNE_SECRET_KEY / FINDANY_INTUNE_SECRET_KEY / INTUNEHELPER_SECRET_KEY
pub fn apply_env_overrides(cfg: &mut SearchConfig) {
    fn first_env(names: &[&str]) -> Option<String> {
        for n in names {
            if let Ok(v) = std::env::var(n) {
                let t = v.trim();
                if !t.is_empty() {
                    return Some(t.to_string());
                }
            }
        }
        None
    }
    if let Some(v) = first_env(&["SHJ_BASE", "FINDANY_SHJ_BASE"]) {
        cfg.shj_base_url = v;
    }
    if let Some(v) = first_env(&["SHJ_USERNAME", "FINDANY_SHJ_USERNAME"]) {
        cfg.shj_username = v;
    }
    for n in ["SHJ_PASSWORD", "FINDANY_SHJ_PASSWORD"] {
        if let Ok(v) = std::env::var(n) {
            if !v.is_empty() {
                cfg.shj_password = v; // 口令保留原样（可能含首尾空格）
                break;
            }
        }
    }
    if let Some(v) = first_env(&["SHJ_UPLOAD_SECRET", "FINDANY_SHJ_SECRET_KEY"]) {
        cfg.shj_secret_key = v;
    }
    if let Some(v) = first_env(&["INTUNE_SECRET_KEY", "FINDANY_INTUNE_SECRET_KEY", "INTUNEHELPER_SECRET_KEY"]) {
        cfg.intune_secret_key = v;
    }
}

/// `--auto` 一条命令直达：命令行参数覆盖配置（仅内存；优先级 CLI 参数 > 环境变量 > findany.toml）。
/// 例：findany.exe --auto --dir D:\logs --uname shj --passwd *** --base http://192.168.127.8:8090
///     [--secret-key <视源SecretKey>] [--shj-secret <token|用户:口令>] [--out D:\out] [--dry-run]
pub fn apply_cli_overrides(cfg: &mut SearchConfig, cli: &CliArgs) {
    if let Some(v) = cli.root_dir.as_ref() { cfg.root_dir = v.clone(); }
    if let Some(v) = cli.out_dir.as_ref() { cfg.out_dir = v.clone(); }
    if let Some(v) = cli.uname.as_ref() { cfg.shj_username = v.clone(); }
    if let Some(v) = cli.passwd.as_ref() { cfg.shj_password = v.clone(); }
    if let Some(v) = cli.base_url.as_ref() { cfg.shj_base_url = v.clone(); }
    if let Some(v) = cli.shj_secret.as_ref() { cfg.shj_secret_key = v.clone(); }
    if let Some(v) = cli.intune_secret.as_ref() { cfg.intune_secret_key = v.clone(); }
    if let Some(v) = cli.lot_no.as_ref() { cfg.upload_lot = v.clone(); }
    if let Some(v) = cli.operator.as_ref() { cfg.upload_operator = v.clone(); }
    if let Some(v) = cli.station_name.as_ref() { cfg.upload_station_name = v.clone(); }
    if let Some(v) = cli.station_code.as_ref() { cfg.upload_station_code = v.clone(); }
    if let Some(v) = cli.target.as_ref() {
        let mut t: Vec<String> = Vec::new();
        for x in v.split(',').map(|s| s.trim().to_ascii_lowercase()) {
            if matches!(x.as_str(), "intunehelper" | "shj") && !t.contains(&x) { t.push(x); }
        }
        cfg.upload_target = t.join(",");
    }
    if let Some(v) = cli.log_type.as_ref() {
        if let Some(t) = crate::core::logfilter::autoconfig::normalize_log_type_arg(v) {
            // 指定判型：筛选/回传都只处理该类型（如 OA3 → etest(OA3)；其它判型在回传时记「不适用：跳过」，不上传）
            cfg.log_type = t.to_string();
            cfg.types = if t == "auto" { vec!["auto".to_string()] } else { vec![t.to_string()] };
        }
    }
    if let Some(v) = cli.work_mode.as_ref() { cfg.work_mode = v.trim().to_ascii_lowercase(); }
    if let Some(v) = cli.dry_run { cfg.dry_run = v; }
    if let Some(v) = cli.threads { cfg.threads = v.clamp(1, 64); }
}

/// 相对路径支持（如 `--dir ../../logs` / `--out ../../out` / 配置里的相对 root_dir）：
/// 先按当前工作目录解析；不存在再按程序所在目录解析；最后规范化为绝对路径（便于把日志目录传给子 CLI）。
pub fn resolve_user_path(app_dir: &str, p: &str) -> String {
    let path = std::path::Path::new(p);
    if p.trim().is_empty() || path.is_absolute() {
        return p.to_string();
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let c1 = cwd.join(path);
    let chosen = if c1.exists() {
        c1
    } else {
        let c2 = std::path::Path::new(app_dir).join(path);
        if c2.exists() { c2 } else { c1 }
    };
    let abs = chosen.canonicalize().unwrap_or(chosen);
    let s = abs.to_string_lossy().to_string();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        stripped.to_string()
    } else {
        s
    }
}

/// 登录一次拿 token（无窗口自动化：整批回传共用这个登录态，不再逐台登录）
fn shj_login_once(cfg: &SearchConfig) -> Result<String, String> {
    let timeout = std::time::Duration::from_secs_f64(cfg.shj_timeout_sec.max(3.0));
    let mut c = crate::core::snquery::SnClient::new(&cfg.shj_base_url, timeout).map_err(|e| e.to_string())?;
    let info = c
        .login(cfg.shj_username.trim(), &cfg.shj_password, &cfg.shj_auth_mode)
        .map_err(|e| e.to_string())?;
    if info.token.trim().is_empty() {
        return Err("登录响应没有 token".into());
    }
    Ok(info.token)
}

/// 把 token 塞进 SHJ 目标的画像（只改 SHJ，不动「视源客户服务器」自己的 SecretKey）
pub(crate) fn apply_shj_token(rcfg: &mut FilterRunCfg, token: &str) {
    for p in rcfg.profiles.iter_mut() {
        if p.target_key == "shj" {
            p.secret_key = token.to_string();
        }
    }
    if rcfg.profile.target_key == "shj" {
        rcfg.profile.secret_key = token.to_string();
    }
}

/// 无窗口自动化：跑完返回退出码（0=成功，1=有失败项，2=首次生成模板）
pub fn run_headless(cli: &CliArgs, app_dir: &str) -> i32 {
    if let Some(v) = cli.log_type.as_deref() {
        if crate::core::logfilter::autoconfig::normalize_log_type_arg(v).is_none() {
            println!(
                "[findany] --type/--log-type 不支持：{v}（可选：auto / OA3 / etest / e-autotest / 海格旧测试2 / 海格旧测试3 / 视源测试3）"
            );
            return 1;
        }
    }
    let path = crate::core::logfilter::autoconfig::resolve_path(cli, app_dir);
    let mut cfg;
    if path.is_file() {
        // 统一走 load_config：解析 + 老档自愈回写（与 GUI 同一套规则）
        cfg = crate::core::logfilter::autoconfig::load_config(&path);
    } else if cli.has_runtime_overrides() {
        // 没有 findany.toml 也能一条命令跑：默认配置 + 命令行参数（默认数据回传档）
        cfg = SearchConfig::default();
        cfg.work_mode = "upload".into();
        cfg.enabled = true;
        cfg.log_type = "auto".into();
        cfg.cache_capacity_rows = 100_000;
        cfg.batch_dirs = true;
        cfg.dry_run = false;
        cfg.upload_target = "shj".into();
        cfg.process_priority = "below_normal".into();
    } else {
        {
            // 与 Python 一致：找不到 toml 就输出一份默认模板并提示，而不是直接报错
            let created = crate::core::logfilter::autoconfig::write_default(&path);
            crate::core::app_dir::log_line(
                "findany-run.log",
                "info",
                &format!("未找到 {}，已生成默认模板（created={created}）", path.display()),
            );
            println!("[findany] 未找到 {}，已生成默认模板", path.display());
            println!("[findany] 编辑 root_dir 与 upload.* 后重新运行 --auto");
            return 2;
        }
    }
    // CLI 运行期凭证/地址：环境变量优先于配置文件（配置里可以不存 SHJ 账号口令 / 视源 SecretKey；不落盘）
    apply_env_overrides(&mut cfg);
    // 命令行参数最优先（--uname/--passwd/--base/--dir/--secret-key(视源)/--shj-secret 等；不写回配置）
    apply_cli_overrides(&mut cfg, cli);
    // 相对路径（../../logs 等）解析为绝对路径：当前工作目录优先，其次程序目录
    if !cfg.root_dir.trim().is_empty() {
        cfg.root_dir = resolve_user_path(app_dir, cfg.root_dir.trim());
    }
    if !cfg.out_dir.trim().is_empty() {
        cfg.out_dir = resolve_user_path(app_dir, cfg.out_dir.trim());
    }
    cfg.resolve_out_dir(std::path::Path::new(app_dir));
    // 资源控制：无窗口模式也要按配置调低进程优先级（服务器上别抢生产任务）
    crate::apply_process_priority(&cfg.process_priority);

    // 「SHJ 在线查询」档：不遍历目录，直接按 SN 向服务端要测试结果（GUI 与 --auto 共用一套结论）。
    if cfg.work_mode == "snquery" {
        return run_headless_snquery(&cfg, app_dir);
    }

    let rcfg = filter_cfg_from_cfg(&cfg, app_dir);
    let mut rcfg = rcfg;
    // SHJ 回传「登录一次覆盖全程」：启动时换一次 token 塞进 SHJ 画像，
    // 之后 CLI 每次调用直接用 token —— 不再逐台登录（平台侧频繁登录会被限流/记审计）。
    if !cfg.dry_run && cfg.upload_target_list().iter().any(|t| t == "shj") && !cfg.shj_username.trim().is_empty() && !cfg.shj_password.is_empty() {
        match shj_login_once(&cfg) {
            Ok(tok) => {
                apply_shj_token(&mut rcfg, &tok);
                let msg = format!(
                    "SHJ 登录一次（{}），后续回传复用该登录态，不再逐台登录",
                    cfg.shj_username.trim()
                );
                crate::core::app_dir::log_line("findany-run.log", "info", &msg);
                println!("[findany] {msg}");
            }
            Err(e) => {
                let msg = format!("SHJ 登录失败：{e}（回传将回退为逐台用账号口令登录）");
                crate::core::app_dir::log_line("findany-run.log", "err", &msg);
                println!("[findany] {msg}");
            }
        }
    }
    crate::core::app_dir::log_line(
        "findany-run.log",
        "info",
        &format!("自动化开跑 root={} 类型={} 回传={}", rcfg.root_dir, rcfg.log_type, rcfg.upload_enabled),
    );
    let cancel = std::sync::atomic::AtomicBool::new(false);

    // 重传模式：跑的是「历史结果 xlsx 逐行重传」，不是日志管道。
    // findany.toml 是 GUI 与自动化共用的 —— GUI 停在重传模式保存后，产线的 --auto 必须也真的重传，
    // 否则会静默变成日志筛选（这是最危险的那种失败：看着跑完了，其实一台都没回传）。
    if rcfg.mode == "retry" {
        let (tx, rx) = std::sync::mpsc::sync_channel(32);
        let _handle = crate::core::logfilter::retry::spawn_retry(
            rcfg.root_dir.clone(),
            rcfg.out_dir.clone(),
            if rcfg.profiles.is_empty() {
                vec![rcfg.profile.clone()]
            } else {
                rcfg.profiles.clone()
            },
            rcfg.dry_run,
            tx,
        );
        // 每个文件完成都会带一份 summary；正常以 Done 收尾，通道断了就用最后一份
        let mut summary = fengine::FilterSummary::default();
        loop {
            match rx.recv() {
                Ok(fengine::FilterEvent::Batch(out)) => summary = out.summary,
                Ok(fengine::FilterEvent::Done(out, _)) => {
                    summary = out.summary;
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        crate::core::app_dir::log_line(
            "findany-run.log",
            "info",
            &format!(
                "自动化结束（重传）：结果文件 {}，回传 成功{}/冲突{}/失败{}，耗时 {}s",
                summary.extracted, summary.upload_ok, summary.upload_conflict, summary.upload_fail, summary.elapsed
            ),
        );
        let (content, ok) = crate::core::logfilter::retry::retry_verdict(&summary, rcfg.dry_run);
        crate::core::result::emit(&content, ok, "auto");
        if ok {
            println!("[findany] PASS {content}");
            0
        } else {
            println!("[findany] FAIL {content}");
            1
        }
    } else {
        let (_items, summary) = fengine::run_filter(&rcfg, None, &cancel);
        let is_scan = rcfg.mode == "scan";
        let is_parse = rcfg.mode == "parse";
        crate::core::app_dir::log_line(
            "findany-run.log",
            "info",
            &if is_scan {
                format!(
                    "自动化结束（扫描）：文件 {}，命中 {}，未命中 {}，跳过 {}，耗时 {}s，产物 {}",
                    summary.total, summary.hit, summary.miss, summary.skipped, summary.elapsed, summary.batch_dir
                )
            } else if is_parse {
                format!(
                    "自动化结束（解析）：文件 {}，提取 {}，未知 {}，跳过 {}，耗时 {}s，产物 {}",
                    summary.total, summary.extracted, summary.unknown, summary.skipped, summary.elapsed, summary.batch_dir
                )
            } else {
                format!(
                    "自动化结束：文件 {}，提取 {}，跳过 {}，回传 成功{}/冲突{}/失败{}，耗时 {}s，产物 {}",
                    summary.total, summary.extracted, summary.skipped, summary.upload_ok, summary.upload_conflict, summary.upload_fail, summary.elapsed, summary.batch_dir
                )
            },
        );
        // 扫描 / 解析 / 回传是三套判定：扫描看「命中 > 0」，解析看「提取 > 0」，回传还要看回传异常。
        // 以前扫描也走 filter_verdict —— 一个都没命中时 --auto 仍报 PASS，结论里连命中数都没有。
        let (content, ok) = if is_scan {
            fengine::scan_verdict(&summary)
        } else if is_parse {
            fengine::parse_verdict(&summary)
        } else {
            fengine::filter_verdict(&summary, rcfg.upload_enabled, rcfg.dry_run)
        };
        crate::core::result::emit(&content, ok, "auto");
        if ok {
            println!("[findany] PASS {content}");
            0
        } else {
            println!("[findany] FAIL {content}");
            1
        }
    }
}

/// 无窗口「SN 在线查询」：登录 → 逐台查 → 落 xlsx 产物 → 打 R 结论。
///
/// 与 GUI 同一条执行体（`snquery::run`），差异只在进度回调与产物落地方式；
/// 结论也共用 `snquery::verdict`，界面与 `--auto` 不会各说一套。
pub fn run_headless_snquery(cfg: &SearchConfig, app_dir: &str) -> i32 {
    use serde_json::{Map, Value};
    let qcfg = crate::core::snquery::SnQueryCfg::from_cfg(cfg);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    crate::core::app_dir::log_line(
        "findany-run.log",
        "info",
        &format!(
            "在线检索开跑 server={} 账号={} 认证={} 检索词 {} 个 平台={} 工站={} 数据类型={}",
            qcfg.base_url,
            qcfg.username,
            qcfg.auth_mode,
            qcfg.keywords.len(),
            if qcfg.platform.is_empty() { "全部" } else { qcfg.platform.as_str() },
            if qcfg.station.is_empty() { "全部" } else { qcfg.station.as_str() },
            qcfg.data_type
        ),
    );
    let log = |lvl: &str, msg: &str| {
        crate::core::app_dir::log_line("findany-run.log", lvl, msg);
        println!("[findany] {msg}");
    };
    let progress = |_d: usize, _t: usize, _sn: &str, _st: &str| {};
    let mut rows: Vec<Map<String, Value>> = Vec::new();
    let mut on_item = |row: &Map<String, Value>| rows.push(row.clone());
    let out = crate::core::snquery::run(&qcfg, &cancel, &log, &progress, &mut on_item);

    // 产物：测试数据 → 批次目录 + sn_query_result.xlsx；完整日志 → run 已建批次目录并落 logs/
    // （这里再补一份记录清单 xlsx；产物写失败不影响退出码：结论已经在 R 行里）
    let mut product = String::new();
    if !rows.is_empty() {
        let batch = if !out.batch_dir.is_empty() {
            Ok(out.batch_dir.clone())
        } else {
            crate::core::exporter::make_batch_dir(&cfg.out_dir).map(|b| b.path)
        };
        match batch {
            Ok(batch) => {
                let path = std::path::Path::new(&batch).join("sn_query_result.xlsx");
                let summary: Vec<(&str, String)> = vec![
                    ("模式", "在线检索（SHJ 观星台）".to_string()),
                    ("服务端", qcfg.base_url.clone()),
                    ("登录账号", qcfg.username.clone()),
                    ("认证方式", qcfg.auth_mode.clone()),
                    ("检索词", qcfg.keywords.join("，")),
                    ("测试平台", if qcfg.platform.is_empty() { "全部".into() } else { qcfg.platform.clone() }),
                    ("工站", if qcfg.station.is_empty() { "全部".into() } else { qcfg.station.clone() }),
                    ("数据类型", if qcfg.wants_logs() { "完整日志文件".into() } else { "测试数据".into() }),
                    ("记录数 / SN 台数", format!("{} / {}", out.records, out.sns)),
                    ("通过 / 未通过", format!("{} / {}", out.passed, out.failed)),
                    ("未找到 / 查询失败", format!("{} / {}", out.missing, out.errors)),
                    ("日志 下载 / 缺失", format!("{} / {}", out.logs_ok, out.logs_missing)),
                    ("耗时(秒)", format!("{:.2}", out.elapsed)),
                    ("导出时间", chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()),
                    ("说明", "一条 = 一个工站的一次过站记录；未找到/查询失败看「说明」列".to_string()),
                ];
                match crate::core::logfilter::report::export_sn_excel(&path.to_string_lossy(), &rows, &summary) {
                    Ok(p) => product = format!("，产物 {p}"),
                    Err(e) => crate::core::app_dir::log_line(
                        "findany-run.log",
                        "err",
                        &format!("导出在线查询 Excel 失败：{e}"),
                    ),
                }
            }
            Err(e) => crate::core::app_dir::log_line(
                "findany-run.log",
                "err",
                &format!("创建产物目录失败（{}）：{e}", cfg.out_dir),
            ),
        }
    }
    let _ = app_dir;
    let (content, ok) = crate::core::snquery::verdict(&out, cfg.shj_offline_ok);
    let content = format!("{content}{product}");
    crate::core::result::emit(&content, ok, "snquery");
    if ok {
        println!("[findany] PASS {content}");
        0
    } else {
        println!("[findany] FAIL {content}");
        1
    }
}
