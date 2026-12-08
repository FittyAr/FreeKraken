//! Corrector ortográfico de la caja de commit (COMMIT-04): bajo el resumen
//! y la descripción, las palabras dudosas con sus sugerencias, «añadir al
//! diccionario» e «ignorar».
//!
//! Los diccionarios se cargan una vez en segundo plano (los del sistema y
//! los de la carpeta `dictionaries` de la configuración); la lista personal
//! es `dictionaries/personal.txt`, una palabra por línea.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use freekraken_i18n::{t, t_with};
use freekraken_spell::{Misspelling, Speller};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Styled as _, div,
};

use crate::Workspace;

/// Palabras dudosas que se muestran como mucho.
const SHOWN: usize = 6;

/// Campo de la caja de commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    Summary,
    Body,
}

/// Estado del corrector.
#[derive(Default)]
pub(crate) struct SpellState {
    speller: Option<Arc<Speller>>,
    /// Idiomas pedidos con los que se cargó (o se está cargando).
    loaded_for: Option<Vec<String>>,
    /// Ignoradas en esta sesión.
    ignored: HashSet<String>,
    /// Añadidas a la lista personal en esta sesión (el corrector cargado es
    /// inmutable y compartido).
    added: HashSet<String>,
    /// Último texto revisado y su resultado.
    cache: RefCell<Option<Checked>>,
    /// Idiomas pedidos para los que no se encontró diccionario.
    pub(crate) missing: Vec<String>,
    /// El aviso de diccionario que falta se cerró en esta sesión.
    pub(crate) notice_dismissed: bool,
}

/// Resumen y descripción revisados, con sus palabras mal escritas.
type Checked = (String, String, Vec<(Field, Misspelling)>);

impl SpellState {
    fn accepts(&self, word: &str) -> bool {
        let lower = word.to_lowercase();
        self.ignored.contains(&lower) || self.added.contains(&lower)
    }
}

/// Idiomas del corrector: los de las preferencias o el de la interfaz y el
/// inglés.
pub(crate) fn languages(settings: &freekraken_settings::GitSettings) -> Vec<String> {
    if !settings.spell_languages.is_empty() {
        return settings.spell_languages.clone();
    }
    let ui = freekraken_i18n::locale();
    let mut out = vec![ui.clone()];
    if !ui.starts_with("en") {
        out.push("en".to_owned());
    }
    out
}

impl Workspace {
    fn personal_words_file(&self) -> PathBuf {
        self.services.paths.dictionaries_dir().join("personal.txt")
    }

    /// Carga los diccionarios en segundo plano si hace falta (corrector
    /// activado e idiomas distintos de los cargados).
    pub(crate) fn ensure_speller(&mut self, cx: &mut Context<Self>) {
        if !self.settings.git.spell_check || !self.services.watch_files {
            return;
        }
        let wanted = languages(&self.settings.git);
        if self.daily.spell.loaded_for.as_ref() == Some(&wanted) {
            return;
        }
        self.daily.spell.loaded_for = Some(wanted.clone());
        self.daily.spell.speller = None;
        self.daily.spell.missing.clear();
        let mut dirs = vec![self.services.paths.dictionaries_dir()];
        dirs.extend(freekraken_spell::system_dirs());
        let personal = self.personal_words_file();
        let task = cx.background_spawn(async move {
            let found = freekraken_spell::find_dictionaries(&dirs);
            let missing: Vec<String> = wanted
                .iter()
                .filter(|l| freekraken_spell::pick(&found, std::slice::from_ref(l)).is_empty())
                .cloned()
                .collect();
            let speller =
                Speller::load(freekraken_spell::pick(&found, &wanted)).map(|mut speller| {
                    if let Ok(text) = std::fs::read_to_string(&personal) {
                        speller.set_personal(
                            text.lines()
                                .map(str::trim)
                                .filter(|l| !l.is_empty())
                                .map(str::to_owned),
                        );
                    }
                    speller
                });
            (speller, missing)
        });
        cx.spawn(async move |this, cx| {
            let (speller, missing) = task.await;
            let _ = this.update(cx, |this, cx| {
                if !missing.is_empty() {
                    tracing::info!(?missing, "idiomas del corrector sin diccionario");
                }
                this.daily.spell.missing = missing;
                if let Some(s) = &speller {
                    tracing::info!(languages = ?s.languages(), "corrector cargado");
                } else {
                    tracing::info!("corrector sin diccionarios");
                }
                this.daily.spell.speller = speller.map(Arc::new);
                *this.daily.spell.cache.borrow_mut() = None;
                cx.notify();
            });
        })
        .detach();
    }

    /// Vuelve a cargar los diccionarios (tras descargar uno).
    pub(crate) fn reload_speller(&mut self, cx: &mut Context<Self>) {
        self.daily.spell.loaded_for = None;
        self.ensure_speller(cx);
    }

    /// Idiomas de los diccionarios cargados.
    pub(crate) fn loaded_dictionaries(&self) -> Vec<String> {
        self.daily
            .spell
            .speller
            .as_ref()
            .map_or_else(Vec::new, |s| s.languages())
    }

    /// Palabras dudosas del mensaje de la pestaña activa.
    fn misspellings(&self, cx: &App) -> Vec<(Field, Misspelling)> {
        if !self.settings.git.spell_check {
            return Vec::new();
        }
        let (Some(speller), Some(tab)) = (&self.daily.spell.speller, self.active_tab()) else {
            return Vec::new();
        };
        let summary = tab.commit.summary.read(cx).value().to_string();
        let body = tab.commit.body.read(cx).value().to_string();
        let spell = &self.daily.spell;
        if let Some((s, b, result)) = spell.cache.borrow().as_ref()
            && *s == summary
            && *b == body
        {
            return result.clone();
        }
        let mut result: Vec<(Field, Misspelling)> = Vec::new();
        for (field, text) in [(Field::Summary, &summary), (Field::Body, &body)] {
            // Las líneas de trailers (`Co-authored-by: …`) no se revisan.
            let mut offset = 0;
            for line in text.split_inclusive('\n') {
                let is_trailer = line
                    .split_once(": ")
                    .is_some_and(|(k, _)| !k.contains(' ') && k.contains('-'));
                if !is_trailer {
                    for mut m in speller.misspelled(line) {
                        if spell.accepts(&m.word) {
                            continue;
                        }
                        m.start += offset;
                        m.end += offset;
                        result.push((field, m));
                    }
                }
                offset += line.len();
            }
        }
        *spell.cache.borrow_mut() = Some((summary, body, result.clone()));
        result
    }

    /// Cambia la palabra dudosa por `replacement` en su campo.
    fn replace_misspelling(
        &mut self,
        field: Field,
        misspelling: &Misspelling,
        replacement: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let summary = tab.commit.summary.read(cx).value().to_string();
        let body = tab.commit.body.read(cx).value().to_string();
        let text = match field {
            Field::Summary => &summary,
            Field::Body => &body,
        };
        // Solo si el texto sigue igual en esa posición.
        if text.get(misspelling.start..misspelling.end) != Some(misspelling.word.as_str()) {
            return;
        }
        let mut next = text.clone();
        next.replace_range(misspelling.start..misspelling.end, replacement);
        let (summary, body) = match field {
            Field::Summary => (next, body),
            Field::Body => (summary, next),
        };
        self.set_commit_message(&summary, &body, window, cx);
    }

    /// Añade la palabra a la lista personal (archivo) y la da por buena.
    fn add_to_dictionary(&mut self, word: &str, cx: &mut Context<Self>) {
        let lower = word.to_lowercase();
        self.daily.spell.added.insert(lower);
        *self.daily.spell.cache.borrow_mut() = None;
        let file = self.personal_words_file();
        let word = word.to_owned();
        cx.background_spawn(async move {
            use std::io::Write as _;
            let result = file
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| {
                    std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&file)
                })
                .and_then(|mut f| writeln!(f, "{word}"));
            if let Err(err) = result {
                tracing::warn!(%err, "no se pudo guardar la palabra en el diccionario personal");
            }
        })
        .detach();
        cx.notify();
    }

    /// Palabras dudosas bajo la caja de commit, cada una con su menú.
    pub(crate) fn render_spelling(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let found = self.misspellings(cx);
        if found.is_empty() {
            return None;
        }
        let speller = self.daily.spell.speller.clone()?;
        let view = cx.entity();
        let theme = cx.theme();
        let more = found.len().saturating_sub(SHOWN);
        let words = found
            .into_iter()
            .take(SHOWN)
            .enumerate()
            .map(|(ix, (field, m))| {
                let (view, speller) = (view.clone(), speller.clone());
                Button::new(("spell-word", ix))
                    .xsmall()
                    .ghost()
                    .label(SharedString::from(m.word.clone()))
                    .text_color(cx.theme().danger)
                    .dropdown_menu(move |mut menu, _, _| {
                        let suggestions = speller.suggest(&m.word, 5);
                        if suggestions.is_empty() {
                            menu = menu
                                .item(PopupMenuItem::new(t("spell.no_suggestions")).disabled(true));
                        }
                        for suggestion in suggestions {
                            let (view, m) = (view.clone(), m.clone());
                            menu = menu.item(PopupMenuItem::new(suggestion.clone()).on_click(
                                move |_, window, cx| {
                                    view.update(cx, |this, cx| {
                                        this.replace_misspelling(
                                            field,
                                            &m,
                                            &suggestion,
                                            window,
                                            cx,
                                        );
                                    });
                                },
                            ));
                        }
                        let add = {
                            let (view, word) = (view.clone(), m.word.clone());
                            move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                                view.update(cx, |this, cx| this.add_to_dictionary(&word, cx));
                            }
                        };
                        let ignore = {
                            let (view, word) = (view.clone(), m.word.clone());
                            move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                                view.update(cx, |this, cx| {
                                    this.daily.spell.ignored.insert(word.to_lowercase());
                                    *this.daily.spell.cache.borrow_mut() = None;
                                    cx.notify();
                                });
                            }
                        };
                        menu.separator()
                            .item(PopupMenuItem::new(t("spell.add")).on_click(add))
                            .item(PopupMenuItem::new(t("spell.ignore")).on_click(ignore))
                    })
            });
        Some(
            h_flex()
                .debug_selector(|| "wip-spelling".into())
                .flex_wrap()
                .gap_1()
                .text_xs()
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(t("spell.title")),
                )
                .children(words)
                .when(more > 0, |this| {
                    this.child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(t_with("spell.more", &[("count", &more.to_string())])),
                    )
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn languages_default_to_the_interface_and_english() {
        let mut settings = freekraken_settings::GitSettings::default();
        let langs = languages(&settings);
        assert!(langs.iter().any(|l| l.starts_with("en")));
        settings.spell_languages = vec!["es_AR".into()];
        assert_eq!(languages(&settings), ["es_AR"]);
    }
}
