//! Formato de fechas, iniciales y textos cortos del grafo.

use freekraken_i18n::{t, t_with};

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

/// Fecha en formato `AAAA-MM-DD` en la zona horaria del sistema.
pub fn absolute_date(seconds: i64) -> String {
    jiff::Timestamp::from_second(seconds).map_or_default(|ts| {
        ts.to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%Y-%m-%d")
            .to_string()
    })
}

/// Fecha y hora completas para el panel de detalle.
pub fn full_date(seconds: i64) -> String {
    jiff::Timestamp::from_second(seconds).map_or_default(|ts| {
        ts.to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%Y-%m-%d %H:%M")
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
}
