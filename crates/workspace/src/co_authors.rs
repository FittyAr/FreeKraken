//! Co-autores de la caja de commit (COMMIT-03): un campo propio con un
//! selector de las personas del historial y del `.mailmap`, más la opción
//! de escribir a alguien nuevo. Al commitear se añaden como trailers
//! `Co-authored-by`; al enmendar, vuelven del mensaje al campo.
//!
//! Cada persona lleva su avatar: el del proveedor de hosting si se la
//! reconoce entre las personas del repo (por el usuario de una dirección
//! `noreply`, por el login o por el nombre) y, si no, el de la caché de
//! avatares por correo. Sin imagen se pintan las iniciales.

use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use freekraken_git::Person;
use freekraken_graph_view::AvatarStore;
use freekraken_hosting::User;
use freekraken_i18n::t;
use freekraken_repo_state::Repository;
use freekraken_ui::{ButtonHint as _, IconName};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::searchable_list::SearchableVec;
use gpui::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Pixels,
    SharedString, Styled as _, Window, div, px,
};

use crate::Workspace;

/// Commits que se recorren para proponer co-autores.
const HISTORY_LIMIT: usize = 5_000;

/// Lado del avatar en las etiquetas y en las filas del selector.
const AVATAR_SIZE: f32 = 16.;

/// Personas del proveedor de hosting del repo (colaboradores), leídas al
/// pintar porque se cargan después de abrir la pestaña.
pub(crate) type ProviderPeople = Rc<dyn Fn(&App) -> Vec<User>>;

/// De dónde salen los avatares de los co-autores.
#[derive(Clone)]
pub(crate) struct AvatarSource {
    pub store: Entity<AvatarStore>,
    pub provider: ProviderPeople,
}

impl AvatarSource {
    /// Avatar de `person`, o sus iniciales mientras no hay imagen. No se
    /// puede llamar mientras se pinta el `Workspace` (lee sus cuentas): ahí
    /// se usa [`Self::render_with`].
    pub fn render(&self, person: &Person, size: Pixels, cx: &mut App) -> AnyElement {
        let people = (self.provider)(cx);
        self.render_with(person, &people, size, cx)
    }

    /// Como [`Self::render`], con las personas del proveedor ya leídas.
    pub fn render_with(
        &self,
        person: &Person,
        people: &[User],
        size: Pixels,
        cx: &mut App,
    ) -> AnyElement {
        let url = provider_avatar_url(person, people);
        let image = self.store.update(cx, |store, cx| {
            if let Some(url) = url {
                store.request_url(url, cx);
                store.image_url(url)
            } else {
                store.request(&person.email, cx);
                store.image(&person.email)
            }
        });
        avatar_or_initials(image, &person.name, size, cx)
    }
}

/// Imagen redonda o, sin ella, las iniciales en un círculo.
pub(crate) fn avatar_or_initials(
    image: Option<std::sync::Arc<gpui::Image>>,
    name: &str,
    size: Pixels,
    cx: &App,
) -> AnyElement {
    match image {
        Some(image) => gpui::StyledImage::object_fit(
            gpui::img(image).size(size).flex_shrink_0().rounded_full(),
            gpui::ObjectFit::Cover,
        )
        .into_any_element(),
        None => div()
            .size(size)
            .flex_shrink_0()
            .rounded_full()
            .bg(cx.theme().muted)
            .text_color(cx.theme().muted_foreground)
            .text_size(size * 0.5)
            .flex()
            .items_center()
            .justify_center()
            .child(freekraken_graph_view::format::initials(name))
            .into_any_element(),
    }
}

/// Usuario de una dirección `noreply` de GitHub (`ID+usuario@…` o
/// `usuario@…`) o de GitLab (`ID-usuario@…`).
fn noreply_login(email: &str) -> Option<&str> {
    let (local, domain) = email.trim().rsplit_once('@')?;
    let domain = domain.to_ascii_lowercase();
    let login = if domain == "users.noreply.github.com" {
        local.split_once('+').map_or(local, |(_, login)| login)
    } else if domain == "users.noreply.gitlab.com" {
        local.split_once('-').map(|(_, login)| login)?
    } else {
        return None;
    };
    (!login.is_empty()).then_some(login)
}

/// URL del avatar que da el proveedor para `person`, si es una de las
/// personas del repo: por el usuario de su dirección `noreply`, porque su
/// correo empieza por el login o porque el nombre coincide.
pub(crate) fn provider_avatar_url<'a>(person: &Person, people: &'a [User]) -> Option<&'a str> {
    let with_avatar = || people.iter().filter(|u| u.avatar_url.is_some());
    let by_login = |login: &str| with_avatar().find(|u| u.login.eq_ignore_ascii_case(login));
    let found = noreply_login(&person.email)
        .and_then(by_login)
        .or_else(|| {
            let local = person.email.split('@').next().unwrap_or_default();
            by_login(local)
        })
        .or_else(|| {
            let name = person.name.trim();
            with_avatar().find(|u| {
                u.login.eq_ignore_ascii_case(name)
                    || u.name.as_deref().is_some_and(|n| n.trim() == name)
            })
        })?;
    found.avatar_url.as_deref()
}

/// Persona propuesta en el selector, con su avatar.
#[derive(Clone)]
pub(crate) struct Candidate {
    /// `Nombre <correo>`: lo que se busca y lo que se elige.
    value: String,
    person: Person,
    avatars: AvatarSource,
}

impl SelectItem for Candidate {
    type Value = String;

    fn title(&self) -> SharedString {
        self.value.clone().into()
    }

    fn value(&self) -> &String {
        &self.value
    }

    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        h_flex()
            .gap_2()
            .child(self.avatars.render(&self.person, px(AVATAR_SIZE), cx))
            .child(div().min_w_0().truncate().child(self.value.clone()))
    }

    fn render_highlighted(&self, _: &str, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.render(window, cx)
    }
}

/// Selector con las personas propuestas, como `Nombre <correo>`.
pub(crate) type Picker = Entity<SelectState<SearchableVec<Candidate>>>;

/// Co-autores elegidos y propuestas de una pestaña.
pub(crate) struct CoAuthors {
    pub people: Vec<Person>,
    /// Personas del historial y del `.mailmap` (cargadas en segundo plano).
    pub candidates: Vec<Person>,
    pub picker: Picker,
    pub avatars: AvatarSource,
}

impl CoAuthors {
    pub fn new(avatars: AvatarSource, window: &mut Window, cx: &mut App) -> Self {
        let picker = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(Vec::<Candidate>::new()),
                None,
                window,
                cx,
            )
            .searchable(true)
        });
        Self {
            people: Vec::new(),
            candidates: Vec::new(),
            picker,
            avatars,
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
    fn available(&self) -> Vec<Candidate> {
        let mut items: Vec<Candidate> = self
            .candidates
            .iter()
            .filter(|c| !self.people.iter().any(|p| p.same_email(c)))
            .map(|person| Candidate {
                value: person.to_string(),
                person: person.clone(),
                avatars: self.avatars.clone(),
            })
            .collect();
        items.dedup_by(|a, b| a.value == b.value);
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
        event: &SelectEvent<SearchableVec<Candidate>>,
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
        let provider = self
            .hosting
            .repos
            .get(&tab.repo.entity_id())
            .map_or(&[][..], |h| h.people.as_slice());
        let avatars: Vec<AnyElement> = co_authors
            .people
            .iter()
            .map(|person| {
                co_authors
                    .avatars
                    .render_with(person, provider, px(AVATAR_SIZE), cx)
            })
            .collect();
        let chips =
            co_authors
                .people
                .iter()
                .zip(avatars)
                .enumerate()
                .map(|(ix, (person, avatar))| {
                    h_flex()
                        .gap_1()
                        .pl_1()
                        .rounded_md()
                        .bg(theme.secondary)
                        .text_xs()
                        .child(avatar)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn user(login: &str, name: Option<&str>, avatar: Option<&str>) -> User {
        User {
            login: login.into(),
            name: name.map(Into::into),
            avatar_url: avatar.map(Into::into),
        }
    }

    #[test]
    fn noreply_addresses_give_the_login() {
        assert_eq!(
            noreply_login("123+ana@users.noreply.github.com"),
            Some("ana")
        );
        assert_eq!(noreply_login("ana@users.noreply.github.com"), Some("ana"));
        assert_eq!(
            noreply_login("42-luis@users.noreply.gitlab.com"),
            Some("luis")
        );
        assert_eq!(noreply_login("ana@example.com"), None);
    }

    #[test]
    fn provider_avatars_match_by_login_email_or_name() {
        let people = [
            user("ana", Some("Ana Pérez"), Some("https://a/ana")),
            user("luis", None, Some("https://a/luis")),
            user("sin-avatar", Some("Eva"), None),
        ];
        let find =
            |name: &str, email: &str| provider_avatar_url(&Person::new(name, email), &people);
        assert_eq!(
            find("Otro", "1+ANA@users.noreply.github.com"),
            Some("https://a/ana")
        );
        assert_eq!(find("Luis G.", "luis@empresa.com"), Some("https://a/luis"));
        assert_eq!(
            find("Ana Pérez", "ana.perez@empresa.com"),
            Some("https://a/ana")
        );
        // Sin avatar del proveedor se usa la caché por correo.
        assert_eq!(find("Eva", "eva@empresa.com"), None);
        assert_eq!(find("Nadie", "nadie@empresa.com"), None);
    }
}
