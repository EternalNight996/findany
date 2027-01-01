//! 历史结果重传：把 `filter_result.xlsx` 读回来，**只重传上次失败/未回传/dry-run 的台**（已过站、已存在记录等成功行跳过），
//! 结果写回原文件（写前自动备份）。
//!
//! 为什么需要：现场常见「回传失败（网络/CLI 异常）」或「先 dry-run 演练、之后要正式回传」，
//! 此时日志可能已被清理，重跑整轮扫描不现实 —— 而 Excel 里已经存着回传所需的全部字段
//! （SN / ProductKeyID / HardwareHash / Baseboard）。
//!
//! 复用：字段提取不用重做（Excel 里就有），回传的组包 / 重试退避 / 超时 / 退出码判定
//! **完全复用 `uploader::run_upload`** —— 不新写一套判定，避免两处口径不一致。

use super::engine::{FilterEvent, FilterHandle, FilterOutcome, FilterSummary};
use super::report;
use super::uploader::{run_upload, UploadProfile, ST_CONFLICT, ST_DRY_RUN, ST_EXISTS, ST_FAIL, ST_OK};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc::SyncSender;
use std::sync::Arc;

/// 后台跑「历史结果重传」（独立模式的执行体）。
///
/// - 递归找 `filter_result.xlsx` → 逐文件读表 → 只挑需重传的行 → 逐台回传 → 写回原表
/// - **每完成一个文件推一行结果**（`FilterEvent::Batch`，复用筛选那套事件，UI 不用新增变体）
/// - 进度节点走 `resume`（`<out_dir>/_resume.json` 记 `done_files`）：中断后能续、跳过已处理文件
pub fn spawn_retry(
    root_dir: String,
    out_dir: String,
    profiles: Vec<UploadProfile>,
    dry_run: bool,
    tx: SyncSender<FilterEvent>,
) -> Arc<FilterHandle> {
    let handle = Arc::new(FilterHandle::default());
    let h = handle.clone();
    std::thread::spawn(move || {
        let t0 = std::time::Instant::now();
        let mut summary = FilterSummary::default();
        let files = collect_filter_xlsx(Path::new(&root_dir));
        summary.total = files.len();
        h.total.store(files.len(), Ordering::Relaxed);

        // 断点续跑：这次跳过哪些 xlsx？（上次已处理完的）
        //
        // **追加式记录**（`_resume_retry_done.txt`，一行一个文件）：每个文件只追加一行，O(1)。
        // 以前是把全量 done_files 塞进节点、每完成一个文件就把整份 JSON 重写一遍 ——
        // 一万个 xlsx 就是 O(N²) 的写放大，跑到七八千个时磁盘写入把程序拖到像卡死。
        let done_log = if out_dir.trim().is_empty() {
            String::new()
        } else {
            Path::new(&out_dir).join("_resume_retry_done.txt").to_string_lossy().to_string()
        };
        let mut skip: std::collections::HashSet<String> = read_done_files(&done_log);
        if skip.is_empty() {
            // 老记录兜底：节点里还有全量 done_files 的那种（本版之后不再写）
            if let Some(n) = super::resume::load_node(&out_dir, "retry") {
                skip = n.done_files.into_iter().collect();
            }
        }

        // 进度节点：开始时写一份（重传的「总数」= xlsx 个数）；之后每 20 个文件或跑完刷一次
        let started = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let files_n = files.len();
        let mut node_done = skip.len();
        let write_node = |done: usize| {
            if out_dir.trim().is_empty() {
                return;
            }
            let n = super::resume::ResumeNode {
                version: 1,
                mode: "retry".into(),
                root_dir: root_dir.clone(),
                out_dir: out_dir.clone(),
                fingerprint: String::new(),
                total: files_n,
                done,
                started_at: started.clone(),
                updated_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                data_file: String::new(), // 重传结果直接写回 xlsx，不需要旁路数据文件
                done_files: Vec::new(),   // 明细在 _resume_retry_done.txt（追加式，不再塞进节点）
                done_dirs: Vec::new(),    // 重传按文件（每个 xlsx 一个单位），不用文件夹级续跑
            };
            let _ = super::resume::save_node(&out_dir, &n);
        };
        write_node(node_done);

        // 续跑：进度条从「已完成」开始（不然看起来像从头跑）
        h.done.store(skip.len(), Ordering::Relaxed);
        let _ = tx.send(FilterEvent::Log(
            "info".to_string(),
            format!(
                "历史结果重传：共 {} 个结果文件，跳过已完成的 {} 个，本轮处理 {} 个",
                files_n,
                skip.len(),
                files_n.saturating_sub(skip.len())
            ),
        ));

        let mut rows: Vec<Map<String, Value>> = Vec::new();
        let mut done_n = 0usize;
        for f in files.iter() {
            if h.cancel.load(Ordering::Relaxed) {
                break;
            }
            if skip.contains(&norm_path(f)) {
                continue;
            }
            let mut row = Map::new();
            row.insert("file".into(), Value::String(f.clone()));
            // 表格的行索引 / 就地更新都按 `rel_path` 走：缺了它，所有文件会挤在同一行上刷新
            row.insert("rel_path".into(), Value::String(f.clone()));
            row.insert("file_name".into(), Value::String(file_basename(f)));
            row.insert(
                "dir".into(),
                Value::String(Path::new(f).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()),
            );
            let state;
            let mut err = String::new();
            match read_history(f) {
                Ok(sheet) => {
                    // 逐行按目标判断（与 engine 同一规则）：SHJ 接收全部已识别判型；视源只接收 etest(OA3)；
                    // 字段要求按判型（OA3 四字段 / 其它只需 SN）。只重传失败/未回传/dry-run 的行；已存在记录等成功行跳过。
                    let (ready, skipped_rows) = retry_plan(&profiles, &sheet);
                    let ready_map: std::collections::HashMap<u32, Vec<usize>> = ready.iter().cloned().collect();
                    row.insert("rows_total".into(), Value::Number(sheet.rows.len().into()));
                    row.insert("retry_targets".into(), Value::Number(ready.len().into()));
                    // 2026-12-30：上次已上传（含“已存在记录”）的行不算“跳过待回传”，单独剔除，避免误报「不满足回传条件」
                    let uploaded_skipped = skipped_rows.iter().filter(|(_, w)| w.contains("上次已上传")).count();
                    let pending_skipped: Vec<(u32, String)> = skipped_rows
                        .iter()
                        .filter(|(_, w)| !w.contains("上次已上传"))
                        .cloned()
                        .collect();
                    if ready.is_empty() && pending_skipped.is_empty() {
                        state = if uploaded_skipped > 0 { "无需重传（上次已上传）".to_string() } else { "无需重传".to_string() };
                        if uploaded_skipped > 0 { row.insert("skipped".into(), Value::Number(uploaded_skipped.into())); }
                    } else if ready.is_empty() {
                        // 一个可传的都没有（不适用 / 缺字段 / 无判型）：**不写回原文件**，只在界面/日志里说清
                        state = format!("跳过 {} 台（不满足回传条件，未写回）", pending_skipped.len());
                        row.insert("skipped".into(), Value::Number(pending_skipped.len().into()));
                        if err.is_empty() {
                            let uniq: std::collections::BTreeSet<&str> =
                                pending_skipped.iter().map(|(_, w)| w.as_str()).collect();
                            err = format!("跳过 {} 台：{}", pending_skipped.len(), uniq.into_iter().collect::<Vec<_>>().join("；"));
                        }
                    } else {
                        // 只写回**真正回传过**的行（跳过的一律不动原文件）
                        let mut updates: Vec<(u32, Map<String, Value>)> = Vec::new();
                        let (mut ok, mut fail, mut conflict, mut dry) = (0usize, 0usize, 0usize, 0usize);
                        for r in sheet.rows.iter() {
                            let Some(eligible) = ready_map.get(&r.excel_row) else { continue };
                            // 多选目标：同一台依次发给每个目标；任一失败即整体失败
                            let mut statuses: Vec<String> = Vec::new();
                            let mut merged: Option<Map<String, Value>> = None;
                            let mut errs: Vec<String> = Vec::new();
                            for &pi in eligible {
                                let p = &profiles[pi];
                                let f = retry_one(p, r, dry_run, &|_, _| {});
                                let st = f.get("_status").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                if st != ST_OK && st != ST_DRY_RUN && st != ST_CONFLICT && st != ST_EXISTS && st != ST_SKIP {
                                    let e = f
                                        .get("upload_error")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string();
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
                            } else if !statuses.is_empty() && statuses.iter().all(|s| s == ST_SKIP) {
                                ST_SKIP.to_string()
                            } else {
                                ST_OK.to_string()
                            };
                            fields.insert("_status".into(), Value::String(final_status));
                            if !errs.is_empty() {
                                fields.insert("upload_error".into(), Value::String(errs.join("；")));
                            }
                            // **逐台实时计数**：每回传完一台就更新 handle 的原子，
                            // 界面上的「回传成功 / 冲突 / 失败」运行中就能一秒一变
                            //（以前只累计到结束时的 summary，跑的时候一直显示 0）。
                            match fields.get("_status").and_then(|v| v.as_str()).unwrap_or("") {
                                super::uploader::ST_OK | super::uploader::ST_EXISTS => {
                                    ok += 1;
                                    h.upload_ok.fetch_add(1, Ordering::Relaxed);
                                }
                                super::uploader::ST_CONFLICT => {
                                    conflict += 1;
                                    h.upload_conflict.fetch_add(1, Ordering::Relaxed);
                                }
                                super::uploader::ST_DRY_RUN => {
                                    dry += 1;
                                    h.upload_dry.fetch_add(1, Ordering::Relaxed);
                                }
                                ST_SKIP => {}
                                _ => {
                                    fail += 1;
                                    h.upload_fail.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            updates.push((r.excel_row, fields));
                        }
                        let skip = pending_skipped.len();
                        row.insert("ok".into(), Value::Number(ok.into()));
                        row.insert("conflict".into(), Value::Number(conflict.into()));
                        row.insert("fail".into(), Value::Number(fail.into()));
                        row.insert("skipped".into(), Value::Number(skip.into()));
                        row.insert("dry".into(), Value::Number(dry.into()));
                        summary.upload_ok += ok;
                        summary.upload_conflict += conflict;
                        summary.upload_fail += fail;
                        summary.upload_dry += dry;
                        match write_back(f, &updates) {
                            Ok((_bak, cells)) => {
                                state = if pending_skipped.is_empty() {
                                    format!("完成（写回 {cells} 格）")
                                } else {
                                    // 跳过的行没写回，这里只说清「传了几台、跳过几台」
                                    format!("完成（写回 {cells} 格，另有 {} 台跳过未写回）", pending_skipped.len())
                                }
                            }
                            Err(e) => {
                                state = "写回失败".to_string();
                                err = e.to_string();
                            }
                        }
                        // 跳过的原因也要在界面上看得到（行级原因写在 xlsx 行里，这里给文件级一眼能读的）
                        if !pending_skipped.is_empty() && err.is_empty() {
                            let uniq: std::collections::BTreeSet<&str> =
                                pending_skipped.iter().map(|(_, w)| w.as_str()).collect();
                            err = format!("跳过 {} 台：{}", pending_skipped.len(), uniq.into_iter().collect::<Vec<_>>().join("；"));
                        }
                    }
                }
                Err(e) => {
                    state = "读取失败".to_string();
                    err = e.to_string();
                }
            }
            // 坏文件清单：读不动 / 写不动的文件单独记一份，跑完一眼知道哪些要人工处理
            if state == "读取失败" || state == "写回失败" {
                append_bad_file(&out_dir, f, &state, &err);
            }
            // 每个文件留一行诊断日志：出问题时能直接查「哪个文件、什么状态、待传几台、跳过几台、什么原因」
            row.insert("state".into(), Value::String(state));
            row.insert("error".into(), Value::String(err));
            summary.extracted += 1;
            done_n += 1;
            h.done.fetch_add(1, Ordering::Relaxed);
            h.extracted.fetch_add(1, Ordering::Relaxed);
            // 已完成明细：**追加一行**（O(1)）；节点每 20 个文件才刷一次，避免每文件重写整份 JSON
            append_done_file(&done_log, f);
            node_done = skip.len() + done_n;
            if done_n % 20 == 0 {
                write_node(node_done);
            }
            // **先把结果推给界面**（「启动中」立刻结束、表格开始出数），再写诊断日志 ——
            // 日志是辅助，绝不能挡在结果前面（否则界面停在「启动中」像卡死）。
            let _ = tx.send(FilterEvent::Batch(Box::new(FilterOutcome {
                items: vec![row.clone()],
                summary: summary.clone(),
            })));
            let num = |k: &str| row.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
            if done_n == 1 || done_n % 50 == 0 {
                crate::core::app_dir::log_line(
                    "findany-run.log",
                    "info",
                    &format!(
                        "[重传] 进度 {}/{} | {} | 待重传 {} 跳过 {} | {} | {f}",
                        node_done,
                        files_n,
                        row.get("state").and_then(|v| v.as_str()).unwrap_or(""),
                        num("retry_targets"),
                        num("skipped"),
                        {
                            let e = row.get("error").and_then(|v| v.as_str()).unwrap_or("");
                            if e.is_empty() { "-".to_string() } else { e.to_string() }
                        }
                    ),
                );
            }
            rows.push(row);
        }
        // 跑完：清节点（下次点开始不再追问）+ 删掉已完成明细
        if !h.cancel.load(Ordering::Relaxed) {
            write_node(node_done);
            super::resume::clear_node(&out_dir, "retry");
            let _ = std::fs::remove_file(&done_log);
        }
        summary.elapsed = (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0;
        let _ = tx.send(FilterEvent::Done(Box::new(FilterOutcome { items: rows, summary }), String::new()));
    });
    handle
}

/// 不满足回传条件的行写进 xlsx「回传状态」的值（原因写在「回传错误」列）
pub const ST_SKIP: &str = "跳过";

/// 一条来自历史 Excel 的数据行
#[derive(Debug, Clone, Default)]
pub struct HistRow {
    /// Excel 行号（1-based；第 1 行是表头，数据从第 2 行起）。写回时按它定位。
    pub excel_row: u32,
    /// 字段名 -> 值（键与内部 Row 一致：sn / product_key_id / hardware_hash / baseboard_product …）
    pub fields: Map<String, Value>,
}

/// 读回来的历史表
#[derive(Debug, Clone, Default)]
pub struct HistSheet {
    /// 读的是哪个 sheet（诊断用；批量重传时不再逐文件展示）
    #[allow(dead_code)]
    pub sheet_name: String,
    /// 字段名 -> Excel 列号（1-based）。写回时另算一份（读写各自独立，不互相依赖）。
    #[allow(dead_code)]
    pub header_col: HashMap<String, u32>,
    pub rows: Vec<HistRow>,
}

/// 上次回传状态（读自「回传状态」列）
pub fn prev_state(row: &HistRow) -> String {
    row.fields.get("upload_state").and_then(|v| v.as_str()).unwrap_or("").trim().to_string()
}

/// 2026-12-30：上次上传状态是否为「已成功」—— 已过站 / 已存在记录（含幂等重放、重复过站黄色放行）/ 成功。
/// 历史结果重传只继续上传失败 / 未回传 / dry-run 的行；这些成功（含已存在记录）行跳过，避免重复回传。
pub fn state_already_uploaded(state: &str) -> bool {
    let s = state.trim();
    if s.is_empty() { return false; }
    let low = s.to_lowercase();
    matches!(low.as_str(), "ok" | "accepted" | "duplicate_accepted" | "success" | "成功" | "已过站" | "已存在记录")
        || s.contains("已过站")
        || s.contains("已存在记录")
        || low.starts_with("成功")
}

/// 历史结果重传的逐行/逐目标计划（与 engine 共用 `target_accepts_type` 单一事实源）：
/// - 2026-12-30：**只重传上次失败 / 未回传 / dry-run 的行**；已过站、已存在记录（幂等重放/重复过站黄色放行）等成功行跳过；
/// - 按目标独立判断：SHJ（types 固定 auto）= 5 个已识别判型；视源客户服务器 = 只接收 etest(OA3)；
///   任一目标都不接收 → 跳过（`不适用：…`），不计失败；
/// - 字段是否齐全按判型判断（`missing_fields`：OA3 四字段；其它类型只要求 SN）。
///
/// 返回 `(ready: [(行号, 适用目标下标…)], skipped: [(行号, 原因)])`，下标对应 `profiles`。
pub fn retry_plan(
    profiles: &[UploadProfile],
    sheet: &HistSheet,
) -> (Vec<(u32, Vec<usize>)>, Vec<(u32, String)>) {
    use super::uploader::{target_accepts_type, INTUNE_ACCEPTED_TYPE, KNOWN_TYPES};
    let auto_types = vec!["auto".to_string()];
    let mut ready = Vec::new();
    let mut skipped = Vec::new();
    for r in sheet.rows.iter() {
        // 2026-12-30：上次已成功（已过站 / 已存在记录）→ 跳过；只有失败 / 未回传 / dry-run 的行继续上传。
        let prev = prev_state(r);
        if state_already_uploaded(&prev) {
            skipped.push((r.excel_row, format!("上次已上传（{prev}），无需重传")));
            continue;
        }
        let dt = r.fields.get("detected_type").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if dt.is_empty() {
            skipped.push((r.excel_row, "跳过：无判型（无法判断回传目标）".to_string()));
            continue;
        }
        if !KNOWN_TYPES.contains(&dt.as_str()) {
            skipped.push((r.excel_row, format!("跳过：不支持的判型 {}（支持：{}）", dt, KNOWN_TYPES.join(" / "))));
            continue;
        }
        let eligible: Vec<usize> = profiles
            .iter()
            .enumerate()
            .filter(|(_, p)| target_accepts_type(&p.target_key, &dt, &auto_types))
            .map(|(i, _)| i)
            .collect();
        if eligible.is_empty() {
            let reasons: Vec<String> = profiles
                .iter()
                .map(|p| {
                    if p.target_key == "intunehelper" {
                        format!("视源客户服务器只接收 {}", INTUNE_ACCEPTED_TYPE)
                    } else {
                        format!("{} 不接收 {}", if p.target_label.is_empty() { "回传目标" } else { &p.target_label }, dt)
                    }
                })
                .collect();
            let why = if reasons.is_empty() { "未选择回传目标".to_string() } else { reasons.join("；") };
            skipped.push((r.excel_row, format!("不适用：{why}")));
            continue;
        }
        // 字段要求按判型（与目标无关）；用第一个适用目标的字段映射组包检查
        let payload = super::uploader::build_payload(&row_fields(r), &profiles[eligible[0]].field_map);
        let miss = super::uploader::missing_fields(&payload);
        if !miss.is_empty() {
            skipped.push((r.excel_row, format!("缺字段：{}（判型 {}）", miss.join(","), dt)));
            continue;
        }
        ready.push((r.excel_row, eligible));
    }
    (ready, skipped)
}

/// 兼容旧调用：单目标（或只看是否至少有一个适用目标时）返回 `(行号, 跳过原因)`。
pub fn retry_targets(profile: &UploadProfile, sheet: &HistSheet) -> (Vec<u32>, Vec<(u32, String)>) {
    let (ready, skipped) = retry_plan(std::slice::from_ref(profile), sheet);
    (ready.into_iter().map(|(r, _)| r).collect(), skipped)
}

/// 坏文件清单（`<out_dir>/_bad_files.txt`）：读不动/写不动的文件，一行一个
fn append_bad_file(out_dir: &str, file: &str, state: &str, err: &str) {
    use std::io::Write;
    if out_dir.trim().is_empty() {
        return;
    }
    let p = Path::new(out_dir).join("_bad_files.txt");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{state}\t{file}\t{err}");
    }
}

/// 路径规范化：Windows 路径**大小写不敏感、正/反斜杠等价**。
/// 比较「已完成」集合时必须规范化 —— 否则用户把 root_dir 写成 `g:/1dgl/...` 或大小写不同时，
/// 跳过集全部失效，点了「继续上次」却**从头重跑**整批（真实踩到的坑）。
fn norm_path(p: &str) -> String {
    p.replace('/', "\\").to_lowercase()
}

/// 读「已完成文件」追加记录（一行一个绝对路径）。文件不存在 = 空表。
fn read_done_files(path: &str) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    if path.is_empty() {
        return out;
    }
    if let Ok(text) = std::fs::read_to_string(path) {
        for line in text.lines() {
            let l = line.trim();
            if !l.is_empty() {
                out.insert(norm_path(l));
            }
        }
    }
    out
}

/// 追加一行「已完成文件」：**O(1)**，取代「每完成一个文件就重写整份 JSON」的写放大。
/// 写失败不影响本次运行（只是那个文件下次续跑时会重跑一遍）。
fn append_done_file(path: &str, file: &str) {
    use std::io::Write;
    if path.is_empty() {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{file}");
    }
}

/// 每行实际用于组包的字段（与 `retry_one` 同一口径，预检和实传不会各说一套）
fn row_fields(row: &HistRow) -> Map<String, Value> {
    row.fields
        .get("fields")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_else(|| row.fields.clone())
}

/// 历史结果重传：保证 OA3 行带上「测试项数据」。
///
/// - 新产物 `filter_result.xlsx` 的「明细」已带 `apps_json` / `oa3_item_json`（及 `duration_ms`）→ 原样使用；
/// - 老产物没有这两列：用表里已有的 OA3 列（JSON状态 / JSON res_value / OA3日志路径）合成 OA3 汇总项，
///   作为测试项上传（平台若配了核心项，缺哪些项由平台的 300 文案列明）；
/// - 非 OA3 判型的行不硬塞 OA3 项。
pub fn ensure_test_items(fields: &mut Map<String, Value>) {
    let get = |f: &Map<String, Value>, k: &str| {
        f.get(k).and_then(|v| v.as_str()).map(|s| s.trim().to_string()).unwrap_or_default()
    };
    let apps_raw = get(fields, "apps_json");
    let oa3_raw = get(fields, "oa3_item_json");
    let mut apps: Vec<Value> = if apps_raw.is_empty() {
        Vec::new()
    } else {
        serde_json::from_str::<Value>(&apps_raw)
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
    };
    let mut oa3: Option<Value> = if oa3_raw.is_empty() {
        None
    } else {
        serde_json::from_str::<Value>(&oa3_raw).ok().filter(|v| v.is_object())
    };
    if oa3.is_none() {
        oa3 = apps
            .iter()
            .find(|a| a.get("app_tag").and_then(|v| v.as_str()) == Some("OA3"))
            .cloned();
    }
    if oa3.is_none() {
        let dt = get(fields, "detected_type");
        if !dt.to_ascii_uppercase().contains("OA3") {
            return;
        }
        let json_state = get(fields, "json_state");
        let oa3_result = get(fields, "oa3_result");
        let state = if !json_state.is_empty() {
            json_state
        } else if oa3_result.to_ascii_uppercase().contains("FAIL") {
            "Fail".to_string()
        } else if !oa3_result.is_empty() {
            "Pass".to_string()
        } else {
            String::new()
        };
        let res_value = get(fields, "json_res_value");
        let value = get(fields, "oa3_log_path");
        let mut m = Map::new();
        m.insert("app_tag".into(), Value::String("OA3".into()));
        if !state.is_empty() {
            m.insert("state".into(), Value::String(state));
        }
        if !res_value.is_empty() {
            m.insert("res_value".into(), Value::String(res_value));
        }
        if !value.is_empty() {
            m.insert("value".into(), Value::String(value));
        }
        m.insert("synthesized".into(), Value::Bool(true));
        oa3 = Some(Value::Object(m));
    }
    let Some(oa3_item) = oa3 else { return };
    // apps 里保证有且只有一条 OA3，且放在最前（与 CLI 口径一致）
    apps.retain(|a| a.get("app_tag").and_then(|v| v.as_str()) != Some("OA3"));
    apps.insert(0, oa3_item.clone());
    fields.insert("apps_json".into(), Value::String(serde_json::to_string(&apps).unwrap_or_default()));
    fields.insert("oa3_item_json".into(), Value::String(serde_json::to_string(&oa3_item).unwrap_or_default()));
}

/// **递归**收集目录下所有 findany 产出的 `filter_result.xlsx`。
///
/// 场景：输出根下是一堆批次目录（`<out>/2026-09-23_10-00/filter_result.xlsx`），
/// 用户选输出根就能一次把历次批次全重传一遍，不用一个个点进去。
///
/// 规则：
/// - 文件名**精确**等于 `filter_result.xlsx`（忽略大小写）
/// - 跳过 `.bak-时间戳` 备份（写回时留的旧副本，再传一次没意义）
/// - 跳过 `.` 开头的隐藏目录（与遍历口径一致）
/// - 传进来是文件本身也接受（容错）
pub fn collect_filter_xlsx(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if root.is_file() {
        if root
            .file_name()
            .map(|n| n.to_string_lossy().eq_ignore_ascii_case("filter_result.xlsx"))
            .unwrap_or(false)
        {
            out.push(root.to_string_lossy().to_string());
        }
        return out;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.filter_map(|e| e.ok()) {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                if name.starts_with('.') {
                    continue;
                }
                stack.push(p);
            } else if name.eq_ignore_ascii_case("filter_result.xlsx") {
                out.push(p.to_string_lossy().to_string());
            }
        }
    }
    out.sort(); // 按路径排序：重传顺序可预期（旧批次在前）
    out
}

/// 取文件名（错误提示里用，避免刷一整条长路径）
pub fn file_basename(p: &str) -> String {
    Path::new(p).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| p.to_string())
}

/// 读表头 → 字段名 / 列号（导出与读回用同一张列模板，列序变了也能对上）
fn header_map(ws: &umya_spreadsheet::Worksheet) -> HashMap<String, u32> {
    let cols = report::detail_cols();
    let mut out = HashMap::new();
    let max_col = ws.get_highest_column();
    for c in 1..=max_col {
        let h = ws.get_value((c, 1u32)).to_string();
        let h = h.trim();
        if h.is_empty() {
            continue;
        }
        if let Some((_, key)) = cols.iter().find(|(title, _)| *title == h) {
            out.insert((*key).to_string(), c);
        }
    }
    out
}

/// 读取历史 `filter_result.xlsx`（优先「明细」sheet，没有就用第一个）
pub fn read_history(path: &str) -> anyhow::Result<HistSheet> {
    let book = umya_spreadsheet::reader::xlsx::read(Path::new(path))
        .map_err(|e| anyhow::anyhow!("读取 xlsx 失败：{e:?}"))?;
    let ws = book
        .get_sheet_by_name("明细")
        .or_else(|| book.get_sheet(&0))
        .ok_or_else(|| anyhow::anyhow!("xlsx 里没有可读的 sheet"))?;
    let sheet_name = ws.get_name().to_string();
    let header_col = header_map(ws);
    // 原始日志目录：xlsx「摘要」sheet 记了「扫描目录」（=解析时的 source root），
    // 旧产物没有 log_dir 列时靠它 + rel_path 找原始 .log，重传时才能把日志一起上传。
    let scan_root = {
        let mut root = String::new();
        if let Some(sws) = book.get_sheet_by_name("摘要") {
            let maxr = sws.get_highest_row();
            for r in 1..=maxr {
                let k = sws.get_value((1u32, r)).to_string();
                if k.trim() == "扫描目录" {
                    root = sws.get_value((2u32, r)).to_string().trim().to_string();
                    break;
                }
            }
        }
        root
    };
    anyhow::ensure!(
        !header_col.is_empty(),
        "表头一行没认出任何已知列 —— 请选 findany 产出的 filter_result.xlsx（「明细」表）"
    );
    let max_row = ws.get_highest_row();
    let mut rows = Vec::new();
    for r in 2..=max_row {
        let mut fields = Map::new();
        let mut all_empty = true;
        for (key, c) in &header_col {
            let v = ws.get_value((*c, r)).to_string();
            if !v.trim().is_empty() {
                all_empty = false;
            }
            fields.insert(key.clone(), Value::String(v));
        }
        if all_empty {
            continue; // 空行跳过（Excel 常见的尾部空行）
        }
        // 定位原始 .log：供重传时 --log-dir 使用（找不到则明细里 log_status=missing，不阻断记录上报）
        let mut found_log: Option<std::path::PathBuf> = None;
        if let Some(lf) = fields.get("log_file").and_then(|v| v.as_str()).map(|s| s.trim().to_string()) {
            if !lf.is_empty() {
                let rel = fields.get("rel_path").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                let mut cands: Vec<std::path::PathBuf> = Vec::new();
                if !scan_root.is_empty() {
                    let root = Path::new(&scan_root);
                    if !rel.is_empty() {
                        cands.push(root.join(&rel));
                    }
                    cands.push(root.join(&lf));
                }
                if let Some(parent) = Path::new(path).parent() {
                    if !rel.is_empty() {
                        cands.push(parent.join("logs").join(&rel));
                    }
                    cands.push(parent.join("logs").join(&lf));
                    if !rel.is_empty() {
                        cands.push(parent.join(&rel));
                    }
                  }
                  if let Some(found) = cands.into_iter().find(|p| p.is_file()) {
                      found_log = Some(found.clone());
                      if let Some(par) = found.parent() {
                        fields.insert("log_dir".into(), Value::String(par.to_string_lossy().to_string()));
                    }
                    if let Some(name) = found.file_name() {
                        fields.insert("log_file".into(), Value::String(name.to_string_lossy().to_string()));
                    }
                }
              }
          }
        // 兼容旧产物（历史 xlsx 只记录了 OA3 那部分列）：非 OA3 行在旧表里没有 apps_json / json_status / oa3_key 等
        // 通用字段；若原始 .log 还在（摘要「扫描目录」+ rel_path 找到），就地按当前提取器补全空字段——
        // 不覆盖表里已有非空值，只补缺；找不到日志/读不了则保持原样照常回传。
        // 新产物（明细已带 apps_json/测试项明细）不触发，不增加文件读取。
        let dt_row = fields.get("detected_type").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let apps_missing = fields
            .get("apps_json")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().is_empty())
            .unwrap_or(true);
        if apps_missing && !dt_row.is_empty() && dt_row != "etest(OA3)" {
            if let Some(fp) = found_log.as_ref() {
                let fps = fp.to_string_lossy().to_string();
                if let Ok(text) = super::extractors::read_text(&fps, 20.0, "auto") {
                    let ex = super::extractors::extract(&fps, &text, None);
                    for (k, v) in ex {
                        let vs = match v.as_str() {
                            Some(s) if !s.trim().is_empty() => s.to_string(),
                            _ => continue,
                        };
                        let empty = fields
                            .get(&k)
                            .map(|old| old.as_str().map(|s| s.trim().is_empty()).unwrap_or(false))
                            .unwrap_or(true);
                        if empty {
                            fields.insert(k, Value::String(vs));
                        }
                    }
                }
            }
        }
        rows.push(HistRow { excel_row: r, fields });
    }
    Ok(HistSheet { sheet_name, header_col, rows })
}

/// 重传一台：**复用统一回传**（组包/重试/超时/判定全同一套），返回写回该行的字段
pub fn retry_one(profile: &UploadProfile, row: &HistRow, dry_run: bool, on_log: &dyn Fn(&str, &str)) -> Map<String, Value> {
    let mut fields = row_fields(row);
    // 规范 v1.1：回传类型 OA3 → 过站上报要带「测试项数据」（details.apps + OA3 汇总项）。
    // 新产物 filter_result.xlsx 的「明细」已带 apps_json / oa3_item_json；老产物没有这两列时按表内 OA3 列合成。
    ensure_test_items(&mut fields);
    let res = run_upload(profile, &fields, dry_run, on_log, None);
    // 缺 OA3 必需字段（product_key_id / hardware_hash / baseboard_product）= 这批日志本来就不是
    // OA3 判型（例如 e-autotest 提取出来只有 ProductKey）—— 重传再多次也缺，记成「跳过(缺字段)」，
    // 别写成「失败」：否则整批看着像回传全挂了（用户就是这么被误导的）。
    let no_fields = res.status == super::uploader::ST_FAIL && res.error.starts_with("字段不全");
    let mut out = Map::new();
    let state = if no_fields {
        ST_SKIP.to_string()
    } else {
        let lbl = super::uploader::state_label(&res.status, &res.resp_status);
        if lbl.is_empty() {
            res.status.clone()
        } else {
            lbl.to_string()
        }
    };
    out.insert("upload_state".into(), Value::String(state.into()));
    out.insert("upload_code".into(), Value::String(res.exit_code.map(|c| c.to_string()).unwrap_or_default()));
    out.insert("request_id".into(), Value::String(res.request_id.clone()));
    out.insert("resp_status".into(), Value::String(res.resp_status.clone()));
    out.insert("upload_error".into(), Value::String(res.error.clone()));
    let detail = if !res.detail.is_empty() {
        res.detail.clone()
    } else if !res.error.is_empty() {
        res.error.clone()
    } else if res.status == super::uploader::ST_DRY_RUN {
        "dry-run：只组包校验，未调用回传程序".into()
    } else {
        String::new()
    };
    out.insert("upload_detail".into(), Value::String(detail));
    out.insert("upload_attempts".into(), Value::String(if res.attempts > 0 { res.attempts.to_string() } else { String::new() }));
    out.insert("upload_elapsed".into(), Value::String(res.elapsed.to_string()));
    // 供调用方做统计（不进 Excel）
    out.insert(
        "_status".into(),
        Value::String(if no_fields { ST_SKIP.into() } else { res.status.clone() }),
    );
    out
}

/// 写回原 xlsx：**先备份**（写回是不可逆操作），再按 (Excel 行号, 字段名) 更新单元格。
/// 返回 (备份文件路径, 更新单元格数)。
pub fn write_back(path: &str, updates: &[(u32, Map<String, Value>)]) -> anyhow::Result<(String, usize)> {
    if updates.is_empty() {
        return Ok((String::new(), 0));
    }
    // 0) 先探一次可写：被 Excel / 杀软占着时当场说清，别等到写了一半才发现
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|e| anyhow::anyhow!("目标文件不可写（可能正被 Excel 打开或杀软锁定）：{e}"))?;
    // 1) 备份：文件名带时间戳，便于回滚（Excel 被 umya 重写后格式会变，原文件必须有副本）
    let bak = format!("{}.bak-{}", path, chrono::Local::now().format("%Y%m%d-%H%M%S"));
    std::fs::copy(path, &bak).map_err(|e| anyhow::anyhow!("备份原文件失败（{bak}）：{e}"))?;

    // 2) 打开原表（先判断再取可变引用：`or_else` 闭包里再借 book 会与第一个可变借用冲突）
    let mut book = umya_spreadsheet::reader::xlsx::read(Path::new(path))
        .map_err(|e| anyhow::anyhow!("写回时读取 xlsx 失败：{e:?}"))?;
    let ws = if book.get_sheet_by_name("明细").is_some() {
        book.get_sheet_by_name_mut("明细").expect("上面刚判断过存在")
    } else {
        book.get_sheet_mut(&0).ok_or_else(|| anyhow::anyhow!("xlsx 里没有可写的 sheet"))?
    };
    let header_col = header_map(ws);

    // 3) 逐格更新（只动回传结果那几列，其余列原样保留）
    let mut n = 0usize;
    for (row_no, fields) in updates {
        for (key, val) in fields {
            if key.starts_with('_') {
                continue; // 内部标记（如 _status）不落表
            }
            let Some(c) = header_col.get(key) else { continue };
            let s = match val {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            ws.get_cell_mut((*c, *row_no)).set_value(s.as_str());
            n += 1;
        }
    }

    // 4) **原子写**：先写到同目录的临时文件，校验后再 rename 覆盖原文件。
    //    中途失败（断电 / 被杀 / 磁盘满）原文件仍是完整的，不会留下半截 xlsx。
    let tmp = format!("{path}.tmp-{}", std::process::id());
    umya_spreadsheet::writer::xlsx::write(&book, Path::new(&tmp))
        .map_err(|e| anyhow::anyhow!("写回 xlsx 失败（临时文件 {tmp}）：{e:?}"))?;
    if std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0) == 0 {
        let _ = std::fs::remove_file(&tmp);
        return Err(anyhow::anyhow!("写回校验失败：临时文件是空的，原文件未改动"));
    }
    // Windows 上 std::fs::rename 走 MoveFileEx(REPLACE_EXISTING)：目标存在也是原子替换
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(anyhow::anyhow!("写回替换失败（原文件未改动，备份在 {bak}）：{e}"));
    }
    Ok((bak, n))
}

/// 重传结论（界面 R 标记与 `--auto` 共用一套口径）：
/// 找不到结果文件、有回传失败或冲突 = FAIL；整目录都无需重传算正常（没有待重传的行不是异常）。
pub fn retry_verdict(summary: &FilterSummary, dry_run: bool) -> (String, bool) {
    let ran = summary.upload_ok + summary.upload_conflict + summary.upload_fail;
    if summary.total == 0 || summary.extracted == 0 {
        return (
            format!("没有可重传的 filter_result.xlsx（候选 {}，处理 {}）", summary.total, summary.extracted),
            false,
        );
    }
    let tail = if dry_run {
        format!("（dry-run {}）", summary.upload_dry)
    } else if ran == 0 {
        "，本次没有待重传的行".to_string()
    } else {
        String::new()
    };
    (
        format!(
            "重传 {} 个结果文件：回传 成功 {}/冲突 {}/失败 {}{}，耗时 {}s",
            summary.extracted, summary.upload_ok, summary.upload_conflict, summary.upload_fail, tail, summary.elapsed
        ),
        summary.upload_fail == 0 && summary.upload_conflict == 0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sm(total: usize, extracted: usize, ok: usize, conflict: usize, fail: usize) -> FilterSummary {
        FilterSummary { total, extracted, upload_ok: ok, upload_conflict: conflict, upload_fail: fail, ..Default::default() }
    }

    #[test]
    fn retry_verdict_fails_on_empty_fail_and_conflict() {
        assert!(!retry_verdict(&sm(0, 0, 0, 0, 0), false).1, "一个结果文件都没找到必须 FAIL");
        assert!(!retry_verdict(&sm(3, 3, 5, 0, 1), false).1, "有回传失败必须 FAIL");
        assert!(!retry_verdict(&sm(3, 3, 4, 1, 0), false).1, "冲突(人工)要人工介入，与界面拦截同口径 -> FAIL");
        let (txt, ok) = retry_verdict(&sm(2, 2, 7, 0, 0), false);
        assert!(ok, "全部成功 -> PASS：{txt}");
        assert!(retry_verdict(&sm(2, 2, 0, 0, 0), false).1, "整目录都无需重传 -> PASS（不是异常）");
        assert!(txt.contains("成功 7"), "结论里要能看到成功台数：{txt}");
    }

    /// 已完成明细是追加式文件（一行一个），不再每文件重写整份节点 JSON
    #[test]
    fn done_log_append_and_read() {
        let p = std::env::temp_dir().join("findany-retry-done-log.txt");
        let _ = std::fs::remove_file(&p);
        let s = p.to_string_lossy().to_string();
        append_done_file(&s, "D:/a/filter_result.xlsx");
        append_done_file(&s, "D:/b/filter_result.xlsx");
        let got = read_done_files(&s);
        assert_eq!(got.len(), 2, "两行都要读回来");
        assert!(got.contains(&norm_path("D:/a/filter_result.xlsx")), "查也是按规范化路径");
        // 大小写 / 斜杠方向不同也必须命中（Windows 语义）
        assert!(got.contains(&norm_path("d:\\A\\FILTER_RESULT.XLSX")));
        let _ = std::fs::remove_file(&p);
    }

    /// 2026-12-30 口径：历史结果重传只继续上传上次失败/未回传/dry-run 的行；
    /// 已过站、已存在记录（含幂等重放/重复过站黄色放行）等成功行不再重传；字段不全/目标不接收照旧跳过。
    #[test]
    fn retry_targets_failed_only_and_exists_is_done() {
        let row_of = |excel_row: u32, dt: &str, state: &str, full: bool| {
            let mut f = Map::new();
            f.insert("detected_type".into(), Value::String(dt.into()));
            f.insert("upload_state".into(), Value::String(state.into()));
            f.insert("sn".into(), Value::String("SN".into()));
            f.insert("product_key_id".into(), Value::String("PK".into()));
            f.insert("baseboard_product".into(), Value::String("B".into()));
            if full {
                f.insert("hardware_hash".into(), Value::String("H".into()));
            }
            HistRow { excel_row, fields: f }
        };
        let sheet = HistSheet {
            sheet_name: "明细".into(),
            header_col: HashMap::new(),
            rows: vec![
                row_of(2, "etest(OA3)", "已过站", true),     // 上次成功 → 跳过
                row_of(3, "etest(OA3)", "已存在记录", true), // 幂等重放/重复过站判成功 → 跳过
                row_of(4, "etest(OA3)", "过站失败", true),   // 失败 → 继续上传
                row_of(5, "e-autotest", "", true),           // 未回传 → 继续（SHJ 接收；视源不接收）
                row_of(6, "etest(OA3)", "", false),          // 缺 hardware_hash → 跳过
            ],
        };
        assert!(state_already_uploaded("已存在记录"), "已存在记录算已上传");
        assert!(state_already_uploaded("已过站"));
        assert!(!state_already_uploaded("过站失败"));
        assert!(!state_already_uploaded(""));
        let shj = UploadProfile { target_key: "shj".into(), target_label: "SHJ服务器".into(), ..Default::default() };
        let (ready, skipped) = retry_targets(&shj, &sheet);
        assert_eq!(ready, vec![4, 5], "只重传失败/未回传行；已过站/已存在记录跳过");
        assert_eq!(skipped.len(), 3, "已上传 2 行 + 缺字段 1 行");
        assert!(skipped.iter().any(|(r, w)| *r == 2 && w.contains("上次已上传")), "{skipped:?}");
        assert!(skipped.iter().any(|(r, w)| *r == 3 && w.contains("上次已上传")), "{skipped:?}");
        assert!(skipped.iter().any(|(r, w)| *r == 6 && w.contains("缺字段")), "{skipped:?}");
        // 历史回传的多目标逐行路由（视源只 OA3；SHJ auto 全判型；空目标不适用）
        let intune = UploadProfile { target_key: "intunehelper".into(), target_label: "视源客户服务器".into(), ..Default::default() };
        let (ready2, skipped2) = retry_targets(&intune, &sheet);
        assert_eq!(ready2, vec![4], "仅视源：只有 OA3 且待上传的行可传");
        assert!(skipped2.iter().any(|(r, w)| *r == 5 && w.contains("视源客户服务器只接收 etest(OA3)")), "{skipped2:?}");
        let (plan, _) = retry_plan(&[intune.clone(), shj.clone()], &sheet);
        assert_eq!(plan, vec![(4, vec![0, 1]), (5, vec![1])], "双目标：OA3 两目标都发；e-autotest 只发 SHJ");
        let (ready_none, skipped_none) = retry_targets(&UploadProfile::default(), &sheet);
        assert!(ready_none.is_empty(), "空 target_key 不静默回落");
        assert!(skipped_none.iter().any(|(r, w)| *r == 4 && w.contains("不接收 etest(OA3)")), "{skipped_none:?}");
    }
}
