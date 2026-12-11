//! Status-bar system widgets: local clock (`HH:MM`) and vector battery indicator (with live
//! fill level, charging bolt, and percentage — automatically hidden on AC-only desktops).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke};

use crate::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryInfo {
    pub percent: u8,
    pub charging: bool,
}

static HOST_BATTERY_CACHE: Mutex<Option<(Instant, Option<BatteryInfo>)>> = Mutex::new(None);
const BATTERY_POLL_EVERY: Duration = Duration::from_secs(15);

/// Poll the host device's battery (cached every 15 s). Returns `None` on desktops with no battery.
pub fn host_battery() -> Option<BatteryInfo> {
    if let Ok(guard) = HOST_BATTERY_CACHE.lock() {
        if let Some((at, cached)) = *guard {
            if at.elapsed() < BATTERY_POLL_EVERY {
                return cached;
            }
        }
    }
    let fresh = query_host_battery();
    if let Ok(mut guard) = HOST_BATTERY_CACHE.lock() {
        *guard = Some((Instant::now(), fresh));
    }
    fresh
}

#[cfg(windows)]
fn query_host_battery() -> Option<BatteryInfo> {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut st: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetSystemPowerStatus(&mut st) };
    if ok == 0 {
        return None;
    }
    // 128 = No system battery; 255 = Unknown.
    if (st.BatteryFlag & 128) != 0 || st.BatteryLifePercent > 100 {
        return None;
    }
    let charging = st.ACLineStatus == 1 || (st.BatteryFlag & 8) != 0;
    Some(BatteryInfo {
        percent: st.BatteryLifePercent,
        charging,
    })
}

#[cfg(target_os = "android")]
fn query_host_battery() -> Option<BatteryInfo> {
    use jni::objects::{JClass, JValue};
    let jvm = crate::android::jvm::get().ok()?;
    let mut env = jvm.vm.attach_current_thread().ok()?;
    let cls: &JClass = jvm.platform.as_obj().into();
    let raw = env
        .call_static_method(
            cls,
            "batteryStatus",
            "(Landroid/content/Context;)I",
            &[JValue::Object(jvm.app_context.as_obj())],
        )
        .and_then(|v| v.i())
        .ok()?;
    if raw < 0 {
        return None;
    }
    Some(BatteryInfo {
        percent: (raw & 0xFF).min(100) as u8,
        charging: (raw & 0x100) != 0,
    })
}

#[cfg(all(unix, not(target_os = "android")))]
fn query_host_battery() -> Option<BatteryInfo> {
    let rd = std::fs::read_dir("/sys/class/power_supply").ok()?;
    for entry in rd.flatten() {
        let p = entry.path();
        let kind = std::fs::read_to_string(p.join("type")).unwrap_or_default();
        if kind.trim() != "Battery" {
            continue;
        }
        let cap: u8 = std::fs::read_to_string(p.join("capacity"))
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let status = std::fs::read_to_string(p.join("status")).unwrap_or_default();
        let charging = matches!(status.trim(), "Charging" | "Full");
        return Some(BatteryInfo {
            percent: cap.min(100),
            charging,
        });
    }
    None
}

/// Local wall-clock time formatted as `HH:MM`.
pub fn local_clock_hhmm() -> String {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { GetLocalTime(&mut st) };
        format!("{:02}:{:02}", st.wHour, st.wMinute)
    }
    #[cfg(unix)]
    {
        let mut t: libc::time_t = 0;
        unsafe { libc::time(&mut t) };
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        unsafe { libc::localtime_r(&t, &mut tm) };
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
    }
}

/// Paint a compact, legible vector battery icon with fill level and charging lightning bolt.
pub fn paint_battery_icon(painter: &egui::Painter, rect: egui::Rect, info: BatteryInfo) {
    let color = if info.charging {
        theme::OK
    } else if info.percent <= 15 {
        theme::ERR
    } else if info.percent <= 28 {
        theme::WARN
    } else {
        theme::TEXT
    };

    let nub_w = 2.2;
    let body = egui::Rect::from_min_max(
        rect.min,
        pos2((rect.max.x - nub_w - 1.0).max(rect.min.x + 8.0), rect.max.y),
    );
    let nub = egui::Rect::from_center_size(
        pos2(body.max.x + 1.0 + nub_w * 0.5, body.center().y),
        vec2(nub_w, body.height() * 0.48),
    );

    // Outer shell + positive terminal nub.
    painter.rect_stroke(
        body,
        CornerRadius::same(2),
        Stroke::new(1.2_f32, color.gamma_multiply(0.9)),
        egui::StrokeKind::Inside,
    );
    painter.rect_filled(nub, CornerRadius::same(1), color.gamma_multiply(0.9));

    // Inner fill level bar.
    let inner = body.shrink(2.2);
    let frac = (info.percent as f32 / 100.0).clamp(0.0, 1.0);
    if frac > 0.02 {
        let fill_rect = egui::Rect::from_min_max(
            inner.min,
            pos2(inner.min.x + inner.width() * frac, inner.max.y),
        );
        let fill_col = if info.charging {
            color.gamma_multiply(0.55)
        } else {
            color
        };
        painter.rect_filled(fill_rect, CornerRadius::same(1), fill_col);
    }

    // Crisp lightning bolt centered over the battery body while charging.
    if info.charging {
        let c = body.center();
        let h = body.height() * 0.42;
        let w = body.width() * 0.22;
        let pts = [
            pos2(c.x + w * 0.35, c.y - h),
            pos2(c.x - w, c.y + h * 0.08),
            pos2(c.x + w * 0.1, c.y + h * 0.08),
            pos2(c.x - w * 0.35, c.y + h),
            pos2(c.x + w, c.y - h * 0.08),
            pos2(c.x - w * 0.1, c.y - h * 0.08),
        ];
        painter.add(egui::Shape::convex_polygon(
            pts[..3].to_vec(),
            Color32::WHITE,
            Stroke::NONE,
        ));
        painter.add(egui::Shape::convex_polygon(
            pts[3..].to_vec(),
            Color32::WHITE,
            Stroke::NONE,
        ));
    }
}

/// Render the local clock (`HH:MM`) and battery icon + percentage (if host or device has a battery).
/// Designed to be placed inside a `right_to_left` status bar row.
pub fn show_status_clock_and_battery(ui: &mut egui::Ui, device_battery_pct: Option<u8>) {
    // 1. Local clock (HH:MM)
    let clock = local_clock_hhmm();
    ui.label(
        RichText::new(clock)
            .monospace()
            .size(11.5)
            .color(theme::MUTED),
    )
    .on_hover_text("Local time");

    // 2. Host device battery (tablet / phone / laptop; hidden on AC-only desktop)
    if let Some(bat) = host_battery() {
        ui.label(RichText::new("·").size(11.0).color(theme::MUTED));
        let tip = if bat.charging {
            format!("Device battery: {}% (Charging)", bat.percent)
        } else {
            format!("Device battery: {}%", bat.percent)
        };
        let txt_col = if bat.charging {
            theme::OK
        } else if bat.percent <= 15 {
            theme::ERR
        } else if bat.percent <= 28 {
            theme::WARN
        } else {
            theme::MUTED
        };
        ui.label(
            RichText::new(format!("{}%", bat.percent))
                .monospace()
                .size(11.5)
                .color(txt_col),
        )
        .on_hover_text(&tip);
        let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 11.0), Sense::hover());
        paint_battery_icon(ui.painter(), rect, bat);
        resp.on_hover_text(&tip);
    }

    // 3. Connected hardware pedal battery (when reported by the active device driver)
    if let Some(pct) = device_battery_pct {
        let info = BatteryInfo {
            percent: pct.min(100),
            charging: false,
        };
        ui.label(RichText::new("·").size(11.0).color(theme::MUTED));
        let tip = format!("Pedal battery: {}%", info.percent);
        ui.label(
            RichText::new(format!("Pedal {}%", info.percent))
                .monospace()
                .size(11.5)
                .color(if info.percent <= 15 { theme::ERR } else { theme::MUTED }),
        )
        .on_hover_text(&tip);
        let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 11.0), Sense::hover());
        paint_battery_icon(ui.painter(), rect, info);
        resp.on_hover_text(&tip);
    }
}
