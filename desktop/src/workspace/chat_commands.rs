use gpui::{div, prelude::*, px, Context, EntityInputHandler, Window};
use gpui_component::{button::ButtonVariants, Theme};

use crate::{locale::tr, ui::controls::Button};

use super::{media_player::Surface, Workspace};

#[derive(Clone, Copy)]
struct Command {
    name: &'static str,
    description: &'static str,
    suffix: &'static str,
}

const COMMANDS: [Command; 3] = [
    Command {
        name: "shrug",
        description: "commands.shrug",
        suffix: "¯\\_(ツ)_/¯",
    },
    Command {
        name: "tableflip",
        description: "commands.tableflip",
        suffix: "(╯°□°)╯︵ ┻━┻",
    },
    Command {
        name: "unflip",
        description: "commands.unflip",
        suffix: "┬─┬ ノ( ゜-゜ノ)",
    },
];

fn command_parts(text: &str) -> Option<(&str, &str)> {
    let slash = text.strip_prefix('/')?;
    let token_end = slash.find(char::is_whitespace).unwrap_or(slash.len());
    let (token, arguments) = slash.split_at(token_end);
    (!token.contains('/')).then_some((token, arguments.trim()))
}

fn matching_commands(text: &str) -> impl Iterator<Item = Command> + '_ {
    let parts = command_parts(text);
    COMMANDS.into_iter().filter(move |command| {
        parts.is_some_and(|(token, arguments)| {
            command.name.starts_with(token) && (arguments.is_empty() || token == command.name)
        })
    })
}

pub(super) fn has_suggestions(text: &str) -> bool {
    matching_commands(text).next().is_some()
}

pub(super) fn expand(text: &str) -> Option<String> {
    let (name, arguments) = command_parts(text)?;
    let command = COMMANDS.iter().find(|command| command.name == name)?;
    Some(format_command(*command, arguments))
}

fn format_command(command: Command, arguments: &str) -> String {
    if arguments.is_empty() {
        command.suffix.to_owned()
    } else if arguments.starts_with('/') {
        // Keep the prepared draft from being interpreted as another command.
        format!("{} {arguments}", command.suffix)
    } else {
        format!("{arguments} {}", command.suffix)
    }
}

impl Workspace {
    pub(super) fn command_suggestions(
        &self,
        surface: Surface,
        channel: &str,
        content: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let channel = channel.to_owned();
        div()
            .flex()
            .flex_col()
            .min_w(px(0.))
            .overflow_hidden()
            .p(px(4.).max(px(crate::ui::corner_inset(f32::from(theme.radius)))))
            .gap_1()
            .rounded(theme.radius)
            .bg(colors.popover)
            .border_1()
            .border_color(colors.border)
            .child(
                div()
                    .px_2()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(tr("commands.title")),
            )
            .children(matching_commands(content).map(|command| {
                let channel = channel.clone();
                Button::new(command.name)
                    .row()
                    .ghost()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_start()
                            .w_full()
                            .gap_2()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(format!("/{}", command.name)),
                            )
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .text_sm()
                                    .text_color(colors.muted_foreground)
                                    .truncate()
                                    .child(tr(command.description)),
                            ),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if view.channel_id_on_surface(surface) != Some(channel.as_str())
                            || view.editing_on(surface).is_some()
                        {
                            return;
                        }
                        view.apply_chat_command(surface, Some(command.name), window, cx);
                    }))
            }))
    }

    pub(super) fn prepare_chat_command(
        &mut self,
        surface: Surface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.apply_chat_command(surface, None, window, cx)
    }

    fn apply_chat_command(
        &mut self,
        surface: Surface,
        name: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.editing_on(surface).is_some() {
            return false;
        }
        let input = self.draft_input(surface).clone();
        let value = input.read(cx).value();
        let output = if let Some(name) = name {
            matching_commands(&value)
                .find(|command| command.name == name)
                .zip(command_parts(&value))
                .map(|(command, (_, args))| format_command(command, args))
        } else {
            expand(&value)
        };
        let Some(output) = output else {
            return false;
        };
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.replace_text_in_range(Some(0..value.encode_utf16().count()), &output, window, cx);
        });
        true
    }

    pub(super) fn complete_chat_command(
        &mut self,
        surface: Surface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = self.draft_input(surface).read(cx).value();
        let first = matching_commands(&value).next();
        if let Some(command) = first {
            self.apply_chat_command(surface, Some(command.name), window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_prefixes_and_expands_only_exact_commands() {
        assert_eq!(matching_commands("/tab").next().unwrap().name, "tableflip");
        assert!(has_suggestions("/"));
        assert!(expand(&expand("/shrug /unflip").unwrap()).is_none());
        assert!(!has_suggestions("/tmp/file"));
        assert_eq!(expand("/shrug Привет").unwrap(), "Привет ¯\\_(ツ)_/¯");
        for input in ["/sh", "/shrugging", "//shrug", "текст /shrug", "/"] {
            assert!(expand(input).is_none());
        }
    }
}
