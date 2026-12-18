<div align="center">
  <img src="https://img.icons8.com/color/96/magnifying-glass--v1.png" alt="findany" width="72">
  <h1>findany</h1>
  <p>目录内容扫描器 —— 在指定目录树下并发检索文件内容，判定「包含 / 不包含」关键字，一键导出 Excel 并落盘命中文件。</p>

  [![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-0078D4)](https://github.com/)
  [![Rust](https://img.shields.io/badge/Rust-1.80+-000000?logo=rust)](https://www.rust-lang.org/)
  [![UI](https://img.shields.io/badge/UI-egui%20(eframe)-5C2D91)](https://github.com/emilk/egui)
  [![License](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)
</div>

<div align="center">
  <img src="assets/screen/screenshot.png" alt="findany 界面" width="100%" style="border-radius:10px; border:1px solid rgba(128,128,128,.25)">
</div>

> 一次配置，并发扫描，结果即出。生产 / 物料 / 工程等场景里的「有没有出现某个关键字」排查利器。

findany 是一个跨平台桌面程序，用 **Rust + egui（eframe）** 编写（v2.0 起由 PySide6 版整体重写，与 etest 同一技术栈），核心扫描/筛选引擎不依赖 UI、可独立复用。对目录下所有文件做「**包含 / 不包含**」关键字判定，支持并发、编码探测、二进制/超大文件跳过、Excel 明细与摘要输出，并把命中文件按 `out/日期时间/目录/文件` 落盘。

> **为什么换技术栈**：PySide6 版只能跑 Windows、单文件包 66MB、冷启动慢；Rust 版单文件可执行、静态零运行时依赖，同一份源码可在 Windows 与麒麟 V10 / UOS V20 / Ubuntu 18.04+ 上编译（eframe GLX 兼容 patch 与 etest 共用）。

## 功能特性

- `🦀` **单文件零依赖**：Rust 静态编译，一个 exe 双击即用，无需 Python / Node / 浏览器。
- `📁` **全目录递归 + 搜索框**：扫描根目录下所有子目录与文件；「扫描目标」里的搜索框按**文件名子串**再筛一道（不分大小写，留空=不过滤），与「文件类型」是「与」关系。
- `🔍` **包含 / 不包含**：两种匹配模式，一次看清「谁命中了 IT6563 / 谁没有」。
- `⚡` **并发扫描**：线程 1~64 可配，I/O 密集。
- `📊` **表格实时渲染**：扫描 / 筛选**边跑边出表**——worker 每批结果（24 条或 250ms，先到先发）即时 append 到表格，不必等全部跑完；顶部统计与进度条读共享计数器，始终跟手。
- `🚀` **大目录不卡界面**：单帧事件消费有预算（2000 条 / 6ms，超出留到下一帧）+ 日志同类去抖 + 配置检测 250ms 节流 + 表格按可见行渲染。实测 **29400 个文件**：release 版扫描 3.5s，界面单帧最坏 **6.6ms**（≈60fps 不掉帧）。
- `⏱` **渲染节奏可控**：`filter.ui_refresh_ms`（运行参数里的「界面刷新」滑块）控制推批间隔；点「开始扫描」立刻进入「启动中…」过渡态（可取消），不等 worker。
- `👁` **结果表跟随**：运行中默认「跟随最新（自动滚到底）」，每来一批新行就把滚动条钉到底；用户一拖滚动条就自动取消跟随，不抢操作。
- `💥` **崩溃可诊断**：panic 一律写 `logs/crash.txt`（源位置 + 消息 + **带函数名的 backtrace**，release 也保留符号）；GUI 模式额外弹「❌BUG跟踪Panic」错误框，CLI 模式（`--auto`/`--selftest` 等）只落盘不弹窗，避免无人值守被模态框卡死。自证命令：`findany --panictest [--no-dialog]`
- `🛡` **布局防 NaN（三层）**：① 每帧先把根 Ui 的 max_rect 夹成有限值；② 表格视口宽高非有限就直接跳过定高；③ 极端尺寸也不会把 NaN 喂给 egui。`just verify` 里跑 **9 组窗口尺寸 × 3 帧**（含 0×0、1×1、5×5、NaN×400、400×NaN）的渲染回归。
- `⚡` **点击即响应**：点「开始」后界面**零阻塞**——目录遍历/统计全部交给后台线程（旧实现在 UI 线程同步数一遍目录树，几万文件时就是那一下卡顿），按钮与状态条当帧就变。
- `💬` **操作必有反馈**：动作区常驻状态条（✖ 错误 / ▲ 警告 / ✔ 成功 / ● 进行中）——校验失败、目录不存在、启动中、完成、失败都会出字，绝不"点了没反应"。
- `🧾` **Excel 输出**：明细 + 摘要双 sheet（umya-spreadsheet 直接写 xlsx，无外部依赖）。
- `📦` **命中文件落盘**：按 `out/<YYYY-MM-DD_HH-MM>/{目录}/{文件}` 复制，同名自动加序号。
- `🧩` **编码智能**：编码探测 + 多编码严格降级链（utf-8/GBK/UTF-16），最后 UTF-8 宽容兜底，杜绝乱码误判。
- `🛡️` **稳健**：二进制 / 超大文件跳过，输出目录自扫描排除，无权限文件记日志不中断。
- `💬` **日志弹窗**：运行日志实时滚动，按级别着色，可清空 / 关闭。
- `🧭` **日志解析 / 数据回传（分成两档）**：解析档只把 etest(OA3) / etest / e-autotest / 海格旧测试 日志解析成表 + Excel（**不联网、不回传**）；回传档在解析后逐台回传 **SHJ服务器（OA3 过站）** + dry-run + 回传进度条 + 完成倒计时自动关。历史结果重传（读 `filter_result.xlsx`）仍是独立一档。
- `🛰` **SN 在线查询（SHJ 观星台）**：第 5 档工作模式——给一份 SN 清单，直接向观星台 `GET /api/client/sn-results` 要「测过没有、过没过、哪站、什么时候」，结果进**同一张表**并导出 `sn_query_result.xlsx`；零新增第三方依赖（HTTP 走 `std::net`），查询失败按行记原因、支持「离线不判 FAIL」降级。
- `🚦` **回传拦截**：数据为空、或**开了正式回传却没真回传**（定向类型一台没匹配到 / 一台没回传 / 有失败冲突）→ 不判 PASS、不倒计时不关窗，R 结论 `status=false`；界面与 R 结论共用同一套判定。
- `🧷` **状态就地刷新**：回传过程中同一份日志的那一行只改状态（回传状态/退出码/request_id），不重复追加、不整表替换 —— 表格只有一轮的数据，收尾也不重排。
- `💾` **一键导出**：结果表上「导出当前数据」把表里现有数据写成正式产物（批次目录 + Excel + 审计 CSV），中途停止后照样能留档；导出在**后台线程**跑，界面不卡。
- `🖥` **服务器友好**：`throttle_ms`（每批休眠）/ `max_files`（文件数上限）/ `threads`（并发）/**`process_priority`**（进程优先级，仅 Windows）四项都在「运行参数」里可调，也写在 toml 里；`--auto` 无人值守时进程优先级同样生效。
- `🧯` **不会被大目录挤爆**：内存看门狗每 5s 采样、每 30s 写一条心跳日志（`进度 3.2M/7.0M，内存 4.1GB（上限 4.0GB）`），到上限**主动安全停止**并把原因写进 R 结论 —— 百万级目录被系统杀进程时既没 panic 也没弹窗，日志只会停在半截；现在不会了。
- `🪟` **表格有界**：结果表只保留最近 5 万行（防界面那一份复制把内存翻倍），明细/导出/产物仍是全量。
- `⏎` **回车即开跑**：搜索框里按回车 = 点「开始」（走同一条路）。
- `🚫` **无控制台黑框**：release 是 Windows GUI 子系统（与 gpu-test 同款 `windows_subsystem`），双击不闪命令行窗口；CLI 模式 `AttachConsole` 借父控制台，cmd/计划任务/管道下 stdout 照旧（重定向句柄会先存后还，`--auto > run.txt` 也能拿到输出）。
- `📦` **安装包**：`just msi`（cargo-wix + WiX v3）/ `just deb`（cargo-deb）；装完自动把配置/日志/产物落到用户目录（`FINDANY_HOME` > exe 目录可写 > 用户目录）。
- `🎨` **深 / 浅主题**：一键切换。
- `agensec` **配置面板收放**：「扫描配置」右上角「收/展」按钮折叠配置；收起时标题与内容全藏，面板只剩「展」按钮（84px 宽），右侧结果区全幅；展开恢复 440px。

## 系统要求

| 依赖 | 版本 | 说明 |
| --- | --- | --- |
| Windows | 10 / 11 | 桌面运行环境（已验证） |
| Linux | 麒麟 V10 / UOS V20 / Ubuntu 18.04+ | 需装 `libgl1 libegl1 libxcursor1 libxi6 libxrandr2 libxinerama1 libxkbcommon0 libxkbcommon-x11-0` |
| Rust | 1.80+ | 仅构建需要；运行时零依赖 |
## 构建

推荐用 **just**（`cargo install just`）——与 etest 同一套命令骨架：

```bash
just                  # 列出全部命令
just doctor           # 环境自检（工具链 / 样例 / 交付材料）
just run              # 本机跑 GUI（debug）
just run-auto         # 无窗口自动化（读程序目录 findany.toml）
just selftest         # 端到端自检 69 条断言（对 doc/etest-log 生产样例）
just parity           # 移植对拍：Rust vs v1 Python（字段 + 批次产物结构）
just check            # cargo check + cargo test
just verify           # 一键全验证：编译检查+自检+界面虚拟化+对拍+产物结构
just dist             # Windows 包 -> dist/findany-v<版本>.zip
just release          # 构建 + 自检 + 对拍 + 打包（发布入口）
```

也可以直接用 cargo：

```bash
cargo build --release
# Windows: target/release/findany.exe   # Linux: target/release/findany
```

依赖来自 crates.io 镜像（见 `.cargo/config.toml`，rsproxy 加速）；`e-utils` 以 path 引用本地仓库（`../e-utils`），与 etest 共用。

> **Windows 构建说明（mimalloc）**：本仓库代码是纯 Rust；需要 C 编译器的只是依赖里的 C 源码 crate——
> 这里唯一一个是 `libmimalloc-sys`（mimalloc 分配器）。它的 `build.rs` 会调 `cc` → MSVC 的 `cl.exe`。
> - 正常做法：用 **VS 的「x64 Native Tools Command Prompt」**（或先 `call vcvars64.bat`）再 `cargo build --release`，无需额外配置。
> - 若 `cl.exe` 报 `命令行 error D8050：无法执行 c1xx.dll（未能将命令行放入调试记录中）`，通常是**当前终端环境变量异常**（实测清空环境变量后同一个 cl 正常）：
>   ① 换一个干净的「x64 Native Tools」窗口重试；② 应急可用 clang-cl（`set CC=<VS 的 clang-cl.exe>`、`set CXX=...`）；
>   ③ 或 `cargo build --no-default-features` 先只跑 Rust 侧（**正式交付包必须带默认 feature**，否则长跑后内存不回落）。

## 运行

双击 **`target/release/findany.exe`** 即启动 GUI（启动时自动隐藏控制台窗口）。命令行：

```bash
findany                                 # GUI（控制台隐藏）
findany --config x.toml                  # GUI + 按 TOML 自动跑「检测→回传→倒计时关」（等价 auto_start=true）
findany --auto --config x.toml           # 无窗口跑完即退（产线无人值守；退出码 0=成功，2=首次生成模板）
findany --selftest doc/etest-log         # 自检 69 条断言（对生产样例，无 GUI）
findany --qa doc/etest-log               # 导出提取结果为 JSON（移植对拍用）
findany --qa-filter doc/etest-log tmp/   # 跑一遍筛选并打印批次目录（产物结构对拍用）
findany --bench D:/logs                  # 压测：目录规模 vs 扫描耗时 vs 界面单帧最坏耗时
findany --panictest --no-dialog          # 崩溃钩子自证：写 logs/crash.txt 后 101 退出（CLI 形态不弹窗）
findany --uitest                         # 验证表格虚拟化：每帧只渲染一屏行（与数据量无关）
```

> 控制台策略：release 版保留 console 子系统，因此 CLI 模式的输出与退出码都能被脚本读到；GUI 模式在启动第一件事就把控制台窗口 `ShowWindow(SW_HIDE)`，用户视角等同无控制台的桌面程序。
>
> **性能**：大目录请用 **release 版本**（`target/release/findany.exe`）——debug 版扫描同样是 2.9 万文件要 30s+，release 只要 3.5s（差距在正则与编码解码未优化）。`just run` 跑的是 debug，仅供界面调试。

全流程日志写 `logs/`（5MB 轮转）：`findany.log`（自动化）/ `findany-gui.log`（界面操作）。

## 使用说明

1. 选择**扫描目录**（「…」浏览）。
2. 输入**关键字**（如 `IT6563`）。
3. 选择**匹配模式**：包含 = 内容含关键字即命中；不包含 = 内容不含关键字即命中。
4. 调整**并发线程数**（1~64）、**扩展名**（逗号分隔，留空=全部）、**编码**、各开关。
5. 点**开始扫描**，右侧实时显示统计与进度，可随时**停止**。
6. 完成弹窗提示，可一键**打开输出目录**。

## 日志解析 / 数据回传（工作模式切换）

顶栏「工作模式」共 **5 档**：通用扫描 / **日志解析** / **数据回传** / 历史结果重传 / SN 在线查询。
老版本那一档「日志筛选 / 回传」已拆开：**解析档只解析、回传档只回传**，两档各看各的配置，互不干扰。
老 `findany.toml` 里 `work_mode = "filter"` 会按「当时是否开了回传」自动迁移成 `parse` / `upload`，产线配置不用手改。

**日志解析**（只解析，不联网）：左侧只有判型 / 倒计时，没有任何回传项；
**数据回传**（解析 .log 后逐台回传）：左侧是判型 + 回传类型 + CLI / SecretKey / 参数 / dry-run 等回传项。

| 配置项 | 说明 | 默认 |
| --- | --- | --- |
| 判型（解析 / 回传两档都有） | 自动识别 / etest(OA3) / etest / e-autotest / 海格旧测试2 / 海格旧测试3 | 自动识别 |
| 回传目标 | **视源客户服务器**（通用 CLI `intunehelper_cli.exe`，参数模板可配）/ **SHJ服务器**（观星台 OA3 过站，内置 `shj-oa3-upload.exe`，站点固定 OA3） | SHJ服务器 |
| 回传类型（仅数据回传档） | 解析出来的判型里哪些参与回传（单选取值，默认只回传 OA3） | etest(OA3) |
| 界面（两档共用） | 与通用扫描**共享**：扫描目录 / 输出目录 / 并发线程数 / 编码 / 文件扩展名 / 选项（递归子目录、留存命中日志）；扫描专属项（关键字 / 匹配模式 / 大小写敏感 / 记录未命中）自动**隐藏** | — |
| 判型规则 | 文件名 `AUTO2`→e-autotest；`IFT-START`/`SN` 前缀→海格旧测试2；`IFT/CLEAN/BURN/FFT/BATTERY/BFT*` 前缀→海格旧测试3；含 `OA3 inject Start`/`<HardwareHash>`→etest(OA3)；首行含 `: e-autotest`→e-autotest；尾部 `R<{`→etest；其余=未知（对齐 heg-admin-log `parse_path_type` 顺序） | — |
| 回传判定 | 退出码 0 且 stdout `status∈{accepted, duplicate_accepted}` 双确认=成功；12=冲突转人工；其余=失败。回传档**必然回传**（界面上没有「启用回传」开关） | — |
| dry-run | 只组包校验四字段，不调上传程序、不碰网 | 开 |
| SHJ 服务端 / 账号 | 与「SN 在线查询」共用 `[shj]` 段（base_url / username / password）；凭证也可用 token 覆盖 | 空 |
| CLI 路径 / SecretKey / 参数模板 | 仅「视源客户服务器」目标显示；空=程序目录 `intunehelper_cli.exe` | 空 |
| 批次号 / 操作员兜底 | 日志里没有 `mo_lot_no` / `worker_no` 时用这里的值 | 空 |
| 超时 / 重试 | 单台上传超时；退出码 21 自动重试（1/2/4s 退避），10/12/20/30 不重试 | 60s / 3 次 |
| 倒计时自动关 | 完成后倒计时归零自动退出程序；弹窗可取消 / 延时 30s / 打开输出目录；**数据为空或回传异常时不关** | 3s，默认关 |
| 界面刷新 | 运行参数里的滑块：扫描/筛选时每隔多久把新结果推一批给表格（0=只在结束时出表） | 200ms |
| 启动后自动运行 | 左侧面板「**自动运行**」分组里的勾选（= `run.auto_start`）：勾上即写入 toml，下次打开程序按当前工作模式自动开跑；展开后同组可设「完成后倒计时」与「归零自动关程序」 | 关 |
| 顶栏 | 只留「保存配置」+「开始」两个按钮（168px 定宽）；收起面板 / 浅色主题 / 运行日志 / 重新载入 全在左侧面板顶部 | — |
| 扫描目录 | 一个输入框：指向**目录**按目录扫描，指向**单个文件**按单文件处理（v2 起取消了 SN 关联 / 单文件专用方案） | 空 |

**回传判定**（移植 etest-core `check_result` 思路，规则可配）：退出码 0 且 stdout `status∈{accepted, duplicate_accepted}` 双确认=成功；退出码 12=冲突转人工（黄）；其余=失败（红）。结果审计落 `out/<时间>/upload-result.csv`（不含 Hash 与 SecretKey）。

**产物**：`out/<YYYY-MM-DD_HH-MM-SS>/` 下按模式分别出：
- **通用扫描**：`scan_result.xlsx`（命中/未命中明细 + 摘要）、命中文件留存；行数超 1 万降级 `scan_result.csv`（列与 xlsx 一致）。
- **日志解析 / 数据回传**：`filter_result.xlsx` + `upload-result.csv`（回传审计，回传档才有内容）+ 提取成功日志留存。

筛选 Excel 明细为**统一模板 36 列**（6 组逻辑排序：识别→设备→网络→OA3→原始→结果，OA3 组含 **HardwareHash 本体** 4000 字符全值）+ 摘要 sheet；**批次自适应**：本批整列全空自动隐藏、列宽按内容自适应、冻结表头+序号/文件列。
另有**按判型动态生成的专属 sheet**（etest(OA3)/etest/e-autotest/海格旧测试2/海格旧测试3 各用各的列集，批内没有的类型不生成；未知类型只落总表兜底）。新判型在 `src/core/logfilter/report.rs::type_templates` 登记即获得专属模板。

## SN 在线查询（SHJ 观星台，第 5 档工作模式）

顶栏「工作模式」切到 **SN 在线查询**：不扫目录、不读日志，直接在检索框里查平台的过站记录。
典型用途：现场只拿到一台机器的 SN / 一批机器的批次号 / 一张工单，要立刻确认「测过没有 / 过没过 / 哪站 / 什么时间」——
不用在共享盘上全量重读日志（分钟级），这里是一次 HTTP、毫秒级返回。

**检索框**：一个输入框，可填 **SN / 批次号 / 工单号**（逗号分隔多个；批次/工单支持 `*` 通配，如 `HEG-YKCBU*`）。
服务端先按 `sn` 查，没有记录再按 `order_no` 查（该参数兼容工单与批次），返回的是**过站记录数组**（一条 = 一个工站的一次测试）。

**查询类型**（都留空 = 全部）：
- **工站**：精确匹配，如 `IFT` / `BFT` / `OA3`
- **测试平台**：按平台名子串过滤，如 `e-autotest`（命中 `e-autotest_v1.2.2`）、`hg-autotest`

**数据类型**：
- **测试数据**（默认）：只出记录表 + `sn_query_result.xlsx`
- **完整日志文件**：逐条调用 `GET /api/pass-query/record/{id}/log`，把原始 `.log` 落到 `out\<批次>\logs\`

**获取后自动导出**：默认勾选（查到记录即写产物；完整日志模式同时落 logs）。

接口契约见 `shj-platform/docs/第三方对接-测试结果接口.md`：登录 `POST /api/auth/shj-login`（MES 账号走 `/api/auth/mes-login`），
查询 `GET /api/pass-query/combined?source=shj&sn=… | order_no=…&limit=<1~10000>`；`records=[]` 表示**没有匹配记录**（正常结论，不是错误）。

| 配置项（`findany.toml` 的 `[shj]`） | 说明 | 默认 |
| --- | --- | --- |
| `base_url` | 服务端地址，**只支持 `http://`**（厂内局域网直连；走 Web 反代时填反代地址） | `http://127.0.0.1:18081` |
| `username` / `password` | 登录账号与口令：SHJ 账号或 MES 账号；口令只存本机 toml（与 `secret_key` 同口径，不进仓库/日志） | 空 |
| `auth_mode` | `auto`（按账号类型自动选入口）/ `shj`（平台本地账号）/ `mes`（客户 MES 账号）。两类账号互斥，用错入口服务端 400 会点名该换的接口，`auto` 按提示自动换一次 | `auto` |
| `sn_list` | 检索词：SN / 批次号 / 工单号，一行一个或逗号/分号分隔；支持 `*` 通配 | 空 |
| `platform` | 查询类型-测试平台（子串匹配；空=全部） | 空 |
| `station` | 查询类型-工站（精确匹配；空=全部） | 空 |
| `data_type` | `test_data` 测试数据 / `full_logs` 完整日志文件 | `test_data` |
| `auto_export` | 获取后自动导出 | `true` |
| `limit` | 每次查询最多多少条记录（1~10000；批次查询建议 10000） | 50 |
| `timeout_sec` | 单次请求超时 | 10 |
| `offline_ok` | `true` = 查询失败不判 FAIL（断网只记日志、不拦产线）；默认 `false`（失败要有人看到） | `false` |

**结果表**（一行一条过站记录）：`检索词 / SN / 结论（已过站·未找到·查询失败）/ 结果（通过·未通过）/ 工站 / 平台 / 批次 / 工单 / 机型 / 方案版本 / 测试账号 / 授权操作员 / 耗时 / 测试时间 / 记录ID / 模拟 / 日志文件 / 说明`。
列定义与 Excel 共用 `src/core/snquery.rs::sn_cols()`（界面与产物不会对不上）；产物 `sn_query_result.xlsx` + 摘要 sheet。

**结论口径**与另三档一致，末尾同样打 `R<...>R`（`opts.mode = "snquery"`）：`在线检索 n 个词：记录 r 条（通过 p / 未通过 f），涉及 SN s 台，未找到 u，查询失败 k[，日志 下载 x / 缺失 y]`；
`status = true` 需「无查询失败 且 至少命中一条记录」（`offline_ok=true` 时查询失败不计入判定）。
`--auto` 无人值守同样支持：`work_mode = "snquery"` 时直接跑在线查询并落产物，退出码 0/1 与 R 结论一致。


## 验收输出（etest `R<...>R` 标准）

运行结束的**最后一行**就是平台可直接校验的结果，格式与 etest-core / e-autotest 完全一致：

```
R<{"content":"提取 6/6（未知 0，跳过 0），回传 成功 6/冲突 0/失败 0，耗时 1.23s，产物 out/2026-09-21_09-02（2026-09-21 09:02:27）","opts":{"api":"None","task":"","init":false,"full":false,"filter":[],"args":[],"command":[],"mode":"filter"},"status":true}>R
```

| 位置 | 内容 |
|---|---|
| stdout | 末尾一行 `R<...>R`（平台抓 stdout 时用） |
| `logs/findany.log` | 诊断行 + **末尾一行 `R<...>R`**（无任何前缀，取最后一条即最新结论） |
| `logs/findany-result.log` | 覆盖写，只留最新一条（`is_check=true` 的 APP 直接读结果文件） |

- `status: true` = 通过；`false` 时 `content` 即失败原因（空数据拦截 / 回传冲突或失败 / 扫描零命中）
- `content` 是可读结论：提取数、未知类型、跳过数、回传成功/冲突/失败、耗时、产物目录、结束时间
- 进程退出码与之一致：`0`=通过，`1`=失败，`2`=首次生成配置模板
- 解析契约同 etest-core `commond.rs::parse_rlog_last`：正则 `R<(?s:.*?)>R` 取**最后一条**，反序列化为 `e_utils::cmd::CmdResult`（`content` / `status` / `opts`）

> 平台侧对接：APP 配置里把 `is_check` 设为 `true`、`filter` 留空（走 `R<...>R` 校验），结果文件指向 `logs/findany.log`；判定只认最后一行。

**自校验 / 移植对拍**（对 doc/etest-log 6 份生产样例）：

```bash
findany --selftest doc/etest-log     # 69 条端到端断言（判型/字段/Excel 产物/dry-run 组包）
powershell -File qa_parity.ps1       # Rust 版 vs v1 Python 版提取结果逐字段对拍
```

Rust 版对拍结果：**6 份样例、507 条 Python 侧字段断言、差异 0**（Rust 侧另有 43 个超集字段）。
参照系取 `legacy/v1-python/`（对拍时用 `git archive HEAD` 从 git 历史导出，不入库）。

## 日志标准

| 运行方式 | 日志文件 | 内容 |
|---|---|---|
| CLI / TOML 自动化（auto_start=true 或 --config x.toml） | logs/findany.log | 启动模式、会话横幅、自动化全流程、异常堆栈 |
| GUI 人工操作 | logs/findany-gui.log | 同上 + 全部界面操作日志（筛选/回传/保存等） |

5MB 自动轮转（.log.1）；旧的 findany-run/startup/crash 散文件已并入标准日志。

## TOML 自动化（检测 → 回传 → 倒计时关）

程序目录放 **`findany.toml`**（或 `findany.exe --config 路径.toml`），`run.auto_start = true` 即启动后自动开跑，完成按倒计时自动关——产线无人值守。

> **首次运行自动生成**：启动时若找不到 toml，程序会输出一份默认模板（含全字段注释）并提示路径；编辑 `root_dir`/`scheme` 后把 `run.auto_start` 改 `true` 即生效。模板已 gitignore（防后续填入的 SecretKey 入库）。
>
> **唯一配置文件**：v2 起 `findany.toml` 就是全部配置（config.json 已取消）。GUI 里改设置**不会自动落盘**：顶栏会亮「● 有改动，点「保存配置」写回」，点「保存配置」才按节合并写回 toml（保留注释与 `run.auto_start` 手工开关，缺失键补齐；**已存在的 toml 从不整体重建**，只有文件不存在时才生成默认模板）。按钮落盘后亮「已保存 ✓」（绿）/「保存失败」（红）1.2 秒。

```toml
[filter]
root_dir = "D:\\logs"          # 扫描根目录（也可指向单个文件）
log_type = "auto"              # auto|etest(OA3)|etest|e-autotest|海格旧测试2|海格旧测试3
recursive = true               # 递归子目录
keyword = "IT6563"             # 通用扫描关键字
mode = "inc"                   # inc 包含 | exc 不包含
extensions = ["txt","log"]     # 扩展名过滤；留空=全部
encoding = "auto"              # auto|utf-8|gbk|gb2312|utf-16|latin-1|ascii
threads = 8                    # 并发线程 1~64
case_sensitive = false
copy_files = false             # 命中文件复制到 out（筛选模式下=留存命中日志）
record_miss = true             # Excel 记录未命中
max_file_mb = 20.0             # 超过视为二进制/超大，跳过
out_dir = ""                   # 输出根目录；空=程序目录 out/

[run]
auto_start = true              # true：启动即自动「检测→回传→倒计时关」
countdown_sec = 3              # 完成后倒计时，归零自动关
auto_close = true

[upload]
enabled = true
dry_run = false                # 上线前先 true 演练
types = ["etest(OA3)"]
cli_path = ""
secret_key = ""
args = "upload --stdin --secret-key ~secret_key~"
timeout_sec = 60
max_retries = 3
```

命令行：`findany.exe --config findany.toml`（不给 `--config` 就用程序目录的 `findany.toml`）。

## 配置

| 配置项 | 说明 | 默认值 |
| --- | --- | --- |
| `root_dir` | 扫描根目录**或单个文件**（GUI 行内「目录…」/「文件…」双按钮；指向文件时按单文件处理，两种工作模式通用） | 空 |
| `keyword` | 要检索的关键字 | `IT6563` |
| `mode` | `inc` 包含 / `exc` 不包含 | `inc` |
| `threads` | 并发线程数 1~64 | `8` |
| `extensions` | 扩展名过滤（逗号分隔，空=全部） | txt,log,csv,md,xml,json,java,cpp,py,ini,cfg,html |
| `encoding` | auto / utf-8 / gbk / utf-16 / ascii | `auto` |
| `case_sensitive` | 大小写敏感 | `false` |
| `recursive` | 递归子目录 | `true` |
| `copy_files` | 将命中文件复制到 out | `false` |
| `record_miss` | 在 Excel 记录未命中文件 | `true` |
| `out_dir` | 输出根目录 | 程序目录下 `out/` |
| `max_file_mb` | 超过视为超大/二进制并跳过 | `20` |
| `ui_refresh_ms` | 界面实时渲染间隔(ms)，0=只在结束时出结果 | `200` |
| `name_filter` | **文件名包含**（子串，不分大小写）：空=不过滤，和 `extensions` 是「与」关系 | 空 |
| `throttle_ms` | **每批之间的休眠(ms, 0~5000)**：给 CPU/磁盘/网络盘让路 | `0` |
| `max_files` | **最多处理多少个文件(0=不限)**：防目录跑飞（没配时程序自己也有一道 100 万硬上限） | `0` |
| `mem_limit_mb` | **内存上限(MB)**：到上限**主动安全停止**（不是被系统挤爆）；`0`=自动取物理内存 90% | `0` |
| `batch_dirs` | **按一级子目录分批跑**：内存只跟最大子目录有关；整轮一条 R，带批次汇总 | `false` |
| `batch_name_filter` | 分批时只挑名字含该段的子目录 | 空 |
| `process_priority` | **进程优先级** `normal` / `below_normal` / `idle`（仅 Windows 生效） | `normal` |

### 服务器上跑：压资源的三档开关

```toml
[filter]
threads = 2          # 并发线程：1~4 足够，别把服务器 CPU 吃满anthrottle_ms = 100   # 每批之间让 100ms：CPU 占用与磁盘/网络盘 IO 突发都会明显降下来
max_files = 5000     # 目录跑飞时的保险丝（0=不限）

[run]
process_priority = "below_normal"   # 或 idle：Windows 会把它的 CPU/IO 优先级降到生产任务之下
```

也可以直接命令行临时压：`findany.exe --auto` 前用 `start /low /wait findany.exe --auto`（Windows）或 `nice -n 19`（Linux）。

> 注意：`process_priority` 只在**进程启动时**生效（改完重启程序）；`throttle_ms`/`max_files`/`threads` 下次运行即生效。

配置持久化到 **`findany.toml`**（唯一配置文件，程序目录下）：启动加载，**只在点「保存配置」时写回**（没有自动保存；已存在的文件不会被整体重建）。

## 输出

```
<程序目录>/out/
 └─ <YYYY-MM-DD_HH-MM-SS>/        # 本次批次（同秒自动加序号，不覆盖）
     ├─ scan_result.xlsx          # 通用扫描：明细（含「包含状态」）+ 摘要
     ├─ scan_result.csv           # 行数超 1 万时的降级明细（列同 xlsx）
     └─ {目录}/{文件}             # 只有「命中」文件（勾选「复制到 out」才复制）
```

扫描明细列：序号、相对路径、目录、扩展名、**包含状态（命中 / 未命中 / 跳过）**、命中行号、命中行内容、匹配计数、大小、修改时间、编码、跳过原因、绝对路径。
摘要 sheet 另写文件总数、命中文件、未命中文件、跳过文件、关键字 / 匹配模式 / 大小写敏感等口径；「Excel 记录未命中」不勾时明细只留命中行（摘要仍按全量统计）。

## 日志

程序日志统一写入 `logs/`（`logs/` 已 gitignore），按运行方式分文件（5MB 自动轮转）：

```
logs/
 ├─ findany.log          # CLI / TOML 自动化运行
 └─ findany-gui.log      # GUI 人工操作
```

## 打包分发

Rust 版无需 PyInstaller 之类打包工具，产物就是单文件可执行程序：

```bash
just dist          # Windows 包 -> dist/findany-v<版本>.zip
just dist-linux    # Linux 包   -> dist/findany-v<版本>-linux.tar.gz（需在 Linux 上先 just build-linux）
```

包内清单（Windows 包，zip 约 58MB —— 回传 CLI 35MB、Mesa 软件 OpenGL 兜底约 59MB（压缩后占比小），本体 13.9MB）：

```
findany-v2.1.0/windows/
 ├─ findany.exe             # 13.9MB 单文件，无运行时依赖
 ├─ findany.toml            # 自动化模板（与程序内 DEFAULT_TOML 逐字一致，含注释）
 ├─ shj-oa3-upload.exe      # SHJ 回传程序（OA3 过站）
 ├─ README.md
 └─ LICENSE
```

> 产线部署：整包解压到任意目录，双击 `findany.exe` 即用；要无人值守就把 `findany.toml` 的 `root_dir` 填好、`run.auto_start` 改 `true`。`logs/` / `out/` 首次运行自动生成。

### 安装包（MSI / deb，骨架照 etest）

```bash
just msi    # Windows 安装包 -> dist/findany-<版本>-x86_64.msi（cargo-wix + WiX Toolset v3）
just deb    # Linux 安装包   -> dist/findany_<版本>_amd64.deb（cargo-deb，需先有 Linux 产物）
just release # 构建 + 自检 + 对拍 + zip + MSI（缺 WiX 自动跳过；有 Linux 产物则连 deb）
```

| 安装包 | 装到哪 | 配置/日志/产物落哪 |
|---|---|---|
| MSI（Windows） | `Program Files\findany\bin`（并把 bin 加进 PATH） | `%LOCALAPPDATA%\findany`（Program Files 普通用户写不了，程序自己换到用户目录） |
| deb（Linux） | 本体 `/usr/lib/findany/findany.bin`，启动器 `/usr/bin/findany` | 启动器把 `FINDANY_HOME` 指到 `~/.findany`（并播种一份默认 `findany.toml`） |

程序目录的解析顺序：环境变量 `FINDANY_HOME` > 可执行文件所在目录（可写时）> 用户目录（Windows `%LOCALAPPDATA%\findany`、Linux `~/.local/share/findany`）。
所以安装包装好后双击即用，不需要额外配环境变量；便携版（解压即用）行为不变，配置/日志仍在 exe 旁边。

> 缺工具链时按提示装：`cargo install cargo-wix` + `winget install --id WiXToolset.WiXToolset`（仅 MSI 用）、`cargo install cargo-deb`（仅 deb 用）；`just doctor` 会逐项报缺什么。
  Windows 上交叉打 deb 需要 `cargo install cargo-zigbuild` + zig，然后 `cargo zigbuild --release --target x86_64-unknown-linux-gnu`。

### 控制台窗口（打包版不再闪黑框）

release 版是 **Windows GUI 子系统**（`#![cfg_attr(..., windows_subsystem = "windows")]`，与 gpu-test / heg-os-active2 同款）：双击不再弹命令行窗口；
命令行模式（`--auto` / `--selftest` / `--qa` / `--uitest` / `--bench`）启动时按 gpu-test / e-log 的做法 `AttachConsole` 挂父控制台，
cmd / 计划任务 / 管道下照样能看到 stdout（重定向到文件前会先把调用方给的句柄放回去，所以 `findany.exe --auto > run.txt` 也能拿到输出）。
debug 版仍是控制台子系统（`cargo run` 直接看输出），GUI 启动时把控制台窗口藏掉。

## 目录结构

```
findany/
 ├─ justfile              # 构建 / 打包 / 验证命令（just，参考 etest/justfile 同一套骨架）
 ├─ Cargo.toml            # Rust 工程（v2.0 起）
 ├─ src/
 │   ├─ main.rs           # 入口：GUI / --auto（无窗口自动化）/ --selftest / --qa
 │   ├─ core/             # 纯逻辑层（无 UI 依赖，可独立测试）
 │   │   ├─ app_dir.rs    # 程序目录 + 文件日志（5MB 轮转）
 │   │   ├─ auto_run.rs   # TOML 自动化编排（检测→回传→倒计时关）
 │   │   ├─ config.rs     # 配置模型（字段 ↔ findany.toml 分区）与校验
 │   │   ├─ exporter.rs   # Excel（摘要 + 明细）/ CSV 降级 / 命中文件落盘
 │   │   ├─ scanner.rs    # 并发扫描引擎（rayon）+ 编码探测 + 产物
 │   │   └─ logfilter/    # 日志筛选与回传
 │   │       ├─ types.rs       # 判型（对齐 heg-admin-log parse_path_type 顺序）
 │   │       ├─ extractors.rs  # 字段提取（OA3/etest/e-autotest/海格旧测试2、3）
 │   │       ├─ uploader.rs    # 通用 CLI 回传（超时/重试/双确认判定）
 │   │       ├─ engine.rs      # 编排（提取→回传→批次产物）
 │   │       ├─ report.rs      # filter_result.xlsx + upload-result.csv 审计
 │   │       └─ autoconfig.rs  # findany.toml 唯一读写入口（解析/生成/合并回写/老档自愈）
 │   └─ ui/               # egui 界面层
 │       ├─ app.rs        # 顶栏 / 配置面板（可收放）/ 结果表 / 日志条 / 完成倒计时
 │       └─ theme.rs      # 深/浅主题 + 中文字体装载
 ├─ tests/                # 移植对拍脚本（qa_reference.py / qa_compare.py / qa_artifacts.py）
 ├─ qa_parity.ps1         # 一键对拍（Rust vs Python：字段 + 批次产物结构）
 ├─ doc/                  # 生产样例日志 + 交付 SOP
 ├─ plan/                 # UI 样板 + 方案规范 (ui-mockup.html, spec.md)
 ├─ findany.toml          # 唯一配置文件（首次运行自动生成模板；已 gitignore）
 ├─ logs/                 # 运行日志（已 gitignore）
 ├─ out/                  # 输出根
 └─ dist/                 # just dist 打包产物（findany-v<版本>.zip）
```

（`git log` 可查，`app.py` / `sonar/`）。`tests/qa_reference.py` 依赖该实现做对拍，如需运行对拍请 `git show <v1 提交>:app.py` 取回旧版或检出对应 tag。

## 发布到 GitHub / Gitee（SSH）

本项目支持双远端发布（GitHub + Gitee），通过 **SSH** 推送。先在两平台建好同名空仓库（`findany`），并配置 SSH 公钥：

```bash
# 1. 生成 SSH 密钥（回车三次即可，已有则跳过）
ssh-keygen -t ed25519 -C "you@example.com"

# 2. 查看并复制公钥
cat %USERPROFILE%\.ssh\id_ed25519.pub

# 3. 到 GitHub / Gitee 设置 → SSH Keys → 添加该公钥
```

仓库里已配好两个远端（**当前是占位地址 `YOUR_USER`，推送前必须改成你自己的**），手动推送：

```bash
git init
git branch -M main
git add -A
git commit -m "init: findany v1.0"

# GitHub（SSH）
git remote add origin git@github.com:<你的用户名>/findany.git
# Gitee（SSH）
git remote add gitee  git@gitee.com:<你的用户名>/findany.git

git push -u origin main
git push -u gitee  main
```

> 用途说明：
> - SSH 方式推送，无需每次输入账号密码，需先在本地 `ssh-keygen` 生成密钥并在两端添加公钥。
> - 若提示 `Permission denied (publickey)`，检查公钥是否已添加、`ssh -T git@github.com` 是否能通。
> - `build/`、`dist/`、`out/`、`findany.toml`、`legacy/`、`target/`、`__pycache__` 已写入 `.gitignore`，不会提交。

## 版本要点（v2.2.0 正式版）

> 业主明文批准（2026-12-18）：「打包正式版本 并上传github」。

### 相对 v2.1.0 的主要变化
- **五模式工作台**：扫描 Scan / 解析 Parse / 数据回传 Upload / 历史重传 Retry / SN 在线查询 SnQuery；
  统一登录页 + 整页配置（左侧通用配置/五模式），切换模式登录态不丢；配置页/主界面统一「保存配置」。
- **SHJ 过站上报对接**（内置 `shj-oa3-upload.exe`，按《对接规范-过站上报》v1.1）：
  - 默认工站名 `OA3`、工站码 `SHJ001`（可配置，留空=跟随日志工位任务/不上报）；批次号、操作员可兜底。
  - OA3 回传带测试项：`filter_result.xlsx`「明细」42 列，含 测试耗时ms / 测试项明细 / OA3汇总项 /
    JSON耗时s / OA3日志路径 / OA3汇总项合成；历史重传读回测试项与解析字段，老 xlsx 用表内 OA3 列合成。
  - 上报 `details.apps` = OA3 汇总项 → 18 个 findany 解析字段项（`source=findany-parse`：OA3结果、ProductKeyID、
    PKState、ProductKey、Hash长度、Hash SHA-256、HardwareHash、注入开始、注入结束、Baseboard、批次号、工位任务、
    JSON状态、JSON res_value、JSON耗时s、OA3日志路径、OA3汇总项合成、项目版本）→ 原始测试项（平台核心项保留）；
    `test_result` 取 OA3 汇总状态。
  - `dedup_key = findany:<工站小写>:<SN>`：不重放历史 FFT 旧记录，同一工站重传幂等。
  - 原始 `.log` 随记录上传（数据回传逐台带 `log_dir`；历史重传从 xlsx「摘要」的「扫描目录」找回原始日志）。
  - 回传状态三色：已过站（绿）/ 已存在记录（黄，含重复过站 300）/ 过站失败（红，含缺核心项、工站码/SN/批次拦截原文）；
    回传明细列悬浮可看 record_id / log_status / message；支持多目标（视源客户服务器 / SHJ）。
  - 登录一次换 token 复用给 SHJ CLI（不动视源 SecretKey）；配置页保存密码可下次自动登录。
- **SN 在线查询**：通用检索（SN/批次/工单）+ 平台/工站/数据类型过滤，失败原因可见，结果自动导出 xlsx，
  可下载原始日志；空字段（null）容错。
- 校验：单测 41/41；`--selftest` 166 项 / 165 通过（1 项既存失败：`doc/etest-log/mcu` 旧样例 unknown=284）；
  `--uitest` 通过；包内冒烟 exit 0。

## 版本要点（v2.2.0-beta.27）

### OA3 过站：测试项追加「findany 解析项」（保留核心项）
- `details.apps` 顺序：`OA3` 汇总项 → **OA3 解析字段项** → 原始测试项（核心项仍在，平台质量门禁照常通过）。
- 追加的解析项（`source=findany-parse`，状态随 OA3 汇总状态 Pass/Fail）：
  OA3结果、ProductKeyID、PKState、ProductKey、Hash长度、Hash SHA-256、HardwareHash、注入开始、注入结束、
  Baseboard、批次号、工位任务、JSON状态、JSON res_value、JSON耗时s、OA3日志路径、OA3汇总项合成、项目版本。
- 数据回传：payload 增加 parse 字段映射；`task_tag` 单独传，`工位任务` 不被配置的工站名覆盖。
- 历史重传：xlsx「明细」新增 `JSON耗时s` / `OA3日志路径` / `OA3汇总项合成` 3 列（共 42 列），重传时解析项直接读回。
- 「解析项」不替代核心项：平台 OA3 核心项校验仍由原始测试项满足。

## 版本要点（v2.2.0-beta.26）

### OA3 过站：幂等键加 `findany:` 命名空间 + 历史重传找回原始日志
- 内置 `shj-oa3-upload.exe` 的 `dedup_key` 改为 `findany:<工站小写>:<SN>`：
  老版本不论工站一律写 `oa3:<SN>`，导致 OA3 上传撞到历史 FFT 记录的幂等键、重放出旧记录（工站/测试项都不是本次解析的数据）。
  新键按工站区分且不撞历史键；同一工站重传仍是同一个键（幂等）。
- 历史结果重传：从 xlsx「摘要」的「扫描目录」+ 明细 rel_path 找回原始 `.log`，重传时一起上传原始日志。

## 版本要点（v2.2.0-beta.25）

### 回传类型 OA3：过站上报带 filter_result.xlsx 的测试项数据 + 默认工站 OA3 / 工站码 SHJ001
- `filter_result.xlsx`「明细」新增 3 列：`测试耗时ms`（duration_ms）、`测试项明细`（apps_json）、`OA3汇总项`（oa3_item_json）。
- 历史结果重传读回这些列 → 原样进 `details.apps` / `details.oa3.summary_item`，`test_result` 取 OA3 汇总项状态；
  老产物没有这 3 列时，用表内已有的 OA3 列（JSON状态 / JSON res_value / OA3日志路径）合成 OA3 汇总项上传。
- 默认工站名 `OA3`、工站码 `SHJ001`（`[upload] station_name` / `station_code`，配置文件模板同步）；
  清空仍可「跟随日志工位任务 / 不上报工站码」。

## 版本要点（v2.2.0-beta.24）

### 数据回传 SHJ 目标新增「工站名 / 工站码」配置
- 配置页 → 数据回传 / 历史结果重传 → SHJ 区：新增「工站名」「工站码」两个输入框。
- **工站名**（`[upload] station_name`）：填了强制作为上报的 `station_name`（必须命中平台「工站 → MES 连接映射」）；
  留空 = 跟随日志自己的「工位任务」`task_tag`（如 FFT / IFT / OA3），日志没有才回落 OA3。
- **工站码**（`[upload] station_code`）：填了随上报带 `details.legacy.station_code`（平台会与映射核对，填错被 300 拦截）；
  留空 = 不上报（平台不核对）。
- 内置 `shj-oa3-upload.exe` 同步更新（把 payload 的 `station_code` 写进 `details.legacy.station_code`）。
- 配置模板同步：`[upload]` 段新增 `station_name` / `station_code` 两行。

## 版本要点（v2.2.0-beta.23）

### 「重复过站」质量拦截改判为「已存在记录」（黄）
- 平台 HTTP 300 的拦截文案若为「已有过站记录 / 重复过站已拦截」（规范 §4.3），
  回传状态显示 **已存在记录（黄）**，不再显示「过站失败（红）」；不算回传失败、不判 FAIL。
- 其它 300（未映射 / 缺工站编码 / 未绑定 MES / 缺核心项）仍是 **过站失败（红）**。
- 平台原文（【过站拦截】…）照旧保留在「回传错误 / 回传明细」里。

## 版本要点（v2.2.0-beta.22）

### 对接《SHJ 过站上报规范 v1.1（2026-12-17）》
- 工站不再钉死 OA3：`station_name` 取日志「工位任务」`task_tag`（FFT/IFT/OA3…），缺失才回落 `--station OA3`。
- `dedup_key` 按工站区分：`<工站小写>:<SN>`（OA3 即 `oa3:<SN>`）。
- 幂等重放（HTTP 200 返回旧记录）：CLI 按记录 `created_at` 早于本次请求识别 → `duplicate_accepted`（界面「已存在记录」黄），不再覆盖原记录日志。
- 质量拦截 HTTP 300：CLI 退出码 12（终态不重试），findany 显示「过站失败」并原样展示平台【过站拦截】文案。
- `details.legacy` 补 `product_model`，`order_no` 优先取 payload。

## 版本要点（v2.2.0-beta.15）

### 回传目标支持多选：同一批同步回传多个服务器
- 数据回传 / 历史结果重传的「回传目标」改成两个复选框：视源客户服务器 / SHJ服务器，可都勾。
- 同一台依次发给每个勾选的目标；结果合并：任一失败即失败（错误里带目标名），全成功才成功。
- 配置里写 `upload_target = "intunehelper,shj"`（逗号分隔），老配置单值照常可用。
- 勾哪个目标就显示哪个目标的参数（CLI/SecretKey/参数模板 或 批次/操作员兜底/凭证）。

## 版本要点（v2.2.0-beta.11）

### 主界面只留必要搜索；全部配置迁进「登录后」的项目配置
- 左侧面板精简为：目录/检索词 + 判型或工站/平台 +「项目配置…」入口（其余项全部移走）。
- 顶栏「配置」= 登录 + 项目配置：**未登录只显示登录表单**；登录成功后窗口里才展开全部配置
  （扫描目标/文件类型、判型、回传目标与参数、运行参数、自动运行、在线检索参数等）。
- 配置的解锁条件是 SHJ 账号登录；退出登录后配置区重新锁上。

## 版本要点（v2.2.0-beta.10）

### 新增「配置」界面：SHJ 账号口令登录一次，检索与回传共用登录态
- 顶栏新增「配置」按钮，打开配置窗口：SHJ 服务端 / 账号 / 口令 / 认证方式 +「登录」「退出登录」+ 登录态显示。
- 登录成功后 token 存在内存会话里：**在线检索不再每轮重新登录**，检索面板只显示登录状态（未登录会引导去配置）。
- 回传目标选「SHJ服务器」时同样复用这个登录态（令牌直接给 `shj-oa3-upload.exe`）；「视源客户服务器」目标仍用自己的 SecretKey。
- 改了服务端地址或账号后登录态自动失效并提示重登（改口令不影响当前会话）。

> 同批修复（beta.8 / beta.9）：检索失败时把原因（登录失败 / 地址不可用 / 查询报错）写进结论与表格行；
> 兼容 combined 响应里的 `null` 字段（批次查询曾被误报「查询失败」）；被「最多记录数」截断时结论提示「平台共 N 条」。

## 版本要点（v2.2.0-beta.7）

### 回传目标恢复两个：视源客户服务器 / SHJ服务器
- 面板「回传目标」下拉：**视源客户服务器**（intunehelper_cli，通用 CLI）/ **SHJ服务器**（OA3 过站）。
- 选视源客户服务器时显示 CLI 路径 / SecretKey / 参数模板；选 SHJ服务器时显示服务端/账号/批次操作员兜底。
- 打包同时带 `intunehelper_cli.exe` 与 `shj-oa3-upload.exe`。

## 版本要点（v2.2.0-beta.5）

### 回传目标只保留「SHJ服务器」
- 去掉 intunehelper 目标与相关界面项（CLI 路径 / 参数模板 /「启用回传」已无意义）：面板固定显示「回传目标：SHJ服务器」。
- 老 `findany.toml` 里 `[upload] target = "intunehelper"` 加载即迁移成 `shj`，配置不用手改。
- 打包不再带 `intunehelper_cli.exe`（体积减小）；只带 `shj-oa3-upload.exe`。

## 版本要点（v2.2.0-beta.4）

### SN 在线查询改成「通用检索 + 结果筛选 + 数据类型」
- 检索：一个输入框查 **SN / 批次号 / 工单号**（`*` 通配），返回**过站记录数组**；去掉「从文件导入 SN」「清空清单」。
- 查询类型：**工站**（精确）+ **测试平台**（子串，如 e-autotest / hg-autotest），留空 = 全部。
- 数据类型：**测试数据**（记录表 + xlsx）/ **完整日志文件**（逐条下 `GET /api/pass-query/record/{id}/log` 到 `out\<批次>\logs\`）。
- **获取后自动导出** 默认开：查到记录即写 `sn_query_result.xlsx`；完整日志模式同时落盘原始 `.log`。
- 底层接口从 `/api/client/sn-results`（只按 SN）换成 `/api/pass-query/combined`（SN / 工单 / 批次 + 分页）。

## 版本要点（v2.2.0-beta.3）

### 回传目标：SHJ服务器（OA3 过站）
- 「数据回传 / 历史结果重传」面板固定显示「回传目标：SHJ服务器」（后续版本已去掉 intunehelper 目标）。
- 内置 `shj-oa3-upload.exe`（stdin payload → `POST /api/test-records`），站点**固定 OA3**；
  服务端 / 账号口令复用 `[shj]` 段（与 SN 在线查询同一份），凭证也可用 token 覆盖。
- 回传内容：OA3 关键内容（ProductKeyID / HardwareHash / Baseboard）+ SN + 批次号（`mo_lot_no`，缺失用 `[upload] lot_no` 兜底）
  + 操作员（`worker_no`，缺失用 `[upload] operator` 兜底）+ 测试项明细（`apps_json` / `oa3_item_json`）。
- `dedup_key = oa3:<SN>`：同一台机器重复回传不会重复入库（服务端幂等）。

## 版本要点（v2.2.0-beta.2）

### 日志筛选拆成「日志解析」+「数据回传」两档
- 原来一档里混着「判型 / 扫目录 / 留存日志」和「CLI / SecretKey / dry-run / 重试」两套配置，容易点错。
  现在 **数据回传** 只显示回传项、**日志解析** 只显示解析项，两档各存各的 `[modes.parse.*]` / `[modes.upload.*]`。
- 解析档**永不回传**（`secret_key` 留空也能跑）；回传档**必然回传**（不再有「启用数据回传」开关）。
- 老 `work_mode = "filter"` 自动迁移：当时开了回传 → `upload`，没开 → `parse`；老 `[modes.filter.*]` 作为两档的回落值读取，产线配置不用手改。
- R 结论拆口径：解析档打 `解析 提取 n/m …`，回传档打 `提取 n/m … 回传 成功/冲突/失败`，重传档沿用原口径。

## 版本要点（v2.1.0 正式版）

由 `v2.0.1-beta.1` 验证通过后转正（业主批准）。

### 通用扫描产物区分命中 / 未命中
- 扫描产物独立为 `scan_result.xlsx`（超 1 万行降级 `scan_result.csv`），明细自带「包含状态 = 命中 / 未命中 / 跳过」、命中行号/内容、匹配计数、跳过原因。
- 摘要写入文件总数、命中 / 未命中 / 跳过数；`--auto` 结论写明命中数，**零命中判 FAIL**。
- 「Excel 记录未命中」不再失效；「复制命中文件到 out」只复制命中文件，不再把未命中一起拷进批次目录。
- 分批扫描的命中 / 未命中计数跨批累加。

## 版本要点（v2.0.0 完结版）

### 多模式彻底隔离
「通用扫描 / 日志解析 / 数据回传 / 历史结果重传 / SN 在线查询」各模式的**配置与结果各自独立**：切模式时左侧栏数据（含扫描目标目录）、表格行、进度节点、目录索引整份切换，互不覆盖；`findany.toml` 里每模式一段（`[modes.<模式>.*]`），顶层段仍是「当前模式」的镜像，`--auto` 与老工具读到的东西不变。

### 大目录：先统计、可续跑、按清单跑
- **目录统计索引**：开跑前先把目录树统计清楚（`_index_<指纹>.jsonl` + `completed` 标记），**统计完成即落盘复用 —— 下次开始一步遍历都不做**；统计被打断也能接着数。
- **文件夹级续跑**：每跑完一个文件夹就记标记，续跑整份跳过；路径比较统一规范化（大小写 / 正反斜杠），不会因为路径写法变了就整批重跑。
- **清单驱动处理**：统计完成后按清单逐目录跑，省掉一整遍全树遍历（新增目录需「从头开始」重新统计）。
- 界面显示「目录（已统计 / 统计中）：N（子目录 M）」与统计出的真实文件总数。

### 历史结果重传（`filter_result.xlsx`）
- 判定口径：**只按「OA3 必需字段是否齐全」**（SN / ProductKeyID / HardwareHash / Baseboard）—— 不看上次回传状态、也不看判型名；字段齐全就重新回传，缺字段跳过。
- **跳过的不写回原文件**；只有真正回传过的行才写回，写回前自动留 `.bak-时间戳` 备份。
- **逐台实时计数**：回传过程中「成功 / 冲突 / 失败」一台一变；文件级状态写明「完成（写回 N 格）」「跳过 N 台（…未写回）」。
- 目标目录就用「扫描目标」里的路径（递归找所有 `filter_result.xlsx`），不再单独弹选目录框。

### 回传链路加固
- CLI 的 **stdout / stderr 各自独立线程读取 + 超时保护**：即使 CLI 是启动器（子进程继承管道导致 EOF 永不出现）也不会把整批卡死。
- CLI 应答（含 `error_code` / `message`）写回「回传错误」列，失败原因一眼可见；读不动 / 写不动的文件记入 `_bad_files.txt`。
- 写回**原子化**（写临时文件 → 校验 → rename 替换）、先探可写、进度节点原子写；内存到上限主动安全停。

### 界面
- 结果表的**「目录」列可点**：点一下直接用资源管理器打开该批次目录。
- 运行中**持续重绘**（修掉「界面空闲 → 后台被有界通道堵住 → 双方互等」的假死）。
- 批次目录名精确到**秒**（同分钟几百批时不再逐个探测）。

## 路线图（v0.3.0）

- **新增日志筛选类型 TP100**（待提供样本后接入提取器与导出模板）。
- **新增「服务器 / 数据库」模式**：从数据库侧导出数据（优先 **e-autotest** 与 **etest** 数据库），**只对接 etest-core**。

## 许可证

[MIT](LICENSE)
