pub(crate) use postline_core::locale::{current_language, number, plural, tr, Language};
pub(crate) use postline_core::tf;
#[derive(Clone, Copy)]
pub(crate) enum DateStyle {
    Date,
    ShortDate,
    DateTime,
    ShortDateTime,
    MessageDateTime,
    Time,
}
pub(crate) fn date<T: chrono::TimeZone>(time: &chrono::DateTime<T>, style: DateStyle) -> String
where
    T::Offset: std::fmt::Display,
{
    let formats = postline_core::locale::formats();
    let format = match style {
        DateStyle::Date => formats.date,
        DateStyle::ShortDate => formats.short_date,
        DateStyle::DateTime => formats.date_time,
        DateStyle::ShortDateTime => formats.short_date_time,
        DateStyle::MessageDateTime => formats.message_date_time,
        DateStyle::Time => formats.time,
    };
    time.format(format).to_string()
}

pub(crate) fn activate_language(language: Language) {
    language.activate();
    gpui_component::set_locale(current_language().key());
}
