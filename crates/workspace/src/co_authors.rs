//! Co-autores de la caja de commit (COMMIT-03): un campo propio con un
//! selector de las personas del historial y del `.mailmap`, más la opción
//! de escribir a alguien nuevo. Al commitear se añaden como trailers
//! `Co-authored-by`; al enmendar, vuelven del mensaje al campo.

use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use freekraken_git::Person;
use freekraken_i18n::t;
use freekraken_repo_state::Repository;
use freekraken_ui::{ButtonHint as _, IconName};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::searchable_list::SearchableVec;
use gpui::component::select::{Select, SelectEvent, SelectState};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _,
    Styled as _, Window, div,
};

use crate::Workspace;

/// Commits que se recorren para proponer co-autores.
const HISTORY_LIMIT: usize = 5_000;

/// Selector con las personas propuestas, como `Nombre <correo>`.
pub(crate) type Picker = Entity<SelectState<SearchableVec<String>>>;

/// Co-autores elegidos y propuestas de una pestaña.
pub(crate) struct CoAuthors {
    pub people: Vec<Person>,
    /// Personas del historial y del `.mailmap` (cargadas en segundo plano).
    pub candidates: Vec<Person>,
    pub picker: Picker,
}

impl CoAuthors {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        let picker = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::<String>::new()), None, window, cx)
                .searchable(true)
        });
        Self {
            people: Vec::new(),
            candidates: Vec::new(),
            picker,
        }
    }

    /// Añade a `person` si no estaba (por correo). Devuelve si cambió.
    pub fn add(&mut self, person: Person) -> bool {
        if self.people.iter().any(|p| p.same_email(&person)) {
            return false;
        }
        self.people.push(person);
        true
    }

    /// Propuestas que aún no están elegidas.
    fn available(&self) -> Vec<String> {
        let mut items: Vec<String> = self
            .candidates
            .iter()
            .filter(|c| !self.people.iter().any(|p| p.same_email(c)))
            .map(ToString::to_string)
            .collect();
        items.dedup();
        items
    }

    /// Vuelve a llenar el selector tras un cambio.
    pub fn refresh_picker(&self, window: &mut Window, cx: &mut App) {
        let items = SearchableVec::new(self.available());
        self.picker.update(cx, |picker, cx| {
            picker.set_items(items, window, cx);
            picker.set_selected_index(None, window, cx);
        });
    }

    /// Reemplaza los co-autores (al enmendar o deshacer un commit).
    pub fn set(&mut self, people: Vec<Person>, window: &mut Window, cx: &mut App) {
        self.people.clear();
        for person in people {
            self.add(person);
        }
        self.refresh_picker(window, cx);
    }
}

impl Workspace {
    /// Lee en segundo plano las personas del historial y del `.mailmap` y
    /// las pone en el selector de co-autores de la pestaña de `repo`.
    #[allow(
        clippy::unused_self,
        reason = "método de la vista por coherencia con el resto"
    )]
    pub(crate) fn load_co_author_candidates(
        &self,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reader = repo.read(cx).reader().clone();
        let repo = repo.clone();
        let task = cx.background_spawn(async move {
            reader
                .authors(HISTORY_LIMIT, &AtomicBool::new(false))
                .unwrap_or_else(|err| {
                    tracing::debug!(%err, "no se pudieron leer los autores");
                    Vec::new()
                })
        });
        cx.spawn_in(window, async move |this, cx| {
            let candidates = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.repo == repo) {
                    tab.commit.co_authors.candidates = candidates;
                    tab.commit.co_authors.refresh_picker(window, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Reacciona a la elección de una persona en el selector.
    pub(crate) fn on_co_author_picked(
        &mut self,
        picker: &Picker,
        event: &SelectEvent<SearchableVec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let SelectEvent::Confirm(Some(value)) = event else {
            return;
        };
        let Some(person) = Person::parse(value) else {
            return;
        };
        let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|t| t.commit.co_authors.picker == *picker)
        else {
            return;
        };
        tab.commit.co_authors.add(person);
        tab.commit.co_authors.refresh_picker(window, cx);
        cx.notify();
    }

    /// Añade un co-autor a la caja de commit de la pestaña activa.
    pub fn add_co_author(&mut self, person: Person, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else { return };
        let Some(tab) = self.tabs.get_mut(ix) else {
            return;
        };
        if tab.commit.co_authors.add(person) {
            tab.commit.co_authors.refresh_picker(window, cx);
            cx.notify();
        }
    }

    /// Quita el co-autor `index` de la caja de commit activa.
    pub fn remove_co_author(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else { return };
        let Some(tab) = self.tabs.get_mut(ix) else {
            return;
        };
        if index < tab.commit.co_authors.people.len() {
            tab.commit.co_authors.people.remove(index);
            tab.commit.co_authors.refresh_picker(window, cx);
            cx.notify();
        }
    }

    /// Co-autores de la caja de commit activa.
    pub fn co_authors(&self) -> Vec<Person> {
        self.active_tab()
            .map_or_default(|tab| tab.commit.co_authors.people.clone())
    }

    /// Personas propuestas en el selector de co-autores (para tests).
    pub fn co_author_candidates(&self) -> Vec<Person> {
        self.active_tab()
            .map_or_default(|tab| tab.commit.co_authors.candidates.clone())
    }

    /// Diálogo para escribir un co-autor que no está en el historial.
    fn prompt_new_co_author(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_text(
            t("co_authors.new_title"),
            t("co_authors.new_placeholder"),
            String::new(),
            Rc::new(|this, value, window, cx| match Person::parse(&value) {
                Some(person) => this.add_co_author(person, window, cx),
                None => crate::view::notify_error(window, t("co_authors.invalid"), cx),
            }),
            window,
            cx,
        );
    }

    /// Campo de co-autores: los elegidos con un botón para quitarlos, el
    /// selector y el botón para escribir a alguien nuevo.
    pub(crate) fn render_co_authors(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(tab) = self.active_tab() else {
            return div().into_any_element();
        };
        let co_authors = &tab.commit.co_authors;
        let theme = cx.theme().clone();
        let chips = co_authors.people.iter().enumerate().map(|(ix, person)| {
            h_flex()
                .gap_1()
                .pl_2()
                .rounded_md()
                .bg(theme.secondary)
                .text_xs()
                .child(div().child(person.to_string()))
                .child(
                    Button::new(("co-author-remove", ix))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X))
                        .hint(t("co_authors.remove"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.remove_co_author(ix, window, cx);
                        })),
                )
        });
        v_flex()
            .gap_1()
            .when(!co_authors.people.is_empty(), |this| {
                this.child(h_flex().flex_wrap().gap_1().children(chips))
            })
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div().flex_1().child(
                            Select::new(&co_authors.picker)
                                .small()
                                .placeholder(t("co_authors.placeholder"))
                                .search_placeholder(t("co_authors.search"))
                                .accessibility_label(t("co_authors.placeholder"))
                                .empty(|_, _| div().p_2().text_xs().child(t("co_authors.none"))),
                        ),
                    )
                    .child(
                        Button::new("co-author-new")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::UserPlus))
                            .hint(t("co_authors.new"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.prompt_new_co_author(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}
