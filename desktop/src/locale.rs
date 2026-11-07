pub(crate) use postline_core::locale::{english, tr};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Language {
    #[default]
    Russian,
    English,
}

impl Language {
    pub(crate) const ALL: [Self; 2] = [Self::Russian, Self::English];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Russian => "ru",
            Self::English => "en",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Russian => "Русский",
            Self::English => "English",
        }
    }

    pub(crate) fn activate(self) {
        postline_core::locale::set_english(self == Self::English);
    }
}

macro_rules! localized_format {
    ($ru:literal, $en:literal $(, $args:expr)* $(,)?) => {
        if $crate::locale::english() {
            format!($en $(, $args)*)
        } else {
            format!($ru $(, $args)*)
        }
    };
}

pub(crate) use localized_format;
