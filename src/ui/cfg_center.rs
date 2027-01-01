//! 配置中心：左导航 + 右内容布局；密码保护（argon2，弹窗登录）+ 服务器栏（本地数据库维护）。
use eframe::egui;

use crate::config::theme::Theme;

use super::app::App;

/// 配置分组导航（左栏）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CfgTab {
  #[default]
  Template,
  Mes,
  Printer,
  Scale,
  Barcode,
  Production,
  Server,
  Password,
  Theme,
  Log,
  /// SHJ 观星台在线测试结果（打包前「测过没有 / 过没过」）
  Shj,
}

impl CfgTab {
  fn all() -> [(CfgTab, &'static str); 11] {
    [
      (CfgTab::Template, "🎨 模板"),
      (CfgTab::Mes, "🔌 MES"),
      (CfgTab::Printer, "🖨 打印机"),
      (CfgTab::Scale, "⚖ 称重"),
      (CfgTab::Barcode, "🔢 条码规则"),
      (CfgTab::Production, "🏭 生产"),
      (CfgTab::Server, "🗄 服务器"),
      (CfgTab::Password, "🔑 修改密码"),
      (CfgTab::Theme, "🎨 主题 / 外观"),
      (CfgTab::Log, "📝 日志"),
      (CfgTab::Shj, "🛰 在线测试（SHJ）"),
    ]
  }
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
  if !app.auth_ok {
    // 登录已改为弹窗形式（app.rs show_login_dialog）；此处仅显示占位引导
    ui.heading("配置中心 · 未登录");
    ui.colored_label(
      egui::Color32::from_rgb(0xf5, 0x9e, 0x0b),
      "请在弹出的登录窗口输入密码（仅 IT/工艺工程师可进入）",
    );
    ui.label("配置中心加密码保护，对接 e-autotest2 数据库账号接口（argon2）");
    ui.separator();
    if ui.button("打开登录").clicked() {
      app.login_open = true;
    }
    return;
  }
  editor(app, ui);
}

/// 左右布局：左导航列表 + 右内容区
fn editor(app: &mut App, ui: &mut egui::Ui) {
  let palette = app.theme.palette();
  ui.horizontal(|ui| {
    ui.heading("配置中心");
    ui.separator();
    ui.label(
      egui::RichText::new("左选分组，右侧修改；保存后写回配置文件（路径见底部）并即时生效")
        .size(12.0)
        .color(palette.text_dim),
    );
  });
  ui.separator();

  // ── 左导航（分组列表，选中高亮）──
  egui::Panel::left("cfg_nav")
    .resizable(false)
    .exact_size(168.0)
    .show(ui, |ui| {
      ui.add_space(4.0);
      for (tab, label) in CfgTab::all() {
        let selected = app.cfg_tab == tab;
        let mut btn = egui::Button::new(egui::RichText::new(label).size(14.0))
          .min_size(egui::vec2(ui.available_width() - 8.0, 34.0));
        if selected {
          // 选中：品牌色底高亮
          btn = btn
            .fill(palette.brand)
            .stroke(egui::Stroke::new(1.0, palette.border2));
        }
        if ui.add(btn).clicked() {
          app.cfg_tab = tab;
        }
        ui.add_space(2.0);
      }
      ui.separator();
      ui.label(
        egui::RichText::new("修改后务必点右下「💾 保存配置」")
          .size(11.0)
          .color(palette.text_dim),
      );
    });

  // ── 右内容区（按分组渲染）──
  egui::CentralPanel::default().show(ui, |ui| {
    egui::ScrollArea::vertical()
      .id_salt("cfg_content")
      .auto_shrink([false, false])
      .show(ui, |ui| {
        match app.cfg_tab {
          CfgTab::Template => render_template(app, ui),
          CfgTab::Mes => render_mes(app, ui),
          CfgTab::Printer => render_printer(app, ui),
          CfgTab::Scale => render_scale(app, ui),
          CfgTab::Barcode => render_barcode(app, ui),
          CfgTab::Production => render_production(app, ui),
          CfgTab::Server => render_server(app, ui),
          CfgTab::Password => render_password(app, ui),
          CfgTab::Theme => render_theme(app, ui),
          CfgTab::Log => render_log(app, ui),
          CfgTab::Shj => render_shj(app, ui),
        }
        ui.separator();
        bottom_actions(app, ui);
      });
  });
}

// ===== 各分组内容 =====

fn render_template(app: &mut App, ui: &mut egui::Ui) {
  section(ui, "🎨 模板（共享盘）", |ui| {
    ui.label("共享盘根路径");
    ui.text_edit_singleline(&mut app.cfg.template.share_root);
    ui.label("铭牌通配");
    ui.text_edit_singleline(&mut app.cfg.template.nameplate_glob);
    ui.label("包装盒通配");
    ui.text_edit_singleline(&mut app.cfg.template.box_glob);
    ui.label("外箱通配");
    ui.text_edit_singleline(&mut app.cfg.template.outer_glob);
    ui.label("外箱序列号集合通配");
    ui.text_edit_singleline(&mut app.cfg.template.snset_glob);
  });
}

fn render_mes(app: &mut App, ui: &mut egui::Ui) {
  section(ui, "🔌 MES", |ui| {
    let palette = app.theme.palette();
    // ── 环境 + 模式（一行搞定）──
    ui.horizontal(|ui| {
      ui.label("环境");
      egui::ComboBox::from_id_salt("mes_env")
        .selected_text(app.cfg.mes.env.label())
        .show_ui(ui, |ui| {
          for e in crate::config::MesEnv::all() {
            let picked = app.cfg.mes.env == e;
            if ui.selectable_label(picked, e.label()).clicked() && !picked {
              app.switch_mes_env(e);
            }
          }
        });
      ui.checkbox(&mut app.cfg.mes.enable_real, "真实 MES");
      if app.cfg.mes.enable_real {
        ui.colored_label(palette.pass, "真实接口");
      } else {
        ui.colored_label(palette.warn, "Mock 假数据（演示/无网）");
      }
    });
    ui.horizontal(|ui| {
      if ui.button("🔍 连接自检").clicked() {
        if app.cfg.mes.enable_real {
          app.mes_self_check();
        } else {
          app.toast("先勾选「真实 MES」再自检");
        }
      }
      if ui.button("📄 批次软件信息表").clicked() {
        app.query_soft_info();
      }
      if !app.cfg.mes.has_profile(app.cfg.mes.env) {
        ui.colored_label(palette.warn, "当前环境未配置（Mock 模式可留空）");
      }
    });
    ui.separator();
    // ── 站点 ──
    ui.horizontal(|ui| {
      ui.label("站点名");
      ui.add(egui::TextEdit::singleline(&mut app.cfg.mes.station_name).desired_width(110.0));
      ui.label("站号");
      ui.add(egui::TextEdit::singleline(&mut app.cfg.mes.station_code).desired_width(80.0));
    });
    // ── 域名 ──
    ui.label("Prod / Sys 域名");
    ui.horizontal(|ui| {
      ui.add(
        egui::TextEdit::singleline(&mut app.cfg.mes.prod_url)
          .desired_width(270.0)
          .hint_text("Prod 域名"),
      );
      ui.add(
        egui::TextEdit::singleline(&mut app.cfg.mes.sys_url)
          .desired_width(270.0)
          .hint_text("Sys 域名"),
      );
    });
    ui.label("前端 API 根（投料单 / 组件关联 / 包装完工数）");
    ui.text_edit_singleline(&mut app.cfg.mes.front_url);
    // ── 账号 ──
    ui.label("账号 / 密码");
    ui.horizontal(|ui| {
      ui.add(
        egui::TextEdit::singleline(&mut app.cfg.mes.user_name)
          .desired_width(220.0)
          .hint_text("用户名"),
      );
      ui.add(
        egui::TextEdit::singleline(&mut app.cfg.mes.password)
          .password(true)
          .desired_width(150.0),
      );
    });
    ui.horizontal(|ui| {
      ui.label("令牌名");
      ui.add(egui::TextEdit::singleline(&mut app.cfg.mes.token_name).desired_width(130.0));
      ui.label("causeNo");
      ui.add(egui::TextEdit::singleline(&mut app.cfg.mes.cause_no).desired_width(60.0));
      ui.label("workCenter");
      ui.add(egui::TextEdit::singleline(&mut app.cfg.mes.work_center).desired_width(80.0));
    });
    ui.horizontal(|ui| {
      ui.label("前端令牌名");
      ui.add(
        egui::TextEdit::singleline(&mut app.cfg.mes.front_token_name)
          .desired_width(150.0)
          .hint_text("留空=后端令牌名"),
      )
      .on_hover_text("板卡实测：后端 cmes_heg-mb_info、前端 cmes_heg_info；标准头 x-auth-token 始终发送");
    });
    ui.horizontal(|ui| {
      ui.label("测试架号");
      ui.add(egui::TextEdit::singleline(&mut app.cfg.mes.test_frameid_no).desired_width(80.0));
      ui.label("parentId");
      ui.add(egui::TextEdit::singleline(&mut app.cfg.mes.parent_id).desired_width(300.0));
    });
    // ── 工艺参数 ──
    ui.horizontal(|ui| {
      ui.label("每箱数量（兜底）");
      ui.add(egui::DragValue::new(&mut app.cfg.mes.box_qty));
      app.cfg.mes.box_qty = app.cfg.mes.box_qty.clamp(1, 1000);
      ui.label("超时(ms)");
      ui.add(egui::DragValue::new(&mut app.cfg.mes.timeout_ms).speed(100.0));
      ui.label("失败几次转离线");
      ui.add(egui::DragValue::new(&mut app.cfg.mes.offline_after));
      app.cfg.mes.offline_after = app.cfg.mes.offline_after.clamp(1, 10);
    });
    ui.horizontal(|ui| {
      ui.label("MES 过站");
      for m in crate::config::PassMode::all() {
        ui.radio_value(&mut app.cfg.mes.pass_mode, m, m.label());
      }
      ui.add_enabled(
        app.cfg.mes.pass_mode == crate::config::PassMode::Upload,
        egui::Checkbox::new(
          &mut app.cfg.mes.pass_check_before_upload,
          "上传前先校验",
        ),
      );
    });
    ui.label(
      egui::RichText::new(
        "Check=只调 CheckLotSnCode（MES 不落记录）｜Upload=FeedSnRecord/InsertAtSpi 真过站（MES 落记录，需开通）",
      )
      .size(11.0)
      .color(palette.text_dim),
    );
    ui.label(
      egui::RichText::new(
        "MES 回「当前工艺路线已过站完成」= 该 SN 已包装过站，一律拦截（不做「试机放行」开关）",
      )
      .size(11.0)
      .color(palette.text_dim),
    );
    ui.label(
      egui::RichText::new(
        "切换环境会整组替换以上域名/账号/站点（各环境各存一份，避免测试与生产串用）",
      )
      .size(11.0)
      .color(palette.text_dim),
    );

    // ── 高级（默认收起）：SCM / ItAPI / SN→MAC / 账号来源 ──
    ui.collapsing("高级：SCM 工单 / ItAPI / SN→MAC / 账号导入", |ui| {
      ui.label(egui::RichText::new("SCM WIP 网关（批次总量 / 投料单）").strong());
      ui.text_edit_singleline(&mut app.cfg.mes.scm_gateway_url);
      ui.horizontal(|ui| {
        ui.label("apikey");
        ui.text_edit_singleline(&mut app.cfg.mes.scm_api_key);
        ui.label("apiSecret");
        ui.add(egui::TextEdit::singleline(&mut app.cfg.mes.scm_api_secret).password(true));
      });
      ui.separator();
      ui.label(egui::RichText::new("ItAPI（软件信息表 / CPLM 生产文件）").strong());
      ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut app.cfg.mes.itapi_url).desired_width(270.0));
        ui.label("apikey");
        ui.add(
          egui::TextEdit::singleline(&mut app.cfg.mes.itapi_api_key)
            .password(true)
            .desired_width(150.0),
        );
      });
      ui.separator();
      ui.label(egui::RichText::new("SN→MAC（ItAPI MacQuery / CMES 鉴权）").strong());
      ui.text_edit_singleline(&mut app.cfg.mes.mac_query_url);
      ui.horizontal(|ui| {
        ui.label("站号");
        ui.add(egui::TextEdit::singleline(&mut app.cfg.mes.mac_station_code).desired_width(80.0));
        ui.label("令牌名");
        ui.add(egui::TextEdit::singleline(&mut app.cfg.mes.mac_token_name).desired_width(110.0));
        ui.label("apikey");
        ui.add(
          egui::TextEdit::singleline(&mut app.cfg.mes.mac_api_key)
            .password(true)
            .desired_width(150.0),
        );
      });
      ui.separator();
      ui.label(
        egui::RichText::new(
          "临时联调：设环境变量 PACKPRINT_CONFIG 指向一份独立 TOML（测完删除），不动这里的正式配置",
        )
        .size(11.0)
        .color(palette.text_dim),
      );
    });
  });
}

fn render_printer(app: &mut App, ui: &mut egui::Ui) {
  section(ui, "🖨 打印机", |ui| {
    ui.label("打印机名称");
    ui.text_edit_singleline(&mut app.cfg.printer.name);
    ui.label("驱动模式");
    egui::ComboBox::from_id_salt("driver")
      .selected_text(print_driver_label(app.cfg.printer.driver_mode))
      .show_ui(ui, |ui| {
        for d in [
          crate::config::PrintDriver::BartenderCom,
          crate::config::PrintDriver::BartenderCli,
          crate::config::PrintDriver::ZplRaw,
          crate::config::PrintDriver::Mock,
        ] {
          ui.selectable_value(&mut app.cfg.printer.driver_mode, d, print_driver_label(d));
        }
      });
    let palette = app.theme.palette();
    ui.horizontal(|ui| {
      ui.label("副本数");
      ui.add(egui::DragValue::new(&mut app.cfg.printer.copies).speed(1.0));
      app.cfg.printer.copies = app.cfg.printer.copies.clamp(1, 10);
      ui.label("每箱数量（打印侧兜底）");
      ui.add(egui::DragValue::new(&mut app.cfg.printer.box_qty).speed(1.0));
      app.cfg.printer.box_qty = app.cfg.printer.box_qty.clamp(1, 1000);
    });
    // —— 按驱动模式显示对应配置：切换模式即换编辑项（避免填了一堆用不上的字段）——
    match app.cfg.printer.driver_mode {
      crate::config::PrintDriver::BartenderCom => {
        ui.separator();
        ui.label(egui::RichText::new("BarTender COM（Automation 直接驱动）").strong());
        ui.label("ProgID（COM 组件标识）");
        ui.horizontal(|ui| {
          ui.add(
            egui::TextEdit::singleline(&mut app.cfg.printer.com_prog_id).desired_width(260.0),
          );
          if ui.button("恢复默认").clicked() {
            app.cfg.printer.com_prog_id = "BarTender.Application".into();
          }
        });
        ui.label(
          egui::RichText::new(
            "Automation（Enterprise Automation）版为 BarTender.Application；其他版本在注册表 HKCR 下查到的 ProgID 填这里",
          )
          .size(11.0)
          .color(palette.text_dim),
        );
        ui.horizontal(|ui| {
          ui.label("调用超时(ms)");
          ui.add(egui::DragValue::new(&mut app.cfg.printer.timeout_ms).speed(100.0));
          app.cfg.printer.timeout_ms = app.cfg.printer.timeout_ms.clamp(500, 60_000);
        });
      }
      crate::config::PrintDriver::BartenderCli => {
        ui.separator();
        ui.label(egui::RichText::new("BarTender CLI（命令行调用）").strong());
        ui.label("bartend.exe 路径");
        ui.text_edit_singleline(&mut app.cfg.printer.bartender_exe);
        ui.horizontal(|ui| {
          ui.label("调用超时(ms)");
          ui.add(egui::DragValue::new(&mut app.cfg.printer.timeout_ms).speed(100.0));
          app.cfg.printer.timeout_ms = app.cfg.printer.timeout_ms.clamp(500, 60_000);
        });
        ui.label(
          egui::RichText::new(
            "调用方式：每个模板生成一条 CSV（表头=命名数据源）+ bartend.exe /F 模板 /D 数据 /P /X",
          )
          .size(11.0)
          .color(palette.text_dim),
        );
      }
      crate::config::PrintDriver::ZplRaw => {
        ui.separator();
        ui.label(egui::RichText::new("ZPL 直打（无 BarTender 时的兜底）").strong());
        ui.label("直打目标：主机:端口（如 192.168.1.50:9100）或 Windows 打印机共享名");
        ui.text_edit_singleline(&mut app.cfg.printer.zpl_target);
        ui.label("落盘目录（留空 = 数据目录/logs；ZPL 始终落盘一份便于核对字段）");
        ui.text_edit_singleline(&mut app.cfg.printer.zpl_dir);
        ui.horizontal(|ui| {
          ui.label("发送超时(ms)");
          ui.add(egui::DragValue::new(&mut app.cfg.printer.timeout_ms).speed(100.0));
          app.cfg.printer.timeout_ms = app.cfg.printer.timeout_ms.clamp(500, 60_000);
        });
        if app.cfg.printer.zpl_target.trim().is_empty() {
          ui.colored_label(
            palette.warn,
            "目标为空 = 只落盘不出纸（开发/演示）；现场需填打印机名或 主机:端口",
          );
        }
      }
      crate::config::PrintDriver::Mock => {
        ui.separator();
        ui.label(
          egui::RichText::new("Mock：不接打印机、只记录打印动作，仅开发/演示用，无需额外配置")
            .color(palette.warn),
        );
      }
    }
  });
}

/// 驱动模式的中文标签（下拉与选中态共用一份文案）
fn print_driver_label(d: crate::config::PrintDriver) -> &'static str {
  match d {
    crate::config::PrintDriver::BartenderCom => "BarTender COM（首选：Automation 直接驱动）",
    crate::config::PrintDriver::BartenderCli => "BarTender CLI（命令行调用）",
    crate::config::PrintDriver::ZplRaw => "ZPL 直打（兜底，无 BarTender 时）",
    crate::config::PrintDriver::Mock => "Mock（开发/演示，不出纸）",
  }
}

fn render_scale(app: &mut App, ui: &mut egui::Ui) {
  section(ui, "⚖ 称重", |ui| {
    ui.horizontal(|ui| {
      ui.label("COM 口");
      ui.text_edit_singleline(&mut app.cfg.scale.port);
      ui.label("波特率");
      ui.add(egui::DragValue::new(&mut app.cfg.scale.baud_rate));
      app.cfg.scale.baud_rate = app.cfg.scale.baud_rate.clamp(1200, 115200);
    });
    ui.horizontal(|ui| {
      ui.label("称重方式");
      egui::ComboBox::from_id_salt("scale_mode")
        .selected_text(if app.cfg.scale.mode == crate::config::ScaleMode::Manual {
          "手动称（录入净重/毛重）"
        } else {
          "自动称（串口电子秤）"
        })
        .show_ui(ui, |ui| {
          ui.selectable_value(
            &mut app.cfg.scale.mode,
            crate::config::ScaleMode::Manual,
            "手动称（录入净重/毛重）",
          );
          ui.selectable_value(
            &mut app.cfg.scale.mode,
            crate::config::ScaleMode::Auto,
            "自动称（串口电子秤）",
          );
        });
    });
    ui.label("重量正则");
    ui.text_edit_singleline(&mut app.cfg.scale.weight_regex);
    ui.label(
      egui::RichText::new("净重=单个产品包装重量 · 毛重=外大箱含产品小箱 · 0.0kg 标准")
        .size(12.0)
        .color(egui::Color32::from_rgb(0x9b, 0xb0, 0xcc)),
    );
  });
}

fn render_barcode(app: &mut App, ui: &mut egui::Ui) {
  section(ui, "🔢 条码规则（P0-3，可配置）", |ui| {
    ui.label("SN 正则（空 = 仅长度/前缀校验）");
    ui.text_edit_singleline(&mut app.cfg.barcode.sn_regex);
    ui.horizontal(|ui| {
      ui.label("SN 前缀");
      ui.text_edit_singleline(&mut app.cfg.barcode.sn_prefix);
    });
    ui.horizontal(|ui| {
      ui.label("长度");
      ui.add(egui::DragValue::new(&mut app.cfg.barcode.sn_min_len));
      ui.label("~");
      ui.add(egui::DragValue::new(&mut app.cfg.barcode.sn_max_len));
    });
    ui.label("批次号正则");
    ui.text_edit_singleline(&mut app.cfg.barcode.batch_regex);
    ui.horizontal(|ui| {
      ui.label("同批次前缀校验长度（0=关闭；取 SN 前 N 字符与批次内首个比对，混批告警）");
      ui.add(egui::DragValue::new(&mut app.cfg.barcode.batch_prefix_len));
      app.cfg.barcode.batch_prefix_len = app.cfg.barcode.batch_prefix_len.clamp(0, 64);
    });
  });
}

fn render_production(app: &mut App, ui: &mut egui::Ui) {
  section(ui, "🏭 生产（效率优先）", |ui| {
    ui.checkbox(
      &mut app.cfg.general.auto_focus_after_print,
      "一键打印后自动聚焦扫描框（下一枪可直接扫）",
    );
    ui.checkbox(
      &mut app.cfg.general.require_front_pass,
      "后端装箱校验 SN 已在前端打码/过站（本机会话内）",
    );
  });
}

fn render_server(app: &mut App, ui: &mut egui::Ui) {
  section(ui, "🗄 服务器（本地数据库）", |ui| {
    ui.label("数据库路径（SQLite，本地缓存/防重复打印/留痕）");
    ui.text_edit_singleline(&mut app.cfg.general.db_path);
    ui.label(
      egui::RichText::new("数据文件位于 data_local_dir/heg-packprint/ 下；修改后保存配置生效")
        .size(12.0)
        .color(egui::Color32::from_rgb(0x9b, 0xb0, 0xcc)),
    );
    ui.separator();
    // 危险操作：红色描边强调（防误触 + 醒目）
    let danger = egui::Button::new(egui::RichText::new("🗑 清空批次数据").strong())
      .fill(egui::Color32::from_rgb(0x4c, 0x1d, 0x24))
      .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgb(0xef, 0x44, 0x44)))
      .min_size(egui::vec2(140.0, 34.0));
    ui.horizontal(|ui| {
      ui.label("清空指定批次号（防重复拦截后需重打时）");
      ui.add(egui::TextEdit::singleline(&mut app.clear_batch_input).desired_width(220.0));
      if ui
        .add_enabled(!app.clear_batch_input.trim().is_empty(), danger)
        .clicked()
      {
        app.clear_batch_data();
      }
    });
    ui.separator();
    ui.horizontal(|ui| {
      let label = if app.confirm_clear_all {
        "⚠ 确认清空全部数据？再点一次"
      } else {
        "清空全部数据（日志/扫描/满箱/缓存）"
      };
      let btn = egui::Button::new(egui::RichText::new(label).strong())
        .fill(egui::Color32::from_rgb(0x4c, 0x1d, 0x24))
        .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgb(0xef, 0x44, 0x44)))
        .min_size(egui::vec2(200.0, 34.0));
      if ui.add(btn).clicked() {
        if app.confirm_clear_all {
          app.clear_all_data();
        } else {
          app.confirm_clear_all = true;
        }
      }
      if app.confirm_clear_all && ui.button("取消").clicked() {
        app.confirm_clear_all = false;
      }
    });
    ui.colored_label(
      egui::Color32::from_rgb(0xef, 0x44, 0x44),
      "⚠ 清空数据不可恢复；防重复打印拦截解除需按批次清除",
    );
  });
}

fn render_password(app: &mut App, ui: &mut egui::Ui) {
  section(ui, "🔑 修改密码", |ui| {
    ui.label("新密码");
    ui.add(egui::TextEdit::singleline(&mut app.new_pwd).password(true));
    ui.label("确认新密码");
    ui.add(egui::TextEdit::singleline(&mut app.confirm_pwd).password(true));
    if ui.button("保存新密码").clicked() {
      if app.new_pwd.is_empty() || app.new_pwd != app.confirm_pwd {
        app.toast("两次输入的新密码不一致或为空");
      } else {
        let np = app.new_pwd.clone();
        if app.change_password(&np) {
          app.new_pwd.clear();
          app.confirm_pwd.clear();
        }
      }
    }
  });
}

fn render_log(app: &mut App, ui: &mut egui::Ui) {
  section(ui, "📝 日志输出管控", |ui| {
    ui.label("文件日志等级（Off / Error / Warn / Info / Debug / Trace）");
    egui::ComboBox::from_id_salt("log_level")
      .selected_text(app.cfg.log.level.to_string())
      .show_ui(ui, |ui| {
        for lvl in [
          crate::config::LogLevel::Off,
          crate::config::LogLevel::Error,
          crate::config::LogLevel::Warn,
          crate::config::LogLevel::Info,
          crate::config::LogLevel::Debug,
          crate::config::LogLevel::Trace,
        ] {
          ui.selectable_value(&mut app.cfg.log.level, lvl, lvl.to_string());
        }
      });
    ui.label("日志目录（留空 = 用户数据目录/heg-packprint/logs）");
    ui.text_edit_singleline(&mut app.cfg.log.folder);
    ui.label("日志文件名（panic 记录为 bug.<文件名>）");
    ui.add(
      egui::TextEdit::singleline(&mut app.cfg.log.fname).desired_width(240.0),
    );
    ui.checkbox(&mut app.cfg.log.clear_on_start, "启动清空当次日志文件（只留本次运行）");
    ui.checkbox(&mut app.cfg.log.tracing, "tracing-log 桥接（第三方 log 也纳入）");
    ui.separator();
    ui.label(
      egui::RichText::new(format!("当前日志文件：{}", app.cfg.log.resolve_file().display()))
        .size(11.0)
        .color(app.theme.palette().text_dim),
    );
    ui.label(
      egui::RichText::new(
        "等级/目录/文件名改动需重启生效（subscriber 进程内只安装一次）；日志窗口内可导出/清空",
      )
      .size(11.0)
      .color(app.theme.palette().text_dim),
    );
    ui.horizontal(|ui| {
      if ui.button("📝 打开日志窗口").clicked() {
        app.log_win.open = true;
      }
      if ui.button("打开日志目录").clicked() {
        if let Some(s) = &app.log_state {
          s.reveal();
        } else {
          app.toast("日志未初始化");
        }
      }
      if ui.button("导出当前内存日志").clicked() {
        match crate::log::export_txt() {
          Ok(p) => app.toast(format!("已导出: {}", p.display())),
          Err(e) => app.toast(format!("导出失败: {e}")),
        }
      }
    });
  });
}
fn render_theme(app: &mut App, ui: &mut egui::Ui) {
  let palette = app.theme.palette();
  section(ui, "🎨 主题 / 外观", |ui| {
    ui.label("配色主题（色值对齐 etest，切换即时生效）");
    egui::ComboBox::from_id_salt("theme")
      .width(260.0)
      .selected_text(app.theme_label())
      .show_ui(ui, |ui| {
        for t in Theme::all() {
          let name = t.name().to_string();
          ui.selectable_value(&mut app.cfg.general.theme, name, t.label());
        }
      });
    ui.horizontal(|ui| {
      let p = Theme::from_name(&app.cfg.general.theme).palette();
      for c in [p.background, p.panel, p.panel2, p.brand, p.pass, p.fail, p.warn] {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(22.0, 18.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 3.0, c);
        ui.painter().rect_stroke(
          rect,
          3.0,
          egui::Stroke::new(1.0, p.border),
          egui::StrokeKind::Middle,
        );
      }
      ui.label(
        egui::RichText::new("预览：底色 / 面板 / 次级底 / 主色 / 通过 / 失败 / 警告")
          .size(app.fonts.small)
          .color(palette.text_dim),
      );
    });
    ui.separator();
    ui.label("界面字号档位（同时影响交互控件高度）");
    ui.horizontal(|ui| {
      egui::ComboBox::from_id_salt("font_size")
        .width(120.0)
        .selected_text(crate::config::theme::LayoutSize::nearest(app.cfg.general.font_size).label())
        .show_ui(ui, |ui| {
          for s in crate::config::theme::LayoutSize::all() {
            ui.selectable_value(&mut app.cfg.general.font_size, s.base(), s.label());
          }
        });
      ui.checkbox(&mut app.cfg.general.large_font, "大字号（车间快速切换，等价于「大」档）");
    });
    ui.label(
      egui::RichText::new(
        "字号层级：小 0.8× / 正文 1.0× / 按钮 1.07× / 标题 1.2× / 大标题 1.33×（与 etest 同比例）",
      )
      .size(app.fonts.small)
      .color(palette.text_dim),
    );
  });
}

/// 分组内容卡片
fn section<R>(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
  let v = ui.visuals();
  let card_bg = v.faint_bg_color;
  let card_border = v.widgets.noninteractive.bg_stroke.color;
  let heading = ui.style().text_styles[&egui::TextStyle::Heading].size;
  ui.label(egui::RichText::new(title).strong().size(heading));
  ui.add_space(4.0);
  egui::Frame::default()
    .fill(card_bg)
    .corner_radius(8.0)
    .stroke(egui::Stroke::new(1.0, card_border))
    .inner_margin(egui::Margin::same(12))
    .show(ui, |ui| {
      ui.add_space(2.0);
      let r = add(ui);
      ui.add_space(2.0);
      r
    })
    .inner
}

/// 底部操作区：保存=品牌色大按钮（主操作），返回/注销=次级
fn bottom_actions(app: &mut App, ui: &mut egui::Ui) {
  let palette = app.theme.palette();
  ui.add_space(6.0);
  ui.horizontal(|ui| {
    if ui
      .add_enabled(
        !app.cfg.template.share_root.is_empty(),
        egui::Button::new(egui::RichText::new("💾 保存配置").strong().size(15.0))
          .fill(palette.brand)
          .stroke(egui::Stroke::new(1.0, palette.border2))
          .min_size(egui::vec2(140.0, 42.0)),
      )
      .clicked()
    {
      if let Some(err) = validate_config(app) {
        app.add_log(format!("配置保存失败: {err}"));
        app.toast(format!("配置校验失败: {err}"));
      } else {
        // 保存失败必须说出来（以前 let _ = 吞错误，界面还显示"已保存"）
        match app.cfg.save() {
          Ok(()) => {
            app.theme = Theme::from_name(&app.cfg.general.theme);
            app.apply_theme(ui.ctx());
            app.reload_services();
            let path = crate::config::AppConfig::config_path();
            app.add_log(format!("配置已保存（校验通过）→ {}", path.display()));
            app.toast(format!("配置已保存：{}", path.display()));
          }
          Err(e) => {
            let path = crate::config::AppConfig::config_path();
            app.add_error(format!("配置保存失败: {e}（目标 {}）", path.display()));
            app.toast(format!("配置保存失败: {e}"));
          }
        }
      }
    }
    ui.add_space(8.0);
    // 配置文件位置（现场排障最常问："我改的到底是哪个文件"）
    let cfg_path = crate::config::AppConfig::config_path();
    ui.label(
      egui::RichText::new(format!("配置文件：{}", cfg_path.display()))
        .size(11.0)
        .color(palette.text_dim),
    );
    if ui.small_button("📂 打开所在目录").clicked() {
      if let Some(dir) = cfg_path.parent() {
        let _ = std::process::Command::new("explorer").arg(dir).spawn();
      }
    }
    ui.add_space(8.0);
    if ui.button("返回作业台").clicked() {
      app.auth_ok = false;
      app.view = super::View::Workbench;
    }
    if ui.button("注销").clicked() {
      app.auth_ok = false;
      app.auth_input.clear();
    }
  });
}

/// 保存即校验（PRD P1-2）：返回第一条错误，None 表示通过
fn validate_config(app: &App) -> Option<String> {
  if app.cfg.template.share_root.trim().is_empty() {
    return Some("共享盘根路径不能为空".into());
  }
  // 出厂默认不含现场账号/域名：Mock 模式下允许 MES 项留空（否则新建配置根本存不下去）；
  // 一旦打开「真实 MES」，关键项必须齐（下面 enable_real 分支统一校验）。
  // 无论哪种模式，只要填了就必须是合法 http(s)://（防手滑）。
  let urls: [(&str, &str); 5] = [
    ("MES Prod URL", &app.cfg.mes.prod_url),
    ("MAC 接口地址", &app.cfg.mes.mac_query_url),
    ("SCM WIP 网关地址", &app.cfg.mes.scm_gateway_url),
    ("CPLM itapi 地址", &app.cfg.mes.itapi_url),
    ("CMES 前端 API 地址", &app.cfg.mes.front_url),
  ];
  for (name, v) in urls {
    let v = v.trim();
    if !v.is_empty() && !v.starts_with("http://") && !v.starts_with("https://") {
      return Some(format!("{name} 必须以 http(s):// 开头"));
    }
  }
  if app.cfg.mes.enable_real {
    if app.cfg.mes.prod_url.trim().is_empty() {
      return Some("真实 MES 模式下必须填 MES Prod URL（Mock 模式可留空；联调见临时 TOML / 高级里的账号导入）".into());
    }
    if app.cfg.mes.user_name.trim().is_empty() || app.cfg.mes.password.trim().is_empty() {
      return Some("真实 MES 模式下必须填 MES 账号/密码（Mock 模式可留空；联调见临时 TOML / 高级里的账号导入）".into());
    }
    if app.cfg.mes.front_url.trim().is_empty() {
      return Some("真实 MES 模式下必须填 CMES 前端 API 根（front_url）".into());
    }
    if app.cfg.mes.parent_id.trim().is_empty() {
      return Some("真实 MES 模式下 parentId 不能为空（投料单接口必填）".into());
    }
  }
  if let Err(e) = crate::barcode::validate_config(&app.cfg.barcode) {
    return Some(e.to_string());
  }
  if app.cfg.scale.baud_rate == 0 {
    return Some("称重波特率不能为 0".into());
  }
  // 打印驱动：按模式校验必需项（切换模式即换编辑项）
  match app.cfg.printer.driver_mode {
    crate::config::PrintDriver::BartenderCom => {
      if app.cfg.printer.com_prog_id.trim().is_empty() {
        return Some("BarTender COM 模式必须填 ProgID（默认 BarTender.Application）".into());
      }
    }
    crate::config::PrintDriver::BartenderCli => {
      if app.cfg.printer.bartender_exe.trim().is_empty() {
        return Some("BarTender CLI 模式必须填 bartend.exe 路径".into());
      }
    }
    _ => {}
  }
  if app.cfg.printer.copies == 0 {
    return Some("打印副本数不能为 0".into());
  }
  None
}

impl App {
  fn theme_label(&self) -> String {
    Theme::from_name(&self.cfg.general.theme).label().to_string()
  }
}

/// SHJ 在线测试结果（打包前「测过没有 / 过没过」）：服务端/账号/档位 + 「测试连接」探测
///
/// 探测走后台线程（默认 8s 超时也不卡界面）：查完把结论回填到 toast / 运行日志。
fn render_shj(app: &mut App, ui: &mut egui::Ui) {
  use crate::shj::ShjCheckMode;

  // 回填后台探测结果（每帧非阻塞看一眼）
  if let Some(rx) = app.shj_probe_rx.take() {
    match rx.try_recv() {
      Ok(Ok(r)) => {
        app.add_log(format!("SHJ 探测：{}", r.summary_line()));
        app.toast(format!("SHJ 查询成功：{}", r.summary_line()));
      }
      Ok(Err(e)) => {
        app.add_warn(format!("SHJ 探测失败：{e}"));
        app.toast(format!("SHJ 查询失败：{e}"));
      }
      Err(std::sync::mpsc::TryRecvError::Empty) => {
        app.shj_probe_rx = Some(rx);
        ui.ctx()
          .request_repaint_after(std::time::Duration::from_millis(200));
      }
      Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
    }
  }

  section(ui, "🛰 在线测试（SHJ 观星台）", |ui| {
    ui.label("服务端地址（支持 http:// 与 https://，如 https://api.heg-shj.com）");
    ui.text_edit_singleline(&mut app.cfg.shj.base_url);
    ui.label("登录账号（平台只读账号，或 MES 账号）");
    ui.text_edit_singleline(&mut app.cfg.shj.username);
    ui.label("登录口令（只存本机 packprint.toml，勿外传）");
    ui.add(egui::TextEdit::singleline(&mut app.cfg.shj.password).password(true));
    ui.horizontal(|ui| {
      ui.label("认证方式");
      for (v, label) in [("auto", "自动识别"), ("shj", "SHJ 账号"), ("mes", "MES 账号")] {
        let picked = app.cfg.shj.auth_mode == v;
        if ui.selectable_label(picked, label).clicked() {
          app.cfg.shj.auth_mode = v.to_string();
        }
      }
    });
    ui.horizontal(|ui| {
      ui.label("每个 SN 明细条数");
      ui.add(egui::DragValue::new(&mut app.cfg.shj.limit).range(1..=500));
      ui.label("超时(ms)");
      ui.add(egui::DragValue::new(&mut app.cfg.shj.timeout_ms).range(500..=120_000));
    });
    ui.label("打包前判定档位");
    ui.horizontal(|ui| {
      for (v, label, hint) in [
        (ShjCheckMode::Off, "不查（默认）", "不改现有产线行为"),
        (ShjCheckMode::Warn, "只提示", "查，结论只记日志/提示，不拦"),
        (ShjCheckMode::Block, "拦截", "没测过或未通过 → 拦住不让打包"),
      ] {
        let picked = app.cfg.shj.check_mode == v;
        if ui
          .selectable_label(picked, label)
          .on_hover_text(hint)
          .clicked()
        {
          app.cfg.shj.check_mode = v;
        }
      }
    });
    ui.checkbox(
      &mut app.cfg.shj.offline_ok,
      "查询失败放行（断网只记日志，不拦产线）",
    );
    ui.checkbox(&mut app.cfg.shj.cache_fallback, "查询失败回退本地缓存结论");
    ui.separator();
    ui.horizontal(|ui| {
      ui.label("探测 SN");
      ui.text_edit_singleline(&mut app.shj_probe_sn);
      let busy = app.shj_probe_rx.is_some();
      if ui
        .add_enabled(!busy, egui::Button::new("测试连接 / 查这个 SN"))
        .clicked()
      {
        let sn = app.shj_probe_sn.trim().to_string();
        if sn.is_empty() {
          app.toast("先填一个 SN 再探测");
        } else {
          let shj_cfg = app.cfg.shj.clone();
          let (tx, rx) = std::sync::mpsc::channel();
          app.shj_probe_rx = Some(rx);
          std::thread::spawn(move || {
            let r = crate::shj::query(&shj_cfg, &sn).map_err(|e| e.to_string());
            let _ = tx.send(r);
          });
          app.toast("正在查询 SHJ…（后台进行，界面不卡）");
        }
      }
      if busy {
        ui.spinner();
      }
    });
  });
}
