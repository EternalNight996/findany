//! 通用 CLI 回传：子进程调第三方 CLI（默认 intunehelper_cli.exe）逐台上传并判结果
//! （对齐 sonar/logfilter/uploader.py，判定规则移植 etest-core check_data 思路）。
//!
//! 退出码 ∈ success_codes 且 stdout JSON status ∈ status_ok -> ok（绿）
//! 退出码 ∈ conflict_codes                                 -> conflict（黄，转人工）
//! 退出码 ∈ retry_codes 仅重试；其余 / 判定失败             -> fail（红）

use serde_json::{Map, Value};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const ST_OK: &str = "ok";

/// 多目标回传结果合并：任一失败→失败；有冲突→冲突；有已存在记录→已存在记录；全 dry-run→dry-run；否则成功。
/// `error` 里带上失败目标名，界面上能看出是哪个服务器没通。
pub fn merge_results(parts: &[(String, UploadResult)]) -> UploadResult {
    if parts.is_empty() {
        return UploadResult {
            status: ST_FAIL.into(),
            error: "没有可用的回传目标".into(),
            ..Default::default()
        };
    }
    if parts.len() == 1 {
        return parts[0].1.clone();
    }
    let mut out = UploadResult::default();
    let mut errs: Vec<String> = Vec::new();
    let mut oks: Vec<String> = Vec::new();
    let mut details: Vec<String> = Vec::new();
    for (label, r) in parts {
        out.attempts += r.attempts;
        out.elapsed += r.elapsed;
        if !r.detail.is_empty() {
            details.push(format!("[{label}] {}", r.detail));
        }
        if r.status == ST_EXISTS {
            oks.push(format!("{label}：已存在记录"));
        } else if r.error.is_empty() {
            oks.push(format!("{label}：{}", if r.resp_status.is_empty() { r.status.clone() } else { r.resp_status.clone() }));
        } else {
            errs.push(format!("{label}：{}", r.error));
        }
        if !r.request_id.is_empty() {
            if !out.request_id.is_empty() {
                out.request_id.push(';');
            }
            out.request_id.push_str(&r.request_id);
        }
    }
    let any_fail = parts.iter().any(|(_, r)| r.status == ST_FAIL);
    let any_conflict = parts.iter().any(|(_, r)| r.status == ST_CONFLICT);
    let any_exists = parts.iter().any(|(_, r)| r.status == ST_EXISTS);
    let all_dry = parts.iter().all(|(_, r)| r.status == ST_DRY_RUN);
    out.status = if any_fail {
        ST_FAIL.into()
    } else if any_conflict {
        ST_CONFLICT.into()
    } else if any_exists {
        ST_EXISTS.into()
    } else if all_dry {
        ST_DRY_RUN.into()
    } else {
        ST_OK.into()
    };
    out.resp_status = oks.join("；");
    out.error = errs.join("；");
    out.detail = details.join("︱");
    out.exit_code = parts[0].1.exit_code;
    out.payload_json = parts[0].1.payload_json.clone();
    out
}
pub const ST_CONFLICT: &str = "conflict";
pub const ST_FAIL: &str = "fail";
pub const ST_DRY_RUN: &str = "dry_run";
/// 过站质量拦截里的「该 SN 在该工站已有 pass 记录（重复过站）」：
/// 平台返回 HTTP 300（CLI 退出码 12），但不是故障——界面按「已存在记录」黄色显示。
pub const ST_EXISTS: &str = "exists";

/// 视源客户服务器固定只接收 OA3 数据（无论 SHJ 的 types 怎么选）。
pub const INTUNE_ACCEPTED_TYPE: &str = "etest(OA3)";
/// SHJ 自动识别（types=["auto"]）时认可的已识别判型。
pub const KNOWN_TYPES: [&str; 6] = ["etest(OA3)", "etest", "e-autotest", "海格旧测试2", "海格旧测试3", "视源测试3"];

/// 某行判型是否允许发给指定目标（单一事实源；engine 按目标逐行路由用）。
/// - `intunehelper`（视源客户服务器）：只接收 `etest(OA3)`；
/// - `shj`：`cfg_types` 含 `auto` → 全部已识别判型；否则仅 `cfg_types` 里显式列出的判型；
/// - 其它 / 空 target_key：不接受（未选目标不静默回落）。
pub fn target_accepts_type(target_key: &str, detected_type: &str, cfg_types: &[String]) -> bool {
    match target_key {
        "intunehelper" => detected_type == INTUNE_ACCEPTED_TYPE,
        "shj" => {
            let auto = cfg_types.iter().any(|t| t.trim().eq_ignore_ascii_case("auto"));
            if auto {
                KNOWN_TYPES.contains(&detected_type)
            } else {
                cfg_types.iter().any(|t| t == detected_type)
            }
        }
        _ => false,
    }
}

/// 判定一条平台/CLI 的拦截文案是不是「已有过站记录（重复过站）」。
/// 规范 §4.3 原文：「…在工站 X 已有过站记录（…，记录 …）；重复过站已拦截 —— 如需重测请…删除原记录…」
/// 其它 300（未映射 / 缺工站编码 / 未绑定 MES / 缺核心项）仍算「过站失败」。
pub fn is_duplicate_station_block(msg: &str) -> bool {
    msg.contains("已有过站记录") || msg.contains("已存在过站记录") || msg.contains("重复过站已拦截")
}

/// 界面「回传状态」三色口径：
/// - `accepted` → **已过站**（绿：本次新写入过站记录）
/// - `duplicate_accepted` → **已存在记录**（黄：该 SN 之前已上报，去重命中，未重复入库）
/// - `exists`（质量拦截「已有过站记录」）→ **已存在记录**（黄：同工站已有 pass 记录，平台拦截不新增）
/// - 冲突/失败 → **过站失败**（红）
/// - dry-run → dry-run
pub fn state_label(status: &str, resp_status: &str) -> &'static str {
    match status {
        ST_OK if resp_status == "duplicate_accepted" => "已存在记录",
        ST_OK => "已过站",
        ST_EXISTS => "已存在记录",
        ST_CONFLICT | ST_FAIL => "过站失败",
        ST_DRY_RUN => "dry-run",
        _ => "",
    }
}

pub const REQUIRED_FIELDS: [&str; 4] = ["serial_number", "product_key_id", "hardware_hash", "baseboard_product"];

/// payload 键 <- 提取字段名（etest(OA3) 提取器字段）。
pub fn default_field_map() -> Vec<(String, String)> {
    [
        ("serial_number", "sn"),
        ("product_key_id", "product_key_id"),
        ("hardware_hash", "hardware_hash"),
        ("baseboard_product", "baseboard_product"),
        // ↓ 2026-12-16：回传给观星台的「完整记录」所需字段（此前只有前 4 个，
        //   导致平台侧缺批次/机型/耗时/测试项/日志 —— 业主口径：完整日志不能缺 OA3 测试项与解析）
        ("test_duration_ms", "duration_ms"),
        ("mo_lot_no", "mo_lot_no"),
        ("station", "task_tag"),
        ("project_version", "project_version"),
        ("worker_no", "worker_no"),
        ("apps_json", "apps_json"),
        ("oa3_item_json", "oa3_item_json"),
        ("log_file", "log_file"),
        // 自识别类型 + 各类型通用/设备/结果字段（2026-12-19）：CLI 据此按判型组 SHJ 记录
        ("detected_type", "detected_type"),
        ("production_num", "production_num"),
        ("system_sn", "system_sn"),
        ("board_sn", "board_sn"),
        ("uuid", "uuid"),
        ("os_key", "os_key"),
        ("bios_version", "bios_version"),
        ("lan", "lan"),
        ("wifilan", "wifilan"),
        ("bluetooth", "bluetooth"),
        ("oa3_key", "oa3_key"),
        ("oa3_id", "oa3_id"),
        ("json_status", "json_status"),
        // OA3 解析字段（filter_result.xlsx 明细里的解析列）→ 随 payload 交给 SHJ CLI，
        // 由 CLI 追加成 details.apps 里的「解析项」（保留原始测试项/核心项的同时把解析结果显示出来）
        ("oa3_result", "oa3_result"),
        ("product_key", "product_key"),
        ("pk_state", "product_key_state"),
        ("hash_len", "hardware_hash_len"),
        ("hash_sha256", "hardware_hash_sha256"),
        ("inject_start", "inject_start_at"),
        ("inject_end", "inject_end_at"),
        ("json_state", "json_state"),
        ("json_res_value", "json_res_value"),
        ("json_runtime_secs", "json_runtime_secs"),
        ("oa3_log_path", "oa3_log_path"),
        ("json_synthesized", "json_synthesized"),
        // 日志原始「工位任务」（task_tag，如 FFT）：与 station_name 分开，解析项里要按原值展示
        ("task_tag", "task_tag"),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect()
}

#[derive(Debug, Clone)]
pub struct UploadProfile {
    /// 目标名（多选回传时用于日志与错误里区分「视源客户服务器 / SHJ服务器」）
    pub target_label: String,
    /// 目标 key：`intunehelper`（视源客户服务器）| `shj`（SHJ服务器）；路由/凭证隔离只认 key，不靠中文 label。
    pub target_key: String,
    pub cli_path: String,
    /// 占位符 ~key~ 仿 etest rkey
    pub args: String,
    /// 额外占位符（如 ~base_url~）：服务端地址等「不是提取字段」的值
    pub extra_vars: Vec<(String, String)>,
    /// false 时 payload 经 ~payload~ 传参
    pub use_stdin: bool,
    pub timeout_sec: f64,
    /// 仅对 retry_codes 生效
    pub max_retries: i64,
    /// 退避基数：delay * 2^n
    pub retry_delay: f64,
    pub secret_key: String,
    /// 强制 payload 里的 station（SHJ 目标配置了「工站名」时用；None = 取日志 task_tag）
    pub station_override: Option<String>,
    /// SHJ 工站码（details.legacy.station_code；空 = 不上报，平台不核对）
    pub station_code: String,
    /// 批次号兜底：日志里没有 mo_lot_no 时用配置值（SHJ 目标要批次）
    pub lot_fallback: String,
    /// 操作员兜底：日志里没有 worker_no 时用配置值（SHJ 目标要操作员）
    pub operator_fallback: String,
    pub success_codes: Vec<i64>,
    pub conflict_codes: Vec<i64>,
    pub retry_codes: Vec<i64>,
    pub status_ok: Vec<String>,
    pub field_map: Vec<(String, String)>,
}

impl Default for UploadProfile {
    fn default() -> Self {
        Self {
            target_label: String::new(),
            target_key: String::new(),
            cli_path: String::new(),
            args: "upload --stdin --secret-key ~secret_key~".into(),
            extra_vars: Vec::new(),
            use_stdin: true,
            timeout_sec: 60.0,
            max_retries: 3,
            retry_delay: 1.0,
            secret_key: String::new(),
            station_override: None,
            station_code: String::new(),
            lot_fallback: String::new(),
            operator_fallback: String::new(),
            success_codes: vec![0],
            conflict_codes: vec![12],
            retry_codes: vec![21],
            status_ok: vec!["accepted".into(), "duplicate_accepted".into()],
            field_map: default_field_map(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct UploadResult {
    pub status: String,
    pub exit_code: Option<i64>,
    pub resp_status: String,
    pub request_id: String,
    pub attempts: i64,
    pub elapsed: f64,
    /// dry-run / 校验用；审计文件不落它（SOP 第 6 条）
    pub payload_json: String,
    pub error: String,
    pub stdout: String,
    /// 服务器返回的明细（record_id / log_status / log_note / message / 是否重复上报）
    pub detail: String,
}

/// 按 field_map 组 payload；全部转字符串。
pub fn build_payload(fields: &Map<String, Value>, field_map: &[(String, String)]) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, src) in field_map {
        let v = match fields.get(src) {
            Some(Value::String(s)) => s.trim().to_string(),
            Some(other) if other.is_null() => String::new(),
            Some(other) => other.to_string(),
            None => String::new(),
        };
        out.insert(key.clone(), Value::String(v));
    }
    out
}

/// 按日志判型决定「回传前必须齐全」的字段：
/// - OA3（含旧 payload 没带 detected_type 的兼容场景）：沿用原四字段；
/// - 其他已识别类型：只需 SN（批次号由 CLI 校验并给出明确错误；历史重传 xlsx 可能没有批次列）。
pub fn required_fields_for(detected_type: &str) -> Vec<&'static str> {
    if detected_type.trim().is_empty() || detected_type.trim() == "etest(OA3)" {
        REQUIRED_FIELDS.to_vec()
    } else {
        vec!["serial_number"]
    }
}

pub fn missing_fields(payload: &Map<String, Value>) -> Vec<String> {
    let dt = payload.get("detected_type").and_then(|v| v.as_str()).unwrap_or("");
    required_fields_for(dt)
        .into_iter()
        .filter(|k| payload.get(*k).and_then(|v| v.as_str()).map(|s| s.is_empty()).unwrap_or(true))
        .map(|s| s.to_string())
        .collect()
}

/// 按「回传目标」的画像补齐 payload：
/// - `station_override`：SHJ 目标配置的「工站名」（None 时保留日志 task_tag，由 CLI 决定 station_name）；
/// - `station_code`：SHJ 目标配置的「工站码」（非空才上报，平台按映射核对）；
/// - `lot_fallback` / `operator_fallback`：日志里没有批次号 / 操作员时用配置兜底（SHJ 记录需要这两项）。
pub fn apply_payload_overrides(payload: &mut Map<String, Value>, profile: &UploadProfile) {
    fn blank(v: Option<&Value>) -> bool {
        v.and_then(|v| v.as_str()).map(|s| s.trim().is_empty()).unwrap_or(true)
    }
    if let Some(st) = profile.station_override.as_deref() {
        if !st.trim().is_empty() {
            payload.insert("station".into(), Value::String(st.trim().to_string()));
            // 标记「工站是配置显式强制」：CLI 对 OA3 判型默认回落 OA3，但用户显式配置的工站仍优先
            payload.insert("station_forced".into(), Value::String("True".into()));
        }
    }
    if !profile.station_code.trim().is_empty() {
        payload.insert("station_code".into(), Value::String(profile.station_code.trim().to_string()));
    }
    if blank(payload.get("mo_lot_no")) && !profile.lot_fallback.trim().is_empty() {
        payload.insert("mo_lot_no".into(), Value::String(profile.lot_fallback.trim().to_string()));
    }
    if blank(payload.get("worker_no")) && !profile.operator_fallback.trim().is_empty() {
        payload.insert("worker_no".into(), Value::String(profile.operator_fallback.trim().to_string()));
    }
}

/// 把 ~key~ 占位符渲染成实际参数。secret_key/payload 内置，其余查提取字段。
pub fn render_args(args: &str, profile: &UploadProfile, payload_json: &str, fields: &Map<String, Value>) -> Vec<String> {
    let mut mapping: Vec<(String, String)> = vec![
        ("secret_key".into(), profile.secret_key.clone()),
        ("payload".into(), payload_json.to_string()),
    ];
    for (k, v) in &profile.extra_vars {
        mapping.push((k.clone(), v.clone()));
    }
    for (k, v) in fields {
        mapping.push((k.clone(), match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        }));
    }
    tokenize(args)
        .into_iter()
        .map(|tok| {
            let bytes = tok.as_bytes();
            if bytes.len() >= 3 && tok.starts_with('~') && tok.ends_with('~') {
                let key = &tok[1..tok.len() - 1];
                mapping
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.clone())
                    .unwrap_or(tok)
            } else {
                tok
            }
        })
        .map(|t| t.trim_matches('"').to_string())
        .collect()
}

/// 简易 shlex 等价（posix=False 语义）：空格分词，引号内不拆（Windows 路径友好）。
pub fn tokenize(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in s.chars() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else {
                    cur.push(c);
                }
            }
            None => {
                if c == '"' || c == '\'' {
                    quote = Some(c);
                } else if c.is_whitespace() {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                } else {
                    cur.push(c);
                }
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 按程序名解析回传程序（回传目标固定 SHJ：`shj-oa3-upload.exe`）。
/// 顺序：显式路径 > 程序目录 > 程序目录/doc/{devicehashupload|shj-oa3-upload} > 向上 3 层找 doc/
pub fn resolve_cli_named(cli_path: &str, app_dir: &str, exe: &str) -> String {
    if !cli_path.is_empty() && Path::new(cli_path).is_file() {
        return cli_path.to_string();
    }
    let subdirs = ["devicehashupload", "shj-oa3-upload"];
    let mut cands: Vec<String> = Vec::new();
    if !app_dir.is_empty() {
        let base = Path::new(app_dir);
        cands.push(base.join(exe).to_string_lossy().to_string());
        for sub in subdirs {
            cands.push(base.join("doc").join(sub).join(exe).to_string_lossy().to_string());
        }
        cands.push(base.join("doc").join(exe).to_string_lossy().to_string());
    }
    for c in &cands {
        if Path::new(c).is_file() {
            return c.clone();
        }
    }
    // 开发布局再向上找几层：`cargo run` 时程序目录是 `<仓库>/target/debug`，
    // 仓库里的 doc/... 就在上两层。
    if !app_dir.is_empty() {
        let mut cur = Path::new(app_dir);
        for _ in 0..3 {
            let Some(up) = cur.parent() else { break };
            cur = up;
            for sub in subdirs {
                let cand = cur.join("doc").join(sub).join(exe);
                if cand.is_file() {
                    return cand.to_string_lossy().to_string();
                }
            }
            let cand = cur.join("doc").join(exe);
            if cand.is_file() {
                return cand.to_string_lossy().to_string();
            }
        }
    }
    cli_path.to_string()
}

/// 真实子进程调用。stdin 写完必须关闭（CLI 收到 EOF 才上传，SOP 第 4 节）。
///
/// `cancel` 可选：传入时每 20ms 检一次，cancel=true 立即 kill 子进程并返回 Err("cancelled")。
/// 取消粒度从"整台超时（默认 60s）"压到 ~20ms —— 解决"点停止后干等几十秒到几分钟才退出"。
pub fn default_runner(
    cmd: &[String],
    stdin_bytes: Option<Vec<u8>>,
    use_stdin: bool,
    timeout: f64,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<(Option<i64>, String, String), String> {
    if cmd.is_empty() {
        return Err("CLI 路径为空".into());
    }
    let mut c = Command::new(&cmd[0]);
    c.args(&cmd[1..]);
    c.stdin(if use_stdin { Stdio::piped() } else { Stdio::null() });
    c.stdout(Stdio::piped());
    c.stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = c.spawn().map_err(|e| format!("CLI 调用异常: {e}"))?;

    // stderr 单独线程读，避免双管道写满互锁
    let mut stderr_pipe = child.stderr.take();
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stderr_pipe.as_mut() {
            use std::io::Read;
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    if use_stdin {
        if let Some(mut si) = child.stdin.take() {
            if let Some(data) = stdin_bytes {
                let _ = si.write_all(&data);
            }
            drop(si); // 关闭 stdin -> CLI 收到 EOF
        }
    }
    let mut stdout_buf = Vec::new();
    // stdout 也必须**在独立线程里读**：主线程 read_to_end 会一直等 EOF，而 CLI 若是启动器
    // （自己再拉起子进程、把管道也继承过去），EOF 可能永远不来 —— 主线程就永久阻塞在读取上，
    // 超时/取消全部失效，整批卡死（实测就是这么把 10248 个文件的任务卡住的）。
    let mut stdout_pipe = child.stdout.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stdout_pipe.as_mut() {
            use std::io::Read;
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + Duration::from_secs_f64(timeout.max(0.001));
    let code = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st.code().unwrap_or(-1) as i64),
            Ok(None) => {
                // 取消优先级最高：每 20ms 轮询一次，cancel=true 立即 kill
                if let Some(c) = cancel {
                    if c.load(std::sync::atomic::Ordering::SeqCst) {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = err_handle.join();
                        return Err("cancelled".into());
                    }
                }
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = err_handle.join();
                    return Err("timeout".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(format!("CLI 调用异常: {e}")),
        }
    };
    let stderr_buf = err_handle.join().unwrap_or_default();
    // 读线程最多再等 3 秒：管道若被 CLI 拉起的子进程攥着，EOF 永远不来 ——
    // 拿不到 stdout 就当没有（成功判定会退回退出码），绝不为了它把整批卡住。
    let wait_until = Instant::now() + Duration::from_secs(3);
    while !out_handle.is_finished() && Instant::now() < wait_until {
        std::thread::sleep(Duration::from_millis(20));
    }
    if out_handle.is_finished() {
        stdout_buf = out_handle.join().unwrap_or_default();
    }
    // 拿不到就留空：成功判定退回退出码，绝不为了 stdout 把整批卡住
    Ok((
        code,
        String::from_utf8_lossy(&stdout_buf).into_owned(),
        String::from_utf8_lossy(&stderr_buf).into_owned(),
    ))
}

/// 取 stdout 里最后一行 JSON（SOP：成功时单行结果 JSON）。
pub fn parse_stdout_json(stdout: &str) -> Option<Value> {
    for line in stdout.lines().rev() {
        let line = line.trim();
        if line.is_empty() || !line.starts_with('{') {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            if v.is_object() {
                return Some(v);
            }
        }
    }
    None
}

/// 上传一台。dry_run 只组包与校验，不打网不落地。
pub fn run_upload(
    profile: &UploadProfile,
    fields: &Map<String, Value>,
    dry_run: bool,
    on_log: &dyn Fn(&str, &str),
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> UploadResult {
    let mut payload = build_payload(fields, &profile.field_map);
    apply_payload_overrides(&mut payload, profile);
    let miss = missing_fields(&payload);
    let payload_json = serde_json::to_string(&payload).unwrap_or_default();
    let mut res = UploadResult { status: ST_FAIL.into(), payload_json: payload_json.clone(), ..Default::default() };
    if !miss.is_empty() {
        res.error = format!("字段不全: {}", miss.join(","));
        return res;
    }
    if dry_run {
        res.status = ST_DRY_RUN.into();
        return res;
    }

    let cli = profile.cli_path.clone();
    if cli.is_empty() || !Path::new(&cli).is_file() {
        res.error = format!("CLI 不存在: {}", if cli.is_empty() { "(空)" } else { &cli });
        return res;
    }
    let mut cmd = vec![cli];
    cmd.extend(render_args(&profile.args, profile, &payload_json, fields));
    let stdin_bytes = payload_json.as_bytes().to_vec(); // UTF-8 无 BOM（SOP 4.1）

    let t0 = Instant::now();
    let max_try = (profile.max_retries + 1).max(1);
    for attempt in 1..=max_try {
        // 每轮重试前检一次 cancel（避免 max_retries=3 时连跑 3 次 dry-run 即使已取消）
        if let Some(c) = cancel {
            if c.load(std::sync::atomic::Ordering::SeqCst) {
                res.error = "cancelled".into();
                res.elapsed = round2(t0.elapsed().as_secs_f64());
                return res;
            }
        }
        res.attempts = attempt;
        let (rc, stdout, stderr) = match default_runner(&cmd, Some(stdin_bytes.clone()), profile.use_stdin, profile.timeout_sec, cancel) {
            Ok(v) => v,
            Err(e) => {
                res.error = e;
                res.elapsed = round2(t0.elapsed().as_secs_f64());
                return res;
            }
        };
        if stdout.is_empty() && stderr == "timeout" {
            res.error = "timeout".into();
            res.elapsed = round2(t0.elapsed().as_secs_f64());
            return res;
        }
        res.exit_code = rc;
        res.stdout = stdout.clone();
        let resp = parse_stdout_json(&stdout);
        res.resp_status = resp.as_ref().and_then(|v| v.get("status")).map(val_str).unwrap_or_default();
        res.request_id = resp.as_ref().and_then(|v| v.get("request_id")).map(val_str).unwrap_or_default();
        // 明细：表格悬浮显示（accepted=新写入；duplicate_accepted=该 SN 之前已上报，幂等去重）
        {
            let f = |k: &str| resp.as_ref().and_then(|v| v.get(k)).map(val_str).unwrap_or_default();
            let mut detail = match res.resp_status.as_str() {
                "accepted" => "已过站（新写入记录）".to_string(),
                "duplicate_accepted" => "已存在记录（该 SN 之前已上报，去重命中，未重复入库）".to_string(),
                _ => String::new(),
            };
            for (k, label) in [
                ("log_type", "判型"),
                ("record_id", "记录ID"),
                ("log_status", "服务器日志状态"),
                ("log_note", "服务器备注"),
                ("message", "消息"),
            ] {
                let val = f(k);
                if !val.is_empty() {
                    if !detail.is_empty() {
                        detail.push_str("；");
                    }
                    detail.push_str(&format!("{label}：{val}"));
                }
            }
            res.detail = detail;
        }

        match rc {
            Some(code) if profile.success_codes.contains(&code) => {
                // 定版 ④A：双确认。退出码 0 且 stdout status 命中才 ok
                match &resp {
                    None => {
                        res.status = ST_FAIL.into();
                        res.error = "退出码 0 但 stdout 无结果 JSON".into();
                    }
                    Some(_) if profile.status_ok.contains(&res.resp_status) => {
                        res.status = ST_OK.into();
                    }
                    Some(_) => {
                        res.status = ST_FAIL.into();
                        res.error = format!(
                            "退出码 0 但 status={}",
                            if res.resp_status.is_empty() { "(空)" } else { &res.resp_status }
                        );
                    }
                }
                break;
            }
            Some(code) if profile.conflict_codes.contains(&code) => {
                // 规范 v1.1 §4：过站质量拦截 = HTTP 300 → CLI 退出码 12（终态，不重试）。
                // CLI 最后一行 JSON 的 message 就是平台给的原文（【过站拦截】…），必须原样展示给产线。
                let msg = resp
                    .as_ref()
                    .and_then(|v| v.get("message").or_else(|| v.get("error")))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                // §4.3「该 SN 在该工站已有过站记录」不是故障，是「已存在记录」（黄）；
                // 其它拦截（未映射 / 缺编码 / 未绑定 MES / 缺核心项）才是「过站失败」（红）。
                res.status = if is_duplicate_station_block(&msg) { ST_EXISTS.into() } else { ST_CONFLICT.into() };
                res.error = if msg.is_empty() {
                    format!("记录冲突(退出码 {code})，转人工：保留 request_id")
                } else {
                    msg
                };
                if res.detail.is_empty() {
                    res.detail = res.error.clone();
                }
                break;
            }
            Some(code) if profile.retry_codes.contains(&code) && attempt < max_try => {
                let delay = profile.retry_delay * 2f64.powi((attempt - 1) as i32);
                on_log("warn", &format!("回传暂不可用(退出码 {code})，{delay:.0}s 后第 {} 次尝试", attempt + 1));
                if delay > 0.0 {
                    std::thread::sleep(Duration::from_secs_f64(delay));
                }
                continue;
            }
            other => {
                res.status = ST_FAIL.into();
                let code_s = other.map(|c| c.to_string()).unwrap_or_else(|| "None".into());
                let err = stderr.trim();
                res.error = if err.is_empty() {
                    format!("退出码 {code_s}")
                } else {
                    format!("退出码 {code_s}：{}", trim_chars(err, 200))
                };
                break;
            }
        }
    }
    res.elapsed = round2(t0.elapsed().as_secs_f64());
    res
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn trim_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn val_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fields(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap_or_default()
    }

    /// 显式 station_override（旧行为，可选）会覆盖站点；批次 / 操作员缺失时用配置兜底
    #[test]
    fn shj_target_forces_station_and_falls_back_lot_operator() {
        let p = UploadProfile {
            station_override: Some("OA3".into()),
            lot_fallback: "LOT-CFG".into(),
            operator_fallback: "OP-CFG".into(),
            ..Default::default()
        };
        let f = fields(json!({
            "sn": "SN-1", "product_key_id": "K", "hardware_hash": "H",
            "baseboard_product": "B", "task_tag": "FFT"
        }));
        let mut payload = build_payload(&f, &p.field_map);
        apply_payload_overrides(&mut payload, &p);
        assert_eq!(payload.get("station"), Some(&json!("OA3")), "站点要固定 OA3（不能带成 FFT）");
        assert_eq!(payload.get("mo_lot_no"), Some(&json!("LOT-CFG")), "批次号兜底");
        assert_eq!(payload.get("worker_no"), Some(&json!("OP-CFG")), "操作员兜底");
    }

    /// 规范 v1.1：不动 station 时，上报工站取日志自己的「工位任务」（task_tag，如 FFT），
    /// 这样才命中平台的「工站 → MES 连接映射」（OA3/IFT/FFT/BFT…）
    #[test]
    fn station_defaults_to_log_task_tag() {
        let p = UploadProfile {
            station_override: None,
            ..Default::default()
        };
        let f = fields(json!({
            "sn": "SN-3", "product_key_id": "K", "hardware_hash": "H",
            "baseboard_product": "B", "task_tag": "FFT"
        }));
        let mut payload = build_payload(&f, &p.field_map);
        apply_payload_overrides(&mut payload, &p);
        assert_eq!(payload.get("station"), Some(&json!("FFT")), "工站取日志 task_tag，不再钉死 OA3");
    }

    /// 日志里已经有批次 / 操作员时，兜底值不许覆盖真实值
    #[test]
    fn log_values_win_over_fallbacks() {
        let p = UploadProfile {
            station_override: Some("OA3".into()),
            lot_fallback: "LOT-CFG".into(),
            operator_fallback: "OP-CFG".into(),
            ..Default::default()
        };
        let f = fields(json!({
            "sn": "SN-2", "mo_lot_no": "LOT-LOG", "worker_no": "OP-LOG", "task_tag": "OA3"
        }));
        let mut payload = build_payload(&f, &p.field_map);
        apply_payload_overrides(&mut payload, &p);
        assert_eq!(payload.get("mo_lot_no"), Some(&json!("LOT-LOG")));
        assert_eq!(payload.get("worker_no"), Some(&json!("OP-LOG")));
    }

    /// 2026-12-19 自识别类型：缺字段校验按判型区分；非 OA3 不再要求 OA3 四字段。
    #[test]
    fn required_fields_depend_on_detected_type() {
        let oa3 = required_fields_for("etest(OA3)");
        assert!(oa3.contains(&"hardware_hash") && oa3.contains(&"product_key_id"));
        assert!(required_fields_for("").contains(&"hardware_hash"), "旧 payload 无判型按 OA3 兼容");
        for t in ["etest", "e-autotest", "海格旧测试2", "海格旧测试3", "视源测试3"] {
            assert_eq!(required_fields_for(t), vec!["serial_number"], "{t}");
        }
    }

    #[test]
    fn auto_type_payload_carries_detected_type_and_generic_fields() {
        let p = UploadProfile::default();
        let f = fields(serde_json::json!({
            "sn": "SN-G1", "task_tag": "FFT", "detected_type": "e-autotest",
            "mo_lot_no": "LOT-G1", "json_status": "Pass", "system_sn": "SYS-1",
            "lan": "AA-BB-CC-DD-EE-FF", "duration_ms": "1200"
        }));
        let payload = build_payload(&f, &p.field_map);
        assert_eq!(payload.get("detected_type"), Some(&serde_json::json!("e-autotest")));
        assert_eq!(payload.get("station"), Some(&serde_json::json!("FFT")));
        assert_eq!(payload.get("system_sn"), Some(&serde_json::json!("SYS-1")));
        assert_eq!(payload.get("lan"), Some(&serde_json::json!("AA-BB-CC-DD-EE-FF")));
        assert_eq!(payload.get("json_status"), Some(&serde_json::json!("Pass")));
        assert!(missing_fields(&payload).is_empty(), "非 OA3 只需 SN+批次: {:?}", missing_fields(&payload));
    }

    /// SHJ 目标参数模板：~base_url~ / ~secret_key~ 必须被渲染，站点参数带 OA3
    #[test]
    fn shj_args_render_base_and_secret() {
        let p = UploadProfile {
            args: "upload --stdin --secret-key ~secret_key~ --base ~base_url~ --station OA3".into(),
            secret_key: "u:p".into(),
            extra_vars: vec![("base_url".into(), "http://10.0.0.9:18081".into())],
            ..Default::default()
        };
        let args = render_args(&p.args, &p, "{}", &Map::new());
        assert_eq!(
            args,
            vec!["upload", "--stdin", "--secret-key", "u:p", "--base", "http://10.0.0.9:18081", "--station", "OA3"]
        );
    }

    /// 视源客户服务器永远只接收 etest(OA3)：不管 SHJ 的 types 怎么选（auto / 其它判型）。
    #[test]
    fn intune_only_accepts_oa3() {
        for types in [vec!["auto".to_string()], vec!["e-autotest".to_string()], vec!["etest(OA3)".to_string()]] {
            assert!(target_accepts_type("intunehelper", "etest(OA3)", &types), "{types:?}");
            for t in ["etest", "e-autotest", "海格旧测试2", "海格旧测试3", "视源测试3", "", "unknown"] {
                assert!(!target_accepts_type("intunehelper", t, &types), "intune 不应接收 {t}（types={types:?}）");
            }
        }
    }

    /// SHJ：auto=全部已识别判型；单一判型=只收该判型；空 target_key 不静默回落。
    #[test]
    fn shj_auto_and_single_type_routing() {
        let auto = vec!["auto".to_string()];
        for t in KNOWN_TYPES {
            assert!(target_accepts_type("shj", t, &auto), "auto 应接收 {t}");
        }
        assert!(!target_accepts_type("shj", "unknown", &auto));
        assert!(!target_accepts_type("shj", "", &auto));
        let only_e = vec!["e-autotest".to_string()];
        assert!(target_accepts_type("shj", "e-autotest", &only_e));
        assert!(!target_accepts_type("shj", "etest(OA3)", &only_e));
        assert!(!target_accepts_type("shj", "etest", &only_e));
        // auto + 其它判型混写：仍按含 auto 处理（校验层会拦不合法配置）
        let mixed = vec!["auto".to_string(), "e-autotest".to_string()];
        assert!(target_accepts_type("shj", "etest(OA3)", &mixed));
        // 未选目标（空 key）不静默回落 SHJ
        assert!(!target_accepts_type("", "etest(OA3)", &auto));
    }

    /// 双目标路由矩阵：OA3 可两边都发；非 OA3 只发 SHJ（且 SHJ 类型允许）；不适用目标不发送。
    #[test]
    fn dual_target_routing_matrix() {
        let auto = vec!["auto".to_string()];
        let eligible = |targets: &[&str], dt: &str, types: &[String]| -> Vec<String> {
            targets
                .iter()
                .filter(|t| target_accepts_type(t, dt, types))
                .map(|t| t.to_string())
                .collect()
        };
        assert_eq!(eligible(&["intunehelper", "shj"], "etest(OA3)", &auto), vec!["intunehelper", "shj"]);
        assert_eq!(eligible(&["intunehelper", "shj"], "e-autotest", &auto), vec!["shj"]);
        let only_e = vec!["e-autotest".to_string()];
        // SHJ 只选 e-autotest：OA3 行仍可发视源（视源固定只接收 OA3），SHJ 不收 OA3；e-autotest 行只发 SHJ
        assert_eq!(eligible(&["intunehelper", "shj"], "etest(OA3)", &only_e), vec!["intunehelper"]);
        assert_eq!(eligible(&["intunehelper", "shj"], "e-autotest", &only_e), vec!["shj"]);
        // 仅视源 + 非 OA3：没有任何目标接收
        assert_eq!(eligible(&["intunehelper"], "e-autotest", &auto), Vec::<String>::new());
    }
}
