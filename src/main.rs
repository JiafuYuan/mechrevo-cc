#![windows_subsystem = "windows"]

mod sys_info;
mod wmi_hw;

use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, Pos2, RichText, Rounding, Sense, Stroke,
    Vec2,
};
use std::f32::consts::PI;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;
use sys_info::{query_dynamic_stats, query_static_system_info, DynamicSysStats, StaticSystemInfo};
use windows::core::PCWSTR;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
use wmi_hw::{HardwareCapabilities, HardwareStatus, WmiHardware};

const BG_DARK: Color32 = Color32::from_rgb(15, 20, 27);
const BG_PANEL: Color32 = Color32::from_rgb(21, 27, 37);
const BG_CARD: Color32 = Color32::from_rgb(28, 36, 49);
const BG_CARD_HOVER: Color32 = Color32::from_rgb(35, 45, 61);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(44, 55, 73);
const ACCENT: Color32 = Color32::from_rgb(245, 178, 22);
const ACCENT_BLUE: Color32 = Color32::from_rgb(56, 189, 248);
const ACCENT_GREEN: Color32 = Color32::from_rgb(52, 211, 153);
const ACCENT_RED: Color32 = Color32::from_rgb(248, 113, 113);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(238, 242, 248);
const TEXT_MUTED: Color32 = Color32::from_rgb(142, 158, 179);

const APP_WINDOW_TITLE: &str = "机械革命控制中心";
const ICO_BYTES: &[u8] = include_bytes!("../assets/ICO.ico");

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Mode,
    Fan,
    Feature,
    SysInfo,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FanMode {
    Auto,
    Custom,
    Max,
}

enum HwCommand {
    SetPowerMode(i32),
    SetFanDuty { fan: i32, duty: i32 },
    SetBothFans(i32),
    SetFeature { id: i32, val: i32 },
    RefreshNow,
}

#[derive(Default)]
struct SharedState {
    caps: HardwareCapabilities,
    hw: HardwareStatus,
    sys_static: StaticSystemInfo,
    sys_dyn: DynamicSysStats,
    last_action_msg: Option<String>,
}

struct ControlCenterApp {
    tab: Tab,
    zh: bool,
    fan_mode: FanMode,
    fan1_slider: u32,
    fan2_slider: u32,
    dark_titlebar_applied: bool,
    shared: Arc<Mutex<SharedState>>,
    cmd_tx: mpsc::Sender<HwCommand>,
}

impl ControlCenterApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_fonts(&cc.egui_ctx);
        configure_style(&cc.egui_ctx);

        let shared = Arc::new(Mutex::new(SharedState {
            caps: HardwareCapabilities {
                mode_num: 3,
                fan_num: 2,
                support_gpu: true,
                support_cpu_turbo: false,
            },
            ..Default::default()
        }));

        let (cmd_tx, cmd_rx) = mpsc::channel::<HwCommand>();
        let worker_shared = Arc::clone(&shared);
        let worker_ctx = cc.egui_ctx.clone();

        thread::spawn(move || {
            wmi_worker_loop(worker_shared, cmd_rx, worker_ctx);
        });

        Self {
            tab: Tab::Mode,
            zh: true,
            fan_mode: FanMode::Auto,
            fan1_slider: 50,
            fan2_slider: 50,
            dark_titlebar_applied: false,
            shared,
            cmd_tx,
        }
    }

    fn tr<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        if self.zh { zh } else { en }
    }
}

fn apply_dark_titlebar() -> bool {
    unsafe {
        let title_wide: Vec<u16> = APP_WINDOW_TITLE
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title_wide.as_ptr())) {
            if !hwnd.0.is_null() {
                let dark: i32 = 1;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE,
                    &dark as *const i32 as *const _,
                    std::mem::size_of::<i32>() as u32,
                );
                return true;
            }
        }
    }
    false
}

fn wmi_worker_loop(
    shared: Arc<Mutex<SharedState>>,
    cmd_rx: mpsc::Receiver<HwCommand>,
    ctx: egui::Context,
) {
    // 1. Query static system info once at startup
    let static_info = query_static_system_info();
    let dyn_stats = query_dynamic_stats();
    if let Ok(mut st) = shared.lock() {
        st.sys_static = static_info;
        st.sys_dyn = dyn_stats;
    }
    ctx.request_repaint();

    // 2. Connect to root\WMI ONCE and reuse connection
    let mut hw_conn = WmiHardware::connect();
    match &hw_conn {
        Ok(hw) => {
            let caps = hw.query_capabilities();
            // Match original ControlCenter behavior: initialize fans to Auto (101) on startup
            let _ = hw.set_fan_control(1, 101);
            if caps.fan_num >= 2 && caps.support_gpu {
                let _ = hw.set_fan_control(2, 101);
            }
            let status = hw.poll_status();
            if let Ok(mut st) = shared.lock() {
                st.caps = caps;
                st.hw = status;
            }
        }
        Err(err) => {
            if let Ok(mut st) = shared.lock() {
                st.hw.connected = false;
                st.hw.error_msg = Some(err.clone());
            }
        }
    }
    ctx.request_repaint();

    // 3. Event-driven loop: handle commands immediately, poll sensors every 2 seconds
    loop {
        match cmd_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(cmd) => {
                let mut cmds = vec![cmd];
                while let Ok(next) = cmd_rx.try_recv() {
                    cmds.push(next);
                }

                if hw_conn.is_err() {
                    hw_conn = WmiHardware::connect();
                }

                if let Ok(hw) = &hw_conn {
                    let mut msg = None;
                    for c in cmds {
                        match c {
                            HwCommand::SetPowerMode(mode) => {
                                if let Err(e) = hw.set_power_mode(mode) {
                                    msg = Some(format!("切换模式失败: {e}"));
                                }
                            }
                            HwCommand::SetFanDuty { fan, duty } => {
                                if let Err(e) = hw.set_fan_control(fan, duty) {
                                    msg = Some(format!("设置风扇 {fan} 失败: {e}"));
                                }
                            }
                            HwCommand::SetBothFans(duty) => {
                                let _ = hw.set_fan_control(1, duty);
                                let _ = hw.set_fan_control(2, duty);
                            }
                            HwCommand::SetFeature { id, val } => {
                                if let Err(e) = hw.set_feature_value(id, val) {
                                    msg = Some(format!("切换功能失败: {e}"));
                                }
                            }
                            HwCommand::RefreshNow => {}
                        }
                    }
                    let status = hw.poll_status();
                    let dyn_stats = query_dynamic_stats();
                    if let Ok(mut st) = shared.lock() {
                        st.hw = status;
                        st.sys_dyn = dyn_stats;
                        st.last_action_msg = msg;
                    }
                } else if let Err(err) = &hw_conn {
                    let dyn_stats = query_dynamic_stats();
                    if let Ok(mut st) = shared.lock() {
                        st.sys_dyn = dyn_stats;
                        st.hw.connected = false;
                        st.hw.error_msg = Some(err.clone());
                    }
                }
                ctx.request_repaint();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let dyn_stats = query_dynamic_stats();
                if let Ok(hw) = &hw_conn {
                    let status = hw.poll_status();
                    if let Ok(mut st) = shared.lock() {
                        st.hw = status;
                        st.sys_dyn = dyn_stats;
                    }
                } else if let Ok(mut st) = shared.lock() {
                    st.sys_dyn = dyn_stats;
                }
                ctx.request_repaint();
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

impl eframe::App for ControlCenterApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.dark_titlebar_applied {
            self.dark_titlebar_applied = apply_dark_titlebar();
        }

        let (caps, hw, sys_static, sys_dyn, last_msg) = {
            let st = self.shared.lock().unwrap();
            (
                st.caps.clone(),
                st.hw.clone(),
                st.sys_static.clone(),
                st.sys_dyn.clone(),
                st.last_action_msg.clone(),
            )
        };

        // Top bar
        egui::TopBottomPanel::top("top_bar")
            .exact_height(50.0)
            .frame(
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(30, 39, 52)))
                    .inner_margin(egui::Margin::symmetric(18.0, 10.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        RichText::new(self.tr("机械革命控制中心", "MECHREVO Control Center"))
                            .size(16.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let lang_btn = egui::Button::new(
                            RichText::new(if self.zh { "EN" } else { "中文" })
                                .size(12.0)
                                .color(TEXT_PRIMARY),
                        )
                        .fill(BG_CARD)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .rounding(Rounding::same(6.0))
                        .min_size(Vec2::new(40.0, 26.0));
                        if ui.add(lang_btn).clicked() {
                            self.zh = !self.zh;
                        }

                        ui.add_space(10.0);

                        let (dot_color, status_text) = if hw.connected {
                            (ACCENT_GREEN, self.tr("硬件已连接", "Connected"))
                        } else {
                            (ACCENT_RED, self.tr("未连接", "Disconnected"))
                        };
                        egui::Frame::none()
                            .fill(Color32::from_rgba_unmultiplied(
                                dot_color.r(),
                                dot_color.g(),
                                dot_color.b(),
                                22,
                            ))
                            .rounding(Rounding::same(12.0))
                            .inner_margin(egui::Margin::symmetric(10.0, 4.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (dot_rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                                    ui.painter().circle_filled(dot_rect.center(), 3.5, dot_color);
                                    ui.label(RichText::new(status_text).size(11.5).color(dot_color));
                                });
                            });
                    });
                });
            });

        // Left navigation sidebar
        egui::SidePanel::left("sidebar")
            .exact_width(156.0)
            .resizable(false)
            .frame(
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .inner_margin(egui::Margin::symmetric(12.0, 16.0)),
            )
            .show(ctx, |ui| {
                ui.vertical(|ui| {
                    let nav_items = [
                        (Tab::Mode, self.tr("⚡  模式设置", "⚡  Power Mode")),
                        (Tab::Fan, self.tr("🌀  风扇控制", "🌀  Fan Control")),
                        (Tab::Feature, self.tr("⚙  功能设定", "⚙  Features")),
                        (Tab::SysInfo, self.tr("💻  常规信息", "💻  System Info")),
                    ];
                    for (tab, label) in nav_items {
                        let selected = self.tab == tab;
                        let fill = if selected {
                            Color32::from_rgba_unmultiplied(245, 178, 22, 26)
                        } else {
                            Color32::TRANSPARENT
                        };
                        let text_color = if selected { ACCENT } else { TEXT_PRIMARY };
                        let btn = egui::Button::new(
                            RichText::new(label).size(14.0).color(text_color),
                        )
                        .fill(fill)
                        .stroke(if selected {
                            Stroke::new(1.2_f32, ACCENT)
                        } else {
                            Stroke::NONE
                        })
                        .rounding(Rounding::same(9.0))
                        .min_size(Vec2::new(132.0, 42.0));

                        let resp = ui.add(btn);
                        if resp.clicked() {
                            self.tab = tab;
                        }
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        ui.add_space(8.0);
                    }
                });
            });

        // Main content area
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(BG_DARK)
                    .inner_margin(egui::Margin::same(22.0)),
            )
            .show(ctx, |ui| {
                if let Some(err) = &hw.error_msg {
                    egui::Frame::none()
                        .fill(Color32::from_rgb(65, 28, 32))
                        .rounding(Rounding::same(10.0))
                        .inner_margin(egui::Margin::same(12.0))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!("⚠ {err}"))
                                    .size(12.5)
                                    .color(Color32::from_rgb(254, 202, 202)),
                            );
                        });
                    ui.add_space(12.0);
                }

                if let Some(msg) = &last_msg {
                    ui.label(RichText::new(msg).size(12.0).color(ACCENT_RED));
                    ui.add_space(8.0);
                }

                match self.tab {
                    Tab::Mode => self.ui_mode_tab(ui, &caps, &hw, &sys_dyn),
                    Tab::Fan => self.ui_fan_tab(ui, &caps, &hw),
                    Tab::Feature => self.ui_feature_tab(ui, &caps, &hw),
                    Tab::SysInfo => self.ui_sysinfo_tab(ui, &sys_static, &sys_dyn),
                }
            });
    }
}

impl ControlCenterApp {
    fn ui_mode_tab(
        &mut self,
        ui: &mut egui::Ui,
        caps: &HardwareCapabilities,
        hw: &HardwareStatus,
        dyn_stats: &DynamicSysStats,
    ) {
        section_header(ui, self.tr("性能模式切换", "Power Mode"));
        ui.add_space(12.0);

        ui.columns(3, |cols| {
            let modes = [
                (
                    2,
                    self.tr("节能模式", "Silence"),
                    self.tr("低噪音长续航，适合日常办公", "Quiet & power saving"),
                    ACCENT_GREEN,
                ),
                (
                    0,
                    self.tr("均衡模式", "Balance"),
                    self.tr("性能与散热平衡，默认推荐", "Balanced performance & noise"),
                    ACCENT_BLUE,
                ),
                (
                    1,
                    self.tr("性能模式", "Performance"),
                    self.tr("释放满血性能，适合游戏高负载", "Maximum CPU/GPU performance"),
                    ACCENT,
                ),
            ];

            for (idx, (mode_id, title, desc, color)) in modes.iter().enumerate() {
                if caps.mode_num == 2 && *mode_id == 0 {
                    continue;
                }
                let active = hw.power_mode == *mode_id;
                let frame = egui::Frame::none()
                    .fill(if active { BG_CARD_HOVER } else { BG_CARD })
                    .stroke(Stroke::new(
                        if active { 1.8_f32 } else { 1.0_f32 },
                        if active { *color } else { BORDER_SUBTLE },
                    ))
                    .rounding(Rounding::same(12.0))
                    .inner_margin(egui::Margin::same(14.0));

                let resp = frame
                    .show(&mut cols[idx], |ui| {
                        ui.set_min_height(80.0);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(*title)
                                        .size(15.0)
                                        .strong()
                                        .color(if active { *color } else { TEXT_PRIMARY }),
                                );
                                if active {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new(self.tr("● 当前", "● Active"))
                                                    .size(11.0)
                                                    .color(*color),
                                            );
                                        },
                                    );
                                }
                            });
                            ui.add_space(6.0);
                            ui.label(RichText::new(*desc).size(12.0).color(TEXT_MUTED));
                        });
                    })
                    .response
                    .interact(Sense::click());

                if resp.clicked() {
                    let _ = self.cmd_tx.send(HwCommand::SetPowerMode(*mode_id));
                }
                if resp.hovered() {
                    cols[idx].ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            }
        });

        ui.add_space(24.0);
        section_header(ui, self.tr("实时硬件状态", "Live Hardware Monitor"));
        ui.add_space(12.0);

        ui.columns(3, |cols| {
            let cpu_pct = (hw.cpu_temp as f32 / 100.0).clamp(0.0, 1.0);
            let cpu_color = if hw.cpu_temp >= 85 {
                ACCENT_RED
            } else if hw.cpu_temp >= 65 {
                ACCENT
            } else {
                ACCENT_GREEN
            };
            let fan_sub = if caps.fan_num >= 2 && caps.support_gpu {
                format!("Fan: {} / {} RPM", hw.fan1_rpm, hw.fan2_rpm)
            } else {
                format!("Fan: {} RPM", hw.fan1_rpm)
            };
            draw_gauge_card(
                &mut cols[0],
                self.tr("CPU 温度", "CPU Temp"),
                &format!("{}", hw.cpu_temp),
                "°C",
                &fan_sub,
                cpu_pct,
                cpu_color,
            );

            let mem_pct = (dyn_stats.mem_percent as f32 / 100.0).clamp(0.0, 1.0);
            draw_gauge_card(
                &mut cols[1],
                self.tr("内存使用率", "Memory Usage"),
                &format!("{}", dyn_stats.mem_percent),
                "%",
                &format!("{:.1} / {:.1} GB", dyn_stats.mem_used_gb, dyn_stats.mem_total_gb),
                mem_pct,
                ACCENT_BLUE,
            );

            let disk_pct = (dyn_stats.disk_percent as f32 / 100.0).clamp(0.0, 1.0);
            draw_gauge_card(
                &mut cols[2],
                self.tr("系统盘 (C:)", "Disk (C:)"),
                &format!("{}", dyn_stats.disk_percent),
                "%",
                &format!(
                    "{} {:.0} / {:.0} GB",
                    self.tr("可用", "Free"),
                    dyn_stats.disk_free_gb,
                    dyn_stats.disk_total_gb
                ),
                disk_pct,
                ACCENT,
            );
        });
    }

    fn ui_fan_tab(&mut self, ui: &mut egui::Ui, caps: &HardwareCapabilities, hw: &HardwareStatus) {
        let fan_count = if caps.fan_num >= 2 && caps.support_gpu { 2 } else { 1 };

        section_header(ui, self.tr("风扇转速监控", "Fan Speed Monitor"));
        ui.add_space(12.0);

        if fan_count == 2 {
            ui.columns(2, |cols| {
                draw_gauge_card(
                    &mut cols[0],
                    self.tr("风扇 1 (CPU)", "Fan 1 (CPU)"),
                    &format!("{}", hw.fan1_rpm),
                    "RPM",
                    self.tr("实时转速", "Live Speed"),
                    (hw.fan1_rpm as f32 / 6000.0).clamp(0.0, 1.0),
                    ACCENT_BLUE,
                );
                draw_gauge_card(
                    &mut cols[1],
                    self.tr("风扇 2 (GPU)", "Fan 2 (GPU)"),
                    &format!("{}", hw.fan2_rpm),
                    "RPM",
                    self.tr("实时转速", "Live Speed"),
                    (hw.fan2_rpm as f32 / 6000.0).clamp(0.0, 1.0),
                    ACCENT,
                );
            });
        } else {
            // Single-fan laptop: balanced horizontal card with gauge + status summary
            card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    draw_gauge_ring(
                        ui,
                        &format!("{}", hw.fan1_rpm),
                        "RPM",
                        (hw.fan1_rpm as f32 / 6000.0).clamp(0.0, 1.0),
                        ACCENT_BLUE,
                    );
                    ui.add_space(20.0);
                    ui.vertical(|ui| {
                        ui.add_space(14.0);
                        ui.label(
                            RichText::new(self.tr("风扇 1 (CPU 主风扇)", "Fan 1 (Main CPU Fan)"))
                                .size(15.5)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.add_space(6.0);
                        let mode_label = match self.fan_mode {
                            FanMode::Auto => self.tr("当前策略：自动 (EC 固件温控)", "Mode: Auto (EC Firmware)"),
                            FanMode::Custom => self.tr("当前策略：自定义占空比", "Mode: Custom Duty"),
                            FanMode::Max => self.tr("当前策略：最大满速散热", "Mode: Max Speed"),
                        };
                        ui.label(RichText::new(mode_label).size(13.0).color(ACCENT));
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "{} {} °C",
                                self.tr("当前 CPU 温度：", "CPU Temp:"),
                                hw.cpu_temp
                            ))
                            .size(12.5)
                            .color(TEXT_MUTED),
                        );
                    });
                });
            });
        }

        ui.add_space(22.0);
        section_header(ui, self.tr("风扇策略", "Fan Strategy"));
        ui.add_space(12.0);

        ui.columns(3, |cols| {
            let strategies = [
                (FanMode::Auto, self.tr("自动", "Auto"), self.tr("EC 智能温控", "EC Smart Control"), 101),
                (FanMode::Custom, self.tr("自定义", "Custom"), self.tr("手动 35%–100%", "Manual 35%–100%"), 50),
                (FanMode::Max, self.tr("最大", "Max"), self.tr("100% 满速强冷", "100% Full Speed"), 100),
            ];
            for (idx, (mode, title, sub, duty_cmd)) in strategies.iter().enumerate() {
                let selected = self.fan_mode == *mode;
                let frame = egui::Frame::none()
                    .fill(if selected {
                        Color32::from_rgba_unmultiplied(245, 178, 22, 32)
                    } else {
                        BG_CARD
                    })
                    .stroke(Stroke::new(
                        if selected { 1.8_f32 } else { 1.0_f32 },
                        if selected { ACCENT } else { BORDER_SUBTLE },
                    ))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(egui::Margin::symmetric(14.0, 10.0));

                let resp = frame
                    .show(&mut cols[idx], |ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(*title)
                                    .size(14.5)
                                    .strong()
                                    .color(if selected { ACCENT } else { TEXT_PRIMARY }),
                            );
                            ui.label(RichText::new(*sub).size(11.5).color(TEXT_MUTED));
                        });
                    })
                    .response
                    .interact(Sense::click());

                if resp.clicked() {
                    self.fan_mode = *mode;
                    if *mode == FanMode::Custom {
                        self.fan1_slider = 50;
                        self.fan2_slider = 50;
                    }
                    if fan_count == 2 {
                        let _ = self.cmd_tx.send(HwCommand::SetBothFans(*duty_cmd));
                    } else {
                        let _ = self.cmd_tx.send(HwCommand::SetFanDuty { fan: 1, duty: *duty_cmd });
                    }
                }
                if resp.hovered() {
                    cols[idx].ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            }
        });

        ui.add_space(14.0);
        let custom_enabled = self.fan_mode == FanMode::Custom;
        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.add_enabled_ui(custom_enabled, |ui| {
                ui.style_mut().spacing.slider_width = (ui.available_width() - 180.0).max(160.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(self.tr("风扇 1 占空比", "Fan 1 Duty"))
                            .size(13.5)
                            .color(if custom_enabled { TEXT_PRIMARY } else { TEXT_MUTED }),
                    );
                    ui.add_space(10.0);
                    let r1 = ui.add(
                        egui::Slider::new(&mut self.fan1_slider, 35..=100)
                            .show_value(false),
                    );
                    ui.add_space(8.0);
                    let badge_text = if custom_enabled {
                        format!("{}%", self.fan1_slider)
                    } else if self.fan_mode == FanMode::Max {
                        "100%".into()
                    } else {
                        "Auto".into()
                    };
                    ui.label(
                        RichText::new(badge_text)
                            .size(13.5)
                            .strong()
                            .color(if custom_enabled { ACCENT } else { TEXT_MUTED }),
                    );
                    if r1.drag_stopped() || (r1.changed() && !r1.dragged()) {
                        let _ = self.cmd_tx.send(HwCommand::SetFanDuty {
                            fan: 1,
                            duty: self.fan1_slider as i32,
                        });
                    }
                });

                if fan_count == 2 {
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(self.tr("风扇 2 占空比", "Fan 2 Duty"))
                                .size(13.5)
                                .color(if custom_enabled { TEXT_PRIMARY } else { TEXT_MUTED }),
                        );
                        ui.add_space(10.0);
                        let r2 = ui.add(
                            egui::Slider::new(&mut self.fan2_slider, 35..=100)
                                .show_value(false),
                        );
                        ui.add_space(8.0);
                        let badge_text = if custom_enabled {
                            format!("{}%", self.fan2_slider)
                        } else if self.fan_mode == FanMode::Max {
                            "100%".into()
                        } else {
                            "Auto".into()
                        };
                        ui.label(
                            RichText::new(badge_text)
                                .size(13.5)
                                .strong()
                                .color(if custom_enabled { ACCENT } else { TEXT_MUTED }),
                        );
                        if r2.drag_stopped() || (r2.changed() && !r2.dragged()) {
                            let _ = self.cmd_tx.send(HwCommand::SetFanDuty {
                                fan: 2,
                                duty: self.fan2_slider as i32,
                            });
                        }
                    });
                }
            });
        });
    }

    fn ui_feature_tab(
        &mut self,
        ui: &mut egui::Ui,
        caps: &HardwareCapabilities,
        hw: &HardwareStatus,
    ) {
        section_header(ui, self.tr("功能设定", "Feature Settings"));
        ui.add_space(12.0);

        // OSD Toggle
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(self.tr("模式图标提示 (OSD)", "Mode OSD Indicator"))
                            .size(15.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(self.tr(
                            "开启后切换模式会在屏幕显示提示图标；关闭则不显示。",
                            "Show on-screen icon when switching power modes.",
                        ))
                        .size(12.0)
                        .color(TEXT_MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut osd = hw.osd_on;
                    if toggle_switch(ui, &mut osd).clicked() {
                        let _ = self.cmd_tx.send(HwCommand::SetFeature {
                            id: 1,
                            val: if osd { 1 } else { 0 },
                        });
                    }
                });
            });
        });

        ui.add_space(12.0);

        // CPU Turbo Toggle
        let turbo_allowed = hw.power_mode == 1 || hw.power_mode == 3;
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("CPU Turbo")
                            .size(15.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(3.0);
                    let hint = if !caps.support_cpu_turbo {
                        self.tr("当前机型固件未报告支持 CPU Turbo（仅性能模式可用）", "Firmware did not report CPU Turbo support")
                    } else if !turbo_allowed {
                        self.tr("仅在性能模式下可切换 CPU Turbo", "Only available in Performance mode")
                    } else {
                        self.tr("控制处理器睿频加速开关", "Toggle CPU Turbo Boost")
                    };
                    ui.label(RichText::new(hint).size(12.0).color(TEXT_MUTED));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_enabled_ui(turbo_allowed, |ui| {
                        let mut turbo = hw.cpu_turbo_on;
                        if toggle_switch(ui, &mut turbo).clicked() {
                            let _ = self.cmd_tx.send(HwCommand::SetFeature {
                                id: 5,
                                val: if turbo { 1 } else { 0 },
                            });
                        }
                    });
                });
            });
        });
    }

    fn ui_sysinfo_tab(
        &mut self,
        ui: &mut egui::Ui,
        info: &StaticSystemInfo,
        dyn_stats: &DynamicSysStats,
    ) {
        ui.horizontal(|ui| {
            section_header(ui, self.tr("常规系统信息", "System Information"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new(self.tr("刷新", "Refresh")).size(12.5))
                            .fill(BG_CARD)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .rounding(Rounding::same(6.0)),
                    )
                    .clicked()
                {
                    let _ = self.cmd_tx.send(HwCommand::RefreshNow);
                }
            });
        });
        ui.add_space(12.0);

        let rows = [
            (self.tr("操作系统", "OS"), format!("{} ({})", info.os_name, info.os_arch)),
            (self.tr("处理器", "Processor"), info.cpu_name.clone()),
            (self.tr("主板", "Motherboard"), info.baseboard.clone()),
            (self.tr("BIOS 版本", "BIOS Version"), info.bios_version.clone()),
            (self.tr("显示器", "Display"), info.display_info.clone()),
            (
                self.tr("内存", "Memory"),
                format!(
                    "{}% ({:.1} GB / {:.1} GB)",
                    dyn_stats.mem_percent, dyn_stats.mem_used_gb, dyn_stats.mem_total_gb
                ),
            ),
            (
                self.tr("系统盘 (C:)", "Disk (C:)"),
                format!(
                    "{}% ({} {:.0} GB / {:.0} GB)",
                    dyn_stats.disk_percent,
                    self.tr("可用", "Free"),
                    dyn_stats.disk_free_gb,
                    dyn_stats.disk_total_gb
                ),
            ),
            (self.tr("OSD 版本", "OSD Version"), info.osd_version.clone()),
        ];

        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            egui::Grid::new("sysinfo_grid")
                .num_columns(2)
                .spacing([24.0, 12.0])
                .show(ui, |ui| {
                    for (k, v) in rows {
                        ui.label(RichText::new(k).size(13.5).color(TEXT_MUTED));
                        ui.label(RichText::new(v).size(13.5).color(TEXT_PRIMARY));
                        ui.end_row();
                    }
                });
        });
    }
}

fn section_header(ui: &mut egui::Ui, title: &str) {
    ui.horizontal(|ui| {
        let (bar, _) = ui.allocate_exact_size(Vec2::new(3.5, 16.0), Sense::hover());
        ui.painter().rect_filled(bar, Rounding::same(2.0), ACCENT);
        ui.label(RichText::new(title).size(15.5).strong().color(TEXT_PRIMARY));
    });
}

fn card_frame() -> egui::Frame {
    egui::Frame::none()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .rounding(Rounding::same(12.0))
        .inner_margin(egui::Margin::same(16.0))
}

fn draw_gauge_ring(ui: &mut egui::Ui, value_text: &str, unit_text: &str, ratio: f32, color: Color32) {
    let size = Vec2::splat(130.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    let center = rect.center();
    let radius = 52.0_f32;
    let stroke_w = 8.5_f32;

    // Subtle track ring
    painter.circle_stroke(
        center,
        radius,
        Stroke::new(stroke_w, Color32::from_rgb(42, 52, 69)),
    );

    // Active arc
    let segments = 60;
    let clamped = ratio.clamp(0.0, 1.0);
    let start_angle = -PI / 2.0;
    let sweep = clamped * 2.0 * PI;
    let active_segs = ((segments as f32) * clamped).ceil() as usize;
    if active_segs > 0 {
        let mut pts = Vec::with_capacity(active_segs + 1);
        for i in 0..=active_segs {
            let t = (i as f32 / active_segs as f32).min(1.0);
            let ang = start_angle + sweep * t;
            pts.push(Pos2::new(
                center.x + radius * ang.cos(),
                center.y + radius * ang.sin(),
            ));
        }
        painter.add(egui::Shape::line(pts, Stroke::new(stroke_w, color)));
    }

    // Center numeric value + smaller unit below so text never collides with ring
    painter.text(
        Pos2::new(center.x, center.y - 7.0),
        egui::Align2::CENTER_CENTER,
        value_text,
        egui::FontId::proportional(21.0),
        TEXT_PRIMARY,
    );
    painter.text(
        Pos2::new(center.x, center.y + 14.0),
        egui::Align2::CENTER_CENTER,
        unit_text,
        egui::FontId::proportional(11.5),
        TEXT_MUTED,
    );
}

fn draw_gauge_card(
    ui: &mut egui::Ui,
    title: &str,
    value_text: &str,
    unit_text: &str,
    sub_text: &str,
    ratio: f32,
    color: Color32,
) {
    card_frame().show(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(title).size(13.5).color(TEXT_MUTED));
            ui.add_space(6.0);
            draw_gauge_ring(ui, value_text, unit_text, ratio, color);
            ui.add_space(4.0);
            ui.label(RichText::new(sub_text).size(11.5).color(TEXT_MUTED));
        });
    });
}

fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let desired_size = Vec2::new(48.0, 25.0);
    let (rect, mut response) = ui.allocate_exact_size(desired_size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
        let visuals = ui.style().interact(&response);
        let bg = if *on { ACCENT } else { Color32::from_rgb(58, 70, 88) };
        let radius = rect.height() * 0.5;
        ui.painter().rect(rect, Rounding::same(radius), bg, visuals.bg_stroke);
        let circle_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        let center = Pos2::new(circle_x, rect.center().y);
        ui.painter().circle_filled(center, radius - 3.0, Color32::WHITE);
    }
    response
}

fn load_window_icon() -> Option<egui::IconData> {
    // ICO.ico is a 32x32 32bpp BGRA DIB starting at offset 22 + 40-byte BITMAPINFOHEADER = 62
    if ICO_BYTES.len() < 62 + 32 * 32 * 4 {
        return None;
    }
    let width = 32usize;
    let height = 32usize;
    let pixel_data = &ICO_BYTES[62..62 + width * height * 4];
    let mut rgba = vec![0u8; width * height * 4];
    // BMP in ICO is stored bottom-up in BGRA order
    for y in 0..height {
        let src_row = (height - 1 - y) * width * 4;
        let dst_row = y * width * 4;
        for x in 0..width {
            let s = src_row + x * 4;
            let d = dst_row + x * 4;
            rgba[d] = pixel_data[s + 2];     // R
            rgba[d + 1] = pixel_data[s + 1]; // G
            rgba[d + 2] = pixel_data[s];     // B
            rgba[d + 3] = pixel_data[s + 3]; // A
        }
    }
    Some(egui::IconData {
        rgba,
        width: width as u32,
        height: height as u32,
    })
}

fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let candidates = [
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\simhei.ttf",
        "C:\\Windows\\Fonts\\simsun.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("cn_font".to_owned(), FontData::from_owned(bytes));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "cn_font".to_owned());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .push("cn_font".to_owned());
            break;
        }
    }
    ctx.set_fonts(fonts);
}

fn configure_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_DARK;
    visuals.panel_fill = BG_DARK;
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(44, 55, 73);
    visuals.widgets.hovered.bg_fill = BG_CARD_HOVER;
    visuals.widgets.active.bg_fill = ACCENT;
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    ctx.set_visuals(visuals);
}

fn main() -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(APP_WINDOW_TITLE)
        .with_inner_size([780.0, 520.0])
        .with_min_inner_size([680.0, 460.0])
        .with_resizable(true);

    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Mechrevo Control Center",
        options,
        Box::new(|cc| Ok(Box::new(ControlCenterApp::new(cc)))),
    )
}
