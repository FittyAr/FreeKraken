#!/usr/bin/env bash
# Crea los repos de demostración de las capturas, con datos ficticios:
#   <carpeta>/aurora         ramas, merges, tags, remoto, stash y cambios sin commitear
#   <carpeta>/aurora-merge   el mismo proyecto con un merge detenido por conflictos
set -euo pipefail
OUT=$(realpath -m "${1:?uso: make_repo.sh <carpeta>}")
rm -rf "$OUT/origin.git" "$OUT/aurora" "$OUT/aurora-merge"
mkdir -p "$OUT"
git init -q --bare -b main "$OUT/origin.git"
git init -q -b main "$OUT/aurora"
cd "$OUT/aurora"
git config commit.gpgsign false; git config tag.gpgsign false
git remote add origin "$OUT/origin.git"

T0=$(( $(date +%s) - 8*86400 ))
N=0
as() { export GIT_AUTHOR_NAME="$1" GIT_AUTHOR_EMAIL="$2" GIT_COMMITTER_NAME="$1" GIT_COMMITTER_EMAIL="$2"
       git config user.name "$1"; git config user.email "$2"; }
tick() { N=$((N+1)); local t=$((T0 + N*14000 + (N%7)*1337)); export GIT_AUTHOR_DATE="@$t +0000" GIT_COMMITTER_DATE="@$t +0000"; }
put() { mkdir -p "$(dirname "$1")"; cat > "$1"; }          # put archivo <<contenido
add() { mkdir -p "$(dirname "$1")"; cat >> "$1"; }         # add archivo <<contenido
commit() { git add -A; tick; git commit -q -m "$1"; }
ALEX=("Alex Rivera" alex@aurora.example); SAM=("Sam Okafor" sam@aurora.example)
MEI=("Mei Tanaka" mei@aurora.example); LUCIA=("Lucía Fernández" lucia@aurora.example)
JONAS=("Jonas Berg" jonas@aurora.example)

as "${ALEX[@]}"
put README.md <<'X'
# Aurora

A tiny weather dashboard for the desktop.
X
commit "Initial commit"
put src/main.rs <<'X'
mod api;

fn main() {
    let city = std::env::args().nth(1).unwrap_or_else(|| "Lisbon".into());
    match api::forecast(&city) {
        Ok(days) => {
            for day in days {
                println!("{day}");
            }
        }
        Err(err) => eprintln!("could not load the forecast: {err}"),
    }
}
X
commit "Add project skeleton"
put Cargo.toml <<'X'
[package]
name = "aurora"
version = "0.1.0"
edition = "2024"

[dependencies]
serde = { version = "1", features = ["derive"] }
ureq = { version = "3", features = ["json"] }
X
commit "Add Cargo manifest"
as "${SAM[@]}"
put src/api.rs <<'X'
use serde::Deserialize;

const BASE_URL: &str = "https://api.weather.example/v2";

#[derive(Debug, Deserialize)]
pub struct Day {
    pub date: String,
    pub min: f32,
    pub max: f32,
    pub wind_speed: f32,
    pub wind_direction: f32,
    pub summary: String,
}

impl std::fmt::Display for Day {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}  {:>4.1}° / {:>4.1}°  {}", self.date, self.min, self.max, self.summary)
    }
}

pub fn forecast(city: &str) -> Result<Vec<Day>, ureq::Error> {
    let url = format!("{BASE_URL}/forecast?city={city}&days=7");
    ureq::get(&url).call()?.body_mut().read_json()
}

pub fn compass(degrees: f32) -> &'static str {
    const POINTS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    POINTS[(degrees / 45.0) as usize % 8]
}
X
commit "Fetch forecasts from the weather API"
put src/cache.rs <<'X'
use std::time::{Duration, Instant};

/// Forecasts are refreshed at most every ten minutes.
pub const TTL: Duration = Duration::from_secs(600);

pub struct Cached<T> {
    value: T,
    stored_at: Instant,
}

impl<T> Cached<T> {
    pub fn new(value: T) -> Self {
        Self { value, stored_at: Instant::now() }
    }

    pub fn get(&self) -> Option<&T> {
        (self.stored_at.elapsed() < TTL).then_some(&self.value)
    }
}
X
commit "Cache responses for ten minutes"
as "${ALEX[@]}"
tick; git tag -a v0.1.0 -m "First preview"
put docs/config.md <<'X'
# Configuration

Aurora reads `~/.config/aurora/config.toml`:

```toml
city = "Lisbon"
units = "metric"
```
X
commit "Document the configuration file"

git switch -q -c feature/charts
as "${MEI[@]}"
put src/chart.rs <<'X'
pub struct Chart {
    pub points: Vec<(f32, f32)>,
}

impl Chart {
    pub fn temperature(days: &[crate::api::Day]) -> Self {
        let points = days.iter().enumerate().map(|(i, d)| (i as f32, d.max)).collect();
        Self { points }
    }
}
X
commit "Draw temperature chart"
add src/chart.rs <<'X'

pub fn precipitation_bars(mm: &[f32]) -> Vec<u8> {
    let max = mm.iter().cloned().fold(1.0, f32::max);
    mm.iter().map(|v| (v / max * 8.0).round() as u8).collect()
}
X
commit "Add precipitation bars"
add src/chart.rs <<'X'

pub const TRANSITION_MS: u32 = 180;
X
commit "Animate chart transitions"

git switch -q main
as "${LUCIA[@]}"
put locales/es.yml <<'X'
title: Aurora
today: Hoy
tomorrow: Mañana
wind: Viento
X
put locales/en.yml <<'X'
title: Aurora
today: Today
tomorrow: Tomorrow
wind: Wind
X
commit "Translate the interface to Spanish"
python3 - <<'X'
import re
p = "src/api.rs"; s = open(p).read()
s = s.replace('''    POINTS[(degrees / 45.0) as usize % 8]''', '''    let index = ((degrees.rem_euclid(360.0) + 22.5) / 45.0) as usize;
    POINTS[index % 8]''')
open(p, "w").write(s)
X
commit "Fix wind direction rounding"
git switch -q -c fix/timezone
as "${JONAS[@]}"
put src/time.rs <<'X'
/// Sunrise in the city's own time zone, not the computer's.
pub fn sunrise(utc_minutes: i32, offset_minutes: i32) -> i32 {
    (utc_minutes + offset_minutes).rem_euclid(24 * 60)
}
X
commit "Use the city time zone for sunrise"
add src/time.rs <<'X'

pub fn offset(standard: i32, dst: Option<i32>, summer: bool) -> i32 {
    match (dst, summer) {
        (Some(dst), true) => dst,
        _ => standard,
    }
}
X
commit "Handle cities without daylight saving"
git switch -q main
as "${ALEX[@]}"
tick; git merge -q --no-ff fix/timezone -m "Merge branch 'fix/timezone'"
tick; git merge -q --no-ff feature/charts -m "Merge branch 'feature/charts'"
sed -i 's/^version = "0.1.0"/version = "0.2.0"/' Cargo.toml
commit "Bump version to 0.2.0"
tick; git tag -a v0.2.0 -m "Charts and time zones"
git push -q origin main v0.1.0 v0.2.0

git switch -q -c feature/alerts
as "${SAM[@]}"
put src/alerts.rs <<'X'
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity { Minor, Moderate, Severe, Extreme }

pub struct Alert {
    pub region: String,
    pub severity: Severity,
    pub headline: String,
}
X
commit "Add severe weather alerts"
add src/alerts.rs <<'X'

pub fn notify(alert: &Alert) {
    if alert.severity >= Severity::Severe {
        println!("⚠ {}: {}", alert.region, alert.headline);
    }
}
X
commit "Show alerts as notifications"
git push -q -u origin feature/alerts
add src/alerts.rs <<'X'

pub fn by_region(alerts: &mut [Alert]) {
    alerts.sort_by(|a, b| a.region.cmp(&b.region).then(b.severity.cmp(&a.severity)));
}
X
commit "Group alerts by region"

git switch -q main
as "${MEI[@]}"
put src/theme.rs <<'X'
pub struct Theme {
    pub background: u32,
    pub foreground: u32,
    pub accent: u32,
}

pub const LIGHT: Theme = Theme { background: 0xfafafa, foreground: 0x1d1d1f, accent: 0x1f6f78 };
pub const DARK: Theme = Theme { background: 0x121417, foreground: 0xe8eaed, accent: 0x3cbfb0 };
X
commit "Dark mode for the dashboard"
as "${LUCIA[@]}"
put locales/pt.yml <<'X'
title: Aurora
today: Hoje
tomorrow: Amanhã
wind: Vento
X
commit "Add Portuguese translation"
git push -q origin main
git switch -q -c feature/offline
as "${JONAS[@]}"
put src/offline.rs <<'X'
use std::path::PathBuf;

pub fn cache_file() -> PathBuf {
    dirs::cache_dir().unwrap_or_default().join("aurora/last-forecast.json")
}
X
commit "Store the last forecast for offline use"
add src/offline.rs <<'X'

pub const OFFLINE_BANNER: &str = "Offline: showing the last saved forecast";
X
commit "Show a banner when offline"
git switch -q main
as "${ALEX[@]}"
put src/settings.rs <<'X'
#[derive(Debug, Default)]
pub struct Settings {
    pub city: String,
    pub refresh_minutes: u32,
    pub show_wind: bool,
}

impl Settings {
    pub fn load() -> Self {
        Self { city: "Lisbon".into(), refresh_minutes: 10, show_wind: true }
    }
}
X
commit "Refactor the settings screen"
sed -i 's/^serde = .*/serde = { version = "1.0.228", features = ["derive"] }/; s/^ureq = .*/ureq = { version = "3.1", features = ["json"] }/' Cargo.toml
commit "Update dependencies"
git switch -q -c release/0.3
put CHANGELOG.md <<'X'
## 0.3.0

- Severe weather alerts
- Dark mode
- Portuguese translation
X
commit "Prepare release notes for 0.3"
git switch -q main
as "${MEI[@]}"
put src/hourly.rs <<'X'
use crate::api::Day;

pub struct Hour {
    pub time: String,
    pub temperature: f32,
    pub rain_chance: u8,
}

pub fn next_hours(hours: &[Hour], count: usize) -> &[Hour] {
    &hours[..count.min(hours.len())]
}

pub fn warmest(days: &[Day]) -> Option<&Day> {
    days.iter().max_by(|a, b| a.max.total_cmp(&b.max))
}
X
sed -i 's/^mod api;/mod api;\nmod hourly;/' src/main.rs
add locales/en.yml <<'X'
hourly: Hourly
X
add locales/es.yml <<'X'
hourly: Por hora
X
commit "Hourly forecast view"
git push -q origin main release/0.3

# Copia con un merge detenido por conflictos.
git clone -q "$OUT/origin.git" "$OUT/aurora-merge"
cd "$OUT/aurora-merge"
git config commit.gpgsign false
as "${ALEX[@]}"
git switch -q -c feature/units
python3 - <<'X'
p = "src/api.rs"; s = open(p).read()
s = s.replace('let url = format!("{BASE_URL}/forecast?city={city}&days=7");',
              'let url = format!("{BASE_URL}/forecast?city={city}&days=10&units=imperial");')
s = s.replace('write!(f, "{}  {:>4.1}° / {:>4.1}°  {}", self.date, self.min, self.max, self.summary)',
              'write!(f, "{}  {:>5.1}°F / {:>5.1}°F  {}", self.date, self.min, self.max, self.summary)')
open(p, "w").write(s)
X
commit "Support imperial units"
git switch -q main
as "${SAM[@]}"
python3 - <<'X'
p = "src/api.rs"; s = open(p).read()
s = s.replace('let url = format!("{BASE_URL}/forecast?city={city}&days=7");',
              'let url = format!("{BASE_URL}/forecast?city={city}&days=14&lang=en");')
s = s.replace('write!(f, "{}  {:>4.1}° / {:>4.1}°  {}", self.date, self.min, self.max, self.summary)',
              'write!(f, "{}  {:>4.0}° / {:>4.0}°  {}", self.date, self.min, self.max, self.summary)')
open(p, "w").write(s)
X
commit "Two-week forecast"
as "${ALEX[@]}"
git merge -q feature/units >/dev/null 2>&1 || true

# Volver al repo principal: stash y cambios sin commitear.
cd "$OUT/aurora"
as "${ALEX[@]}"
printf '\npub const COMPACT: bool = true;\n' >> src/settings.rs
tick; git stash push -q -m "Experiment with compact layout"
python3 - <<'X'
p = "src/settings.rs"; s = open(p).read()
s = s.replace("    pub show_wind: bool,\n}", "    pub show_wind: bool,\n    pub units: Units,\n}\n\n#[derive(Debug, Default, Clone, Copy)]\npub enum Units {\n    #[default]\n    Metric,\n    Imperial,\n}")
s = s.replace("show_wind: true }", "show_wind: true, units: Units::Metric }")
open(p, "w").write(s)
p = "src/api.rs"; s = open(p).read()
s = s.replace("pub fn compass(", "pub fn fahrenheit(celsius: f32) -> f32 {\n    celsius * 9.0 / 5.0 + 32.0\n}\n\npub fn compass(")
s = s.replace('const BASE_URL: &str = "https://api.weather.example/v2";', 'const BASE_URL: &str = "https://api.weather.example/v3";')
open(p, "w").write(s)
X
put docs/units.md <<'X'
# Units

Set `units = "imperial"` to show Fahrenheit and miles per hour.
X
git add docs/units.md
