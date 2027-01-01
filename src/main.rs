//! findany — 目录内容扫描器 / 产线日志筛选回传（Rust + egui，etest 同技术栈）
//!
//! 控制台策略（打包版不再有控制台黑框）：
//!   · release = Windows GUI 子系统：双击/被计划任务拉起都不会闪一下控制台窗口；
//!     命令行模式（--auto/--selftest/--qa/--uitest/--bench）启动时 AttachConsole 借父进程的控制台，
//!     输出照旧；被重定向到管道/文件时直接用继承来的句柄，脚本照样能读到 stdout。
//!   · debug 保留 console 子系统（cargo run 直接看输出），GUI 启动时把控制台窗口藏掉。
//!
//! 配置文件只有一个：程序目录（或 --config 指定）的 findany.toml。
//!
//! 崩溃处理：写 logs/crash.txt（含 backtrace）；GUI 模式额外弹「❌BUG跟踪Panic」错误框；
//! CLI 模式（--auto/--selftest/--qa/--uitest/--bench）只写文件不弹窗，避免无人值守被模态框卡住。

// 打包版（release）不带控制台子系统：这是「双击弹出黑框」的根因。
// debug 保留控制台，方便 cargo run 直接看输出。CLI 输出由 attach_parent_console 兜住。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
// ↑ 与 gpu-test / heg-os-active2 同款：release = GUI 子系统（双击不弹命令行窗口），
//   启动时 reattach_windows_terminal() 挂父控制台，cmd 下照样能看到 stdout 日志。

// Windows 分配器换成 mimalloc：系统默认分配器不把空闲内存还给 OS，表现为
// 「跑完一轮后内存降不回去」（实测 89MB 起步、峰值 800MB、结束后停在 453MB）。
// mimalloc 会定期 purge 空闲页，结束后工作集能真正回落。
//
// 走 feature 开关：libmimalloc-sys 是 C 源码（要 MSVC 的 cl.exe）。编译机 C 工具链坏掉时
// 可以 `cargo build --no-default-features` 先把 Rust 侧跑通；**正式交付包必须带默认 feature**。
#[cfg(all(windows, feature = "mimalloc-alloc"))]
#[global_allocator]
static GLOBAL_ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod core;
mod ui;

// Windows 软件 OpenGL 兜底(服务器/RDP 上系统只有 OpenGL 1.1 时,改用随包 Mesa 重启;
// 见 soft_gl.rs 顶部说明)。非 Windows 是空实现。
#[cfg(windows)]
mod soft_gl;
#[cfg(not(windows))]
mod soft_gl {
    /// 非 Windows 不存在「WGL 只有 1.1」这回事,不兜底
    pub fn relaunch_with_mesa() -> bool {
        false
    }
}

/// 崩溃处理（对齐 etest / e-log 的 panic 契约）。
///
/// 一个钩子里做完三件事（不能拆成两个钩子：后装的会整体替换先装的）：
///   1. 写 logs/crash.txt（SOURCE / MESSAGE / BACKTRACE）—— 文件名与 e-log 的落盘约定一致
///   2. GUI 模式额外用 e-utils（etest 同源）弹「❌BUG跟踪Panic」错误框；
///      CLI 模式不弹，避免 --auto / --selftest 无人值守时被模态框卡死
///   3. stderr 打一行，命令行里也能看到
fn install_panic_hook(with_dialog: bool) {
    let dir = core::app_dir::app_dir().join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("crash.txt");
    std::panic::set_hook(Box::new(move |info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "(unknown)".into());
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "(panic payload not a string)".into()
        };
        let text = format!(
            "findany CRASH LOG\n\nSOURCE: {loc}\n\nMESSAGE: {msg}\n\nBACKTRACE:\n{}\n",
            std::backtrace::Backtrace::force_capture()
        );
        let _ = std::fs::write(&path, text);
        eprintln!("[findany] 崩溃：{msg}（{loc}），已写 {}", path.display());
        if with_dialog {
            // 主线程 panic 时这会等到用户点掉；其它线程的 panic 不会阻塞进程收尾
            let body = format!("{msg}\n\n位置：{loc}\n\n崩溃文件：\n{}", path.display());
            e_utils::dialog::sync::error("❌BUG跟踪Panic", body);
        }
    }));
}

/// 打包版是 GUI 子系统（windows_subsystem = "windows"）：进程自身没有控制台，stdout 默认是黑洞。
/// 这里按 gpu-test / e-log 的同款做法（e_log::panic::reattach_windows_terminal）向父进程借一个
/// 控制台：从 cmd/计划任务/管道启动时日志照旧看得见；双击启动时父进程没有控制台，
/// AttachConsole 失败也无害（纯 GUI 本来也不需要输出）。
///
/// 比 e-log 那版多一步：AttachConsole 会把标准句柄换成控制台的，于是调用方的
/// `findany.exe --auto > run.txt` 这种重定向会被丢掉（实测：重定向文件 0 字节）。
/// 所以先把调用方给句柄记下来，attach 之后再放回去 —— 控制台和重定向两头都能拿到输出。
#[cfg(windows)]
fn reattach_windows_terminal() {
    const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5; // -11
    const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4; // -12
    unsafe extern "system" {
        fn AttachConsole(dwProcessId: u32) -> i32;
        fn GetStdHandle(nStdHandle: u32) -> *mut std::ffi::c_void;
        fn SetStdHandle(nStdHandle: u32, h: *mut std::ffi::c_void) -> i32;
    }
    unsafe {
        let out0 = GetStdHandle(STD_OUTPUT_HANDLE);
        let err0 = GetStdHandle(STD_ERROR_HANDLE);
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        let valid = |h: *mut std::ffi::c_void| !h.is_null() && h as isize != -1;
        if valid(out0) {
            SetStdHandle(STD_OUTPUT_HANDLE, out0);
        }
        if valid(err0) {
            SetStdHandle(STD_ERROR_HANDLE, err0);
        }
    }
}

#[cfg(not(windows))]
fn reattach_windows_terminal() {}

/// 进程优先级：服务器上跑自动化时别抢生产任务的 CPU/IO（仅 Windows 生效）。
/// normal 不动；below_normal / idle 调低。Linux 上用 nice/renice 更合适，这里只记一行日志。
#[cfg(windows)]
fn apply_process_priority(level: &str) {
    const NORMAL_PRIORITY_CLASS: u32 = 0x0000_0020;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
    const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn SetPriorityClass(hProcess: *mut std::ffi::c_void, dwPriorityClass: u32) -> i32;
    }
    let class = match level {
        "idle" => IDLE_PRIORITY_CLASS,
        "below_normal" => BELOW_NORMAL_PRIORITY_CLASS,
        _ => NORMAL_PRIORITY_CLASS,
    };
    if class != NORMAL_PRIORITY_CLASS {
        let ok = unsafe { SetPriorityClass(GetCurrentProcess(), class) != 0 };
        core::app_dir::log_line(
            "findany-run.log",
            if ok { "info" } else { "warn" },
            &format!("进程优先级已设为 {level}（ok={ok}）"),
        );
    }
}

#[cfg(not(windows))]
fn apply_process_priority(level: &str) {
    if level != "normal" {
        core::app_dir::log_line("findany-run.log", "warn", &format!("process_priority={level} 仅 Windows 生效，已忽略（Linux 请用 nice/renice）"));
    }
}

/// GUI 模式：隐藏控制台窗口（debug 版仍在 console 子系统下，双击会闪一下，这里立刻藏掉）
#[cfg(windows)]
fn hide_console_if_gui() {
    const SW_HIDE: i32 = 0;
    unsafe extern "system" {
        fn GetConsoleWindow() -> *mut std::ffi::c_void;
        fn ShowWindow(hwnd: *mut std::ffi::c_void, cmd: i32) -> i32;
    }
    unsafe {
        let hwnd = GetConsoleWindow();
        if !hwnd.is_null() {
            ShowWindow(hwnd, SW_HIDE);
        }
    }
}

#[cfg(not(windows))]
fn hide_console_if_gui() {}

/// QA 模式（移植对拍用）：findany --qa <日志目录>
fn run_qa(dir: &str) {
    let cfg = core::logfilter::engine::FilterRunCfg {
        root_dir: dir.to_string(),
        extensions: vec!["log".into()],
        ..Default::default()
    };
    let files = core::logfilter::engine::walk_filter(&cfg);
    let mut out: Vec<serde_json::Value> = Vec::new();
    for p in &files {
        let it = core::logfilter::engine::extract_one(p, dir, &cfg);
        out.push(serde_json::Value::Object(it));
    }
    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    eprintln!("QA: {} 个文件，导出 {} 条", files.len(), out.len());
}

/// QA 批次产物：findany --qa-filter <日志目录> <输出根>
fn run_qa_filter(dir: &str, out_root: &str) {
    let cfg = core::logfilter::engine::FilterRunCfg {
        root_dir: dir.to_string(),
        out_dir: out_root.to_string(),
        extensions: vec!["log".into()],
        upload_enabled: false,
        keep_logs: false,
        ..Default::default()
    };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let (_items, summary) = core::logfilter::engine::run_filter(&cfg, None, &cancel);
    if summary.batch_dir.is_empty() {
        eprintln!("QA-FILTER: 未生成批次产物");
        return;
    }
    println!("{}", summary.batch_dir);
    eprintln!("QA-FILTER: 提取 {} 条 -> {}", summary.extracted, summary.batch_dir);
}

/// 崩溃钩子自证：findany --panictest
/// 触发一次真实 panic，检查 logs/crash.txt 是否按约定写出（供自动化验证，不弹窗）
fn run_panictest(with_dialog: bool) -> i32 {
    let dir = core::app_dir::app_dir().join("logs");
    let crash = dir.join("crash.txt");
    let _ = std::fs::remove_file(&crash);
    // 默认走与 GUI 完全相同的钩子（含弹窗）：证明「弹窗链路」也活着；
    // 带 --no-dialog 时走 CLI 形态（只落盘），便于自动化判退出码。
    install_panic_hook(with_dialog);
    println!(
        "[panictest] 触发 panic…（预期：{}写 crash.txt + 退出码 101）",
        if with_dialog { "弹错误框 + " } else { "" }
    );
    panic!("panictest 故意崩溃：验证崩溃钩子（落盘 + 弹窗）链路");
}

/// 界面渲染压测（无窗口）：findany --uitest 验证「表格虚拟化」——
/// 用 TableBuilder 同款可见行公式，比对「有定高视口」与「不封顶」两种情形要画多少行。
fn run_uitest() -> bool {
    const ROW_H: f32 = 26.0;
    const SPACING_Y: f32 = 7.0;
    const WINDOW_H: f32 = 760.0;
    let per_row = ROW_H + SPACING_Y;
    let cases: [(usize, f32, &str); 4] = [
        (1_000, WINDOW_H, "定高视口(修复后)"),
        (30_000, WINDOW_H, "定高视口(修复后)"),
        (30_000, 1.0e7, "不封顶(修复前)"),
        (200_000, WINDOW_H, "定高视口(修复后)"),
    ];
    let mut ok = true;
    for (rows, span, verdict) in cases {
        let visible = ((span / per_row).ceil() as usize + 1).min(rows);
        println!("[uitest] {verdict}：总行 {rows}，视口高 {span:.0}px -> 每帧画 {visible} 行");
        if span > 1.0e6 && visible != rows {
            ok = false;
        }
    }
    let one_screen = ((WINDOW_H / per_row).ceil() as usize) + 1;
    println!("[uitest] 结论：定高视口下每帧只画 {one_screen} 行（一屏），与总行数无关 -> 虚拟化生效");

    // 布局健壮性回归：曾在 available_height 为 NaN 时崩（egui ui.rs set_height debug_assert）
    let items: Vec<core::scanner::ScanItem> = (0..30)
        .map(|i| core::scanner::ScanItem {
            filename: format!("f{i}.log"),
            rel_path: format!("g/f{i}.log"),
            hit_line_text: "x".into(),
            encoding: "utf-8".into(),
            ..Default::default()
        })
        .collect();
    let ctx = eframe::egui::Context::default();
    let sizes: [(f32, f32); 9] = [
        (1360.0, 800.0),
        (320.0, 240.0),
        (1.0, 1.0),
        (0.0, 0.0),
        (1360.0, 1.0),
        (1.0, 800.0),
        (5.0, 5.0),
        (f32::NAN, 400.0),
        (400.0, f32::NAN),
    ];
    for (w, h) in sizes {
        // 每个尺寸连跑 3 帧：NaN 常出现在「上一帧布局异常 -> 本帧可用空间被污染」的链条上
        for _ in 0..3 {
            let input = eframe::egui::RawInput {
                screen_rect: Some(eframe::egui::Rect::from_min_size(
                    eframe::egui::Pos2::ZERO,
                    eframe::egui::vec2(w, h),
                )),
                ..Default::default()
            };
            ctx.begin_pass(input);
            ui::app::with_central_test_ui(&ctx, |ui| {
                let _ = ui::app::render_scan_table_for_test(ui, &items, false);
            });
            // FullOutput 必须消费掉 texture delta，否则 epaint 会在 drop 时 panic
            let mut out = ctx.end_pass();
            out.textures_delta.clear();
        }
        println!("[uitest] 布局回归 OK：窗口 {w:.0}x{h:.0} 渲染无 panic");
    }

    // 重传模式的结果表（独立成模式后第一次上屏）：同样过一遍首帧 / 0 尺寸 / NaN
    for (w, h) in sizes {
        for _ in 0..3 {
            let input = eframe::egui::RawInput {
                screen_rect: Some(eframe::egui::Rect::from_min_size(
                    eframe::egui::Pos2::ZERO,
                    eframe::egui::vec2(w, h),
                )),
                ..Default::default()
            };
            ctx.begin_pass(input);
            ui::app::with_central_test_ui(&ctx, |ui| {
                let _ = ui::app::render_retry_table_for_test(ui, true);
            });
            let mut out = ctx.end_pass();
            out.textures_delta.clear();
        }
        println!("[uitest] 重传表回归 OK：窗口 {w:.0}x{h:.0} 渲染无 panic");
    }

    // 左侧面板宽度回归：360 / 420 / 680 三档 × 四种模式（扫描 / 筛选 / 重传 / SN 在线查询）都不许超出面板宽度。
    // 踩过的坑：①「CLI 路径」输入框吃掉全部宽度，把右边的「…」选文件按钮顶出面板；
    //          ②「自动运行」标题+提示一行放不下，把整张卡片右边界顶出去（右边到顶）。
    let mut panel_ok = true;
    for w in [360.0f32, 440.0, 680.0] {
        for m in ["scan", "parse", "upload", "retry", "snquery"] {
            let mut app_cfg = core::config::SearchConfig::default();
            app_cfg.work_mode = m.to_string();
            let mut app = ui::app::FindanyApp::new(app_cfg, std::path::PathBuf::from("."), String::new(), false);
            let ctxp = eframe::egui::Context::default();
            let input = eframe::egui::RawInput {
                screen_rect: Some(eframe::egui::Rect::from_min_size(
                    eframe::egui::Pos2::ZERO,
                    eframe::egui::vec2(1360.0, 900.0),
                )),
                ..Default::default()
            };
            ctxp.begin_pass(input);
            let mut measured = 0.0f32;
            ui::app::with_central_test_ui(&ctxp, |ui| {
                measured = ui::app::measure_config_panel(&mut app, ui, w);
            });
            let mut o = ctxp.end_pass();
            o.textures_delta.clear();
            let fits = measured <= w + 1.0;
            if !fits {
                panel_ok = false;
            }
            println!(
                "[uitest] 左侧面板 {w:.0}px/{m} -> 内容宽 {measured:.0}px{}",
                if fits { "" } else { "  <- FAIL（超出面板）" }
            );
        }
    }

    // 「配置」窗口渲染回归（未登录 / 已登录两种状态都不许 panic）
    ui::app::render_config_window_probe();
    println!("[uitest] 配置窗口渲染 OK（未登录 / 已登录）");
    // 登录态全局：切五个模式都不能要求重新登录
    if !ui::app::mode_switch_keeps_login_probe() {
        println!("[uitest] FAIL 切模式后登录态丢失（被要求重新登录）");
        std::process::exit(1);
    }
    println!("[uitest] 切模式保持登录态 OK");

    // 切模式时左侧栏数据必须按模式独立（改一个不覆盖另一个）
    {
        let mut app = ui::app::FindanyApp::new(
            core::config::SearchConfig::default(),
            std::path::PathBuf::from("."),
            String::new(),
            false,
        );
        let seen = ui::app::mode_switch_probe(&mut app);
        let ok = seen.len() == 5
            && seen[0] == "D:/edited-scan"
            && seen[1] == "D:/edited-parse"
            && seen[2] == "D:/edited-upload"
            && seen[3] == "D:/edited-retry"
            && seen[4] == "rows_scan=0_parse=2";
        if !ok {
            panel_ok = false;
        }
        println!(
            "[uitest] 五模式隔离（配置 + 结果表）：{}{}",
            seen.join(" / "),
            if ok { "" } else { "  <- FAIL（串模式了）" }
        );
    }

    // 导出必须在后台线程跑完并把结果回传（UI 线程零 I/O 的那道闸门）
    {
        let dir = std::env::temp_dir().join("findany-uitest-export");
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = ui::app::FindanyApp::new(
            core::config::SearchConfig::default(),
            std::path::PathBuf::from("."),
            String::new(),
            false,
        );
        let msg = ui::app::export_probe(&mut app, &dir);
        let ok = msg.contains("已导出 3 条");
        if !ok {
            panel_ok = false;
        }
        println!("[uitest] 后台导出：{msg}");
    }

    // 跟随最新：每来一批新行都必须「精确贴底」且「滚动位置单调不减」。
    // 历史 bug：把纵向滚动交给了表格外面那层 ScrollArea（它的内容高恰好等于一屏，纵向范围恒为 0），
    // 每批新行都把整张表顶上去再被夹回来 —— 用户看到的就是"画面一闪一闪"，而且永远看不到最新行。
    // 现在量的是表格自己那个滚动区（真正管行的那个）。
    let many: Vec<core::scanner::ScanItem> = (0..240)
        .map(|i| core::scanner::ScanItem {
            filename: format!("f{i}.log"),
            rel_path: format!("g/f{i}.log"),
            hit_line_text: "x".into(),
            encoding: "utf-8".into(),
            ..Default::default()
        })
        .collect();
    let ctx2 = eframe::egui::Context::default();
    let mut prev_off = f32::NEG_INFINITY;
    let mut follow_ok = true;
    for step in 1..=6 {
        let n = step * 40;
        let mut probe = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let input = eframe::egui::RawInput {
            screen_rect: Some(eframe::egui::Rect::from_min_size(
                eframe::egui::Pos2::ZERO,
                eframe::egui::vec2(1360.0, 800.0),
            )),
            ..Default::default()
        };
        ctx2.begin_pass(input);
        ui::app::with_central_test_ui(&ctx2, |ui| {
            probe = ui::app::render_scan_table_for_test(ui, &many[..n], true);
        });
        let mut o = ctx2.end_pass();
        o.textures_delta.clear();
        let (off, max, content_h, view_h) = probe;
        let at_bottom = (off - max).abs() <= 1.0;
        let monotonic = off + 0.5 >= prev_off;
        if !(at_bottom && monotonic) {
            follow_ok = false;
        }
        println!(
            "[uitest] 跟随最新：{n} 行 -> 滚动 {off:.0}/{max:.0}（内容高 {content_h:.0}，视口高 {view_h:.0}）{}",
            if at_bottom && monotonic { "" } else { "  <- FAIL（未贴底或回跳）" }
        );
        prev_off = off;
    }
    println!(
        "[uitest] 跟随最新 {}：每帧精确贴底、位置单调不减（无来回跳）",
        if follow_ok { "OK" } else { "FAIL" }
    );

    let all_ok = ok && follow_ok && panel_ok;
    if !all_ok {
        println!("[uitest] FAIL");
    }
    all_ok
}

/// 输出扫描总耗时、事件批次数、单帧最坏消费耗时（界面卡不卡就看这个）
fn run_bench(dir: &str, keyword: &str, threads: i64) {
    // **与界面同一条管道**：mode="scan" 走扫描策略 —— bench 量的就是界面跑的真实路径
    // （以前这里调的是独立的 ScanEngine，和界面用的不是一套，量出来的数对不上）。
    let d = core::config::SearchConfig::default();
    let rcfg = core::logfilter::engine::FilterRunCfg {
        root_dir: dir.to_string(),
        out_dir: std::env::temp_dir().join("findany-bench-out").to_string_lossy().to_string(),
        threads: if threads > 0 {
            threads.clamp(1, 64)
        } else {
            std::cmp::max(4, std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) as i64)
        },
        extensions: d.extensions.clone(),
        keep_logs: false,
        mode: "scan".into(),
        keyword: keyword.to_string(),
        match_mode: "inc".into(),
        case_sensitive: false,
        ..Default::default()
    };
    let (tx, rx) = std::sync::mpsc::sync_channel(32);
    let t0 = std::time::Instant::now();
    let handle = core::logfilter::engine::spawn_filter(rcfg, tx);
    let mut batches = 0usize;
    let mut rows = 0usize;
    let mut queue_peak = 0usize;
    let mut worst_frame = std::time::Duration::ZERO;
    let mut frames = 0usize;
    // 模拟界面：每帧最多消费 2000 条 / 6ms，超预算留到下一帧
    loop {
        let frame_start = std::time::Instant::now();
        let budget = frame_start + std::time::Duration::from_millis(6);
        let mut consumed = 0usize;
        let mut done = false;
        while consumed < 2000 && std::time::Instant::now() < budget {
            match rx.try_recv() {
                Ok(core::logfilter::engine::FilterEvent::Batch(b)) => {
                    rows += b.items.len();
                    batches += 1;
                    consumed += 1;
                }
                Ok(core::logfilter::engine::FilterEvent::Done(o, _)) => {
                    let _ = o;
                    done = true;
                    break;
                }
                Ok(_) => {}
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    done = true;
                    break;
                }
            }
        }
        let spent = frame_start.elapsed();
        if spent > worst_frame {
            worst_frame = spent;
        }
        frames += 1;
        queue_peak = queue_peak.max(batches.saturating_sub(rows / 24));
        if done {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(16)); // 模拟 60fps 一帧
    }
    use std::sync::atomic::Ordering;
    let total = handle.total.load(Ordering::Relaxed);
    let hit = handle.hit_n.load(Ordering::Relaxed);
    println!("[bench] 文件 {total}，命中 {hit}，分批 {batches} 批 / {rows} 行");
    println!("[bench] 扫描总耗时 {:.2}s，界面帧数 {}，单帧最坏 {:.1}ms", t0.elapsed().as_secs_f64(), frames, worst_frame.as_secs_f64() * 1000.0);
    let _ = queue_peak;
}

/// selftest 用：造一个「扫描模式」的统一管道配置（**与界面跑的是同一套**）
fn scan_pipe_cfg(root: &str, out: &str, keyword: &str, threads: i64) -> core::logfilter::engine::FilterRunCfg {
    core::logfilter::engine::FilterRunCfg {
        root_dir: root.to_string(),
        out_dir: out.to_string(),
        threads,
        extensions: core::config::SearchConfig::default().extensions.clone(),
        keep_logs: false,
        mode: "scan".into(),
        keyword: keyword.to_string(),
        match_mode: "inc".into(),
        case_sensitive: false,
        ..Default::default()
    }
}

/// 自检（无 GUI）：findany --selftest <日志目录>
/// 自检用的 mock SHJ 服务端（`--selftest` 专用）：只回 `-n` 个请求就退。
///
/// 为什么要 mock：真服务端不一定在本机跑，而「登录 → 按 SN 查 → 汇总」这条链必须有可重复的断言。
/// 只实现 SDK 用到的三条路径：登录、按 SN 查（已测 / 未测 / 500 失败各一）。
fn spawn_mock_shj(n: usize) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("mock bind");
    let addr = listener.local_addr().expect("mock addr");
    let h = std::thread::spawn(move || {
        for _ in 0..n {
            let Ok((mut s, _)) = listener.accept() else { return };
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                match s.read(&mut buf) {
                    Ok(0) => break,
                    Ok(k) => {
                        raw.extend_from_slice(&buf[..k]);
                        if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let req = String::from_utf8_lossy(&raw).to_string();
            let path = req.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("").to_string();
            let (code, body) = if path.starts_with("/api/auth/shj-login") || path.starts_with("/api/auth/mes-login") {
                (
                    200u16,
                    r#"{"token":"shj_mock_token","user":{"id":"u1","username":"mock","roles":["read_only"],"source":"local","account_type":"shj"}}"#
                        .to_string(),
                )
            } else if path.starts_with("/api/pass-query/record/") && path.ends_with("/log") {
                // 完整日志下载（原始 .log 文本）
                (200, "MOCK OA3 LOG\nSN:PASS\n".to_string())
            } else if path.starts_with("/api/pass-query/combined") {
                // 按 sn= / order_no= 的值给记录：命中 SN/批次都返回 2 条；SN-NONE 返回空；其余 500
                let qv = path.split('?').nth(1).unwrap_or("");
                let kw = qv
                    .split('&')
                    .find_map(|kv| kv.strip_prefix("sn=").or_else(|| kv.strip_prefix("order_no=")))
                    .unwrap_or("");
                if kw.contains("SN-FOUND") || kw.contains("HEG-") {
                    (
                        200,
                        r#"{"source":"shj","empty_query":false,"shj":{"record_count":2,"total":2,"passed":2,"failed":0,
                            "limit":50,"offset":0,"records":[
                              {"id":"rec-bft","sn_code":"SN-FOUND","station_name":"BFT","test_result":"pass",
                               "test_duration_ms":1200,"created_at":"2026-12-16T12:00:00+08:00",
                               "plan_version":"MOCK::BFT::v1","lot_no":"LOT-MOCK","model_code":"MOCK-1",
                               "test_platform":"e-autotest_v1.2.2","test_account":"cd","account_nickname":"陈工"},
                              {"id":"rec-fft","sn_code":"SN-FOUND","station_name":"FFT","test_result":"pass",
                               "test_duration_ms":900,"created_at":"2026-12-16T12:05:00+08:00",
                               "plan_version":"MOCK::FFT::v1","lot_no":"LOT-MOCK","model_code":"MOCK-1",
                               "test_platform":"e-autotest_v1.2.2","test_account":"cd"}]}}"#
                            .to_string(),
                    )
                } else if kw.contains("SN-NONE") {
                    (
                        200,
                        r#"{"source":"shj","empty_query":false,"shj":{"record_count":0,"total":0,"passed":0,"failed":0,"records":[]}}"#
                            .to_string(),
                    )
                } else {
                    (500, r#"{"error":"mock 查询失败"}"#.to_string())
                }
            } else if path.starts_with("/api/client/sn-results") {
                (
                    200,
                    r#"{"sn":"SN-FOUND","sn_base":"SN-FOUND","found":true,
                        "summary":{"total":1,"passed":1,"failed":0,"pass_rate":100.0},
                        "stations":[],"records":[]}"#
                        .to_string(),
                )
            } else {
                (404, r#"{"error":"mock 无此接口"}"#.to_string())
            };
            let resp = format!(
                "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = s.write_all(resp.as_bytes());
            let _ = s.flush();
        }
    });
    (format!("http://{addr}"), h)
}

fn run_selftest(dir: &str) -> i32 {
    let mut pass = 0usize;
    let mut fail = 0usize;
    let mut check = |name: &str, ok: bool, detail: &str| {
        if ok {
            pass += 1;
            println!("  PASS  {name}");
        } else {
            fail += 1;
            println!("  FAIL  {name}  {detail}");
        }
    };

    // 1) TOML 单文件配置：解析 / 保存 / 回读 往返
    {
        let tmp = std::env::temp_dir().join("findany-selftest-cfg.toml");
        let _ = std::fs::remove_file(&tmp);
        core::logfilter::autoconfig::write_default(&tmp);
        let mut cfg = core::logfilter::autoconfig::load_config(&tmp);
        check("默认模板可解析", cfg.root_dir.is_empty() && cfg.log_type == "auto", &cfg.log_type);
        // 资源控制三项必须在默认模板里（服务器上跑靠它们压住 CPU/IO/目录规模）
        {
            let tpl = std::fs::read_to_string(&tmp).unwrap_or_default();
            check("模板含 throttle_ms", tpl.contains("throttle_ms"), "");
            check("模板含 max_files", tpl.contains("max_files"), "");
            check("模板含 process_priority", tpl.contains("process_priority"), "");
            let mut bad = core::config::SearchConfig::default();
            bad.process_priority = "high".into();
            check("非法进程优先级被拦", !bad.validate().is_empty(), "未拦住");
            let mut bad2 = core::config::SearchConfig::default();
            bad2.throttle_ms = 99999;
            check("非法节流值被拦", !bad2.validate().is_empty(), "未拦住");
        }
        cfg.keyword = "IT6563".into();
        cfg.threads = 16;
        cfg.countdown_sec = 8;
        cfg.out_dir = "D:/out-test".into();
        // 资源控制三项：GUI 改完点保存 -> 必须原样回读（漏了受管键就会静默失效）
        cfg.throttle_ms = 150;
        cfg.max_files = 777;
        cfg.process_priority = "idle".into();
        cfg.name_filter = "MT71".into();
        let saved = core::logfilter::autoconfig::save_config(&tmp, &cfg).unwrap_or_default();
        let back = core::logfilter::autoconfig::load_config(&tmp);
        check("配置往返一致", back.keyword == "IT6563" && back.threads == 16 && back.out_dir == "D:/out-test", &saved);
        check("倒计时往返一致", back.countdown_sec == 8, &back.countdown_sec.to_string());
        check(
            "资源控制三项往返一致",
            back.throttle_ms == 150 && back.max_files == 777 && back.process_priority == "idle",
            &format!("throttle={} max_files={} prio={}", back.throttle_ms, back.max_files, back.process_priority),
        );
        check("文件名搜索框往返一致", back.name_filter == "MT71", &back.name_filter);
        // 回传目标（两个服务器并存）+ SHJ 的批次/操作员兜底：必须原样往返，且校验口径正确
        cfg.upload_target = "shj".into();
        cfg.upload_operator = "OP-1".into();
        cfg.upload_lot = "LOT-1".into();
        let _ = core::logfilter::autoconfig::save_config(&tmp, &cfg);
        let back_up = core::logfilter::autoconfig::load_config(&tmp);
        check(
            "回传目标往返一致(shj + 批次/操作员兜底)",
            back_up.upload_target == "shj" && back_up.upload_operator == "OP-1" && back_up.upload_lot == "LOT-1",
            &format!("{}/{}/{}", back_up.upload_target, back_up.upload_operator, back_up.upload_lot),
        );
        {
            // SHJ 目标：没 [shj] 账号也没凭证 → 正式回传要拦；给了账号就放行
            let mut q = back_up.clone();
            q.work_mode = "upload".into();
            q.root_dir = ".".into();
            q.dry_run = false;
            q.secret_key.clear();
            q.shj_secret_key.clear();
            q.shj_username.clear();
            q.shj_password.clear();
            let errs = q.validate();
            check("shj 回传缺账号被拦", errs.iter().any(|e| e.contains("SHJ 回传需要")), &errs.join("；"));
            q.shj_username = "u".into();
            q.shj_password = "p".into();
            let errs2 = q.validate();
            check("shj 回传有账号放行", errs2.is_empty(), &errs2.join("；"));
            // 两个回传目标都合法；手改错的 target 回落到 shj
            let mut up2 = back_up.clone();
            up2.upload_target = "intunehelper".into();
            let _ = core::logfilter::autoconfig::save_config(&tmp, &up2);
            let back_up2 = core::logfilter::autoconfig::load_config(&tmp);
            check("回传目标 intunehelper 往返一致", back_up2.upload_target == "intunehelper", &back_up2.upload_target);
            let legacy_up = std::env::temp_dir().join("findany-selftest-up-target.toml");
            std::fs::write(&legacy_up, "[upload]\ntarget = \"bogus\"\n[run]\nwork_mode = \"upload\"\n").unwrap();
            let lc = core::logfilter::autoconfig::load_config(&legacy_up);
            check("非法回传目标 → 未选（不静默回落 shj）", lc.upload_target.is_empty(), &lc.upload_target);
            let _ = std::fs::remove_file(&legacy_up);
            // 多选回传目标：逗号分隔 → 每个目标一份画像；合并结果任一失败即失败
            let mut multi = back_up.clone();
            multi.upload_target = "intunehelper,shj".into();
            let ps = core::auto_run::build_upload_profiles(&multi, ".");
            check(
                "多选回传目标建两份画像",
                ps.len() == 2
                    && ps.iter().any(|p| p.target_label == "视源客户服务器")
                    && ps.iter().any(|p| p.target_label == "SHJ服务器"),
                &format!("{:?}", ps.iter().map(|p| p.target_label.clone()).collect::<Vec<_>>()),
            );
            use core::logfilter::uploader::{merge_results, UploadResult, ST_FAIL, ST_OK};
            let ok_r = UploadResult {
                status: ST_OK.into(),
                resp_status: "accepted".into(),
                ..Default::default()
            };
            let bad_r = UploadResult {
                status: ST_FAIL.into(),
                error: "连接失败".into(),
                ..Default::default()
            };
            let merged = merge_results(&[("视源客户服务器".into(), ok_r.clone()), ("SHJ服务器".into(), bad_r)]);
            check(
                "多目标合并：任一失败即失败",
                merged.status == ST_FAIL && merged.error.contains("SHJ服务器"),
                &format!("status={} err={}", merged.status, merged.error),
            );
            let merged_ok = merge_results(&[("视源客户服务器".into(), ok_r.clone()), ("SHJ服务器".into(), ok_r)]);
            check("多目标合并：都成功即成功", merged_ok.status == ST_OK, &merged_ok.status);
            // 回传状态三色口径：accepted=已过站（绿）/ duplicate_accepted=已存在记录（黄）/ 失败=过站失败（红）
            use core::logfilter::uploader::state_label;
            check("回传状态：新写入=已过站", state_label("ok", "accepted") == "已过站", state_label("ok", "accepted"));
            check(
                "回传状态：重复上报=已存在记录",
                state_label("ok", "duplicate_accepted") == "已存在记录",
                state_label("ok", "duplicate_accepted"),
            );
            check("回传状态：失败=过站失败", state_label("fail", "") == "过站失败", state_label("fail", ""));
            check("回传状态：dry-run", state_label("dry_run", "") == "dry-run", state_label("dry_run", ""));
            // 规范 §4.3 的「已有过站记录」质量拦截（300）：不是故障，显示「已存在记录」（黄）
            {
                use core::logfilter::uploader::{is_duplicate_station_block, ST_EXISTS};
                let dup_msg = "过站质量拦截：【过站拦截】SN SN-1 在工站 FFT 已有过站记录（2026-12-14 16:39:29，记录 65da6958）；重复过站已拦截 —— 如需重测请在「测试查询」删除原记录后再上报";
                let other_msg = "过站质量拦截：【过站拦截】工站 IFT 缺少核心测试项：MCU模块校验（共缺 1 项，本次上报 0 项）";
                check("重复过站拦截识别为已存在记录", is_duplicate_station_block(dup_msg), dup_msg);
                check("缺核心项拦截仍是过站失败", !is_duplicate_station_block(other_msg), other_msg);
                check(
                    "回传状态：重复过站拦截=已存在记录",
                    state_label(ST_EXISTS, "fail") == "已存在记录",
                    state_label(ST_EXISTS, "fail"),
                );
            }
            // 数据回传要把原始 .log 一起传：SHJ 画像参数里必须带 --log-dir（engine 逐台填目录）
            let mut shj_cfg = back_up.clone();
            shj_cfg.upload_target = "shj".into();
            // 2026-12-19 自识别类型：默认类型=["auto"]，工站/工站码留空（OA3 判型由 CLI 固定 OA3；其它自动取 task_tag/文件名前缀）
            {
                let dflt = core::config::SearchConfig::default();
                check(
                    "默认回传类型 auto 且工站自动（留空）",
                    dflt.types.iter().any(|t| t == "auto")
                        && dflt.upload_station_name.is_empty()
                        && dflt.upload_station_code.is_empty(),
                    &format!("types={:?} station='{}' code='{}'", dflt.types, dflt.upload_station_name, dflt.upload_station_code),
                );
            }
            shj_cfg.upload_station_name.clear();
            shj_cfg.upload_station_code.clear();
            let sp = core::auto_run::build_upload_profiles(&shj_cfg, ".");
            check(
                "SHJ 画像带 --log-dir（上传原始日志）",
                sp.len() == 1 && sp[0].args.contains("--log-dir ~log_dir~"),
                &sp.first().map(|p| p.args.clone()).unwrap_or_default(),
            );
            // 规范 v1.1：工站不再钉死 OA3（要命中平台「工站 → MES 连接映射」），取日志 task_tag
            check(
                "SHJ 画像不钉死工站（取日志 task_tag）",
                sp.len() == 1 && sp[0].station_override.is_none(),
                &format!("{:?}", sp.first().and_then(|p| p.station_override.clone())),
            );
            // 配置了工站名 / 工站码：画像带上 override 与 station_code，payload 里能落到 station / station_code
            let mut st_cfg = shj_cfg.clone();
            st_cfg.upload_station_name = "OA3".into();
            st_cfg.upload_station_code = "ZS222".into();
            let stp = core::auto_run::build_upload_profiles(&st_cfg, ".");
            let mut st_fields = serde_json::Map::new();
            st_fields.insert("sn".into(), serde_json::Value::String("SN-1".into()));
            st_fields.insert("task_tag".into(), serde_json::Value::String("FFT".into()));
            let mut st_payload = core::logfilter::uploader::build_payload(&st_fields, &stp[0].field_map);
            core::logfilter::uploader::apply_payload_overrides(&mut st_payload, &stp[0]);
            check(
                "SHJ 工站名配置生效（覆盖日志 task_tag）",
                stp.len() == 1
                    && stp[0].station_override.as_deref() == Some("OA3")
                    && st_payload.get("station").and_then(|v| v.as_str()) == Some("OA3"),
                &format!("override={:?} station={:?}", stp.first().and_then(|p| p.station_override.clone()), st_payload.get("station")),
            );
            check(
                "SHJ 工站码配置生效（details.legacy.station_code）",
                stp.len() == 1
                    && stp[0].station_code == "ZS222"
                    && st_payload.get("station_code").and_then(|v| v.as_str()) == Some("ZS222"),
                &format!("station_code={:?} payload={:?}", stp.first().map(|p| p.station_code.clone()), st_payload.get("station_code")),
            );
            // 工站名/工站码留空：不覆盖、不上报
            let mut st_empty = shj_cfg.clone();
            st_empty.upload_station_name.clear();
            st_empty.upload_station_code.clear();
            let ep = core::auto_run::build_upload_profiles(&st_empty, ".");
            let mut e_payload = core::logfilter::uploader::build_payload(&st_fields, &ep[0].field_map);
            core::logfilter::uploader::apply_payload_overrides(&mut e_payload, &ep[0]);
            check(
                "SHJ 工站留空=跟随日志且不上报工站码",
                ep.len() == 1
                    && ep[0].station_override.is_none()
                    && ep[0].station_code.is_empty()
                    && e_payload.get("station").and_then(|v| v.as_str()) == Some("FFT")
                    && e_payload.get("station_code").is_none(),
                &format!("station={:?} code={:?}", e_payload.get("station"), e_payload.get("station_code")),
            );
            // 「登录一次」只替换 SHJ 画像的凭证，不能把视源客户服务器的 SecretKey 覆盖掉
            let mut both = back_up.clone();
            both.upload_target = "intunehelper,shj".into();
            both.intune_secret_key = "intune-secret".into();
            let mut both_rcfg = core::auto_run::filter_cfg_from_cfg(&both, ".");
            core::auto_run::apply_shj_token(&mut both_rcfg, "shj_token_x");
            check(
                "登录一次只替换 SHJ 目标凭证",
                both_rcfg
                    .profiles
                    .iter()
                    .any(|p| p.target_key == "shj" && p.secret_key == "shj_token_x")
                    && both_rcfg
                        .profiles
                        .iter()
                        .any(|p| p.target_key == "intunehelper" && p.secret_key == "intune-secret"),
                &format!(
                    "{:?}",
                    both_rcfg
                        .profiles
                        .iter()
                        .map(|p| (p.target_label.clone(), p.secret_key.clone()))
                        .collect::<Vec<_>>()
                ),
            );
            // 幂等命中的判定：服务端记录时间早于本次运行 → 已存在记录（不是新增）
            check(
                "旧记录判定（幂等命中）",
                core::logfilter::engine::upload_ts_is_old("2020-01-01T00:00:00+00:00")
                    && !core::logfilter::engine::upload_ts_is_old(&chrono::Utc::now().to_rfc3339()),
                "旧时间应判旧、当前时间应判新",
            );
            // 2026-12-19 回传目标可独立选择 × 视源仅接收 OA3 × 两目标配置隔离
            {
                // 未选目标：列表空、校验拦，不静默回落 SHJ；保存回读仍为空
                let mut none = shj_cfg.clone();
                none.work_mode = "upload".into();
                none.root_dir = ".".into();
                none.upload_target = String::new();
                none.dry_run = true;
                check("未选回传目标 → 目标列表为空（不回落 shj）", none.upload_target_list().is_empty(), &none.upload_target);
                let errs = none.validate();
                check("未选回传目标 → 校验拦住", errs.iter().any(|e| e.contains("回传目标至少选一个")), &errs.join("；"));
                let _ = core::logfilter::autoconfig::save_config(&tmp, &none);
                let back_none = core::logfilter::autoconfig::load_config(&tmp);
                check(
                    "未选回传目标保存回读仍为空（不回落 shj）",
                    back_none.upload_target.is_empty() && back_none.upload_target_list().is_empty(),
                    &back_none.upload_target,
                );
                // 旧配置迁移：仅 SHJ → shj_secret_key；含视源 → intune_secret_key；旧字段清空
                let cas = std::env::temp_dir().join("findany-selftest-secret-migrate.toml");
                for (target, shj_expect, intune_expect) in [
                    ("shj", "legacy-secret", ""),
                    ("intunehelper", "", "legacy-secret"),
                    ("intunehelper,shj", "", "legacy-secret"),
                ] {
                    std::fs::write(
                        &cas,
                        format!("[upload]\ntarget = \"{target}\"\nsecret_key = \"legacy-secret\"\n[run]\nwork_mode = \"upload\"\n"),
                    )
                    .unwrap();
                    let c = core::logfilter::autoconfig::load_config(&cas);
                    check(
                        &format!("旧 secret_key 迁移({target})"),
                        c.shj_secret_key == shj_expect && c.intune_secret_key == intune_expect && c.secret_key.is_empty(),
                        &format!("shj={:?} intune={:?} legacy={:?}", c.shj_secret_key, c.intune_secret_key, c.secret_key),
                    );
                }
                let _ = std::fs::remove_file(&cas);
                // 两目标配置隔离：视源 CLI/args/SecretKey 只属于视源；SHJ 永远内置 CLI + 自己凭证
                let mut iso = shj_cfg.clone();
                iso.upload_target = "intunehelper,shj".into();
                iso.cli_path = "X:/intune/intunehelper_cli.exe".into();
                iso.args = "upload --custom ~payload~".into();
                iso.intune_secret_key = "intune-secret".into();
                iso.shj_secret_key = "shj-override".into();
                iso.upload_lot = "LOT-SHJ".into();
                iso.upload_operator = "OP-SHJ".into();
                iso.upload_station_name = "OA3".into();
                iso.upload_station_code = "SHJ001".into();
                let ps2 = core::auto_run::build_upload_profiles(&iso, ".");
                let pi = ps2.iter().find(|p| p.target_key == "intunehelper");
                let psh = ps2.iter().find(|p| p.target_key == "shj");
                check(
                    "两目标配置隔离（视源用自己 CLI/args/SecretKey）",
                    pi.map(|p| p.cli_path.ends_with("intunehelper_cli.exe") && p.args == iso.args && p.secret_key == "intune-secret").unwrap_or(false),
                    &format!("{:?}", pi.map(|p| (p.cli_path.clone(), p.secret_key.clone(), p.args.clone()))),
                );
                check(
                    "两目标配置隔离（SHJ 永远 shj-oa3-upload.exe + shj_secret_key，不受 cfg.cli_path/视源 SecretKey 影响）",
                    psh.map(|p| p.cli_path.ends_with("shj-oa3-upload.exe") && p.secret_key == "shj-override" && p.target_label == "SHJ服务器" && p.extra_vars.iter().any(|(k, v)| k == "base_url" && !v.is_empty()))
                        .unwrap_or(false),
                    &format!("{:?}", psh.map(|p| (p.cli_path.clone(), p.secret_key.clone()))),
                );
                // SHJ 凭证覆盖留空 → 回退 [shj] 账号口令，不读视源 SecretKey
                let mut iso2 = iso.clone();
                iso2.shj_secret_key.clear();
                iso2.shj_username = "u".into();
                iso2.shj_password = "p".into();
                let ps3 = core::auto_run::build_upload_profiles(&iso2, ".");
                check(
                    "SHJ 凭证覆盖留空回退账号口令（不读视源 SecretKey）",
                    ps3.iter().any(|p| p.target_key == "shj" && p.secret_key == "u:p"),
                    &format!("{:?}", ps3.iter().map(|p| (p.target_key.clone(), p.secret_key.clone())).collect::<Vec<_>>()),
                );
                // 配置里不存 SHJ 账号口令/凭证：画像 secret_key 留空（不传 ":"），让 CLI 回退它自己的环境变量凭证
                let mut iso3 = iso.clone();
                iso3.shj_secret_key.clear();
                iso3.shj_username.clear();
                iso3.shj_password.clear();
                let ps4 = core::auto_run::build_upload_profiles(&iso3, ".");
                check(
                    "配置无 SHJ 凭证时画像 secret_key 留空（由 CLI 环境变量优先提供）",
                    ps4.iter().any(|p| p.target_key == "shj" && p.secret_key.is_empty()),
                    &format!("{:?}", ps4.iter().map(|p| (p.target_key.clone(), p.secret_key.clone())).collect::<Vec<_>>()),
                );
                // 校验：仅视源正式回传必须有视源 SecretKey（无需 SHJ 账号）；SHJ 回传类型合法性
                let mut vi = shj_cfg.clone();
                vi.work_mode = "upload".into();
                vi.root_dir = ".".into();
                vi.upload_target = "intunehelper".into();
                vi.dry_run = false;
                vi.intune_secret_key.clear();
                let ei = vi.validate();
                check(
                    "仅视源正式回传缺 SecretKey 被拦（文案指明视源）",
                    ei.iter().any(|e| e.contains("视源客户服务器的 SecretKey")),
                    &ei.join("；"),
                );
                vi.intune_secret_key = "x".into();
                let ei2 = vi.validate();
                check("仅视源正式回传有 SecretKey 放行（无需 SHJ 账号）", ei2.is_empty(), &ei2.join("；"));
                // SHJ 回传类型只保留一个：自动识别（全部类型）；旧配置里手选的单一判型加载时归一为 ["auto"]
                let tv = std::env::temp_dir().join("findany-selftest-types-auto.toml");
                std::fs::write(&tv, "[upload]\ntypes = [\"e-autotest\"]\n[run]\nwork_mode = \"upload\"\n").unwrap();
                let tc = core::logfilter::autoconfig::load_config(&tv);
                check(
                    "SHJ 回传类型固定 auto（旧单一判型配置加载归一为 [\"auto\"]）",
                    tc.types == vec!["auto".to_string()] && tc.validate().iter().all(|e| !e.contains("类型")),
                    &format!("types={:?}", tc.types),
                );
                let _ = std::fs::remove_file(&tv);
                // 仅视源且全是非 OA3：没有可回传数据 → 判异常且原因明确（不适用台数不导致异常）
                {
                    let mut ex = core::logfilter::engine::FilterSummary::default();
                    ex.extracted = 1;
                    ex.upload_excluded = 1;
                    ex.upload_note = "当前目标与回传类型没有可回传的数据（不适用 1 台：不适用：视源客户服务器只接收 etest(OA3)）".into();
                    let a = core::logfilter::engine::upload_anomaly(&ex, true, false);
                    check(
                        "仅视源全是非 OA3 → 判 FAIL 且原因明确（没有可回传的 OA3）",
                        a.as_deref().map(|m| m.contains("不适用：视源客户服务器只接收 etest(OA3)")).unwrap_or(false),
                        &format!("{a:?}"),
                    );
                    let mut ok_ex = ex.clone();
                    ok_ex.upload_ok = 1;
                    ok_ex.upload_targets = 1;
                    check(
                        "不适用台数不计失败（有可回传行成功即正常）",
                        core::logfilter::engine::upload_anomaly(&ok_ex, true, false).is_none(),
                        &format!("{:?}", core::logfilter::engine::upload_anomaly(&ok_ex, true, false)),
                    );
                }
            }
        }
        // 工作模式（界面）：写进配置 -> 下次启动直接进这个模式。
        // retry 曾经漏在允许列表外（保存配置会报「工作模式不合法」），这里连校验一起锁住。
        cfg.work_mode = "retry".into();
        cfg.root_dir = ".".into();
        // 重传也真回传：SHJ 目标需要账号口令（或 shj_secret_key）
        cfg.shj_username = "u".into();
        cfg.shj_password = "p".into();
        let _ = core::logfilter::autoconfig::save_config(&tmp, &cfg);
        let back_retry = core::logfilter::autoconfig::load_config(&tmp);
        check("工作模式往返一致(retry)", back_retry.work_mode == "retry", &back_retry.work_mode);
        check("retry 模式通过校验", back_retry.validate().is_empty(), &back_retry.validate().join("；"));
        // 五个模式的模版：左侧栏数据（含扫描目标目录）**按模式独立**，改一个不动另一个
        {
            let mut scan = cfg.clone();
            scan.work_mode = "scan".into();
            scan.root_dir = "D:/scan-root".into();
            scan.keyword = "SCAN-KW".into();
            let mut parse = cfg.clone();
            parse.work_mode = "parse".into();
            parse.root_dir = "D:/parse-root".into();
            parse.keyword = "PARSE-KW".into();
            parse.enabled = false;
            let mut up = cfg.clone();
            up.work_mode = "upload".into();
            up.root_dir = "D:/upload-root".into();
            up.keyword = "UPLOAD-KW".into();
            up.enabled = true;
            let mut ret = cfg.clone();
            ret.work_mode = "retry".into();
            ret.root_dir = "D:/retry-root".into();
            ret.keyword = "RETRY-KW".into();
            let mut snq = cfg.clone();
            snq.work_mode = "snquery".into();
            snq.root_dir = "D:/snquery-root".into();
            snq.keyword = "SNQUERY-KW".into();
            let modes = [scan, parse.clone(), up, ret, snq];
            let _ = core::logfilter::autoconfig::save_config_all(&tmp, &parse, &modes);
            let back_modes = core::logfilter::autoconfig::load_mode_configs(&tmp);
            check(
                "五模式目录各自独立",
                back_modes[0].root_dir == "D:/scan-root"
                    && back_modes[1].root_dir == "D:/parse-root"
                    && back_modes[2].root_dir == "D:/upload-root"
                    && back_modes[3].root_dir == "D:/retry-root"
                    && back_modes[4].root_dir == "D:/snquery-root",
                &format!(
                    "{}/{}/{}/{}/{}",
                    back_modes[0].root_dir, back_modes[1].root_dir, back_modes[2].root_dir,
                    back_modes[3].root_dir, back_modes[4].root_dir
                ),
            );
            check(
                "五模式搜索条件各自独立",
                back_modes[0].keyword == "SCAN-KW"
                    && back_modes[1].keyword == "PARSE-KW"
                    && back_modes[2].keyword == "UPLOAD-KW"
                    && back_modes[3].keyword == "RETRY-KW"
                    && back_modes[4].keyword == "SNQUERY-KW",
                &format!(
                    "{}/{}/{}/{}/{}",
                    back_modes[0].keyword, back_modes[1].keyword, back_modes[2].keyword,
                    back_modes[3].keyword, back_modes[4].keyword
                ),
            );
            check(
                "解析档永不回传 / 回传档必然回传",
                !back_modes[1].enabled && back_modes[2].enabled,
                &format!("parse.enabled={} upload.enabled={}", back_modes[1].enabled, back_modes[2].enabled),
            );
            let top = core::logfilter::autoconfig::load_config(&tmp);
            check(
                "顶层段 = 当前模式镜像",
                top.root_dir == "D:/parse-root" && top.work_mode == "parse",
                &format!("{} / {}", top.root_dir, top.work_mode),
            );
            // 老档迁移：work_mode = "filter" 要按当时是否开了回传拆成 upload / parse
            let legacy_on = std::env::temp_dir().join("findany-selftest-legacy-on.toml");
            let legacy_off = std::env::temp_dir().join("findany-selftest-legacy-off.toml");
            std::fs::write(&legacy_on, "[filter]\nroot_dir = '.'\n[upload]\nenabled = true\n[run]\nwork_mode = \"filter\"\n").unwrap();
            std::fs::write(&legacy_off, "[filter]\nroot_dir = '.'\n[upload]\nenabled = false\n[run]\nwork_mode = \"filter\"\n").unwrap();
            let on = core::logfilter::autoconfig::load_config(&legacy_on);
            let off = core::logfilter::autoconfig::load_config(&legacy_off);
            check("老档 filter(开回传) → upload", on.work_mode == "upload", &on.work_mode);
            check("老档 filter(没开回传) → parse", off.work_mode == "parse", &off.work_mode);
            let _ = std::fs::remove_file(&legacy_on);
            let _ = std::fs::remove_file(&legacy_off);
        }
        let text = std::fs::read_to_string(&tmp).unwrap_or_default();
        check("保留模板注释", text.contains("# 改 true：启动即自动"), "");
        check("保留 auto_start 键", text.contains("auto_start = false"), "");

        // 老档（只写两个键）加载：缺的键按默认补在**内存**里，文件一字不动
        // （用户要求：只有 toml 不存在时才新建，运行过程中不要重建它）
        let mini = std::env::temp_dir().join("findany-selftest-mini.toml");
        let _ = std::fs::remove_file(&mini);
        std::fs::write(&mini, "# minimal\n\n[filter]\nroot_dir = '.'\n").unwrap();
        let before = std::fs::read_to_string(&mini).unwrap_or_default();
        let healed = core::logfilter::autoconfig::load_config(&mini);
        let after = std::fs::read_to_string(&mini).unwrap_or_default();
        check("老档加载不回写文件（原文一字未动）", before == after, "文件被改写了");
        check("老档原值生效", healed.root_dir == ".", &healed.root_dir);
        // 老档没有 [modes.*] 段：五个模式先都回落到顶层那份（之后各自独立演化）
        let old_modes = core::logfilter::autoconfig::load_mode_configs(&mini);
        check(
            "老档五模式回落到顶层",
            old_modes.iter().all(|c| c.root_dir == ".") && old_modes[0].work_mode == "scan" && old_modes[3].work_mode == "retry",
            &format!("{}/{}/{}", old_modes[0].root_dir, old_modes[1].root_dir, old_modes[2].root_dir),
        );
        check(
            "缺失键按默认补齐(threads)",
            healed.threads == core::config::SearchConfig::default().threads,
            &healed.threads.to_string(),
        );
        // [shj] 在线查询配置：8 个受管键必须原样往返（漏一个就是「界面填了、保存后不生效」）
        {
            let mut q = cfg.clone();
            q.work_mode = "snquery".into();
            q.shj_base_url = "http://10.0.0.9:18081".into();
            q.shj_username = "thirdparty_ro".into();
            q.shj_password = "p@ss".into();
            q.shj_auth_mode = "mes".into();
            q.shj_sn_list = "SN-A\nSN-B".into();
            q.shj_platform = "e-autotest".into();
            q.shj_station = "IFT".into();
            q.shj_data_type = "full_logs".into();
            q.shj_auto_export = false;
            q.shj_limit = 80;
            q.shj_timeout_sec = 7.0;
            q.shj_offline_ok = true;
            let _ = core::logfilter::autoconfig::save_config(&tmp, &q);
            let back = core::logfilter::autoconfig::load_config(&tmp);
            check(
                "[shj] 配置往返一致",
                back.shj_base_url == "http://10.0.0.9:18081"
                    && back.shj_username == "thirdparty_ro"
                    && back.shj_password == "p@ss"
                    && back.shj_auth_mode == "mes"
                    && back.shj_sn_list == "SN-A\nSN-B"
                    && back.shj_platform == "e-autotest"
                    && back.shj_station == "IFT"
                    && back.shj_data_type == "full_logs"
                    && !back.shj_auto_export
                    && back.shj_limit == 80
                    && (back.shj_timeout_sec - 7.0).abs() < 1e-6
                    && back.shj_offline_ok,
                &format!(
                    "{} {} {} {}/{} 多行={} {}",
                    back.shj_base_url,
                    back.shj_username,
                    back.shj_auth_mode,
                    back.shj_limit,
                    back.shj_timeout_sec,
                    back.shj_sn_list.contains('\n'),
                    back.shj_offline_ok
                ),
            );
            check("snquery 模式通过校验", back.validate().is_empty(), &back.validate().join("；"));
            // 在线检索不扫目录：root_dir 留空也必须能开始（曾因「扫描目录/文件不存在」把在线查询整个挡住）
            let mut no_root = back.clone();
            no_root.root_dir.clear();
            let errs_nr = no_root.validate();
            check("在线检索不需要扫描目录", errs_nr.is_empty(), &errs_nr.join("；"));
            // 空 SN 清单 / 空口令 / https 地址：必须在开跑前拦住（否则白等一轮才发现）
            let mut bad = q.clone();
            bad.shj_sn_list = "  \n ".into();
            check("空 SN 清单被拦", !bad.validate().is_empty(), "未拦住");
            let mut bad2 = q.clone();
            bad2.shj_password.clear();
            check("空口令被拦", !bad2.validate().is_empty(), "未拦住");
            let mut bad3 = q.clone();
            bad3.shj_base_url = "https://x".into();
            check("https 地址被接受", bad3.validate().is_empty(), &format!("{:?}", bad3.validate()));
            let mut bad3b = q.clone();
            bad3b.shj_base_url = "ftp://x".into();
            check("非 http(s) 地址被拦", !bad3b.validate().is_empty(), "未拦住");
            let olddom = core::logfilter::autoconfig::parse_config("[filter]\n[shj]\nbase_url = \"https://api.shj.com/shj\"\n");
            check(
                "旧 SHJ 域名自动迁移到 api.heg-shj.com（保留路径）",
                olddom.shj_base_url == "https://api.heg-shj.com/shj",
                &olddom.shj_base_url,
            );
            let newdom = core::config::SearchConfig::default();
            check(
                "默认 SHJ 地址为 https://api.heg-shj.com",
                newdom.shj_base_url == "https://api.heg-shj.com",
                &newdom.shj_base_url,
            );
            let mut bad4 = q.clone();
            bad4.shj_data_type = "xml".into();
            check("非法数据类型被拦", !bad4.validate().is_empty(), "未拦住");
            // 存完 [shj] 之后把配置恢复成筛选档，后面的检查照旧
            let _ = core::logfilter::autoconfig::save_config(&tmp, &cfg);
        }

        // SHJ 客户端：本地 mock 服务端跑一遍「登录 → 检索（SN/批次/工单）→ 记录数组 → 汇总结论」
        {
            let (base, _h) = spawn_mock_shj(24);
            let q = core::snquery::SnQueryCfg {
                base_url: base.clone(),
                username: "mock".into(),
                password: "mock".into(),
                auth_mode: "auto".into(),
                token: None,
                // 同一台出现两次：每台都算一次检索（不代表去重失败）
                keywords: vec!["SN-FOUND".into(), "SN-NONE".into(), "SN-ERR".into(), "SN-FOUND".into()],
                platform: String::new(),
                station: String::new(),
                data_type: core::snquery::DATA_TEST.into(),
                out_dir: std::env::temp_dir().join("findany-selftest-snquery").to_string_lossy().to_string(),
                limit: 50,
                timeout_sec: 5.0,
            };
            let mut c = core::snquery::SnClient::new(&q.base_url, std::time::Duration::from_secs(5)).unwrap();
            let li = c.login("mock", "mock", "auto");
            check(
                "SHJ 登录（mock）",
                li.as_ref().map(|i| !i.token.is_empty()).unwrap_or(false),
                &format!("{:?}", li.err()),
            );
            let found = c.combined("SN-FOUND", 50);
            check(
                "按 SN 查过站记录（mock）",
                found
                    .as_ref()
                    .map(|r| r.record_count() == 2 && r.records().len() == 2 && r.records()[0].station_name == "BFT")
                    .unwrap_or(false),
                &format!("{:?}", found.err()),
            );
            let batch = c.combined("HEG-YKCBU2606074801", 50);
            check(
                "按批次/工单查（mock，* 通配也走这里）",
                batch.as_ref().map(|r| r.record_count() == 2).unwrap_or(false),
                &format!("{:?}", batch.err()),
            );
            // 配置界面登录一次 → 带 token 直接查（不再调用登录接口）
            let c2 = core::snquery::SnClient::with_token(&q.base_url, "shj_mock_token", std::time::Duration::from_secs(5)).unwrap();
            let via_token = c2.combined("SN-FOUND", 50);
            check(
                "带登录态不重复登录（mock）",
                via_token.as_ref().map(|r| r.record_count() == 2).unwrap_or(false),
                &format!("{:?}", via_token.err()),
            );
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let mut rows = Vec::new();
            {
                // 「配置」登录后：run 直接用登录态（日志里应出现「登录态有效」）
                let logs = std::sync::Mutex::new(Vec::<String>::new());
                let mut q4 = q.clone();
                q4.keywords = vec!["SN-FOUND".into()];
                q4.token = Some("shj_mock_token".into());
                let out4 = core::snquery::run(
                    &q4,
                    &cancel,
                    &|_, m| logs.lock().unwrap().push(m.to_string()),
                    &|_, _, _, _| {},
                    &mut |_| {},
                );
                check(
                    "检索使用配置登录态（mock）",
                    out4.records == 2 && logs.lock().unwrap().iter().any(|m| m.contains("登录态有效")),
                    &format!("records={} logs={:?}", out4.records, logs.lock().unwrap()),
                );
            }
            let out = core::snquery::run(&q, &cancel, &|_, _| {}, &|_, _, _, _| {}, &mut |r| rows.push(r.clone()));
            check(
                "批量检索汇总正确（mock）",
                out.keywords == 4 && out.records == 4 && out.sns == 1 && out.missing == 1 && out.errors == 1 && rows.len() == 6,
                &format!(
                    "kw={} rec={} sns={} missing={} errors={} rows={}",
                    out.keywords, out.records, out.sns, out.missing, out.errors, rows.len()
                ),
            );
            check("有查询失败时默认判 FAIL", !core::snquery::verdict(&out, false).1, "");
            check("offline_ok 时查询失败不判 FAIL", core::snquery::verdict(&out, true).1, "");
            // 失败原因必须进结论（否则界面只剩「查询失败 1」，看不出是登录错还是接口错）
            check(
                "失败原因写进结论",
                out.error_note.contains("mock 查询失败") && core::snquery::verdict(&out, false).0.contains("mock 查询失败"),
                &format!("note={} verdict={}", out.error_note, core::snquery::verdict(&out, false).0),
            );
            // 测试平台过滤：mock 记录都是 e-autotest，按 hg-autotest 过滤后一条不剩
            let mut q2 = q.clone();
            q2.keywords = vec!["HEG-YKCBU2606074801".into()];
            q2.platform = "hg-autotest".into();
            let out2 = core::snquery::run(&q2, &cancel, &|_, _| {}, &|_, _, _, _| {}, &mut |_| {});
            check("测试平台过滤生效", out2.records == 0 && out2.missing == 1, &format!("rec={} missing={}", out2.records, out2.missing));
            // 工站过滤：只留 FFT
            let mut q2b = q2.clone();
            q2b.platform.clear();
            q2b.station = "FFT".into();
            let out2b = core::snquery::run(&q2b, &cancel, &|_, _| {}, &|_, _, _, _| {}, &mut |_| {});
            check("工站过滤生效", out2b.records == 1 && out2b.passed == 1, &format!("rec={}", out2b.records));
            // 数据类型 = 完整日志文件：逐条下载原始 .log 到 <批次>/logs/
            let dir = std::env::temp_dir().join("findany-selftest-snlog");
            let _ = std::fs::remove_dir_all(&dir);
            let mut q3 = q.clone();
            q3.keywords = vec!["SN-FOUND".into()];
            q3.data_type = core::snquery::DATA_LOG.into();
            q3.out_dir = dir.to_string_lossy().to_string();
            let out3 = core::snquery::run(&q3, &cancel, &|_, _| {}, &|_, _, _, _| {}, &mut |_| {});
            let logs_dir = std::path::Path::new(&out3.batch_dir).join("logs");
            let files = std::fs::read_dir(&logs_dir).map(|d| d.count()).unwrap_or(0);
            check(
                "完整日志文件下载（mock）",
                out3.logs_ok == 2 && files == 2,
                &format!("logs_ok={} files={} dir={}", out3.logs_ok, files, logs_dir.display()),
            );
        }

        // run.auto_start 决定「启动后自动运行」：老档缺这一键时必须落到默认值
        check(
            "auto_start 往返一致",
            healed.auto_start == core::config::SearchConfig::default().auto_start,
            &healed.auto_start.to_string(),
        );
        // 只有「文件不存在」才新建：ensure_config_file 对已存在的文件必须返回 false 且不改内容
        let existed_before = std::fs::read_to_string(&mini).unwrap_or_default();
        let created = core::logfilter::autoconfig::ensure_config_file(&mini);
        check(
            "已有 toml 不重建（只有不存在才新建）",
            !created && std::fs::read_to_string(&mini).unwrap_or_default() == existed_before,
            "已存在的文件被重建了",
        );
        let _ = std::fs::remove_file(&mini);
        check("无 config.json 逻辑", !std::path::Path::new(&dir).join("config.json").exists(), "");
        let _ = std::fs::remove_file(&tmp);
    }

    // 2) 筛选：判型 + 字段提取
    let cfg = core::logfilter::engine::FilterRunCfg {
        root_dir: dir.to_string(),
        extensions: vec!["log".into()],
        upload_enabled: false,
        ..Default::default()
    };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let (items, summary) = core::logfilter::engine::run_filter(&cfg, None, &cancel);
    check("扫描到样例日志", summary.total >= 6, &format!("total={}", summary.total));
    check("全部提取成功", summary.extracted == summary.total, &format!("extracted={}", summary.extracted));
    check("判型无未知", summary.unknown == 0, &format!("unknown={}", summary.unknown));

    let by = |name: &str| items.iter().find(|i| i.get("log_file").and_then(|v| v.as_str()) == Some(name)).cloned();
    let s = |it: &serde_json::Map<String, serde_json::Value>, k: &str| it.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    if let Some(it) = by("MT71I2GSF-2HG260807250XAG0015.log") {
        check("OA3 判型", s(&it, "detected_type") == "etest(OA3)", &s(&it, "detected_type"));
        check("SN", s(&it, "sn") == "MT71I2GSF-2HG260807250XAG0015", &s(&it, "sn"));
        check("ProductKeyID", s(&it, "product_key_id") == "4362262499781", &s(&it, "product_key_id"));
        check("Hash 长度 4000", s(&it, "hardware_hash_len") == "4000", &s(&it, "hardware_hash_len"));
        check(
            "Hash SHA-256",
            s(&it, "hardware_hash_sha256") == "cd65b4b91f06b9df2f008102ab235a948d0c4644037d7cb1c41a72f7133339ed",
            &s(&it, "hardware_hash_sha256"),
        );
        check("Baseboard", s(&it, "baseboard_product") == "XBoard V7", &s(&it, "baseboard_product"));
        check("OA3 块计数=2", s(&it, "oa3_block_count") == "2", &s(&it, "oa3_block_count"));
    } else {
        check("样例 0015 存在", false, "未找到");
    }
    if let Some(it) = by("MT71I2GSF-2HG260807250XAG0025.log") {
        check("e-autotest 判型", s(&it, "detected_type") == "e-autotest", &s(&it, "detected_type"));
        check("UUID 已提取", !s(&it, "uuid").is_empty(), "空");
    } else {
        check("样例 0025 存在", false, "未找到");
    }

    // 3) 通用扫描端到端：产物必须**区分命中与未命中**（列 + 摘要 + 落盘文件）
    {
        let out_root = std::env::temp_dir().join("findany-selftest-out");
        let _ = std::fs::create_dir_all(&out_root);
        let mut scfg = scan_pipe_cfg(dir, &out_root.to_string_lossy(), "HardwareHash", 4);
        scfg.keep_logs = true; // 验证「复制命中文件到 out」只复制命中
        let cancel0 = std::sync::atomic::AtomicBool::new(false);
        let (items, summary0) = core::logfilter::engine::run_filter(&scfg, None, &cancel0);
        check("扫描命中", summary0.hit >= 3, &format!("hit={}", summary0.hit));
        check("扫描无跳过", summary0.skipped == 0, &format!("skipped={}", summary0.skipped));

        let count_states = |path: &str| -> (usize, usize, usize) {
            let mut hit = 0usize;
            let mut miss = 0usize;
            let mut skip = 0usize;
            if let Ok(book) = umya_spreadsheet::reader::xlsx::read(std::path::Path::new(path)) {
                if let Some(ws) = book.get_sheet_by_name("明细") {
                    for r in 2..=ws.get_highest_row() {
                        match ws.get_value((5u32, r)).to_string().as_str() {
                            "命中" => hit += 1,
                            "未命中" => miss += 1,
                            "跳过" => skip += 1,
                            _ => {}
                        }
                    }
                }
            }
            (hit, miss, skip)
        };

        match core::logfilter::engine::export_products(&scfg, &items, &summary0, std::time::Instant::now()) {
            Ok((batch, excel, _audit, kept)) => {
                let size = std::fs::metadata(&excel).map(|m| m.len()).unwrap_or(0);
                check("Excel 产物落盘", size > 4096, &format!("{excel} size={size}"));
                check("批次目录按时间命名", std::path::Path::new(&batch).is_dir(), &batch);
                check(
                    "扫描明细命名 scan_result.xlsx",
                    std::path::Path::new(&excel).file_name().map(|n| n == "scan_result.xlsx").unwrap_or(false),
                    &excel,
                );
                // 明细第 5 列 = 包含状态：命中与未命中必须同时出现在产物里
                let (hit, miss, _skip) = count_states(&excel);
                check(
                    "扫描明细同时有命中/未命中行",
                    hit >= 3 && miss > 0,
                    &format!("命中行={hit} 未命中行={miss}"),
                );
                // 摘要 sheet 要有「命中文件/未命中文件」两项，且数字与汇总一致
                let summary_ok = umya_spreadsheet::reader::xlsx::read(std::path::Path::new(&excel))
                    .ok()
                    .and_then(|book| {
                        let ws = book.get_sheet_by_name("摘要")?;
                        let mut hit_ok = false;
                        let mut miss_ok = false;
                        for r in 2..=ws.get_highest_row() {
                            let k = ws.get_value((1u32, r)).to_string();
                            let v = ws.get_value((2u32, r)).to_string();
                            if k == "命中文件" && v == summary0.hit.to_string() {
                                hit_ok = true;
                            }
                            if k == "未命中文件" && v == summary0.miss.to_string() {
                                miss_ok = true;
                            }
                        }
                        Some(hit_ok && miss_ok)
                    })
                    .unwrap_or(false);
                check("扫描摘要写命中/未命中数", summary_ok, &format!("hit={} miss={}", summary0.hit, summary0.miss));
                // out 目录里只应出现命中文件（未命中文件即使 extract_ok=true 也不该被复制）
                check(
                    "只复制命中文件到 out",
                    kept == summary0.hit,
                    &format!("copied={kept} hit={}", summary0.hit),
                );

                // 「Excel 记录未命中」关闭：明细只剩命中行
                let mut ncfg = scfg.clone();
                ncfg.record_miss = false;
                match core::logfilter::engine::export_products(&ncfg, &items, &summary0, std::time::Instant::now()) {
                    Ok((b2, excel2, _a2, kept2)) => {
                        let (hit2, miss2, skip2) = count_states(&excel2);
                        check(
                            "关闭「记录未命中」后明细只剩命中",
                            hit2 >= 3 && miss2 == 0 && skip2 == 0,
                            &format!("命中行={hit2} 未命中行={miss2} 跳过行={skip2}"),
                        );
                        check(
                            "关闭「记录未命中」不影响命中文件落盘",
                            kept2 == summary0.hit,
                            &format!("copied={kept2} hit={}", summary0.hit),
                        );
                        // CSV 降级路径（超 1 万行走它）：列与 xlsx 一致，且同样区分命中/未命中
                        let csv_all = std::path::Path::new(&b2).join("scan_result_all.csv");
                        let csv_ok = core::logfilter::report::export_scan_csv(
                            &csv_all.to_string_lossy(),
                            &items,
                            true,
                        )
                        .is_ok();
                        let csv_text = std::fs::read_to_string(&csv_all).unwrap_or_default();
                        let csv_rows = csv_text.lines().filter(|l| !l.trim().is_empty()).count().saturating_sub(1);
                        check(
                            "扫描 CSV 同样有包含状态且命中/未命中都在",
                            csv_ok
                                && csv_text.contains("包含状态")
                                && csv_text.contains("命中")
                                && csv_text.contains("未命中"),
                            &format!("rows={csv_rows}"),
                        );
                        let csv_hit_only = std::path::Path::new(&b2).join("scan_result_hit_only.csv");
                        let _ = core::logfilter::report::export_scan_csv(
                            &csv_hit_only.to_string_lossy(),
                            &items,
                            false,
                        );
                        let hit_only_rows = std::fs::read_to_string(&csv_hit_only)
                            .map(|t| t.lines().filter(|l| !l.trim().is_empty()).count().saturating_sub(1))
                            .unwrap_or(0);
                        check(
                            "扫描 CSV 关闭记录未命中后行数=命中数",
                            hit_only_rows == summary0.hit,
                            &format!("rows={hit_only_rows} hit={}", summary0.hit),
                        );
                    }
                    Err(e) => check("关闭「记录未命中」后明细只剩命中", false, &e.to_string()),
                }

                // 结论口径：命中/未命中必须出现；零命中 = FAIL
                let (ctext, cok) = core::logfilter::engine::scan_verdict(&summary0);
                check(
                    "扫描结论含命中与未命中",
                    cok && ctext.contains("命中") && ctext.contains("未命中"),
                    &ctext,
                );
                let mut zero = summary0.clone();
                zero.hit = 0;
                zero.miss = zero.extracted;
                let (ztext, zok) = core::logfilter::engine::scan_verdict(&zero);
                check("扫描零命中判 FAIL", !zok && ztext.contains("零命中"), &ztext);

                // 分批扫描：命中/未命中必须**跨批累加**（旧实现只累加提取数，汇总永远「命中 0」）
                let bdir = std::env::temp_dir().join("findany-scan-batch");
                let _ = std::fs::remove_dir_all(&bdir);
                for (name, body) in [
                    ("a", "HardwareHash hit\n"),
                    ("b", "HardwareHash hit\n"),
                    ("c", "no keyword here\n"),
                ] {
                    let _ = std::fs::create_dir_all(bdir.join(name));
                    let _ = std::fs::write(bdir.join(name).join("x.log"), body);
                }
                let mut bcfg = scan_pipe_cfg(
                    &bdir.to_string_lossy(),
                    &std::env::temp_dir().join("findany-scan-batch-out").to_string_lossy(),
                    "HardwareHash",
                    2,
                );
                bcfg.batch_dirs = true;
                let bh = core::logfilter::engine::FilterHandle::default();
                let (_bitems, bs) = core::logfilter::engine::run_filter_shared(&bcfg, None, &bh.cancel, &bh);
                let (btxt, bok) = core::logfilter::engine::scan_verdict(&bs);
                check(
                    "分批扫描：命中/未命中跨批累加",
                    bs.batches_total == 3 && bs.hit == 2 && bs.miss == 1,
                    &format!("batches={} hit={} miss={}", bs.batches_total, bs.hit, bs.miss),
                );
                check(
                    "分批扫描结论含批次与命中数",
                    bok && btxt.contains("分批 3 批") && btxt.contains("命中 2/3"),
                    &btxt,
                );
                let _ = std::fs::remove_dir_all(&bdir);
            }
            Err(e) => check("Excel 产物落盘", false, &e.to_string()),
        }
    }

    // 4) 实时渲染：扫描/筛选必须**边跑边分批**回传（不是跑完一次性给结果）
    {
        // 造 240 个小文件：批阈值 24 条/250ms，必然分成多批 -> 能验证「先来批、后收尾」
        // 注意：输入目录必须**不在**输出根之内（否则按设计会被排除——输出目录自排除是特性）
        let bulk = std::env::temp_dir().join("findany-selftest-live");
        let _ = std::fs::remove_dir_all(&bulk);
        let files_dir = std::env::temp_dir().join("findany-selftest-files");
        let _ = std::fs::remove_dir_all(&files_dir);
        let _ = std::fs::create_dir_all(&files_dir);
        let _ = std::fs::create_dir_all(&bulk);
        for i in 0..240 {
            let p = files_dir.join(format!("f{i:03}.log"));
            let _ = std::fs::write(&p, format!("line A {i}\nHardwareHash item {i}\nline C\n"));
        }
        // （lcfg 已由下文的 scan_pipe_cfg 取代：与界面同一条管道）
        let created = std::fs::read_dir(&files_dir).map(|r| r.filter_map(|e| e.ok()).count()).unwrap_or(0);
        let walked = core::scanner::walk_files(&files_dir, &["log".to_string()], true).len();
        check("临时批量文件已建", created == 240, &format!("created={created}"));
        check("遍历命中 240 个文件", walked == 240, &format!("walked={walked}"));

        // 单文件模式回归：root_dir 指向单个文件时必须正好出 1 行。
        // 踩过的坑：单文件也被拼了「相对 root 的尾巴」，canonical 出来是 \? 前缀路径，
        // join("") 在末尾留分隔符 -> metadata 失败 -> 一行都没有（界面表现：通用扫描没有结果）。
        let one = core::scanner::walk_files(&files_dir, &["log".to_string()], true)
            .into_iter()
            .next()
            .unwrap_or_default();
        let oc = scan_pipe_cfg(&one.to_string_lossy(), &bulk.to_string_lossy(), "HardwareHash", 1);
        let otx = std::sync::mpsc::sync_channel(32);
        let ohandle = core::logfilter::engine::spawn_filter(oc, otx.0);
        let mut orows = 0usize;
        loop {
            match otx.1.recv() {
                Ok(core::logfilter::engine::FilterEvent::Batch(b)) => orows += b.items.len(),
                Ok(core::logfilter::engine::FilterEvent::Done(..)) => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        check("单文件扫描出 1 行", orows == 1, &format!("rows={orows}"));
        // 资源控制：max_files 真的截断（服务器上防目录跑飞）
        {
            let mut ccfg = scan_pipe_cfg(&files_dir.to_string_lossy(), &bulk.to_string_lossy(), "HardwareHash", 1);
            ccfg.max_files = 5;
            let cancel1 = std::sync::atomic::AtomicBool::new(false);
            let (_items, out) = core::logfilter::engine::run_filter(&ccfg, None, &cancel1);
            check("max_files 截断生效(240->5)", out.total == 5, &format!("total={}", out.total));
        }
        {
            use std::sync::atomic::Ordering;
            let t = ohandle.total.load(Ordering::Relaxed);
            check("单文件统计总数=1", t == 1, &format!("total={t}"));
        }

        // 文件类型过滤回归：勾了 log 就只扫 log（大小写都算），只要 txt 就不带 log，空列表=全部
        let mix = std::env::temp_dir().join("findany-ext-mix");
        let _ = std::fs::remove_dir_all(&mix);
        let _ = std::fs::create_dir_all(&mix);
        for n in ["a.log", "b.LOG", "c.txt"] {
            let _ = std::fs::write(mix.join(n), b"x");
        }
        let only_log = core::scanner::walk_files(&mix, &["log".to_string()], false).len();
        check("类型过滤：只留 log 命中 2（.log/.LOG 都算）", only_log == 2, &format!("n={only_log}"));
        let only_txt = core::scanner::walk_files(&mix, &["txt".to_string()], false).len();
        check("类型过滤：只要 txt 时不带 log", only_txt == 1, &format!("n={only_txt}"));
        let all_ext = core::scanner::walk_files(&mix, &[], false).len();
        check("类型过滤：空列表=全部", all_ext == 3, &format!("n={all_ext}"));
        let multi = core::scanner::walk_files(&mix, &["log".to_string(), "txt".to_string()], false).len();
        check("类型过滤：log+txt 多选 = 3", multi == 3, &format!("n={multi}"));

        // 文件名搜索框：子串、不分大小写；留空=不过滤；与扩展名过滤是「与」
        for n in ["MT71.log", "backup_Mt71_A.log", "other.log"] {
            let _ = std::fs::write(mix.join(n), b"x");
        }
        let by_name = core::scanner::walk_files_filtered(&mix, &["log".to_string()], false, "mt71").len();
        check("文件名过滤：不分大小写命中 2", by_name == 2, &format!("n={by_name}"));
        let by_name_ext = core::scanner::walk_files_filtered(&mix, &["txt".to_string()], false, "mt71").len();
        check("文件名过滤与类型过滤是「与」", by_name_ext == 0, &format!("n={by_name_ext}"));
        let no_name = core::scanner::walk_files_filtered(&mix, &["log".to_string()], false, "").len();
        check("文件名过滤留空=不过滤", no_name == 5, &format!("n={no_name}"));

        // 分批模式（batch_dirs）：3 个子目录 -> 3 批；R 结论要带批次汇总
        {
            let bdir = std::env::temp_dir().join("findany-batch-selftest");
            let _ = std::fs::remove_dir_all(&bdir);
            for n in ["a", "b", "c"] {
                let _ = std::fs::create_dir_all(bdir.join(n));
                let _ = std::fs::write(bdir.join(n).join("x.log"), b"HardwareHash\n");
            }
            let mut bcfg = core::logfilter::engine::FilterRunCfg::default();
            bcfg.root_dir = bdir.to_string_lossy().to_string();
            bcfg.out_dir = bdir.join("out").to_string_lossy().to_string();
            bcfg.extensions = vec!["log".into()];
            bcfg.upload_enabled = false;
            bcfg.recursive = true;
            bcfg.batch_dirs = true;
            bcfg.ui_refresh_ms = 0;
            let bh = core::logfilter::engine::FilterHandle::default();
            let (bitems, bs) = core::logfilter::engine::run_filter_shared(&bcfg, None, &bh.cancel, &bh);
            check(
                "分批模式：3 个子目录 = 3 批全 PASS",
                bs.batches_total == 3 && bs.batches_pass == 3,
                &format!("total={} pass={}", bs.batches_total, bs.batches_pass),
            );
            // 界面只拿**最后一批**的行（内存有界正是分批的意义）；全量在各自的批次产物里
            check(
                "分批模式：提取 3 条、界面只留最后一批",
                bs.extracted == 3 && bitems.len() == 1,
                &format!("extracted={} items={}", bs.extracted, bitems.len()),
            );
            let (bcontent, bok) = core::logfilter::engine::filter_verdict(&bs, false, true);
            check("分批模式：R 结论含批次汇总", bok && bcontent.contains("分批 3 批"), &bcontent);
            let _ = std::fs::remove_dir_all(&bdir);
        }

        let (tx, rx) = std::sync::mpsc::sync_channel(32);
        let lrcfg = scan_pipe_cfg(&files_dir.to_string_lossy(), &bulk.to_string_lossy(), "HardwareHash", 4);
        let handle = core::logfilter::engine::spawn_filter(lrcfg, tx);
        let mut batches = 0usize;
        let mut scanned_rows = 0usize;
        let mut first_batch_rows = 0usize;
        let mut done_hit = 0usize;
        let mut done_total = 0usize;
        // 一路收到 Done：既能证明「批先到、结果后到」，也能核对分批累计等于全量
        loop {
            match rx.recv() {
                Ok(core::logfilter::engine::FilterEvent::Batch(b)) => {
                    batches += 1;
                    scanned_rows += b.items.len();
                    if batches == 1 {
                        first_batch_rows = b.items.len();
                    }
                }
                Ok(core::logfilter::engine::FilterEvent::Done(o, _)) => {
                    done_total = o.summary.total;
                    done_hit = o.summary.hit;
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        use std::sync::atomic::Ordering;
        let scanned_total = handle.total.load(Ordering::Relaxed);
        // 首批发的是**部分**结果：总量（240）明显大于首批行数。
        // 注意口径：统一管道是**流式遍历**（walk_files_each），首批 64 个文件到达时
        // 遍历还没走完，所以不能用「首批时刻的 total」判断 —— 用最终总量比更准。
        let partial_first = scanned_total > first_batch_rows;
        check(
            "扫描分批回传（首批发的是部分结果）",
            batches >= 2 && partial_first,
            &format!("batches={batches} first={first_batch_rows} walked={scanned_total} done_total={done_total} hit={done_hit}"),
        );
        check("分批累计 = 全量结果", scanned_rows == scanned_total && scanned_total == 240, &format!("{scanned_rows} vs {scanned_total}"));

        // 筛选侧同款：同一批文件走 logfilter，批事件应逐批到达
        let rcfg = core::logfilter::engine::FilterRunCfg {
            root_dir: files_dir.to_string_lossy().to_string(),
            out_dir: bulk.to_string_lossy().to_string(),
            extensions: vec!["log".into()],
            upload_enabled: false,
            keep_logs: false,
            ..Default::default()
        };
        let (tx2, rx2) = std::sync::mpsc::sync_channel(32);
        let h2 = core::logfilter::engine::spawn_filter(rcfg, tx2);
        let mut fbatches = 0usize;
        let mut frows = 0usize;
        let mut live_read = false;
        // 一路收到 Done 才收工（分批累计必须等于全量）
        loop {
            match rx2.recv() {
                Ok(core::logfilter::engine::FilterEvent::Batch(b)) => {
                    fbatches += 1;
                    frows += b.items.len();
                    if h2.progress().done > 0 {
                        live_read = true;
                    }
                }
                Ok(core::logfilter::engine::FilterEvent::Done(_, _)) => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        check("筛选分批回传（>=2 批）", fbatches >= 2, &format!("{fbatches}"));
        check("筛选句柄可读实时计数", live_read, "");
        check("筛选分批累计 = 240", frows == 240, &format!("{frows}"));
        let _ = std::fs::remove_dir_all(&bulk);
        let _ = std::fs::remove_dir_all(&files_dir);
    }

    {
        let line = core::result::build_rlog("提取 6/6，产物 out/x", true, "filter");
        check("R 标记以 R<{ 起、>R 收", line.starts_with("R<{") && line.trim_end().ends_with(">R"), &line[..line.len().min(24)]);
        check("R 标记单行", line.trim_end().matches("R<").count() == 1, "");
        match core::result::parse_last(&line) {
            Some((content, status)) => {
                check("R 标记可反解 content", content == "提取 6/6，产物 out/x", &content);
                check("R 标记 status=true 判通过", status, "status=false");
            }
            None => check("R 标记可反解", false, "解析失败"),
        }
        let fail_line = core::result::build_rlog("回传异常：失败 1", false, "filter");
        check("R 标记 status=false 判失败", core::result::parse_last(&fail_line).map(|(_, s)| !s).unwrap_or(false), "");
        let path = core::result::emit("自检写入", true, "selftest");
        check("运行日志 logs/findany.log 已收尾", path.as_ref().map(|p| p.ends_with("logs/findany.log")).unwrap_or(false), &format!("{path:?}"));
        let text = path.and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        let tail = text.lines().last().unwrap_or_default().to_string();
        check("日志末行是 R 结论", tail.contains("R<{") && tail.ends_with(">R"), &tail[..tail.len().min(70)]);
        check("末行可判定通过", core::result::parse_last(&tail).map(|(_, s)| s).unwrap_or(false), &tail[..tail.len().min(70)]);
        let rf = core::app_dir::app_dir().join("logs").join(core::result::RESULT_FILE);
        check("滚动结果文件只留一条 R", std::fs::read_to_string(&rf).map(|t| t.matches("R<").count() == 1).unwrap_or(false), "");
    }

    // 5) 历史结果重传：读 filter_result.xlsx → 只挑「失败/未回传」的行 → dry-run 重传 → 写回（含备份）
    {
        use core::logfilter::retry;
        let dir = std::env::temp_dir().join("findany-selftest-retry");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let xlsx = dir.join("filter_result.xlsx").to_string_lossy().to_string();
        // 造 6 行：口径是「只重传上次失败/未回传的行；已过站/已存在记录/成功等已上传行跳过」
        let mut rows: Vec<serde_json::Map<String, serde_json::Value>> = Vec::new();
        for (i, state) in ["成功", "失败", "", "冲突(人工)"].iter().enumerate() {
            let mut m = serde_json::Map::new();
            let mut put = |k: &str, v: &str| m.insert(k.into(), serde_json::Value::String(v.into()));
            put("sn", &format!("SN{i}"));
            put("product_key_id", &format!("PK{i}"));
            put("hardware_hash", "HASH-4000");
            put("baseboard_product", "XBoard V7");
            put("detected_type", "etest(OA3)");
            put("upload_state", state);
            put("rel_path", &format!("f{i}.log"));
            put("log_file", &format!("f{i}.log"));
            put("extract_state", "成功");
            m.insert("extract_ok".into(), serde_json::Value::Bool(true));
            rows.push(m);
        }
        // 第 5 行：判型是 e-autotest 但字段齐全（应照样回传）；第 6 行：缺 hardware_hash（该跳过）
        {
            let mut m = serde_json::Map::new();
            let mut put = |k: &str, v: &str| m.insert(k.into(), serde_json::Value::String(v.into()));
            put("sn", "SN-E");
            put("product_key_id", "PK-E");
            put("hardware_hash", "HASH-E");
            put("baseboard_product", "XBoard V7");
            put("detected_type", "e-autotest");
            put("upload_state", "");
            put("rel_path", "f4.log");
            put("log_file", "f4.log");
            rows.push(m);
        }
        {
            let mut m = serde_json::Map::new();
            m.insert("sn".into(), serde_json::Value::String("SN-M".into()));
            m.insert("product_key_id".into(), serde_json::Value::String("PK-M".into()));
            m.insert("baseboard_product".into(), serde_json::Value::String("B".into()));
            m.insert("detected_type".into(), serde_json::Value::String("etest(OA3)".into()));
            m.insert("upload_state".into(), serde_json::Value::String("".into()));
            m.insert("rel_path".into(), serde_json::Value::String("f5.log".into()));
            rows.push(m);
        }
        // 用**正式导出路径**造 xlsx：列模板与实际产物逐字一致（否则读回映射对不上）
        // 测试项数据也要随 xlsx 导出（回传类型 OA3 → 过站上报 details.apps / OA3 汇总项）
        rows[0].insert("duration_ms".into(), serde_json::Value::String("51340".into()));
        rows[0].insert(
            "apps_json".into(),
            serde_json::Value::String(
                "[{\"app_tag\":\"OA3\",\"state\":\"Pass\",\"res_value\":\"Send station:PASS\"},{\"app_tag\":\"BIOS版本校验\",\"state\":\"Pass\"}]".into(),
            ),
        );
        rows[0].insert(
            "oa3_item_json".into(),
            serde_json::Value::String("{\"app_tag\":\"OA3\",\"state\":\"Pass\",\"res_value\":\"Send station:PASS\"}".into()),
        );
        // 解析字段（xlsx 解析列）也要能从重传读回并交给 CLI 追加成 details.apps 的解析项
        rows[0].insert("product_key_state".into(), serde_json::Value::String("3".into()));
        rows[0].insert("product_key".into(), serde_json::Value::String("PK-STR".into()));
        rows[0].insert("hardware_hash_len".into(), serde_json::Value::String("4000".into()));
        let summary_text: Vec<(&str, String)> = vec![("扫描目录", dir.to_string_lossy().to_string())];
        // 摘要里「扫描目录」+ 明细 rel_path 要能找回原始 .log（重传时 --log-dir 用）
        let _ = std::fs::write(dir.join("f0.log"), b"dummy log");
        // 旧产物兼容：非 OA3 行（e-autotest）表里没有 apps_json/json_status 等列，原始日志还在时应就地从日志补全
        let ea_log = ": e-autotest\nR<{\"status\":true,\"opts\":{\"lot_sn_code\":\"SN-E\",\"mo_lot_no\":\"LOT-E\",\"task_tag\":\"FFT\"},\"data\":[{\"app_tag\":\"HDMI\",\"state\":\"Pass\"}]}>R\n";
        let _ = std::fs::write(dir.join("f4.log"), ea_log.as_bytes());
        let exported = core::logfilter::report::export_filter_excel(&xlsx, &rows, &summary_text).is_ok();
        check("历史重传：造出 xlsx", exported && std::path::Path::new(&xlsx).is_file(), &xlsx);

        let sheet = retry::read_history(&xlsx).ok();
        check(
            "历史重传：读回表头与数据行",
            sheet.as_ref().map(|s| s.rows.len()).unwrap_or(0) >= 4,
            &format!("rows={:?}", sheet.as_ref().map(|s| s.rows.len())),
        );
        {
            let mut item_row = sheet
                .as_ref()
                .and_then(|s| s.rows.iter().find(|r| r.fields.get("sn").and_then(|v| v.as_str()) == Some("SN0")))
                .map(|r| r.fields.clone())
                .unwrap_or_default();
            retry::ensure_test_items(&mut item_row);
            let apps_rt = item_row.get("apps_json").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let oa3_rt = item_row.get("oa3_item_json").and_then(|v| v.as_str()).unwrap_or("").to_string();
            check(
                "历史重传：filter_result.xlsx 读回测试项数据",
                apps_rt.contains("BIOS版本校验") && oa3_rt.contains("Send station:PASS"),
                &format!("apps={} oa3={}", apps_rt, oa3_rt),
            );
            check(
                "历史重传：读回 OA3 解析字段（PKState/ProductKey/Hash长度）",
                item_row.get("product_key_state").and_then(|v| v.as_str()) == Some("3")
                    && item_row.get("product_key").and_then(|v| v.as_str()) == Some("PK-STR")
                    && item_row.get("hardware_hash_len").and_then(|v| v.as_str()) == Some("4000"),
                &format!("{:?} {:?} {:?}", item_row.get("product_key_state"), item_row.get("product_key"), item_row.get("hardware_hash_len")),
            );
            let mut old_fields = serde_json::Map::new();
            old_fields.insert("detected_type".into(), serde_json::Value::String("etest(OA3)".into()));
            old_fields.insert("json_state".into(), serde_json::Value::String("Pass".into()));
            old_fields.insert("json_res_value".into(), serde_json::Value::String("Send station:PASS".into()));
            retry::ensure_test_items(&mut old_fields);
            let old_oa3 = old_fields.get("oa3_item_json").and_then(|v| v.as_str()).unwrap_or("").to_string();
            check(
                "老 xlsx：OA3 测试项由表内列合成",
                old_oa3.contains("\"app_tag\":\"OA3\"") && old_oa3.contains("Send station:PASS"),
                &old_oa3,
            );
            check(
                "历史重传：从摘要扫描目录找回原始日志目录",
                item_row.get("log_dir").and_then(|v| v.as_str()).map(|s| s == dir.to_string_lossy()).unwrap_or(false),
                &format!("{:?}", item_row.get("log_dir")),
            );
            // 旧 xlsx 的非 OA3 行（SN-E）没有 apps_json 列 → 用同目录原始日志 f4.log 补出通用字段
            let ea_row = sheet
                .as_ref()
                .and_then(|s| s.rows.iter().find(|r| r.fields.get("sn").and_then(|v| v.as_str()) == Some("SN-E")))
                .map(|r| r.fields.clone())
                .unwrap_or_default();
            let ea_apps = ea_row.get("apps_json").and_then(|v| v.as_str()).unwrap_or("").to_string();
            check(
                "历史重传兼容旧 xlsx：非 OA3 行从原始日志补全 apps_json/json_status/批次",
                ea_apps.contains("HDMI")
                    && ea_row.get("json_status").and_then(|v| v.as_str()) == Some("Pass")
                    && ea_row.get("mo_lot_no").and_then(|v| v.as_str()) == Some("LOT-E"),
                &format!("apps={} json_status={:?} lot={:?}", &ea_apps[..ea_apps.len().min(80)], ea_row.get("json_status"), ea_row.get("mo_lot_no")),
            );
        }
        let shj_prof = core::logfilter::uploader::UploadProfile {
            target_key: "shj".into(),
            target_label: "SHJ服务器".into(),
            ..Default::default()
        };
        let (targets, skipped) = sheet
            .as_ref()
            .map(|s| retry::retry_targets(&shj_prof, s))
            .unwrap_or_default();
        check(
            "历史重传：只重传失败/未回传 = 4 台（含 e-autotest，不再限定 OA3）",
            targets.len() == 4,
            &format!("targets={targets:?}"),
        );
        check(
            "历史重传：跳过已上传的 1 条 + 缺字段的 1 条",
            skipped.len() == 2 && skipped.iter().any(|(_, w)| w.contains("缺字段")) && skipped.iter().any(|(_, w)| w.contains("上次已上传")),
            &format!("skipped={:?}", skipped.iter().map(|(r, w)| (*r, w.clone())).collect::<Vec<_>>()),
        );
        // 仅视源：只有 OA3 行可传（e-autotest 行「不适用」，未选择目标也不回落）
        {
            let intune_prof = core::logfilter::uploader::UploadProfile {
                target_key: "intunehelper".into(),
                target_label: "视源客户服务器".into(),
                ..Default::default()
            };
            let (ready_i, skipped_i) = sheet.as_ref().map(|s| retry::retry_targets(&intune_prof, s)).unwrap_or_default();
            check(
                "历史重传：仅视源只传 OA3 待上传行（3 台），e-autotest 行不适用",
                ready_i.len() == 3 && skipped_i.iter().any(|(_, w)| w.contains("视源客户服务器只接收 etest(OA3)")),
                &format!("ready={ready_i:?} skipped={:?}", skipped_i.iter().map(|(r, w)| (*r, w.clone())).collect::<Vec<_>>()),
            );
        }

        if let Some(sh) = sheet.as_ref() {
            let profile = core::logfilter::uploader::UploadProfile::default();
            let mut updates: Vec<(u32, serde_json::Map<String, serde_json::Value>)> = Vec::new();
            for r in sh.rows.iter().filter(|r| targets.contains(&r.excel_row)) {
                updates.push((r.excel_row, retry::retry_one(&profile, r, true, &|_, _| {})));
            }
            let (bak, cells) = retry::write_back(&xlsx, &updates).unwrap_or_default();
            check(
                "历史重传：写回前已备份原文件",
                !bak.is_empty() && std::path::Path::new(&bak).is_file(),
                &bak,
            );
            check("历史重传：写回了单元格", cells > 0, &format!("cells={cells}"));
            // 再读回：被重传的 4 行变 dry-run（成功行不再重传，失败/未回传/冲突行继续上传）
            let states: Vec<String> = retry::read_history(&xlsx)
                .map(|s| s.rows.iter().map(retry::prev_state).collect())
                .unwrap_or_default();
            let dry_n = states.iter().filter(|s| s.as_str() == "dry-run").count();
            check(
                "历史重传：失败/未回传/冲突行被重新回传（4 行），成功行跳过",
                dry_n == 4,
                &format!("dry-run={dry_n} states={states:?}"),
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 6) 断点续跑（**文件夹级**）：跑完清进度；节点记「已跑完的文件夹」；续跑整份跳过已完成文件夹
    {
        use core::logfilter::resume;
        let dir = std::env::temp_dir().join("findany-selftest-resume");
        let files = dir.join("logs");
        let out = dir.join("out");
        let _ = std::fs::remove_dir_all(&dir);
        // 两个子目录各 10 个文件：文件夹级续跑才有意义（同目录内不按文件跳）
        let (dir_a, dir_b) = (files.join("station-a"), files.join("station-b"));
        for d in [&dir_a, &dir_b] {
            let _ = std::fs::create_dir_all(d);
            for i in 0..10 {
                let _ = std::fs::write(d.join(format!("r{i:02}.log")), "HardwareHash\n");
            }
        }
        let _ = std::fs::create_dir_all(&out);
        let mut rcfg = scan_pipe_cfg(&files.to_string_lossy(), &out.to_string_lossy(), "HardwareHash", 1);
        let fp = resume::task_fingerprint(&rcfg);
        rcfg.progress_path = resume::progress_path(&rcfg.out_dir, &fp);
        // ① 完整跑一轮：跑完（导出成功）应把进度文件清掉，下次点开始不该被追问
        {
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let (_items, s1) = core::logfilter::engine::run_filter(&rcfg, None, &cancel);
            check("续扫：首轮跑完 20 个", s1.total == 20, &format!("total={}", s1.total));
            check(
                "续扫：跑完不留进度文件",
                !std::path::Path::new(&rcfg.progress_path).exists(),
                &rcfg.progress_path,
            );
        }
        // ② 造一个「上次跑完了 station-a、station-b 刚开跑就被打断」的节点 + 进度
        {
            let mut body = String::new();
            for i in 0..10 {
                let p = dir_a.join(format!("r{i:02}.log"));
                let mut m = serde_json::Map::new();
                m.insert("abs_path".into(), serde_json::Value::String(p.to_string_lossy().to_string()));
                m.insert("rel_path".into(), serde_json::Value::String(format!("station-a/r{i:02}.log")));
                body.push_str(&serde_json::to_string(&m).unwrap_or_default());
                body.push('\n');
            }
            std::fs::write(&rcfg.progress_path, body).unwrap();
            let pending = resume::find_pending(&rcfg.out_dir, &fp);
            check("续扫：识别出未完成任务", pending.is_some(), "未识别");
            check(
                "续扫：读回已处理 10 行",
                pending.as_ref().map(|p| p.done_rows()).unwrap_or(0) == 10,
                &format!("done={:?}", pending.as_ref().map(|p| p.done_rows())),
            );
            let node = resume::ResumeNode {
                version: 1,
                mode: "scan".into(),
                root_dir: rcfg.root_dir.clone(),
                out_dir: rcfg.out_dir.clone(),
                fingerprint: fp.clone(),
                total: 20,
                done: 10,
                started_at: "2026-09-23 10:00:00".into(),
                updated_at: "2026-09-23 10:05:00".into(),
                data_file: rcfg.progress_path.clone(),
                done_files: vec![],
                done_dirs: vec![dir_a.to_string_lossy().to_string()],
            };
            resume::save_node(&rcfg.out_dir, &node).unwrap();
            let back = resume::load_node(&rcfg.out_dir, "scan").expect("节点应能读回");
            check(
                "续扫：节点记下已跑完的文件夹",
                back.done_dirs == vec![dir_a.to_string_lossy().to_string()],
                &format!("{:?}", back.done_dirs),
            );
            // ③ 续跑：station-a 整个跳过 → 本轮只处理 station-b 的 10 个
            let mut r2 = rcfg.clone();
            r2.skip_dirs = back.done_dirs.iter().cloned().collect();
            r2.progress_path = String::new(); // 这轮不落盘，只核对处理数
            let cancel2 = std::sync::atomic::AtomicBool::new(false);
            let (_i2, s2) = core::logfilter::engine::run_filter(&r2, None, &cancel2);
            check("续扫：已完成文件夹整份跳过（只跑剩下 10 个）", s2.total == 10, &format!("total={}", s2.total));
            // ④ 目录统计（索引）：跑完必须 completed=true 并落盘
            let m1 = core::logfilter::treeindex::load_meta(&rcfg.out_dir, &fp).expect("跑完应有目录统计 meta");
            check(
                "目录统计：完成并落盘（目录/子目录/文件数）",
                m1.completed && m1.total_dirs == 2 && m1.total_files == 20,
                &format!("completed={} dirs={} subs={} files={}", m1.completed, m1.total_dirs, m1.sub_dirs, m1.total_files),
            );
            // ⑤ 复用：源目录里再加一个文件，再跑一轮 —— 统计总数必须还是 20（证明没重新统计）
            let extra = files.join("station-c");
            let _ = std::fs::create_dir_all(&extra);
            let _ = std::fs::write(extra.join("new.log"), "HardwareHash\n");
            let cancel3 = std::sync::atomic::AtomicBool::new(false);
            let (_i3, _s3) = core::logfilter::engine::run_filter(&rcfg, None, &cancel3);
            let m2 = core::logfilter::treeindex::load_meta(&rcfg.out_dir, &fp).expect("meta 还在");
            check(
                "目录统计：完成后下次不再重新统计",
                m2.total_files == 20 && m2.completed,
                &format!("files={}（若变成 21 就是又统计了一遍）", m2.total_files),
            );
            // ⑥ 路径写法变了（大小写 / 斜杠方向）也必须认出已完成的文件夹，不能整批重跑
            let mut r3 = rcfg.clone();
            r3.skip_dirs = back.done_dirs.iter().map(|d| d.replace('\\', "/").to_uppercase()).collect();
            r3.root_dir = rcfg.root_dir.replace('\\', "/").to_uppercase();
            r3.progress_path = String::new();
            let cancel4 = std::sync::atomic::AtomicBool::new(false);
            let (_i4, s4) = core::logfilter::engine::run_filter(&r3, None, &cancel4);
            check(
                "续扫：路径写法变了也认得出已完成的文件夹（不整批重跑）",
                // 路径写法变了 = 任务指纹变了 = 新索引（这次会重新统计+遍历），
                // 所以能看到第⑤步新增的 station-c：10 + 1 = 11（若跳过集失效会是 21）
                s4.total == 11,
                &format!("total={}（若=21 就是跳过集失效）", s4.total),
            );
            // ⑦ 清单驱动：索引完成后，源目录里新加的目录**不会被发现**（这是效率的取舍，不是 bug）
            let cancel5 = std::sync::atomic::AtomicBool::new(false);
            let (_i5, s5) = core::logfilter::engine::run_filter(&rcfg, None, &cancel5);
            check(
                "清单驱动：按索引清单跑，不发现索引之后新增的目录",
                s5.total == 20,
                &format!("total={}（=21 说明又遍历了一遍全树）", s5.total),
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 6b) 历史重传选目录：递归找到所有 filter_result.xlsx（且不认 .bak 备份）
    {
        use core::logfilter::retry;
        let dir = std::env::temp_dir().join("findany-selftest-retrydir");
        let _ = std::fs::remove_dir_all(&dir);
        // 造两层批次目录 + 一个 .bak 备份 + 一个无关文件 + 一个隐藏目录
        for sub in ["2026-09-23_10-00", "2026-09-23_11-00", "2026-09-23_11-00/nested"] {
            let _ = std::fs::create_dir_all(dir.join(sub));
        }
        let files = [
            ("2026-09-23_10-00/filter_result.xlsx", true),
            ("2026-09-23_11-00/filter_result.xlsx", true),
            ("2026-09-23_11-00/nested/filter_result.xlsx", true), // 深层也要找到
            ("2026-09-23_10-00/filter_result.xlsx.bak-20260923-101010", false), // 备份不算
            ("2026-09-23_10-00/upload-result.csv", false),                      // 无关文件
        ];
        for (rel, _) in files {
            let p = dir.join(rel);
            if let Some(par) = p.parent() {
                let _ = std::fs::create_dir_all(par);
            }
            let _ = std::fs::write(&p, b"x");
        }
        let _ = std::fs::create_dir_all(dir.join(".hidden"));
        let _ = std::fs::write(dir.join(".hidden/filter_result.xlsx"), b"x");
        let found = retry::collect_filter_xlsx(&dir);
        check(
            "历史重传：递归找到 3 个 filter_result.xlsx（跳过 .bak / 无关文件 / 隐藏目录）",
            found.len() == 3,
            &format!("found={}", found.len()),
        );
        // 传文件本身也要认（容错）
        let one = retry::collect_filter_xlsx(&dir.join("2026-09-23_10-00/filter_result.xlsx"));
        check("历史重传：传文件本身也接受", one.len() == 1, &format!("one={}", one.len()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 6c) 历史结果重传（**独立模式**）：递归处理 + 写回 + 跑完清节点
    {
        use core::logfilter::retry;
        let dir = std::env::temp_dir().join("findany-selftest-retrymode");
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("src");
        let out = dir.join("out");
        let _ = std::fs::create_dir_all(&src);
        let _ = std::fs::create_dir_all(&out);
        // 造 2 个批次目录，各一个 xlsx（各含 1 行「失败」→ 该被重传）
        for b in ["2026-09-23_10-00", "2026-09-23_11-00"] {
            let bd = src.join(b);
            let _ = std::fs::create_dir_all(&bd);
            let xlsx = bd.join("filter_result.xlsx").to_string_lossy().to_string();
            let mut m = serde_json::Map::new();
            m.insert("sn".into(), serde_json::Value::String("SN-X".into()));
            m.insert("product_key_id".into(), serde_json::Value::String("PK-X".into()));
            m.insert("hardware_hash".into(), serde_json::Value::String("HASH-4000".into()));
            m.insert("baseboard_product".into(), serde_json::Value::String("XBoard V7".into()));
            m.insert("detected_type".into(), serde_json::Value::String("etest(OA3)".into()));
            m.insert("upload_state".into(), serde_json::Value::String("失败".into()));
            m.insert("log_file".into(), serde_json::Value::String("x.log".into()));
            m.insert("extract_ok".into(), serde_json::Value::Bool(true));
            let _ = core::logfilter::report::export_filter_excel(
                &xlsx,
                &[m],
                &[("扫描目录", src.to_string_lossy().to_string())],
            );
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(32);
        let profile = core::logfilter::uploader::UploadProfile {
            target_key: "shj".into(),
            target_label: "SHJ服务器".into(),
            ..Default::default()
        };
        let h = retry::spawn_retry(
            src.to_string_lossy().to_string(),
            out.to_string_lossy().to_string(),
            vec![profile],
            true, // dry-run：不调 CLI
            tx,
        );
        let mut batch_rows = 0usize;
        let mut done_items = 0usize;
        let mut items: Vec<serde_json::Map<String, serde_json::Value>> = Vec::new();
        loop {
            match rx.recv() {
                Ok(core::logfilter::engine::FilterEvent::Batch(b)) => batch_rows += b.items.len(),
                Ok(core::logfilter::engine::FilterEvent::Done(o, _)) => {
                    done_items = o.items.len();
                    items = o.items.clone();
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        check("重传模式：2 个 xlsx 各出 1 行", done_items == 2, &format!("items={done_items}"));
        check("重传模式：逐文件实时推批", batch_rows == 2, &format!("batch_rows={batch_rows}"));
        // 每行必须带 rel_path —— 表格按它做行索引，缺了就会「所有文件挤在同一行上刷新」
        check(
            "重传模式：每行都有 rel_path（不会挤成一行）",
            items.iter().all(|r| r.get("rel_path").map(|v| !v.as_str().unwrap_or("").is_empty()).unwrap_or(false)),
            &format!("缺 rel_path 的行: {}", items.iter().filter(|r| r.get("rel_path").is_none()).count()),
        );
        check(
            "重传模式：跑完清进度节点",
            core::logfilter::resume::load_node(&out.to_string_lossy(), "retry").is_none(),
            "节点未清",
        );
        let x2 = src.join("2026-09-23_10-00/filter_result.xlsx").to_string_lossy().to_string();
        let states: Vec<String> = retry::read_history(&x2)
            .map(|s| s.rows.iter().map(retry::prev_state).collect())
            .unwrap_or_default();
        check("重传模式：写回后状态=dry-run", states.iter().any(|s| s == "dry-run"), &format!("{states:?}"));
        // 回传程序兜底：留空时按程序目录找 shj-oa3-upload.exe。
        // 历史重传曾经没走这个解析 → 一开跑就是「程序不存在」，整批全失败。
        {
            let cdir = std::env::temp_dir().join("findany-selftest-cli");
            let _ = std::fs::remove_dir_all(&cdir);
            std::fs::create_dir_all(&cdir).unwrap();
            let fake = cdir.join("shj-oa3-upload.exe");
            std::fs::write(&fake, b"stub").unwrap();
            let mut c = core::config::SearchConfig::default();
            c.cli_path = String::new();
            let fc = core::auto_run::filter_cfg_from_cfg(&c, &cdir.to_string_lossy());
            check(
                "SHJ 回传程序留空按程序目录兜底（shj-oa3-upload.exe）",
                fc.profile.target_key == "shj" && fc.profile.cli_path == fake.to_string_lossy(),
                &fc.profile.cli_path,
            );
            // 视源专属的 cli_path 填了视源 CLI，也不能影响 SHJ 永远用 shj-oa3-upload.exe
            let intune_stub = cdir.join("intunehelper_cli.exe");
            std::fs::write(&intune_stub, b"stub").unwrap();
            c.cli_path = intune_stub.to_string_lossy().to_string();
            let fc2 = core::auto_run::filter_cfg_from_cfg(&c, &cdir.to_string_lossy());
            check(
                "视源 CLI 路径不影响 SHJ（SHJ 不被 cfg.cli_path 污染）",
                fc2.profile.cli_path == fake.to_string_lossy(),
                &fc2.profile.cli_path,
            );
            let mut ci = c.clone();
            ci.upload_target = "intunehelper".into();
            let fci = core::auto_run::filter_cfg_from_cfg(&ci, &cdir.to_string_lossy());
            check(
                "视源回传程序显式路径优先",
                fci.profile.target_key == "intunehelper" && fci.profile.cli_path == intune_stub.to_string_lossy(),
                &fci.profile.cli_path,
            );
            // cargo run 的开发布局：程序目录是 <仓库>/target/debug，要能向上找到 doc/shj-oa3-upload
            let dev = cdir.join("dev");
            let deep = dev.join("target").join("debug");
            std::fs::create_dir_all(&deep).unwrap();
            let dev_cli = dev.join("doc").join("shj-oa3-upload").join("shj-oa3-upload.exe");
            std::fs::create_dir_all(dev_cli.parent().unwrap()).unwrap();
            std::fs::write(&dev_cli, b"stub").unwrap();
            let got = core::logfilter::uploader::resolve_cli_named("", &deep.to_string_lossy(), "shj-oa3-upload.exe");
            check("回传程序开发布局向上兜底", got == dev_cli.to_string_lossy(), &got);
            let _ = std::fs::remove_dir_all(&cdir);
        }
        // 缺 OA3 必需字段的行（非 OA3 判型的日志，如 e-autotest）：记「跳过(缺字段)」，不能记「失败」
        {
            let mut fields = serde_json::Map::new();
            fields.insert("sn".into(), serde_json::Value::String("SN-ONLY".into()));
            let r = retry::HistRow { excel_row: 2, fields };
            let out = retry::retry_one(&core::logfilter::uploader::UploadProfile::default(), &r, false, &|_, _| {});
            check(
                "缺字段的行记「跳过」而不是失败",
                out.get("upload_state").and_then(|v| v.as_str()) == Some("跳过"),
                &format!("{:?}", out.get("upload_state")),
            );
        }
        let _ = h;
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 7) 回传组包 dry-run（不打网，只验四字段）
    let fields = items
        .iter()
        .find(|i| i.get("log_file").and_then(|v| v.as_str()) == Some("MT71I2GSF-2HG260807250XAG0015.log"))
        .and_then(|i| i.get("fields").and_then(|v| v.as_object()).cloned())
        .unwrap_or_default();
    let profile = core::logfilter::uploader::UploadProfile::default();
    let res = core::logfilter::uploader::run_upload(&profile, &fields, true, &|_, _| {}, None);
    check("dry-run 状态", res.status == core::logfilter::uploader::ST_DRY_RUN, &res.status);
    check("dry-run payload 有 serial_number", res.payload_json.contains("serial_number"), &res.payload_json);
    check("dry-run payload 含 4000 位 Hash", res.payload_json.len() > 4000, "长度不足");

    // 回传拦截回归：开了正式回传却一台都没回传 = 必须 FAIL。
    // 踩过的坑：只判「跑过回传且失败/冲突」，于是「只提取没回传」被当成 PASS 自动关窗。
    use core::logfilter::engine::{filter_verdict, FilterSummary};
    let mut v0 = FilterSummary { total: 5, extracted: 5, batch_dir: "out/x".into(), ..Default::default() };
    let (c0, ok0) = filter_verdict(&v0, true, false);
    check("开了正式回传但一台没匹配到 -> FAIL", !ok0, &c0);
    check("拦截消息说清原因", c0.contains("一台都没"), &c0);
    let (c1, ok1) = filter_verdict(&v0, true, true);
    check("dry-run 演练不算异常 -> PASS", ok1, &c1);
    v0.upload_targets = 5;
    v0.upload_dry = 5;
    let (c2, ok2) = filter_verdict(&v0, true, true);
    check("dry-run 回传 5 台 -> PASS", ok2, &c2);
    let mut v1 = FilterSummary { total: 5, extracted: 5, upload_targets: 5, upload_ok: 5, batch_dir: "out/x".into(), ..Default::default() };
    let (c3, ok3) = filter_verdict(&v1, true, false);
    check("定向 5 台全部回传成功 -> PASS", ok3, &c3);
    v1.upload_ok = 4;
    v1.upload_skip = 1;
    let (c4, ok4) = filter_verdict(&v1, true, false);
    check("定向 5 台里有 1 台没回传 -> FAIL", !ok4, &c4);

    println!("checks: {}  failed: {}", pass, fail);
    if fail == 0 { 0 } else { 1 }
}

fn main() -> eframe::Result<()> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    // CLI 模式一律不弹窗（无人值守不能被模态框卡住）；GUI 模式带弹窗
    // `--gui`：带界面执行（可与 --auto 及所有运行期覆盖参数同用；此时走 GUI 模式不弹无窗口分支）
    let gui_flag = argv.iter().any(|a| a == "--gui");
    let cli_mode = argv.first().map(|s| s.starts_with("--")).unwrap_or(false) && !gui_flag;
    // 打包版是 GUI 子系统：命令行模式先挂父控制台，输出才不是黑洞（--auto/--selftest/--qa…）。
    // GUI 模式**不能**挂：挂上之后 hide_console_if_gui 会把父进程的控制台窗口（用户的 cmd）一起藏掉。
    if cli_mode {
        reattach_windows_terminal();
    }
    install_panic_hook(!cli_mode);
    match argv.first().map(|s| s.as_str()) {
        Some("--qa") => {
            run_qa(argv.get(1).map(|s| s.as_str()).unwrap_or("."));
            return Ok(());
        }
        Some("--panictest") => {
            let no_dialog = argv.iter().any(|a| a == "--no-dialog");
            let code = run_panictest(!no_dialog);
            std::process::exit(code);
        }
        Some("--uitest") => {
            // 自证失败必须让退出码非零，否则 just verify 会把失败当通过
            std::process::exit(if run_uitest() { 0 } else { 1 });
        }
        Some("--bench") => {
            run_bench(
                argv.get(1).map(|s| s.as_str()).unwrap_or("."),
                argv.get(2).map(|s| s.as_str()).unwrap_or("HardwareHash"),
                argv.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
            );
            return Ok(());
        }
        Some("--qa-filter") => {
            run_qa_filter(
                argv.get(1).map(|s| s.as_str()).unwrap_or("."),
                argv.get(2).map(|s| s.as_str()).unwrap_or("."),
            );
            return Ok(());
        }
        Some("--selftest") => {
            let code = run_selftest(argv.get(1).map(|s| s.as_str()).unwrap_or("."));
            std::process::exit(code);
        }
        Some("--auto") if !gui_flag => {
            let cli = core::logfilter::autoconfig::parse_args(&argv[1..]);
            let app_dir = core::app_dir::app_dir();
            let code = core::auto_run::run_headless(&cli, &app_dir.to_string_lossy());
            std::process::exit(code);
        }
        _ => {}
    }

    hide_console_if_gui();
    let proc_dir = core::app_dir::app_dir();
    core::app_dir::log_line("findany-gui.log", "info", "GUI 启动");

    // 唯一配置：findany.toml（不存在则生成默认模板，不覆盖已有）
    let cli = core::logfilter::autoconfig::parse_args(&argv);
    let path = core::logfilter::autoconfig::resolve_path(&cli, &proc_dir.to_string_lossy());
    if core::logfilter::autoconfig::ensure_config_file(path.as_path()) {
        core::app_dir::log_line("findany-run.log", "info", &format!("首次运行，已生成配置模板：{}", path.display()));
    }
    let mut cfg = core::logfilter::autoconfig::load_config(&path);
    // --gui 运行时覆盖（与 --auto 同一套优先级：CLI 参数 > 环境变量 > findany.toml；仅内存不写回）
    if cli.gui || cli.has_runtime_overrides() {
        core::auto_run::apply_env_overrides(&mut cfg);
        core::auto_run::apply_cli_overrides(&mut cfg, &cli);
        let proc_s = proc_dir.to_string_lossy().to_string();
        if !cfg.root_dir.trim().is_empty() {
            cfg.root_dir = core::auto_run::resolve_user_path(&proc_s, cfg.root_dir.trim());
        }
        if !cfg.out_dir.trim().is_empty() {
            cfg.out_dir = core::auto_run::resolve_user_path(&proc_s, cfg.out_dir.trim());
        }
    }
    cfg.resolve_out_dir(&proc_dir);
    // 资源控制：进程优先级（服务器上别抢生产任务）
    apply_process_priority(&cfg.process_priority);
    if cfg.auto_start {
        // 自动开跑：**尊重配置里的工作模式**（scan / parse / upload / retry / snquery 都能无人值守跑）。
        // 旧逻辑无条件改成 filter —— 配了 retry 的机器一开启自动运行就跑错模式（跑成日志筛选）。
        if !matches!(cfg.work_mode.as_str(), "scan" | "parse" | "upload" | "retry" | "snquery") {
            cfg.work_mode = "parse".into();
        }
    }
    let auto_mode = cfg.auto_start || !cli.config.is_empty() || cli.gui;
    core::app_dir::log_line(
        "findany-gui.log",
        "info",
        &format!(
            "启动参数：auto_start={} work_mode={} root_dir={} auto_mode={}",
            cfg.auto_start, cfg.work_mode, cfg.root_dir, auto_mode
        ),
    );
    // catch_unwind:GL 初始化失败既可能是 Err(eframe 的 Error::NoGlutinConfigs),也可能是
    // panic,两种都要能落到下面的软件渲染兜底。panic 仍会先走 install_panic_hook 写 crash.txt。
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ui::app::run(cfg, proc_dir, auto_mode)
    }));
    match res {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => {
            core::app_dir::log_line("findany-gui.log", "error", &format!("GUI 启动失败：{e}"));
            // Windows 服务器/RDP 上系统 OpenGL 只有 1.1、glow 建不出上下文 —— 用随包的 Mesa 软件渲染重启
            if soft_gl::relaunch_with_mesa() {
                core::app_dir::log_line("findany-gui.log", "info", "已改用软件渲染(Mesa)重启");
                Ok(())
            } else {
                Err(e)
            }
        }
        Err(payload) => {
            core::app_dir::log_line("findany-gui.log", "error", "GUI 启动时 panic");
            if soft_gl::relaunch_with_mesa() {
                core::app_dir::log_line("findany-gui.log", "info", "已改用软件渲染(Mesa)重启");
                Ok(())
            } else {
                std::panic::resume_unwind(payload)
            }
        }
    }
}
