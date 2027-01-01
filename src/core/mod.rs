//! findany 纯逻辑层（无 UI 依赖，可独立测试）
pub mod app_dir;
pub mod auto_run;
pub mod config;
pub mod exporter;
pub mod logfilter;
pub mod lru_pool;
pub mod mem_guard;
pub mod result;
pub mod scanner;
/// SHJ 观星台客户端自动更新（与 shj-client 同方案）
pub mod selfupdate;
/// SHJ 观星台在线测试结果查询（按 SN 直查，不扫日志目录）
pub mod snquery;
