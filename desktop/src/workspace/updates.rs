use gpui::{div, prelude::*, Context};
use gpui_component::{Disableable, Theme};
use postline_core::{UpdateCheckError, UpdateStatus};

use super::{controls, modals::settings_card, Workspace};
use crate::locale::tr;

#[derive(Default)]
pub(super) enum UpdateCheck {
    #[default]
    Idle,
    Checking,
    Finished(Result<UpdateStatus, UpdateCheckError>),
}

impl Workspace {
    fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if matches!(self.update_check, UpdateCheck::Checking) {
            return;
        }
        self.update_check = UpdateCheck::Checking;
        let api = self.api.clone();
        let request = self
            .runtime
            .spawn(async move { api.check_for_updates(crate::VERSION).await });
        cx.spawn(async move |view, cx| {
            let result = request.await.unwrap_or(Err(UpdateCheckError::Unavailable));
            let _ = view.update(cx, |view, cx| {
                view.update_check = UpdateCheck::Finished(result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn about_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let checking = matches!(self.update_check, UpdateCheck::Checking);
        let mut card = settings_card(tr("settings.version"), None, cx)
            .child(div().text_sm().child(crate::VERSION))
            .child(
                controls::labelled_action(
                    "check-for-updates",
                    if checking {
                        tr("updates.checking")
                    } else {
                        tr("updates.check")
                    },
                )
                .disabled(checking)
                .on_click(cx.listener(|view, _, _, cx| view.check_for_updates(cx))),
            );
        let UpdateCheck::Finished(result) = &self.update_check else {
            return card;
        };
        match result {
            Ok(UpdateStatus::Available {
                version,
                release_url,
            }) => {
                let release_url = release_url.clone();
                card = card
                    .child(div().text_sm().child(crate::locale::tf!("updates.available", version = version)))
                    .child(
                        controls::labelled_action("open-update-release", tr("updates.open_release"))
                            .on_click(move |_, _, cx| cx.open_url(&release_url)),
                    );
            }
            Ok(UpdateStatus::UpToDate) => {
                card = card.child(
                    div().text_sm().text_color(colors.muted_foreground).child(tr("updates.up_to_date")),
                );
            }
            Ok(UpdateStatus::NoCompatibleRelease) => {
                card = card.child(
                    div().text_sm().text_color(colors.muted_foreground)
                        .child(tr("updates.no_compatible_release")),
                );
            }
            Err(error) => {
                let label = match error {
                    UpdateCheckError::Network => tr("updates.network_error"),
                    UpdateCheckError::RateLimited => tr("updates.rate_limited"),
                    UpdateCheckError::Unavailable => tr("updates.unavailable"),
                };
                card = card.child(div().text_sm().text_color(colors.danger).child(label));
            }
        }
        card
    }
}
