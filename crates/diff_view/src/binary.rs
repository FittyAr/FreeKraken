//! Archivos binarios, imágenes y punteros de Git LFS (DIFF-08, DIFF-09).
//!
//! Las imágenes se comparan lado a lado, con un divisor que se desliza o
//! superpuestas con opacidad (piel de cebolla). Cualquier binario se puede
//! abrir con el programa predeterminado del sistema: el lado del disco se
//! abre tal cual y los blobs se copian antes a una carpeta temporal con el
//! nombre del archivo, para que el sistema elija el programa por la extensión.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use freekraken_git::{
    DiffLineKind, FileDiff, FileStatus, GitError, LfsPointer, LineSide, MAX_POINTER_BYTES, Oid,
    RepoReader, WipSide,
};
use freekraken_i18n::{t, t_with};
use freekraken_settings::ImageDiffMode;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui::component::slider::Slider;
use gpui::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, Image, IntoElement, ObjectFit, ParentElement as _, SharedString,
    Styled as _, StyledImage as _, div, img, px, relative,
};

use crate::preview::{self, format_size};
use crate::{DiffTarget, DiffView, message};

/// Tamaño máximo de un blob que se copia para abrirlo fuera.
const MAX_EXTERNAL_BYTES: u64 = 512 * 1024 * 1024;

/// Punteros LFS de cada lado de un diff y su contenido descargado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LfsInfo {
    pub old: Option<LfsPointer>,
    pub new: Option<LfsPointer>,
    /// Contenido real de cada lado, si está descargado.
    pub old_local: Option<PathBuf>,
    pub new_local: Option<PathBuf>,
}

impl LfsInfo {
    fn pointer(&self, side: LineSide) -> Option<&LfsPointer> {
        match side {
            LineSide::Old => self.old.as_ref(),
            LineSide::New => self.new.as_ref(),
        }
    }

    fn local(&self, side: LineSide) -> Option<&PathBuf> {
        match side {
            LineSide::Old => self.old_local.as_ref(),
            LineSide::New => self.new_local.as_ref(),
        }
    }
}

/// Texto de un lado de un diff calculado con el contexto completo.
fn side_text(diff: &FileDiff, side: LineSide) -> String {
    let skip = match side {
        LineSide::Old => DiffLineKind::Added,
        LineSide::New => DiffLineKind::Removed,
    };
    let mut text = String::new();
    for line in diff.hunks.iter().flat_map(|h| &h.lines) {
        if line.kind != skip {
            text.push_str(&line.text);
            text.push('\n');
        }
    }
    text
}

/// Punteros LFS de un diff de texto con contexto completo. `None` si ningún
/// lado es un puntero.
pub(crate) fn lfs_info(diff: &FileDiff, common_dir: &Path) -> Option<LfsInfo> {
    let small = |size: u64| size <= MAX_POINTER_BYTES as u64;
    if diff.binary || diff.too_large || !small(diff.old_size) || !small(diff.new_size) {
        return None;
    }
    let old = (diff.status != FileStatus::Added)
        .then(|| LfsPointer::parse(&side_text(diff, LineSide::Old)))
        .flatten();
    let new = (!matches!(diff.status, FileStatus::Deleted))
        .then(|| LfsPointer::parse(&side_text(diff, LineSide::New)))
        .flatten();
    if old.is_none() && new.is_none() {
        return None;
    }
    let local = |p: &Option<LfsPointer>| {
        p.as_ref()
            .and_then(|p| p.object_path(common_dir))
            .filter(|path| path.is_file())
    };
    Some(LfsInfo {
        old_local: local(&old),
        new_local: local(&new),
        old,
        new,
    })
}

/// Imagen del contenido LFS descargado, si la extensión es de imagen.
pub(crate) fn lfs_image(path: &Path, local: Option<&PathBuf>) -> Option<Arc<Image>> {
    if !preview::is_image(path) {
        return None;
    }
    let local = local?;
    let size = std::fs::metadata(local).ok()?.len();
    if size > preview::MAX_IMAGE_BYTES {
        return None;
    }
    let bytes = std::fs::read(local).ok()?;
    preview::image_from_bytes(path, bytes).map(Arc::new)
}

/// Archivo en disco con el contenido del lado `side`, listo para abrirlo
/// con el programa del sistema. El árbol de trabajo se usa tal cual; un
/// blob o un objeto LFS se copian a la carpeta temporal.
pub(crate) fn external_file(
    reader: &dyn RepoReader,
    target: &DiffTarget,
    diff: &FileDiff,
    lfs: Option<&LfsInfo>,
    side: LineSide,
) -> Result<PathBuf, GitError> {
    let missing = || GitError::ObjectNotFound(diff.path.display().to_string());
    let (path, blob) = match side {
        LineSide::Old => (diff.old_path.as_ref().unwrap_or(&diff.path), diff.old_blob),
        LineSide::New => (&diff.path, diff.new_blob),
    };
    let on_disk = side == LineSide::New
        && blob.is_none()
        && (target.wip == Some(WipSide::Unstaged) || target.is_workdir());
    if on_disk {
        let workdir = reader.info().workdir.ok_or_else(missing)?;
        let full = workdir.join(path);
        return if full.is_file() {
            Ok(full)
        } else {
            Err(missing())
        };
    }
    let name = path.file_name().ok_or_else(missing)?;
    if let Some(lfs) = lfs
        && let (Some(pointer), Some(local)) = (lfs.pointer(side), lfs.local(side))
    {
        let dest = temp_dir(pointer.short_oid()).join(name);
        if !dest.is_file() {
            std::fs::create_dir_all(dest.parent().ok_or_else(missing)?)?;
            std::fs::copy(local, &dest)?;
        }
        return Ok(dest);
    }
    let blob: Oid = blob.ok_or_else(missing)?;
    let dest = temp_dir(&blob.short(12)).join(name);
    if !dest.is_file() {
        let bytes = reader
            .blob(blob, MAX_EXTERNAL_BYTES)?
            .ok_or_else(|| GitError::Backend(format_size(MAX_EXTERNAL_BYTES)))?;
        std::fs::create_dir_all(dest.parent().ok_or_else(missing)?)?;
        std::fs::write(&dest, bytes)?;
    }
    Ok(dest)
}

/// Carpeta temporal de un objeto: el nombre del archivo se conserva dentro.
fn temp_dir(id: &str) -> PathBuf {
    std::env::temp_dir().join("freekraken").join(id)
}

/// Contenido de un diff binario (o de punteros LFS) ya cargado.
pub(crate) struct BinaryContent {
    pub diff: Arc<FileDiff>,
    pub old: Option<Arc<Image>>,
    pub new: Option<Arc<Image>>,
    pub lfs: Option<LfsInfo>,
    /// Imagen del modo diferencia, cuando ya se calculó.
    pub difference: Option<Arc<DifferenceImage>>,
}

/// Resultado del modo diferencia.
pub(crate) enum DifferenceImage {
    Ready {
        image: Arc<Image>,
        percent: f64,
    },
    /// Alguna de las dos imágenes no se pudo decodificar.
    Failed,
}

impl BinaryContent {
    /// Hay imagen en los dos lados: se puede deslizar o superponer.
    pub(crate) fn both_images(&self) -> bool {
        self.old.is_some() && self.new.is_some()
    }

    fn exists(&self, side: LineSide) -> bool {
        match side {
            LineSide::Old => self.diff.status != FileStatus::Added,
            LineSide::New => self.diff.status != FileStatus::Deleted,
        }
    }
}

impl DiffView {
    pub(crate) fn render_binary(
        &self,
        content: &BinaryContent,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let diff = &content.diff;
        if diff.too_large && content.lfs.is_none() {
            let size = format_size(diff.old_size.max(diff.new_size));
            return message(t_with("diff.too_large", &[("size", &size)]), cx);
        }
        let mode = if content.both_images() {
            self.settings.image_mode
        } else {
            ImageDiffMode::SideBySide
        };
        let body = match mode {
            ImageDiffMode::SideBySide => h_flex()
                .flex_1()
                .min_h_0()
                .child(self.render_side(content, LineSide::Old, cx))
                .child(self.render_side(content, LineSide::New, cx))
                .into_any_element(),
            ImageDiffMode::Swipe | ImageDiffMode::OnionSkin => {
                self.render_overlay(content, mode, cx)
            }
            ImageDiffMode::Difference => Self::render_difference(content, cx),
        };
        v_flex()
            .size_full()
            .when(content.both_images(), |this| {
                this.child(self.render_image_modes(cx))
            })
            .child(body)
            .when_some(self.open_error.clone(), |this, err| {
                this.child(
                    div()
                        .px_3()
                        .pb_2()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(err),
                )
            })
            .into_any_element()
    }

    /// Selector de modo de comparación de imágenes y el deslizador.
    fn render_image_modes(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.settings.image_mode;
        let modes = [
            (
                ImageDiffMode::SideBySide,
                IconName::Columns2,
                "diff.image_side_by_side",
            ),
            (
                ImageDiffMode::Swipe,
                IconName::SquareSplitHorizontal,
                "diff.image_swipe",
            ),
            (
                ImageDiffMode::OnionSkin,
                IconName::Blend,
                "diff.image_onion",
            ),
            (
                ImageDiffMode::Difference,
                IconName::ScanText,
                "diff.image_difference",
            ),
        ];
        h_flex()
            .px_3()
            .pt_3()
            .gap_3()
            .child(
                modes
                    .iter()
                    .enumerate()
                    .fold(
                        ButtonGroup::new("image-mode").small().outline(),
                        |group, (ix, (m, icon, key))| {
                            group.child(
                                Button::new(("image-mode", ix))
                                    .icon(Icon::new(*icon))
                                    .label(t(key))
                                    .selected(mode == *m),
                            )
                        },
                    )
                    .on_click(cx.listener(move |this, clicked: &Vec<usize>, _, cx| {
                        let picked = clicked.first().and_then(|ix| modes.get(*ix));
                        if let Some((m, _, _)) = picked {
                            let m = *m;
                            this.change_settings(|s| s.image_mode = m, cx);
                        }
                    })),
            )
            .when(
                matches!(mode, ImageDiffMode::Swipe | ImageDiffMode::OnionSkin),
                |this| {
                    this.child(
                        div().w(px(220.)).child(
                            Slider::new(&self.image_slider)
                                .horizontal()
                                .accessibility_label(t(if mode == ImageDiffMode::Swipe {
                                    "diff.image_divider"
                                } else {
                                    "diff.image_opacity"
                                })),
                        ),
                    )
                },
            )
    }

    /// Píxeles distintos resaltados sobre la imagen nueva atenuada.
    fn render_difference(content: &BinaryContent, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (summary, image) = match content.difference.as_deref() {
            None => (t("diff.image_difference_computing"), None),
            Some(DifferenceImage::Failed) => (t("diff.image_difference_failed"), None),
            Some(DifferenceImage::Ready { image, percent }) => (
                if *percent > 0.0 {
                    t_with(
                        "diff.image_difference_percent",
                        &[("percent", &format!("{percent:.1}"))],
                    )
                } else {
                    t("diff.image_difference_none")
                },
                Some(image.clone()),
            ),
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .p_3()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(summary),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius)
                    .when_some(image, |this, image| this.child(fitted(&image))),
            )
            .into_any_element()
    }

    /// Una columna: título, tamaño, la imagen o el aviso, y «Abrir».
    fn render_side(
        &self,
        content: &BinaryContent,
        side: LineSide,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let exists = content.exists(side);
        let (title, image, blob_size) = match side {
            LineSide::Old => (
                t("diff.before"),
                content.old.as_ref(),
                content.diff.old_size,
            ),
            LineSide::New => (t("diff.after"), content.new.as_ref(), content.diff.new_size),
        };
        let pointer = content.lfs.as_ref().and_then(|l| l.pointer(side));
        // Con LFS se muestra el tamaño real, no el del puntero.
        let shown_size = pointer.map_or(blob_size, |p| p.size);
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap_2()
            .p_3()
            .child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(title.to_uppercase())
                    .when(exists, |this| this.child(format_size(shown_size)))
                    .child(div().flex_1())
                    .when(exists && self.can_open(content, side), |this| {
                        this.child(
                            Button::new(match side {
                                LineSide::Old => "open-old",
                                LineSide::New => "open-new",
                            })
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::ExternalLink))
                            .label(t("diff.open_external"))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.open_external(side, cx);
                                },
                            )),
                        )
                    }),
            )
            .when_some(content.lfs.as_ref().filter(|_| exists), |this, lfs| {
                this.child(lfs_details(lfs, side, cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius)
                    .map(|this| match image {
                        Some(image) => this.child(fitted(image)),
                        None => this
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(placeholder(content, side, exists)),
                    }),
            )
    }

    /// Las dos imágenes superpuestas: deslizando o con opacidad.
    fn render_overlay(
        &self,
        content: &BinaryContent,
        mode: ImageDiffMode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (Some(old), Some(new)) = (content.old.as_ref(), content.new.as_ref()) else {
            return message(t("diff.binary"), cx);
        };
        let theme = cx.theme();
        let value = self.image_ratio(cx);
        let layer = |image: &Arc<Image>| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(fitted(image))
        };
        let stage = div()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius);
        let stage = match mode {
            // La nueva debajo; la vieja recortada a la izquierda del divisor.
            ImageDiffMode::Swipe => {
                let ratio = value.max(0.001);
                stage
                    .child(layer(new))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left_0()
                            .w(relative(ratio))
                            .overflow_hidden()
                            .child(
                                // El mismo ancho que el escenario: las dos
                                // imágenes quedan en la misma posición.
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left_0()
                                    .w(relative(1.0 / ratio))
                                    .child(layer(old)),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(relative(value))
                            .w(px(2.))
                            .bg(theme.primary),
                    )
            }
            // La vieja debajo y la nueva encima, con la opacidad elegida.
            ImageDiffMode::OnionSkin | ImageDiffMode::SideBySide | ImageDiffMode::Difference => {
                stage.child(layer(old)).child(layer(new).opacity(value))
            }
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .p_3()
            .child(
                h_flex()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t("diff.before").to_uppercase())
                    .child(div().flex_1())
                    .child(t("diff.after").to_uppercase()),
            )
            .child(stage)
            .into_any_element()
    }
}

/// Imagen ajustada a su caja sin agrandarla.
fn fitted(image: &Arc<Image>) -> impl IntoElement {
    img(image.clone())
        .max_w_full()
        .max_h_full()
        .object_fit(ObjectFit::ScaleDown)
}

/// Texto en lugar de la imagen.
fn placeholder(content: &BinaryContent, side: LineSide, exists: bool) -> SharedString {
    if !exists {
        return t("diff.missing").into();
    }
    match content.lfs.as_ref() {
        Some(lfs) if lfs.pointer(side).is_none() => t("diff.lfs_not_pointer").into(),
        Some(_) => t("diff.lfs_no_preview").into(),
        None if content.diff.too_large => t_with(
            "diff.too_large",
            &[(
                "size",
                &format_size(content.diff.old_size.max(content.diff.new_size)),
            )],
        )
        .into(),
        None => t("diff.binary").into(),
    }
}

/// OID, tamaño y si el contenido está descargado.
fn lfs_details(lfs: &LfsInfo, side: LineSide, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let row = |label: String, value: SharedString| {
        h_flex()
            .gap_2()
            .child(
                div()
                    .w(px(90.))
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground)
                    .child(label),
            )
            .child(div().min_w_0().truncate().child(value))
    };
    let body = match lfs.pointer(side) {
        Some(pointer) => v_flex()
            .child(row(
                t("diff.lfs_oid"),
                format!("{}:{}", pointer.algorithm, pointer.oid).into(),
            ))
            .child(row(t("diff.lfs_size"), format_size(pointer.size).into()))
            .child(row(
                t("diff.lfs_content"),
                t(if lfs.local(side).is_some() {
                    "diff.lfs_local"
                } else {
                    "diff.lfs_not_local"
                })
                .into(),
            )),
        None => v_flex().child(t("diff.lfs_not_pointer")),
    };
    v_flex()
        .gap_1()
        .p_2()
        .rounded(theme.radius)
        .bg(theme.muted)
        .text_xs()
        .child(
            div()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(t("diff.lfs_title")),
        )
        .child(body.font_family(theme.mono_font_family.clone()))
}
