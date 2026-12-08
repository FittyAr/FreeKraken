//! Paneles de los plugins: el plugin describe bloques (texto, listas,
//! formularios y botones) y aquí se dibujan con los componentes de la app.
//! Cada interacción vuelve al plugin, que responde con el panel nuevo.

use std::collections::{BTreeMap, HashMap};

use freekraken_i18n::t;
use freekraken_plugins::{Block, Call, Field, FieldKind, Panel, PanelEvent, Reply, TextStyle};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Input, InputState};
use gpui::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    WeakEntity, Window, div, px,
};

use crate::Workspace;

/// Contenido del diálogo de un panel.
pub(crate) struct PluginPanel {
    workspace: WeakEntity<Workspace>,
    plugin: String,
    id: String,
    /// Título del panel en el manifiesto (ya traducido).
    title: String,
    /// Acoplado en la columna derecha en vez de en un diálogo.
    docked: bool,
    panel: Option<Panel>,
    /// Campos de texto, por `formulario/campo`.
    inputs: HashMap<String, Entity<InputState>>,
    /// Casillas y opciones, por `formulario/campo`.
    values: HashMap<String, serde_json::Value>,
}

fn field_key(form: &str, field: &str) -> String {
    format!("{form}/{field}")
}

impl Workspace {
    /// Abre el panel `id` de `plugin` y pide su contenido.
    pub(crate) fn open_plugin_panel(
        &mut self,
        plugin: &str,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(manager) = &self.plugins.manager else {
            return;
        };
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let title = manager
            .panels()
            .into_iter()
            .find(|c| c.plugin == plugin && c.id == id)
            .map_or_else(|| id.clone(), |c| c.title);
        let workspace = cx.entity().downgrade();
        let view = cx.new(|_| PluginPanel {
            workspace,
            plugin: plugin.to_owned(),
            id: id.clone(),
            title: title.clone(),
            docked: false,
            panel: None,
            inputs: HashMap::new(),
            values: HashMap::new(),
        });
        let dialog_view = view.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(title.clone())
                .w(px(560.))
                .child(dialog_view.clone())
        });
        self.update_plugin_panel(&view, Call::PanelRender { id }, window, cx);
    }

    /// Pasa el panel del diálogo a la columna derecha.
    fn dock_plugin_panel(
        &mut self,
        view: Entity<PluginPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.close_dialog(cx);
        view.update(cx, |view, cx| {
            view.docked = true;
            cx.notify();
        });
        self.plugins.docked = Some(view);
        self.right_open = true;
        cx.notify();
    }

    /// Cierra el panel acoplado.
    pub(crate) fn close_docked_panel(&mut self, cx: &mut Context<Self>) {
        self.plugins.docked = None;
        cx.notify();
    }

    /// Panel acoplado con su cabecera, para la columna derecha.
    pub(crate) fn render_docked_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.plugins.docked.clone()?;
        let theme = cx.theme();
        let title = view.read(cx).title.clone();
        Some(
            v_flex()
                .flex_1()
                .min_h_0()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.sidebar)
                .child(
                    h_flex()
                        .px_2()
                        .py_1()
                        .gap_2()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(
                            Button::new("plugin-docked-close")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::X))
                                .hint(t("plugins.close"))
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.close_docked_panel(cx)),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("plugin-docked-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_2()
                        .child(view),
                )
                .into_any_element(),
        )
    }

    /// Manda `call` al plugin del panel y dibuja lo que devuelva.
    fn update_plugin_panel(
        &mut self,
        view: &Entity<PluginPanel>,
        call: Call,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let plugin = view.read(cx).plugin.clone();
        let ctx = self.plugin_context(cx);
        let view = view.downgrade();
        self.call_plugin(
            &plugin,
            call,
            ctx,
            window,
            cx,
            move |_, reply, window, cx| {
                if let Reply::Panel(Some(panel)) = reply {
                    let _ = view.update(cx, |view, cx| view.set_panel(panel, window, cx));
                }
            },
        );
    }
}

impl PluginPanel {
    /// Plugin e id del panel.
    pub(crate) fn key(&self) -> (&str, &str) {
        (&self.plugin, &self.id)
    }

    fn set_panel(&mut self, panel: Panel, window: &mut Window, cx: &mut Context<Self>) {
        self.inputs.clear();
        self.values.clear();
        for block in &panel.blocks {
            let Block::Form { id, fields, .. } = block else {
                continue;
            };
            for field in fields {
                let key = field_key(id, &field.id);
                match field.kind {
                    FieldKind::Text => {
                        let value = field.value.as_str().unwrap_or_default().to_owned();
                        let placeholder = field.placeholder.clone().unwrap_or_default();
                        let input = cx.new(|cx| {
                            let mut state = InputState::new(window, cx).placeholder(placeholder);
                            state.set_value(value, window, cx);
                            state
                        });
                        self.inputs.insert(key, input);
                    }
                    FieldKind::Bool | FieldKind::Choice => {
                        self.values.insert(key, field.value.clone());
                    }
                }
            }
        }
        self.panel = Some(panel);
        cx.notify();
    }

    /// Pasa un evento al plugin.
    fn send(&self, event: PanelEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let view = cx.entity();
        let call = Call::PanelEvent {
            id: self.id.clone(),
            event,
        };
        workspace.update(cx, |ws, cx| ws.update_plugin_panel(&view, call, window, cx));
    }

    /// Valores de los campos de un formulario.
    fn form_values(
        &self,
        form: &str,
        fields: &[Field],
        cx: &gpui::App,
    ) -> BTreeMap<String, serde_json::Value> {
        fields
            .iter()
            .map(|field| {
                let key = field_key(form, &field.id);
                let value = match field.kind {
                    FieldKind::Text => self.inputs.get(&key).map_or(serde_json::Value::Null, |i| {
                        serde_json::Value::String(i.read(cx).value().to_string())
                    }),
                    FieldKind::Bool | FieldKind::Choice => {
                        self.values.get(&key).cloned().unwrap_or_default()
                    }
                };
                (field.id.clone(), value)
            })
            .collect()
    }

    fn render_text(text: &str, style: TextStyle, cx: &gpui::App) -> AnyElement {
        let theme = cx.theme();
        let base = div().text_sm().whitespace_normal().child(text.to_owned());
        match style {
            TextStyle::Normal => base,
            TextStyle::Heading => base.text_base().font_weight(gpui::FontWeight::SEMIBOLD),
            TextStyle::Muted => base.text_color(theme.muted_foreground),
            TextStyle::Mono => base
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .p_2()
                .rounded_md()
                .bg(theme.muted),
            TextStyle::Error => base.text_color(theme.danger),
        }
        .into_any_element()
    }

    fn render_list(
        ix: usize,
        list: &str,
        items: &[freekraken_plugins::ListItem],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (hover, muted, border) = (theme.list_hover, theme.muted_foreground, theme.border);
        div()
            .id(("plugin-panel-list", ix))
            .max_h(px(320.))
            .overflow_y_scroll()
            .rounded_md()
            .border_1()
            .border_color(border)
            .children(items.iter().enumerate().map(|(row, item)| {
                let event = PanelEvent::Item {
                    list: list.to_owned(),
                    item: item.id.clone(),
                };
                v_flex()
                    .id(SharedString::from(format!("plugin-panel-item-{ix}-{row}")))
                    .px_2()
                    .py_1()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(div().text_sm().truncate().child(item.label.clone()))
                    .when_some(item.detail.clone(), |this, detail| {
                        this.child(div().text_xs().text_color(muted).truncate().child(detail))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.send(event.clone(), window, cx);
                    }))
            }))
            .into_any_element()
    }

    fn render_field(&self, form: &str, field: &Field, cx: &mut Context<Self>) -> AnyElement {
        let key = field_key(form, &field.id);
        let label = div().text_xs().child(field.label.clone());
        match field.kind {
            FieldKind::Text => {
                let Some(input) = self.inputs.get(&key) else {
                    return div().into_any_element();
                };
                v_flex()
                    .gap_1()
                    .child(label)
                    .child(Input::new(input).small())
                    .into_any_element()
            }
            FieldKind::Bool => {
                let checked = self
                    .values
                    .get(&key)
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                Checkbox::new(SharedString::from(format!("plugin-field-{key}")))
                    .label(field.label.clone())
                    .checked(checked)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        this.values
                            .insert(key.clone(), serde_json::Value::Bool(*checked));
                        cx.notify();
                    }))
                    .into_any_element()
            }
            FieldKind::Choice => {
                let current = self
                    .values
                    .get(&key)
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                v_flex()
                    .gap_1()
                    .child(label)
                    .child(h_flex().flex_wrap().gap_1().children(
                        field.options.iter().enumerate().map(|(ix, option)| {
                            let key = key.clone();
                            let value = option.clone();
                            Button::new(SharedString::from(format!("plugin-choice-{key}-{ix}")))
                                .xsmall()
                                .outline()
                                .label(option.clone())
                                .selected(current.as_deref() == Some(option))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.values.insert(
                                        key.clone(),
                                        serde_json::Value::String(value.clone()),
                                    );
                                    cx.notify();
                                }))
                        }),
                    ))
                    .into_any_element()
            }
        }
    }

    fn render_block(&self, ix: usize, block: &Block, cx: &mut Context<Self>) -> AnyElement {
        match block {
            Block::Text { text, style } => Self::render_text(text, *style, cx),
            Block::List { id, items } => Self::render_list(ix, id, items, cx),
            Block::Form { id, fields, submit } => {
                let form = id.clone();
                let form_fields = fields.clone();
                v_flex()
                    .gap_2()
                    .children(fields.iter().map(|field| self.render_field(id, field, cx)))
                    .child(
                        h_flex().justify_end().child(
                            Button::new(("plugin-panel-submit", ix))
                                .primary()
                                .small()
                                .label(submit.clone().unwrap_or_else(|| t("plugins.panel_submit")))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let values = this.form_values(&form, &form_fields, cx);
                                    let event = PanelEvent::Submit {
                                        form: form.clone(),
                                        values,
                                    };
                                    this.send(event, window, cx);
                                })),
                        ),
                    )
                    .into_any_element()
            }
            Block::Button { id, label } => {
                let event = PanelEvent::Button { id: id.clone() };
                h_flex()
                    .child(
                        Button::new(("plugin-panel-button", ix))
                            .small()
                            .label(label.clone())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.send(event.clone(), window, cx);
                            })),
                    )
                    .into_any_element()
            }
        }
    }
}

impl Render for PluginPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(panel) = self.panel.clone() else {
            return v_flex()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(t("plugins.panel_loading"));
        };
        v_flex()
            .gap_3()
            .when_some(panel.title.clone(), |this, title| {
                this.child(
                    div()
                        .text_base()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(title),
                )
            })
            .children(
                panel
                    .blocks
                    .iter()
                    .enumerate()
                    .map(|(ix, block)| self.render_block(ix, block, cx)),
            )
            .when(!self.docked, |this| {
                let workspace = self.workspace.clone();
                let view = cx.entity();
                this.child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("plugin-panel-dock")
                                .ghost()
                                .small()
                                .icon(Icon::new(IconName::PanelRight))
                                .label(t("plugins.dock_panel"))
                                .on_click(move |_, window, cx| {
                                    let view = view.clone();
                                    let _ = workspace.update(cx, |ws, cx| {
                                        ws.dock_plugin_panel(view, window, cx);
                                    });
                                }),
                        )
                        .child(
                            Button::new("plugin-panel-close")
                                .ghost()
                                .small()
                                .label(t("plugins.close"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        ),
                )
            })
    }
}
