//! Formato de fechas, iniciales y textos cortos del grafo.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use freekraken_i18n::{t, t_with};

/// Orden del día, el mes y el año.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateOrder {
    Iso = 0,
    DayFirst = 1,
    MonthFirst = 2,
}

static ORDER: AtomicU8 = AtomicU8::new(DateOrder::Iso as u8);
static ABSOLUTE: AtomicBool = AtomicBool::new(false);

/// Cómo se escriben las fechas en toda la app. Con `absolute`,
/// [`time_label`] da la fecha y la hora en lugar de «hace 3 h».
pub fn set_dates(order: DateOrder, absolute: bool) {
    ORDER.store(order as u8, Ordering::Relaxed);
    ABSOLUTE.store(absolute, Ordering::Relaxed);
}

pub(crate) fn absolute_dates() -> bool {
    ABSOLUTE.load(Ordering::Relaxed)
}

fn date_pattern() -> &'static str {
    match ORDER.load(Ordering::Relaxed) {
        1 => "%d/%m/%Y",
        2 => "%m/%d/%Y",
        _ => "%Y-%m-%d",
    }
}

/// Momento de un commit como lo pide la preferencia: relativo o absoluto.
pub fn time_label(seconds: i64, now: i64) -> String {
    if absolute_dates() {
        full_date(seconds)
    } else {
        relative_time(seconds, now)
    }
}

/// Fecha relativa compacta: «ahora», «5 min», «3 h», «2 d» o la fecha.
pub fn relative_time(seconds: i64, now: i64) -> String {
    let delta = (now - seconds).max(0);
    let n = |v: i64| v.to_string();
    match delta {
        0..60 => t("graph.time.now"),
        60..3600 => t_with("graph.time.minutes", &[("n", &n(delta / 60))]),
        3600..86_400 => t_with("graph.time.hours", &[("n", &n(delta / 3600))]),
        86_400..2_592_000 => t_with("graph.time.days", &[("n", &n(delta / 86_400))]),
        _ => absolute_date(seconds),
    }
}

/// Fecha (sin hora) en la zona horaria del sistema.
pub fn absolute_date(seconds: i64) -> String {
    jiff::Timestamp::from_second(seconds).map_or_default(|ts| {
        ts.to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime(date_pattern())
            .to_string()
    })
}

/// Fecha y hora completas para el panel de detalle.
pub fn full_date(seconds: i64) -> String {
    jiff::Timestamp::from_second(seconds).map_or_default(|ts| {
        ts.to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime(&format!("{} %H:%M", date_pattern()))
            .to_string()
    })
}

/// Iniciales para el avatar: primera letra de las dos primeras palabras.
pub fn initials(name: &str) -> String {
    let mut words = name.split_whitespace().filter_map(|w| w.chars().next());
    let first = words.next();
    let second = words.next();
    first
        .into_iter()
        .chain(second)
        .flat_map(char::to_uppercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_from_names() {
        assert_eq!(initials("Ana Prueba"), "AP");
        assert_eq!(initials("luis"), "L");
        assert_eq!(initials("  ñandú   ágil  tercero"), "ÑÁ");
        assert_eq!(initials(""), "");
    }

    #[test]
    fn relative_times() {
        freekraken_i18n::set_locale("es");
        let now = 1_000_000_000;
        assert_eq!(relative_time(now - 10, now), t("graph.time.now"));
        assert_eq!(
            relative_time(now - 5 * 60, now),
            t_with("graph.time.minutes", &[("n", "5")])
        );
        assert_eq!(
            relative_time(now - 3 * 3600, now),
            t_with("graph.time.hours", &[("n", "3")])
        );
        assert_eq!(
            relative_time(now - 2 * 86_400, now),
            t_with("graph.time.days", &[("n", "2")])
        );
        assert_eq!(relative_time(now - 90 * 86_400, now).len(), 10);
        // Relojes adelantados no producen tiempos negativos.
        assert_eq!(relative_time(now + 100, now), t("graph.time.now"));
    }

    // Cada prueba corre en su proceso (nextest): puede tocar el formato.
    #[test]
    fn dates_follow_the_preferences() {
        let noon = 1_798_718_400; // 2026-12-31 12:00 UTC
        set_dates(DateOrder::DayFirst, true);
        assert!(time_label(noon, noon + 60).starts_with("31/12/2026 "));
        set_dates(DateOrder::MonthFirst, false);
        assert_eq!(absolute_date(noon), "12/31/2026");
        freekraken_i18n::set_locale("es");
        assert_eq!(time_label(noon, noon), t("graph.time.now"));
        set_dates(DateOrder::Iso, false);
        assert_eq!(absolute_date(noon), "2026-12-31");
    }
}
