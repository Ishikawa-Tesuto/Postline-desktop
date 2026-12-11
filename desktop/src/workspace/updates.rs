use gpui::{div, prelude::*, Context};
use gpui_component::{Disableable, Theme};
use postline_core::{UpdateCheckError, UpdateStatus};

use super::{controls, modals::settings_card, Workspace};
use crate::locale::tr;

#[cfg(target_os = "windows")]
mod windows {
    use std::{path::{Path, PathBuf}, process::Command};
    use std::os::windows::process::CommandExt;
    use anyhow::{ensure, Context, Result};
    use tempfile::TempDir;

    const HELPER: &str = include_str!("../../../tools/windows/Apply-PostlineUpdate.ps1");
    const MARKER: &str = "postline-portable-v1";
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    pub(in crate::workspace) struct Prepared {
        pub version: String,
        stage: TempDir,
        exe: PathBuf,
    }

    fn executable() -> Result<PathBuf> {
        let exe = std::env::current_exe()?.canonicalize()?;
        let folder = exe.parent().context("missing executable directory")?;
        ensure!(exe.file_name().and_then(|n| n.to_str()) == Some("Postline.exe"), "not a portable Postline executable");
        ensure!(folder.join(MARKER).is_file(), "not an updater-enabled portable installation");
        // canonicalize on Windows may add a verbatim prefix which PowerShell 5.1
        // cannot handle consistently. Use the original OS path for its arguments.
        Ok(std::env::current_exe()?)
    }

    pub(super) fn available() -> bool { executable().is_ok() }

    fn command(stage: &Path, exe: &Path, version: &str, mode: &str) -> Result<Command> {
        let system_root = std::env::var_os("SystemRoot").context("missing SystemRoot")?;
        let powershell = PathBuf::from(system_root).join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let mut command = Command::new(powershell);
        command.env_remove("PSModulePath");
        command.creation_flags(CREATE_NO_WINDOW);
        command.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(stage.join("Apply-PostlineUpdate.ps1"))
            .arg("-Mode").arg(mode)
            .arg("-Stage").arg(stage)
            .arg("-Executable").arg(exe)
            .arg("-Version").arg(version);
        Ok(command)
    }

    pub(super) async fn prepare(api: postline_core::Api, version: String) -> Result<Prepared> {
        let exe = executable()?;
        let stage = tempfile::Builder::new().prefix(".postline-update-").tempdir_in(exe.parent().context("missing executable directory")?)?;
        std::fs::write(stage.path().join("Apply-PostlineUpdate.ps1"), HELPER)?;
        api.download_windows_update(&version, stage.path()).await?;
        tokio::task::spawn_blocking(move || {
            let status = command(stage.path(), &exe, &version, "Prepare")?.status()?;
            ensure!(status.success(), "update package verification failed");
            Ok(Prepared { version, stage, exe })
        }).await?
    }

    impl Prepared {
        pub(super) fn start_install(&self) -> Result<()> {
            let mut command = command(self.stage.path(), &self.exe, &self.version, "Install")?;
            command.arg("-ParentPid").arg(std::process::id().to_string());
            // The updater reports install errors in a native dialog after Postline exits.
            command.spawn()?;
            Ok(())
        }
        pub(super) fn hand_off(self) { let _ = self.stage.keep(); }
    }
}

#[derive(Default)]
pub(super) enum UpdateCheck {
    #[default]
    Idle,
    Checking,
    Finished(Result<UpdateStatus, UpdateCheckError>),
    #[cfg(target_os = "windows")]
    Downloading,
    #[cfg(target_os = "windows")]
    Ready(windows::Prepared),
    #[cfg(target_os = "windows")]
    InstallFailed(windows::Prepared),
    #[cfg(target_os = "windows")]
    DownloadFailed,
}

impl UpdateCheck {
    fn busy(&self) -> bool {
        match self {
            Self::Checking => true,
            #[cfg(target_os = "windows")]
            Self::Downloading | Self::Ready(_) | Self::InstallFailed(_) => true,
            _ => false,
        }
    }
}

impl Workspace {
    fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if self.update_check.busy() { return; }
        self.update_check = UpdateCheck::Checking;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move { api.check_for_updates(crate::VERSION).await });
        cx.spawn(async move |view, cx| {
            let result = request.await.unwrap_or(Err(UpdateCheckError::Unavailable));
            let _ = view.update(cx, |view, cx| {
                view.update_check = UpdateCheck::Finished(result);
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    #[cfg(target_os = "windows")]
    fn download_update(&mut self, cx: &mut Context<Self>) {
        let UpdateCheck::Finished(Ok(UpdateStatus::Available { version, checksum_available: true, .. })) = &self.update_check else { return; };
        if !windows::available() { return; }
        let version = version.clone();
        let api = self.api.clone();
        self.update_check = UpdateCheck::Downloading;
        let request = self.runtime.spawn(windows::prepare(api, version));
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |view, cx| {
                view.update_check = match result {
                    Ok(Ok(prepared)) => UpdateCheck::Ready(prepared),
                    _ => UpdateCheck::DownloadFailed,
                };
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    #[cfg(target_os = "windows")]
    fn update_restart_blocked(&self) -> bool {
        self.outbox.values().flatten().any(|message| message.sending)
            || self.voice.phase != super::voice::Phase::Disconnected
    }

    #[cfg(target_os = "windows")]
    fn install_update(&mut self, cx: &mut Context<Self>) {
        if self.update_restart_blocked() { return; }
        let state = std::mem::take(&mut self.update_check);
        let prepared = match state {
            UpdateCheck::Ready(prepared) | UpdateCheck::InstallFailed(prepared) => prepared,
            other => { self.update_check = other; return; }
        };
        self.capture_composer_draft(cx);
        self.persist_navigation();
        // Never exit if persisting the current account's drafts fails.
        let persisted = self.session.as_ref().map(|session| {
            self.draft_writer.snapshot(&session.user.id, self.drafts.clone(), self.embed_drafts.clone(), self.outbox.clone())
                .and_then(|snapshot| self.draft_writer.commit(snapshot))
        });
        if persisted.is_some_and(|result| result.is_err()) || prepared.start_install().is_err() {
            self.update_check = UpdateCheck::InstallFailed(prepared);
            cx.notify();
            return;
        }
        prepared.hand_off();
        cx.quit();
    }

    pub(super) fn about_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let checking = matches!(self.update_check, UpdateCheck::Checking);
        #[cfg(target_os = "windows")]
        let update_hint = if windows::available() {
            tr("updates.portable_hint")
        } else {
            tr("updates.installer_hint")
        };
        #[cfg(not(target_os = "windows"))]
        let update_hint = tr("updates.package_hint");
        let mut card = settings_card(tr("settings.version"), Some(update_hint), cx)
            .child(div().text_sm().child(crate::VERSION))
            .child(controls::labelled_action("check-for-updates", if checking { tr("updates.checking") } else { tr("updates.check") })
                .disabled(self.update_check.busy())
                .on_click(cx.listener(|view, _, _, cx| view.check_for_updates(cx))));
        match &self.update_check {
            UpdateCheck::Finished(Ok(UpdateStatus::Available { version, release_url, checksum_available })) => {
                let release_url = release_url.clone();
                card = card.child(div().text_sm().child(crate::locale::tf!("updates.available", version = version)))
                    .child(controls::labelled_action("open-update-release", tr("updates.open_release"))
                        .on_click(move |_, _, cx| cx.open_url(&release_url)));
                #[cfg(target_os = "windows")]
                {
                    if *checksum_available && windows::available() {
                        card = card.child(controls::labelled_action("download-update", tr("updates.download"))
                            .on_click(cx.listener(|view, _, _, cx| view.download_update(cx))));
                    } else {
                        card = card.child(div().text_sm().text_color(colors.muted_foreground).child(tr("updates.manual_required")));
                    }
                }
                #[cfg(not(target_os = "windows"))]
                let _ = checksum_available;
            }
            UpdateCheck::Finished(Ok(UpdateStatus::UpToDate)) => {
                card = card.child(div().text_sm().text_color(colors.muted_foreground).child(tr("updates.up_to_date")));
            }
            UpdateCheck::Finished(Ok(UpdateStatus::NoCompatibleRelease)) => {
                card = card.child(div().text_sm().text_color(colors.muted_foreground).child(tr("updates.no_compatible_release")));
            }
            UpdateCheck::Finished(Err(error)) => {
                let label = match error {
                    UpdateCheckError::Network => tr("updates.network_error"),
                    UpdateCheckError::RateLimited => tr("updates.rate_limited"),
                    UpdateCheckError::Unavailable => tr("updates.unavailable"),
                };
                card = card.child(div().text_sm().text_color(colors.danger).child(label));
            }
            #[cfg(target_os = "windows")]
            UpdateCheck::Downloading => {
                card = card.child(div().text_sm().child(tr("updates.downloading")));
            }
            #[cfg(target_os = "windows")]
            UpdateCheck::Ready(prepared) | UpdateCheck::InstallFailed(prepared) => {
                let blocked = self.update_restart_blocked();
                card = card.child(div().text_sm().child(crate::locale::tf!("updates.ready", version = prepared.version.as_str())))
                    .child(controls::labelled_action("install-update", tr("updates.install"))
                        .disabled(blocked)
                        .on_click(cx.listener(|view, _, _, cx| view.install_update(cx))))
                    .child(controls::labelled_action("discard-update", tr("updates.discard"))
                        .on_click(cx.listener(|view, _, _, cx| { view.update_check = UpdateCheck::Idle; cx.notify(); })));
                if blocked { card = card.child(div().text_sm().text_color(colors.muted_foreground).child(tr("updates.restart_blocked"))); }
                if matches!(self.update_check, UpdateCheck::InstallFailed(_)) {
                    card = card.child(div().text_sm().text_color(colors.danger).child(tr("updates.install_failed")));
                }
            }
            #[cfg(target_os = "windows")]
            UpdateCheck::DownloadFailed => {
                card = card.child(div().text_sm().text_color(colors.danger).child(tr("updates.download_failed")));
            }
            _ => {}
        }
        card
    }
}
