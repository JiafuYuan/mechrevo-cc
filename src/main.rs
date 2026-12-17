#![windows_subsystem = "windows"]

mod sys_info;
mod wmi_hw;

use eframe::egui::{
    self, Color32, ColorImage, FontData, FontDefinitions, FontFamily, Pos2, Rect, RichText,
    Rounding, Sense, Stroke, TextureHandle, TextureOptions, Vec2,
};
use std::f32::consts::PI;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use sys_info::{query_dynamic_stats, query_static_system_info, DynamicSysStats, StaticSystemInfo};
use windows::core::PCWSTR;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
use wmi_hw::{HardwareCapabilities, HardwareStatus, WmiHardware};

const BG_DARK: Color32 = Color32::from_rgb(13, 17, 23);
const BG_PANEL: Color32 = Color32::from_rgb(20, 26, 35);
const BG_CARD: Color32 = Color32::from_rgb(26, 34, 46);
const BG_CARD_HOVER: Color32 = Color32::from_rgb(33, 43, 58);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(42, 53, 71);
const ACCENT: Color32 = Color32::from_rgb(245, 178, 22);
const ACCENT_BLUE: Color32 = Color32::from_rgb(56, 189, 248);
const ACCENT_GREEN: Color32 = Color32::from_rgb(52, 211, 153);
const ACCENT_RED: Color32 = Color32::from_rgb(248, 113, 113);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(240, 244, 250);
const TEXT_MUTED: Color32 = Color32::from_rgb(142, 158, 180);

const APP_WINDOW_TITLE: &str = "机械革命控制中心";
const ICON_64_RGBA: &[u8] = include_bytes!("../assets/icon_64.rgba");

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
    logo_tex: Option<TextureHandle>,
    copied_until: Option<Instant>,
    shared: Arc<Mutex<SharedState>>,
    cmd_tx: mpsc::Sender<HwCommand>,
}

impl ControlCenterApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_fonts(&cc.egui_ctx);
        configure_style(&cc.egui_ctx);

        let logo_tex = if ICON_64_RGBA.len() == 64 * 64 * 4 {
            let img = ColorImage::from_rgba_unmultiplied([64, 64], ICON_64_RGBA);
            Some(cc.egui_ctx.load_texture("app_logo", img, TextureOptions::LINEAR))
        } else {
            None
        };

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
            logo_tex,
            copied_until: None,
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
                // Blend caption bar seamlessly into BG_PANEL RGB(20, 26, 35) -> COLORREF 0x00BBGGRR
                let caption_color: u32 =
                    (BG_PANEL.r() as u32) | ((BG_PANEL.g() as u32) << 8) | ((BG_PANEL.b() as u32) << 16);
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_CAPTION_COLOR,
                    &caption_color as *const u32 as *const _,
                    std::mem::size_of::<u32>() as u32,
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
    let static_info = query_static_system_info();
    let dyn_stats = query_dynamic_stats();
    if let Ok(mut st) = shared.lock() {
        st.sys_static = static_info;
        st.sys_dyn = dyn_stats;
    }
    ctx.request_repaint();

    let mut hw_conn = WmiHardware::connect();
    match &hw_conn {
        Ok(hw) => {
            let caps = hw.query_capabilities();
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
            .exact_height(54.0)
            .frame(
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(28, 37, 50)))
                    .inner_margin(egui::Margin::symmetric(18.0, 10.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    if let Some(tex) = &self.logo_tex {
                        ui.image((tex.id(), Vec2::splat(26.0)));
                        ui.add_space(6.0);
                    }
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
                        .rounding(Rounding::same(7.0))
                        .min_size(Vec2::new(42.0, 27.0));
                        let lresp = ui.add(lang_btn);
                        if lresp.clicked() {
                            self.zh = !self.zh;
                        }
                        if lresp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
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
                                20,
                            ))
                            .stroke(Stroke::new(
                                1.0_f32,
                                Color32::from_rgba_unmultiplied(
                                    dot_color.r(),
                                    dot_color.g(),
                                    dot_color.b(),
                                    60,
                                ),
                            ))
                            .rounding(Rounding::same(13.0))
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
            .exact_width(168.0)
            .resizable(false)
            .frame(
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(28, 37, 50)))
                    .inner_margin(egui::Margin::symmetric(12.0, 16.0)),
            )
            .show(ctx, |ui| {
                ui.vertical(|ui| {
                    let nav_items = [
                        (Tab::Mode, self.tr("模式设置", "Power Mode"), "⚡"),
                        (Tab::Fan, self.tr("风扇控制", "Fan Control"), "🌀"),
                        (Tab::Feature, self.tr("功能设定", "Features"), "⚙"),
                        (Tab::SysInfo, self.tr("常规信息", "System Info"), "💻"),
                    ];
                    for (tab, label, icon) in nav_items {
                        let selected = self.tab == tab;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(144.0, 42.0), Sense::click());
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            self.tab = tab;
                        }

                        let painter = ui.painter();
                        if selected {
                            painter.rect_filled(
                                rect,
                                Rounding::same(9.0),
                                Color32::from_rgba_unmultiplied(245, 178, 22, 24),
                            );
                            let bar = Rect::from_min_size(
                                Pos2::new(rect.left() + 2.0, rect.top() + 9.0),
                                Vec2::new(3.5, rect.height() - 18.0),
                            );
                            painter.rect_filled(bar, Rounding::same(2.0), ACCENT);
                        } else if resp.hovered() {
                            painter.rect_filled(
                                rect,
                                Rounding::same(9.0),
                                Color32::from_rgba_unmultiplied(255, 255, 255, 10),
                            );
                        }

                        let text_color = if selected { ACCENT } else { TEXT_PRIMARY };
                        painter.text(
                            Pos2::new(rect.left() + 22.0, rect.center().y),
                            egui::Align2::CENTER_CENTER,
                            icon,
                            egui::FontId::proportional(14.5),
                            text_color,
                        );
                        painter.text(
                            Pos2::new(rect.left() + 40.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            label,
                            egui::FontId::proportional(14.0),
                            text_color,
                        );
                        ui.add_space(6.0);
                    }

                    // Push live vitals mini-card to bottom of sidebar
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                        egui::Frame::none()
                            .fill(BG_CARD)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .rounding(Rounding::same(10.0))
                            .inner_margin(egui::Margin::same(11.0))
                            .show(ui, |ui| {
                                ui.set_min_width(122.0);
                                let mode_str = match hw.power_mode {
                                    0 => self.tr("均衡模式", "Balance"),
                                    1 => self.tr("性能模式", "Performance"),
                                    2 => self.tr("节能模式", "Silence"),
                                    _ => "-",
                                };
                                let mode_col = match hw.power_mode {
                                    0 => ACCENT_BLUE,
                                    1 => ACCENT,
                                    2 => ACCENT_GREEN,
                                    _ => TEXT_MUTED,
                                };
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(self.tr("模式", "Mode")).size(11.5).color(TEXT_MUTED));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.label(RichText::new(mode_str).size(11.5).strong().color(mode_col));
                                    });
                                });
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("CPU").size(11.5).color(TEXT_MUTED));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        let tc = if hw.cpu_temp >= 85 {
                                            ACCENT_RED
                                        } else if hw.cpu_temp >= 65 {
                                            ACCENT
                                        } else {
                                            ACCENT_GREEN
                                        };
                                        ui.label(RichText::new(format!("{} °C", hw.cpu_temp)).size(11.5).strong().color(tc));
                                    });
                                });
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(self.tr("风扇", "Fan")).size(11.5).color(TEXT_MUTED));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.label(RichText::new(format!("{} RPM", hw.fan1_rpm)).size(11.5).strong().color(ACCENT_BLUE));
                                    });
                                });
                            });
                    });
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
                        .fill(Color32::from_rgb(60, 24, 29))
                        .stroke(Stroke::new(1.0_f32, ACCENT_RED))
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
                    "🍃",
                    self.tr("节能模式", "Silence"),
                    self.tr("低噪音长续航，适合办公", "Quiet & power saving"),
                    ACCENT_GREEN,
                ),
                (
                    0,
                    "⚖",
                    self.tr("均衡模式", "Balance"),
                    self.tr("性能与散热平衡，默认推荐", "Balanced performance"),
                    ACCENT_BLUE,
                ),
                (
                    1,
                    "🔥",
                    self.tr("性能模式", "Performance"),
                    self.tr("满血释放，适合游戏高负载", "Max CPU/GPU output"),
                    ACCENT,
                ),
            ];

            for (idx, (mode_id, icon, title, desc, color)) in modes.iter().enumerate() {
                if caps.mode_num == 2 && *mode_id == 0 {
                    continue;
                }
                let active = hw.power_mode == *mode_id;
                let col_ui = &mut cols[idx];
                let frame = egui::Frame::none()
                    .fill(if active { BG_CARD_HOVER } else { BG_CARD })
                    .stroke(Stroke::new(
                        if active { 1.6_f32 } else { 1.0_f32 },
                        if active { *color } else { BORDER_SUBTLE },
                    ))
                    .rounding(Rounding::same(12.0))
                    .inner_margin(egui::Margin::same(14.0));

                let inner = frame.show(col_ui, |ui| {
                    ui.set_min_height(84.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            // Colored circular icon badge
                            let (badge_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                            ui.painter().circle_filled(
                                badge_rect.center(),
                                13.0,
                                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 32),
                            );
                            ui.painter().text(
                                badge_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                *icon,
                                egui::FontId::proportional(13.5),
                                *color,
                            );
                            ui.add_space(4.0);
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
                        ui.add_space(8.0);
                        ui.label(RichText::new(*desc).size(12.0).color(TEXT_MUTED));
                    });
                });

                let resp = inner.response.interact(Sense::click());
                if resp.clicked() {
                    let _ = self.cmd_tx.send(HwCommand::SetPowerMode(*mode_id));
                }
                if resp.hovered() {
                    col_ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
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
            card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    draw_gauge_arc(
                        ui,
                        &format!("{}", hw.fan1_rpm),
                        "RPM",
                        (hw.fan1_rpm as f32 / 6000.0).clamp(0.0, 1.0),
                        ACCENT_BLUE,
                    );
                    ui.add_space(22.0);
                    ui.vertical(|ui| {
                        ui.add_space(16.0);
                        ui.label(
                            RichText::new(self.tr("风扇 1 · CPU 主散热风扇", "Fan 1 · Main CPU Fan"))
                                .size(15.5)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.add_space(8.0);
                        let (mode_label, mode_col) = match self.fan_mode {
                            FanMode::Auto => (self.tr("当前策略：自动（EC 智能温控）", "Strategy: Auto (EC Firmware)"), ACCENT_GREEN),
                            FanMode::Custom => (self.tr("当前策略：自定义手动占空比", "Strategy: Custom Manual Duty"), ACCENT),
                            FanMode::Max => (self.tr("当前策略：最大满速强冷", "Strategy: Max Full Speed"), ACCENT_RED),
                        };
                        ui.label(RichText::new(mode_label).size(13.0).color(mode_col));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(self.tr("CPU 实时温度：", "CPU Temp:")).size(12.5).color(TEXT_MUTED));
                            ui.label(RichText::new(format!("{} °C", hw.cpu_temp)).size(13.0).strong().color(TEXT_PRIMARY));
                        });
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
                        Color32::from_rgba_unmultiplied(245, 178, 22, 28)
                    } else {
                        BG_CARD
                    })
                    .stroke(Stroke::new(
                        if selected { 1.6_f32 } else { 1.0_f32 },
                        if selected { ACCENT } else { BORDER_SUBTLE },
                    ))
                    .rounding(Rounding::same(11.0))
                    .inner_margin(egui::Margin::symmetric(14.0, 11.0));

                let resp = frame
                    .show(&mut cols[idx], |ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(*title)
                                    .size(14.5)
                                    .strong()
                                    .color(if selected { ACCENT } else { TEXT_PRIMARY }),
                            );
                            ui.add_space(2.0);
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
            let badge1 = if custom_enabled {
                format!("{}%", self.fan1_slider)
            } else if self.fan_mode == FanMode::Max {
                "100%".into()
            } else {
                "Auto".into()
            };
            if custom_duty_slider(
                ui,
                self.tr("风扇 1 占空比", "Fan 1 Duty"),
                &mut self.fan1_slider,
                35..=100,
                custom_enabled,
                &badge1,
            ) {
                let _ = self.cmd_tx.send(HwCommand::SetFanDuty {
                    fan: 1,
                    duty: self.fan1_slider as i32,
                });
            }

            if fan_count == 2 {
                ui.add_space(14.0);
                let badge2 = if custom_enabled {
                    format!("{}%", self.fan2_slider)
                } else if self.fan_mode == FanMode::Max {
                    "100%".into()
                } else {
                    "Auto".into()
                };
                if custom_duty_slider(
                    ui,
                    self.tr("风扇 2 占空比", "Fan 2 Duty"),
                    &mut self.fan2_slider,
                    35..=100,
                    custom_enabled,
                    &badge2,
                ) {
                    let _ = self.cmd_tx.send(HwCommand::SetFanDuty {
                        fan: 2,
                        duty: self.fan2_slider as i32,
                    });
                }
            }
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

        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(self.tr("模式图标提示 (OSD)", "Mode OSD Indicator"))
                            .size(15.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(4.0);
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
                    ui.add_space(4.0);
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

        ui.horizontal(|ui| {
            section_header(ui, self.tr("常规系统信息", "System Information"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ref_btn = egui::Button::new(RichText::new(self.tr("刷新", "Refresh")).size(12.0))
                    .fill(BG_CARD)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .rounding(Rounding::same(7.0));
                if ui.add(ref_btn).clicked() {
                    let _ = self.cmd_tx.send(HwCommand::RefreshNow);
                }
                ui.add_space(8.0);
                let is_copied = self
                    .copied_until
                    .map(|t| Instant::now() < t)
                    .unwrap_or(false);
                let copy_label = if is_copied {
                    self.tr("已复制 ✓", "Copied ✓")
                } else {
                    self.tr("复制配置", "Copy Specs")
                };
                let copy_btn = egui::Button::new(
                    RichText::new(copy_label)
                        .size(12.0)
                        .color(if is_copied { ACCENT_GREEN } else { TEXT_PRIMARY }),
                )
                .fill(BG_CARD)
                .stroke(Stroke::new(
                    1.0_f32,
                    if is_copied { ACCENT_GREEN } else { BORDER_SUBTLE },
                ))
                .rounding(Rounding::same(7.0));
                if ui.add(copy_btn).clicked() {
                    let text = rows
                        .iter()
                        .map(|(k, v)| format!("{k}: {v}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    ui.output_mut(|o| o.copied_text = text);
                    self.copied_until = Some(Instant::now() + Duration::from_secs(2));
                }
            });
        });
        ui.add_space(12.0);

        card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            for (idx, (k, v)) in rows.iter().enumerate() {
                if idx > 0 {
                    let (sep_rect, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), 1.0),
                        Sense::hover(),
                    );
                    ui.painter().rect_filled(
                        sep_rect,
                        Rounding::ZERO,
                        Color32::from_rgb(34, 44, 59),
                    );
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(110.0, 20.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.label(RichText::new(*k).size(13.0).color(TEXT_MUTED));
                        },
                    );
                    ui.label(RichText::new(v).size(13.0).color(TEXT_PRIMARY));
                });
                ui.add_space(6.0);
            }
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

/// 270-degree tachometer-style arc gauge with subtle outer glow and crisp readout
fn draw_gauge_arc(
    ui: &mut egui::Ui,
    value_text: &str,
    unit_text: &str,
    ratio: f32,
    color: Color32,
) {
    let size = Vec2::splat(134.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    let center = rect.center();
    let radius = 52.0_f32;
    let stroke_w = 9.0_f32;

    // 270° arc: starts at bottom-left (135° = 3*PI/4), sweeps clockwise 270° (3*PI/2) to bottom-right (45°)
    let start_angle = 0.75 * PI;
    let total_sweep = 1.5 * PI;
    let segments = 56;

    // Background track arc
    let mut bg_pts = Vec::with_capacity(segments + 1);
    for i in 0..=segments {
        let t = i as f32 / segments as f32;
        let ang = start_angle + total_sweep * t;
        bg_pts.push(Pos2::new(
            center.x + radius * ang.cos(),
            center.y + radius * ang.sin(),
        ));
    }
    let track_color = Color32::from_rgb(40, 50, 67);
    painter.add(egui::Shape::line(bg_pts.clone(), Stroke::new(stroke_w, track_color)));
    // Rounded end caps for track
    if let (Some(&p0), Some(&p1)) = (bg_pts.first(), bg_pts.last()) {
        painter.circle_filled(p0, stroke_w * 0.5, track_color);
        painter.circle_filled(p1, stroke_w * 0.5, track_color);
    }

    // Active progress arc + subtle outer glow
    let clamped = ratio.clamp(0.0, 1.0);
    let active_segs = ((segments as f32) * clamped).ceil() as usize;
    if active_segs > 0 {
        let active_sweep = total_sweep * clamped;
        let mut pts = Vec::with_capacity(active_segs + 1);
        for i in 0..=active_segs {
            let t = (i as f32 / active_segs as f32).min(1.0);
            let ang = start_angle + active_sweep * t;
            pts.push(Pos2::new(
                center.x + radius * ang.cos(),
                center.y + radius * ang.sin(),
            ));
        }
        let glow = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 36);
        painter.add(egui::Shape::line(pts.clone(), Stroke::new(stroke_w + 6.0, glow)));
        painter.add(egui::Shape::line(pts.clone(), Stroke::new(stroke_w, color)));
        if let (Some(&p0), Some(&p1)) = (pts.first(), pts.last()) {
            painter.circle_filled(p0, stroke_w * 0.5, color);
            painter.circle_filled(p1, stroke_w * 0.5, color);
        }
    }

    // Bold numeric value + muted unit label
    painter.text(
        Pos2::new(center.x, center.y - 4.0),
        egui::Align2::CENTER_CENTER,
        value_text,
        egui::FontId::proportional(23.0),
        TEXT_PRIMARY,
    );
    painter.text(
        Pos2::new(center.x, center.y + 18.0),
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
            ui.add_space(4.0);
            draw_gauge_arc(ui, value_text, unit_text, ratio, color);
            ui.add_space(2.0);
            ui.label(RichText::new(sub_text).size(11.5).color(TEXT_MUTED));
        });
    });
}

/// Custom sleek filled slider; returns true when user finishes changing the value
fn custom_duty_slider(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    enabled: bool,
    badge_text: &str,
) -> bool {
    let mut committed = false;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(label)
                .size(13.5)
                .color(if enabled { TEXT_PRIMARY } else { TEXT_MUTED }),
        );
        ui.add_space(12.0);

        let track_w = (ui.available_width() - 68.0).max(140.0);
        let desired = Vec2::new(track_w, 26.0);
        let sense = if enabled {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let (rect, resp) = ui.allocate_exact_size(desired, sense);

        let min = *range.start() as f32;
        let max = *range.end() as f32;
        let pad = 9.0_f32;
        let left_x = rect.left() + pad;
        let right_x = rect.right() - pad;

        if enabled {
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if (resp.dragged() || resp.clicked()) && resp.interact_pointer_pos().is_some() {
                let px = resp.interact_pointer_pos().unwrap().x;
                let t = ((px - left_x) / (right_x - left_x)).clamp(0.0, 1.0);
                *value = (min + t * (max - min)).round() as u32;
            }
            if resp.drag_stopped() || resp.clicked() {
                committed = true;
            }
        }

        let t = ((*value as f32 - min) / (max - min)).clamp(0.0, 1.0);
        let knob_x = left_x + t * (right_x - left_x);
        let cy = rect.center().y;
        let track_h = 6.0_f32;

        let painter = ui.painter();
        let track_rect = Rect::from_min_max(
            Pos2::new(left_x, cy - track_h * 0.5),
            Pos2::new(right_x, cy + track_h * 0.5),
        );
        painter.rect_filled(track_rect, Rounding::same(3.0), Color32::from_rgb(42, 53, 71));

        let fill_color = if enabled {
            ACCENT
        } else {
            Color32::from_rgb(76, 89, 110)
        };
        let fill_rect = Rect::from_min_max(
            Pos2::new(left_x, cy - track_h * 0.5),
            Pos2::new(knob_x, cy + track_h * 0.5),
        );
        painter.rect_filled(fill_rect, Rounding::same(3.0), fill_color);

        if enabled && (resp.hovered() || resp.dragged()) {
            painter.circle_filled(
                Pos2::new(knob_x, cy),
                12.5,
                Color32::from_rgba_unmultiplied(ACCENT.r(), ACCENT.g(), ACCENT.b(), 45),
            );
        }
        painter.circle_filled(
            Pos2::new(knob_x, cy),
            8.0,
            if enabled { Color32::WHITE } else { Color32::from_rgb(130, 144, 165) },
        );
        if enabled {
            painter.circle_stroke(Pos2::new(knob_x, cy), 8.0, Stroke::new(2.0_f32, ACCENT));
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::Frame::none()
                .fill(if enabled {
                    Color32::from_rgba_unmultiplied(245, 178, 22, 26)
                } else {
                    Color32::from_rgb(34, 43, 57)
                })
                .rounding(Rounding::same(6.0))
                .inner_margin(egui::Margin::symmetric(8.0, 3.0))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(badge_text)
                            .size(12.5)
                            .strong()
                            .color(if enabled { ACCENT } else { TEXT_MUTED }),
                    );
                });
        });
    });
    committed
}

fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let desired_size = Vec2::new(48.0, 26.0);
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
        let bg = if *on { ACCENT } else { Color32::from_rgb(56, 68, 88) };
        let radius = rect.height() * 0.5;
        ui.painter().rect_filled(rect, Rounding::same(radius), bg);
        let circle_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        let center = Pos2::new(circle_x, rect.center().y);
        ui.painter().circle_filled(center, radius - 3.5, Color32::WHITE);
    }
    response
}

fn load_window_icon() -> Option<egui::IconData> {
    if ICON_64_RGBA.len() != 64 * 64 * 4 {
        return None;
    }
    Some(egui::IconData {
        rgba: ICON_64_RGBA.to_vec(),
        width: 64,
        height: 64,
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
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(42, 53, 71);
    visuals.widgets.hovered.bg_fill = BG_CARD_HOVER;
    visuals.widgets.active.bg_fill = ACCENT;
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    ctx.set_visuals(visuals);
}

fn main() -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(APP_WINDOW_TITLE)
        .with_inner_size([800.0, 540.0])
        .with_min_inner_size([700.0, 480.0])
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
