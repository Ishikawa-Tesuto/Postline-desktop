mod message_preview;

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::{ensure, Context as _, Result};
use gpui::{div, prelude::*, px, Context, PathPromptOptions, Window};
use gpui_component::{button::ButtonVariants, Disableable, Theme};
use serde::{Deserialize, Serialize};

use crate::{
    locale::tr,
    ui::{
        controls::{self, Button},
        menu::{Item, Menu},
    },
};

use super::{media_player::Surface, Workspace, MESSAGE_LIMIT};

const MAX_MANIFEST_BYTES: u64 = 128 * 1024;
const MAX_PLUGINS: usize = 16;
const MAX_SNIPPETS: usize = 8;
const MESSAGE_PREVIEW_ID: &str = "postline.message-preview";

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Manifest {
    schema_version: u32,
    id: String,
    name: String,
    #[serde(default)]
    snippets: Vec<Snippet>,
    #[serde(default)]
    message_preview: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Snippet {
    label: String,
    text: String,
}

impl Manifest {
    fn validate(&self) -> Result<()> {
        ensure!(self.schema_version == 1, tr("plugins.unsupported_version"));
        ensure!(
            !self.id.is_empty()
                && self.id.len() <= 64
                && self.id.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'-' | b'.')),
            tr("plugins.invalid_manifest")
        );
        let valid_label = |text: &str| {
            !text.trim().is_empty()
                && text.chars().count() <= 80
                && !text.chars().any(char::is_control)
        };
        ensure!(
            valid_label(&self.name)
                && self.snippets.len() <= MAX_SNIPPETS
                && (!self.snippets.is_empty() || self.message_preview),
            tr("plugins.invalid_manifest")
        );
        for snippet in &self.snippets {
            ensure!(
                valid_label(&snippet.label)
                    && !snippet.text.trim().is_empty()
                    && snippet.text.chars().count() <= MESSAGE_LIMIT,
                tr("plugins.invalid_manifest")
            );
        }
        Ok(())
    }

    fn import(path: &Path) -> Result<Self> {
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(MAX_MANIFEST_BYTES + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_MANIFEST_BYTES,
            tr("plugins.manifest_too_large")
        );
        let manifest: Self = serde_json::from_slice(&bytes)?;
        manifest.validate()?;
        Ok(manifest)
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Installed {
    enabled: bool,
    manifest: Manifest,
}

#[derive(Default)]
pub(super) struct Plugins {
    installed: Vec<Installed>,
    error: Option<String>,
    importing: bool,
}

impl Plugins {
    pub(super) fn message_preview_enabled(&self) -> bool {
        self.installed
            .iter()
            .any(|plugin| plugin.enabled && plugin.manifest.message_preview)
    }

    fn path() -> Result<PathBuf> {
        Ok(dirs::config_dir()
            .context("Postline configuration directory unavailable")?
            .join("Postline")
            .join("plugins.json"))
    }

    pub(super) fn load() -> Self {
        let result = (|| -> Result<Vec<Installed>> {
            let path = Self::path()?;
            let bytes = match fs::read(path) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(error) => return Err(error.into()),
            };
            let installed: Vec<Installed> = serde_json::from_slice(&bytes)?;
            ensure!(installed.len() <= MAX_PLUGINS, tr("plugins.limit"));
            for plugin in &installed {
                plugin.manifest.validate()?;
            }
            Ok(installed)
        })();
        match result {
            Ok(installed) => Self {
                installed,
                ..Self::default()
            },
            Err(error) => Self {
                error: Some(error.to_string()),
                ..Self::default()
            },
        }
    }

    fn save(installed: &[Installed]) -> Result<()> {
        let path = Self::path()?;
        let parent = path
            .parent()
            .context("Invalid Postline configuration directory")?;
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&mut file, installed)?;
        file.persist(path)?;
        Ok(())
    }
}

impl Workspace {
    fn save_plugins(&mut self, installed: Vec<Installed>, cx: &mut Context<Self>) {
        match Plugins::save(&installed) {
            Ok(()) => {
                self.plugins.installed = installed;
                if !self.plugins.message_preview_enabled() {
                    self.message_preview = None;
                }
                self.plugins.error = None;
            }
            Err(error) => self.plugins.error = Some(error.to_string()),
        }
        cx.notify();
    }

    fn install_message_preview_plugin(&mut self, cx: &mut Context<Self>) {
        if self
            .plugins
            .installed
            .iter()
            .any(|plugin| plugin.manifest.id == MESSAGE_PREVIEW_ID)
        {
            return;
        }
        let mut installed = self.plugins.installed.clone();
        if installed.len() >= MAX_PLUGINS {
            self.plugins.error = Some(tr("plugins.limit").into());
            cx.notify();
            return;
        }
        installed.push(Installed {
            enabled: false,
            manifest: Manifest {
                schema_version: 1,
                id: MESSAGE_PREVIEW_ID.into(),
                name: "Preview Message".into(),
                snippets: Vec::new(),
                message_preview: true,
            },
        });
        self.save_plugins(installed, cx);
    }

    fn import_plugin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.plugins.importing {
            return;
        }
        self.plugins.importing = true;
        self.plugins.error = None;
        let selected = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("plugins.import").into()),
        });
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |view, cx| {
            let outcome = async {
                let paths = selected.await??;
                let Some(path) = paths.and_then(|paths| paths.into_iter().next()) else {
                    return Ok::<_, anyhow::Error>(None);
                };
                Ok(Some(
                    runtime
                        .spawn_blocking(move || Manifest::import(&path))
                        .await??,
                ))
            }
            .await;
            let _ = view.update(cx, |view, cx| {
                view.plugins.importing = false;
                match outcome {
                    Ok(Some(manifest)) => {
                        let mut installed = view.plugins.installed.clone();
                        let plugin = Installed {
                            enabled: false,
                            manifest,
                        };
                        if let Some(existing) = installed
                            .iter_mut()
                            .find(|existing| existing.manifest.id == plugin.manifest.id)
                        {
                            *existing = plugin;
                        } else if installed.len() >= MAX_PLUGINS {
                            view.plugins.error = Some(tr("plugins.limit").into());
                            cx.notify();
                            return;
                        } else {
                            installed.push(plugin);
                        }
                        view.save_plugins(installed, cx);
                    }
                    Ok(None) => cx.notify(),
                    Err(error) => {
                        view.plugins.error = Some(error.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn plugins_body(&self, cx: &mut Context<Self>) -> gpui::Div {
        let colors = Theme::global(cx).colors;
        super::modals::settings_card(tr("plugins.title"), Some(tr("plugins.description")), cx)
            .child(
                Button::new("import-plugin")
                    .primary()
                    .label(tr("plugins.import"))
                    .disabled(self.plugins.importing)
                    .on_click(cx.listener(|view, _, window, cx| view.import_plugin(window, cx))),
            )
            .when(
                !self
                    .plugins
                    .installed
                    .iter()
                    .any(|plugin| plugin.manifest.id == MESSAGE_PREVIEW_ID),
                |body| {
                    body.child(
                        Button::new("install-message-preview")
                            .label(tr("plugins.install_preview"))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.install_message_preview_plugin(cx)
                            })),
                    )
                },
            )
            .children(self.plugins.error.iter().map(|error| {
                div()
                    .text_sm()
                    .text_color(colors.danger)
                    .child(error.clone())
            }))
            .when(self.plugins.installed.is_empty(), |body| {
                body.child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(tr("plugins.empty")),
                )
            })
            .children(
                self.plugins
                    .installed
                    .iter()
                    .enumerate()
                    .map(|(index, plugin)| {
                        let id = plugin.manifest.id.clone();
                        let remove = id.clone();
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .border_t_1()
                            .border_color(colors.border)
                            .pt_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .min_w(px(0.))
                                    .gap_2()
                                    .child(div().flex_1().min_w(px(0.)).child(
                                        controls::toggle(
                                            ("plugin-enabled", index),
                                            plugin.manifest.name.clone(),
                                            plugin.enabled,
                                            cx,
                                        )
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                let mut installed = view.plugins.installed.clone();
                                                if let Some(plugin) = installed
                                                    .iter_mut()
                                                    .find(|plugin| plugin.manifest.id == id)
                                                {
                                                    plugin.enabled = !plugin.enabled;
                                                    view.save_plugins(installed, cx);
                                                }
                                            }),
                                        ),
                                    ))
                                    .child(
                                        super::controls::icon_action(("plugin-remove", index),
                                            tr("common.delete"), crate::server_icons::TRASH)
                                            .text_color(colors.danger)
                                            .flex_shrink_0()
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                let mut installed = view.plugins.installed.clone();
                                                installed
                                                    .retain(|plugin| plugin.manifest.id != remove);
                                                view.save_plugins(installed, cx);
                                            })),
                                    ),
                            )
                            .when(plugin.manifest.message_preview, |row| {
                                row.child(
                                    div()
                                        .text_sm()
                                        .text_color(colors.muted_foreground)
                                        .child(tr("plugins.preview_description")),
                                )
                            })
                            .children(plugin.manifest.snippets.iter().map(|snippet| {
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w(px(0.))
                                    .px_2()
                                    .child(div().text_sm().truncate().child(snippet.label.clone()))
                                    .child(
                                        div()
                                            .text_xs()
                                            .line_clamp(2)
                                            .text_color(colors.muted_foreground)
                                            .child(snippet.text.clone()),
                                    )
                            }))
                    }),
            )
    }

    pub(super) fn plugin_composer_item(
        &self,
        surface: Surface,
        channel: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Item> {
        if !self
            .plugins
            .installed
            .iter()
            .any(|plugin| plugin.enabled && !plugin.manifest.snippets.is_empty())
        {
            return None;
        }
        let weak = cx.weak_entity();
        let account = self.account_revision;
        let list = Menu::build(window, cx, |mut list, window, cx| {
            for plugin in self
                .plugins
                .installed
                .iter()
                .filter(|plugin| plugin.enabled && !plugin.manifest.snippets.is_empty())
            {
                let id = plugin.manifest.id.clone();
                let commands = Menu::build(window, cx, |mut commands, _, _| {
                    for (index, snippet) in plugin.manifest.snippets.iter().enumerate() {
                        let weak = weak.clone();
                        let channel = channel.to_owned();
                        let id = id.clone();
                        commands = commands.item(Item::new(snippet.label.clone()).symbol(crate::server_icons::CHAT).on_click(
                            move |_, window, cx| {
                                let weak = weak.clone();
                                let channel = channel.clone();
                                let id = id.clone();
                                window.defer(cx, move |window, cx| {
                                    let _ = weak.update(cx, |view, cx| {
                                        if view.account_revision != account
                                            || view.modal.is_some()
                                            || view.channel_id_on_surface(surface)
                                                != Some(channel.as_str())
                                            || view.editing_on(surface).is_some()
                                        {
                                            return;
                                        }
                                        let Some(text) = view
                                            .plugins
                                            .installed
                                            .iter()
                                            .find(|plugin| {
                                                plugin.enabled && plugin.manifest.id == id
                                            })
                                            .and_then(|plugin| plugin.manifest.snippets.get(index))
                                            .map(|snippet| snippet.text.clone())
                                        else {
                                            return;
                                        };
                                        view.dismiss_context_menu_now(window, cx);
                                        view.composer_input(surface).update(cx, |input, cx| {
                                            input.focus(window, cx);
                                            input.replace(&text, window, cx);
                                        });
                                    });
                                });
                            },
                        ));
                    }
                    commands
                });
                list = list.item(Item::submenu(plugin.manifest.name.clone(), commands).symbol(crate::server_icons::PLUGIN));
            }
            list
        });
        Some(Item::submenu(tr("plugins.title"), list).symbol(crate::server_icons::PLUGIN))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_versioned_templates_and_rejects_invalid_manifests() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("plugin.json");
        let value = serde_json::json!({
            "schemaVersion": 1,
            "id": "test.shortcuts",
            "name": "Shortcuts",
            "snippets": [{ "label": "Hello", "text": "Привет! 👋" }]
        });
        fs::write(&file, value.to_string()).unwrap();
        assert_eq!(
            Manifest::import(&file).unwrap().snippets[0].text,
            "Привет! 👋"
        );
        for (key, bad) in [
            ("schemaVersion", serde_json::json!(2)),
            ("id", serde_json::json!("../test")),
            ("snippets", serde_json::json!([])),
            ("script", serde_json::json!("script.js")),
        ] {
            let mut invalid = value.clone();
            invalid[key] = bad;
            fs::write(&file, invalid.to_string()).unwrap();
            assert!(Manifest::import(&file).is_err());
        }
    }

    #[test]
    fn preview_requires_an_enabled_plugin_and_needs_no_snippets() {
        let manifest: Manifest = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1,
            "id": MESSAGE_PREVIEW_ID,
            "name": "Preview Message",
            "messagePreview": true
        }))
        .unwrap();
        manifest.validate().unwrap();
        let mut plugins = Plugins::default();
        assert!(!plugins.message_preview_enabled());
        plugins.installed.push(Installed {
            enabled: false,
            manifest,
        });
        assert!(!plugins.message_preview_enabled());
        plugins.installed[0].enabled = true;
        assert!(plugins.message_preview_enabled());
        plugins.installed.clear();
        assert!(!plugins.message_preview_enabled());
    }

    #[test]
    fn rejects_oversized_manifest_before_parsing() {
        let file = tempfile::NamedTempFile::new().unwrap();
        file.as_file().set_len(MAX_MANIFEST_BYTES + 1).unwrap();
        assert!(Manifest::import(file.path()).is_err());
    }
}
