//! Small, layered glass symbols for the fixed workspace actions.
use crate::server_icons::{action_icon, ADD, BOOKMARK, MAIL, SETTINGS};
use gpui::{img, prelude::*, AnyElement, Image, ImageFormat, Pixels};
use std::sync::{Arc, OnceLock};

fn symbol(path: &str) -> Option<Arc<Image>> {
    static GEAR: OnceLock<Arc<Image>> = OnceLock::new();
    static LETTER: OnceLock<Arc<Image>> = OnceLock::new();
    static RIBBON: OnceLock<Arc<Image>> = OnceLock::new();
    static PLUS: OnceLock<Arc<Image>> = OnceLock::new();
    let (cache,shape,detail) = match path {
        SETTINGS => (&GEAR, "M28 4 H36 L38 11 L43 13 L50 10 L55 15 L52 22 L54 27 L61 29 V36 L54 38 L52 43 L55 50 L50 55 L43 52 L38 54 L36 60 H28 L26 54 L21 52 L14 55 L9 50 L12 43 L10 38 L3 36 V29 L10 27 L12 22 L9 15 L14 10 L21 13 L26 11 Z M42 32 A10 10 0 1 1 22 32 A10 10 0 1 1 42 32 Z", ""),
        MAIL => (&LETTER,"M9 10 H55 Q61 10 61 16 V47 Q61 53 55 53 H9 Q3 53 3 47 V16 Q3 10 9 10Z", "M6 15 L32 35 L58 15 M6 48 L23 30 M58 48 L41 30"),
        BOOKMARK => (&RIBBON,"M14 9 Q14 4 19 4 H45 Q50 4 50 9 V58 L32 46 L14 58Z","M21 13 H43"),
        ADD => (&PLUS,"M24 5 H40 V23 H58 V39 H40 V57 H24 V39 H6 V23 H24 Z",""),
        _ => return None,
    };
    Some(cache.get_or_init(|| {
        let svg = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 64 66">
        <defs>
        <linearGradient id="glass" x2="0.35" y2="1">
        <stop stop-color="#f8ffc2"/><stop offset=".24" stop-color="#a8f951"/>
        <stop offset=".55" stop-color="#04d8b8"/><stop offset="1" stop-color="#0087df"/>
        </linearGradient>
        <clipPath id="mask"><path d="{shape}" clip-rule="evenodd"/></clipPath></defs>
        <path d="{shape}" transform="translate(0 3)" fill-rule="evenodd" fill="#00569c" stroke="#034776" stroke-width="2"/>
        <path d="{shape}" fill-rule="evenodd" fill="url(#glass)" stroke="#006a8a" stroke-width="3"/>
        <path d="{shape}" fill="none" stroke="#ecffff" stroke-width="1.5"/>
        <ellipse cx="22" cy="12" rx="33" ry="15" clip-path="url(#mask)" fill="white" opacity=".39"/>
        <path d="{detail}" fill="none" stroke="#005e8a" stroke-width="4" stroke-linejoin="round"/>
        <path d="{detail}" fill="none" stroke="white" stroke-width="2" stroke-linejoin="round"/>
        </svg>"##);
        Arc::new(Image::from_bytes(ImageFormat::Svg,svg.into_bytes()))
    }).clone())
}

pub(crate) fn icon(glass: bool, path: &'static str, size: Pixels) -> AnyElement {
    if glass {
        if let Some(image) = symbol(path) {
            return img(image)
                .size(size * 1.22)
                .flex_shrink_0()
                .into_any_element();
        }
    }
    action_icon(path).size(size).into_any_element()
}
