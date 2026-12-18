//! LOG: a tiny always-on-top focus timer and time log for Windows.

#![windows_subsystem = "windows"]

mod app;
mod drag;
mod pixel;
mod place;
mod session;
mod stats;
mod store;
mod theme;
mod when;
mod win;

use std::sync::Arc;
use std::time::Duration;

use egui::{FontData, FontDefinitions, FontFamily, Visuals};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::app::{App, CANVAS, first_position};
use crate::store::{Config, Paths};

fn main() {
    win::restrict_dll_search();
    win::use_real_pixels();
    // One LOG at a time (start-up entry plus a manual launch would double-log).
    let _instance = match win::single_instance() {
        Ok(Some(instance)) => instance,
        Ok(None) => {
            win::message("LOG is already running. Look for the pill on your screen.");
            return;
        }
        Err(e) => {
            win::message(&format!("LOG couldn't start.\n\n{e}"));
            return;
        }
    };
    // Without a console, a failure would otherwise look like nothing happened.
    if let Err(e) = run() {
        win::message(&format!(
            "LOG couldn't start. If this mentions OpenGL, update your graphics driver.\n\n{e}"
        ));
    }
}

fn run() -> eframe::Result {
    let paths = Paths::from_home().map_err(|e| eframe::Error::AppCreation(Box::new(e)))?;
    let cfg = Config::load(&paths.config).map_err(|e| {
        let file = paths.config.display();
        eframe::Error::AppCreation(format!("The settings file can't be read: {file}\n{e}").into())
    })?;
    let pos = first_position(&cfg, win::system_scale());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("LOG")
            .with_inner_size(CANVAS)
            .with_position(pos)
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_always_on_top()
            // Set from the exe instead; without this the library shows its own.
            .with_icon(egui::IconData::default())
            .with_active(false),
        renderer: eframe::Renderer::Glow,
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        ..Default::default()
    };

    eframe::run_native(
        "LOG",
        options,
        Box::new(move |cc| {
            setup_style(&cc.egui_ctx);
            let hwnd = match cc.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => Some(win::Hwnd::from_raw(h.hwnd.get())),
                _ => None,
            };
            if let Some(h) = hwnd {
                h.hide_dwm_border();
                drag::install(h);
                h.set_icon_from_exe();
                // Other always-on-top windows can cover the pill; lift it back now and then
                // without waking the UI.
                std::thread::spawn(move || {
                    loop {
                        std::thread::sleep(Duration::from_secs(4));
                        h.raise_if_on_top();
                    }
                });
            }
            Ok(Box::new(App::new(paths, cfg, hwnd)))
        }),
    )
}

fn setup_style(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::empty();
    let folder = win::windows_dir().unwrap_or_default().join("Fonts");
    for (name, file) in [
        ("ui", "segoeui.ttf"),
        ("mono", "consola.ttf"),
        ("sym", "seguisym.ttf"),
    ] {
        if let Ok(bytes) = std::fs::read(folder.join(file)) {
            fonts
                .font_data
                .insert(name.into(), Arc::new(FontData::from_owned(bytes)));
        }
    }
    let families = [
        (FontFamily::Proportional, ["ui", "sym", "mono"]),
        (FontFamily::Monospace, ["mono", "ui", "sym"]),
    ];
    for (family, order) in families {
        let list: Vec<String> = order
            .iter()
            .filter(|n| fonts.font_data.contains_key(**n))
            .map(|n| (*n).to_string())
            .collect();
        fonts.families.insert(family, list);
    }
    ctx.set_fonts(fonts);

    let mut v = Visuals::dark();
    v.override_text_color = Some(theme::G4);
    v.panel_fill = theme::G0;
    v.window_fill = theme::G0;
    v.extreme_bg_color = theme::G1;
    v.selection.bg_fill = theme::G3;
    v.selection.stroke.color = theme::G4;
    v.hyperlink_color = theme::T2;
    v.text_cursor.stroke.color = theme::G4;
    // Square slider knobs: every marker in this world is a pixel, never a circle.
    v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.5 };
    // Flat world: depth comes from surface steps and hairlines, never shadows.
    v.popup_shadow = egui::Shadow::NONE;
    v.window_shadow = egui::Shadow::NONE;
    for w in [&mut v.widgets.inactive, &mut v.widgets.noninteractive] {
        w.bg_fill = theme::G2;
        w.weak_bg_fill = theme::G2;
        w.bg_stroke.color = theme::hairline();
        w.fg_stroke.color = theme::T2;
    }
    v.widgets.hovered.bg_fill = theme::G3;
    v.widgets.hovered.weak_bg_fill = theme::G2;
    v.widgets.hovered.fg_stroke.color = theme::G4;
    v.widgets.active.bg_fill = theme::G4;
    v.widgets.active.weak_bg_fill = theme::G3;
    v.widgets.active.fg_stroke.color = theme::G4;
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.visuals = v.clone();
        s.interaction.tooltip_delay = 0.25;
        s.animation_time = 0.12;
        s.spacing.slider_width = 280.0;
    });
}
