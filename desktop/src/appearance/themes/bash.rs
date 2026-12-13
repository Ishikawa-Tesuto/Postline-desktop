//! Terminal presentation only. The prompt never becomes part of the draft.
use super::ConversationDesign;
use gpui::{div, prelude::*, px, App, Div, Hsla};

pub(crate) const FONT: &str = if cfg!(target_os = "windows") {
    "Consolas"
} else if cfg!(target_os = "macos") {
    "Menlo"
} else {
    "DejaVu Sans Mono"
};

pub(crate) fn prompt_color(dark: bool) -> Hsla {
    gpui::rgb(if dark { 0x4eaa25 } else { 0x357b19 }).into()
}

pub(crate) fn active(cx: &App) -> bool {
    ConversationDesign::current(cx) == ConversationDesign::Bash
}

pub(crate) fn status(value: &str) -> &'static str {
    match value {
        "online" => "[+]",
        "idle" => "[~]",
        "dnd" => "[!]",
        _ => "[-]",
    }
}

pub(crate) fn prompt(user: &str, path: &str, primary: Hsla, link: Hsla, scale: f32) -> Div {
    div()
        .flex()
        .items_center()
        .min_w(px(0.))
        .w_full()
        .text_size(px(13. * scale))
        .line_height(px(18. * scale))
        .font_family(FONT)
        .child(
            div()
                .min_w(px(0.))
                .max_w(gpui::relative(0.55))
                .truncate()
                .text_color(primary)
                .child(format!("{user}@postline")),
        )
        .child(div().flex_shrink_0().child(":"))
        .child(
            div()
                .min_w(px(0.))
                .truncate()
                .text_color(link)
                .child(format!("~/{path}")),
        )
}

pub(crate) fn glyph(icon: &str) -> Option<&'static str> {
    use crate::server_icons::*;
    Some(match icon {
        MAIL => "~/",
        SETTINGS => "cfg",
        BOOKMARK => "[*]",
        ADD => "+",
        BACK => "<-",
        FORWARD => "->",
        SEARCH => "/",
        INBOX => "@",
        PEOPLE => "oo",
        MORE => "...",
        EDIT => "i",
        CLOSE => "x",
        MIC => "mic",
        MIC_OFF => "!m",
        HEADPHONES => "( )",
        HEADPHONES_OFF => "(x)",
        CHAT => "#",
        CAMERA => "v",
        MONITOR => "[]",
        CALL_END => "end",
        CHECK => "OK",
        REPLY => "<",
        COPY => "cp",
        PIN => "^",
        TRASH => "rm",
        EYE => "?",
        STICKER => "[S]",
        EMOJI => ":)",
        LINK => "ln",
        DOWNLOAD => "v",
        _ => return None,
    })
}

pub(crate) fn presence(value: &str, cx: &App) -> Div {
    let style = crate::appearance::presence_style(px(10.), cx);
    let color = match value {
        "online" => style.online,
        "idle" => style.idle,
        "dnd" => style.dnd,
        _ => style.offline,
    };
    div()
        .flex_shrink_0()
        .font_family(FONT)
        .text_size(px(12.))
        .text_color(color)
        .child(status(value))
}

pub(crate) fn banner(color: Hsla, scale: f32) -> Div {
    const LOGO: [&str; 4] = [
        r" ___   _   ___ _  _ ",
        r"| _ ) /_\ / __| || |",
        r"| _ \/ _ \\__ \ __ |",
        r"|___/_/ \_\___/_||_|",
    ];
    div()
        .flex()
        .items_center()
        .gap(px(8. * scale))
        .font_family(FONT)
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(38. * scale))
                .border_1()
                .border_color(gpui::rgb(0x3e4348))
                .bg(gpui::rgb(0))
                .text_size(px(20. * scale))
                .text_color(prompt_color(true))
                .child("$_"),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .text_color(color)
                .text_size(px(12. * scale))
                .line_height(px(12. * scale))
                .children(LOGO.map(|line| div().whitespace_nowrap().child(line))),
        )
}
