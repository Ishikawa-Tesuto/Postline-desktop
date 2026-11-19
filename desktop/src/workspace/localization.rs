//! Refresh translated UI state without replacing user-entered data or reconnecting.
use super::Workspace;
use crate::{
    appearance::AppearancePreferences,
    locale::{self, tr, Language},
};
use gpui::{Context, Window};
impl Workspace {
    pub(super) fn change_language(
        &mut self,
        language: Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        locale::activate_language(language);
        AppearancePreferences::set_options(cx, |options| options.language = language);
        for (input, key) in [
            (&self.email, "common.email"),
            (&self.username, "app.username"),
            (&self.password, "common.password"),
            (&self.confirm_password, "common.confirm_password"),
            (&self.draft, "common.write_a_message"),
            (&self.search.query, "search.search_messages"),
            (&self.search.author, "search.author_username"),
            (&self.search.channel_name, "search.channel_name"),
        ] {
            input.update(cx, |input, cx| input.set_placeholder(tr(key), window, cx));
        }
        self.home.update_language(window, cx);
        self.dismiss_context_menu_now(window, cx);
        self.dismiss_account_popup_now(window, cx);
        self.dismiss_folder_popup_now(window, cx);
        self.notice = None;
        self.security.error = None;
        self.clear_social_feedback();
        // Re-measure translated rows in one operation, retaining the reader's anchor.
        let anchor = self.history.list.logical_scroll_top();
        let count = self.history.list.item_count();
        self.history.list.splice(0..count, count);
        self.history.list.scroll_to(anchor);
        cx.notify();
    }
}
