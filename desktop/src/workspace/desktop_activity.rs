use std::{
    collections::BTreeSet,
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{Context, Entity, Window, div, prelude::*};
use gpui_component::{
    Disableable,
    input::{Input, InputState},
};
use postline_core::{Api, Session};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, watch};

use super::{Workspace, controls, modals::settings_card};
use crate::locale::tr;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Program {
    process: String,
    name: String,
    game: bool,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Preferences {
    enabled: bool,
    history_accounts: BTreeSet<String>,
    programs: Vec<Program>,
}

#[derive(Clone, Default)]
struct State {
    preferences: Preferences,
    session: Option<(Api, Session)>,
}

struct ClearHistory {
    api: Api,
    session: Session,
    done: oneshot::Sender<anyhow::Result<()>>,
}

pub(super) struct DesktopActivity {
    preferences: Preferences,
    process: Entity<InputState>,
    name: Entity<InputState>,
    game: bool,
    sender: Option<watch::Sender<State>>,
    clear_history: Option<mpsc::UnboundedSender<ClearHistory>>,
    clearing_history: bool,
    history_cleared: bool,
    history_error: Option<String>,
    published: Option<String>,
    detected: BTreeSet<String>,
    scanning: bool,
    error: Option<String>,
}

fn path() -> Option<PathBuf> {
    Some(
        dirs::config_dir()?
            .join("postline")
            .join("desktop-activity.json"),
    )
}

impl DesktopActivity {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let preferences = path()
            .and_then(|path| std::fs::read(path).ok())
            .filter(|data| data.len() < 64 * 1024)
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        let process = cx.new(|cx| InputState::new(window, cx).placeholder(tr("activity.process")));
        cx.subscribe(
            &process,
            |_, _, _: &gpui_component::input::InputEvent, cx| cx.notify(),
        )
        .detach();
        Self {
            preferences,
            process,
            name: cx.new(|cx| InputState::new(window, cx).placeholder(tr("activity.name"))),
            game: true,
            sender: None,
            clear_history: None,
            clearing_history: false,
            history_cleared: false,
            history_error: None,
            published: None,
            detected: BTreeSet::new(),
            scanning: false,
            error: None,
        }
    }

    fn save(&self) -> anyhow::Result<()> {
        let path = path().ok_or_else(|| anyhow::anyhow!("No configuration directory"))?;
        let directory = path.parent().expect("activity file has a parent");
        std::fs::create_dir_all(directory)?;
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer(file.as_file_mut(), &self.preferences)?;
        file.persist(path)?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn running_programs() -> anyhow::Result<BTreeSet<String>> {
    Ok(std::fs::read_dir("/proc")?
        .flatten()
        .filter_map(|entry| {
            if !entry
                .file_name()
                .to_str()?
                .bytes()
                .all(|byte| byte.is_ascii_digit())
            {
                return None;
            }
            Some(
                std::fs::read_link(entry.path().join("exe"))
                    .ok()?
                    .file_name()?
                    .to_str()?
                    .to_owned(),
            )
        })
        .collect())
}

#[cfg(target_os = "windows")]
fn running_programs() -> anyhow::Result<BTreeSet<String>> {
    use std::os::windows::process::CommandExt;
    let output = std::process::Command::new("tasklist.exe")
        .args(["/FO", "CSV", "/NH"])
        .creation_flags(0x08000000)
        .output()?;
    anyhow::ensure!(output.status.success(), "tasklist failed");
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix('"')?.split('"').next())
        .map(str::to_ascii_lowercase)
        .collect())
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn running_programs() -> anyhow::Result<BTreeSet<String>> {
    anyhow::bail!("Application detection is unavailable on this platform")
}

fn process_key(process: &str) -> String {
    if cfg!(target_os = "windows") {
        process.to_ascii_lowercase()
    } else {
        process.to_owned()
    }
}

async fn monitor(
    mut state: watch::Receiver<State>,
    status: mpsc::UnboundedSender<Result<Option<String>, String>>,
    mut history: mpsc::UnboundedReceiver<ClearHistory>,
) {
    let mut previous: Option<(Api, Session, Program, Instant, bool)> = None;
    loop {
        let current = state.borrow_and_update().clone();
        let record_history = current.session.as_ref().is_some_and(|(api, session)| {
            current.preferences.history_accounts.contains(&crate::accounts::credential_key(api, &session.user.id))
        });
        let wanted = match current
            .session
            .filter(|_| current.preferences.enabled && !current.preferences.programs.is_empty())
        {
            Some((api, session)) => match tokio::task::spawn_blocking(running_programs).await {
                Ok(Ok(running)) => current
                    .preferences
                    .programs
                    .into_iter()
                    .find(|program| running.contains(&process_key(&program.process)))
                    .map(|program| (api, session, program)),
                error => {
                    let _ = status.send(Err(format!("{error:?}")));
                    None
                }
            },
            None => None,
        };

        // Prefer a new configuration before making network writes based on the process scan.
        if state.has_changed().unwrap_or_default() {
            continue;
        }
        let same_session = |session: &Session| {
            wanted
                .as_ref()
                .is_some_and(|(_, next, _)| next.details.id == session.details.id)
        };
        if previous
            .as_ref()
            .is_some_and(|(_, session, _, _, _)| !same_session(session))
        {
            if let Some((api, session, _, _, _)) = previous.take() {
                let _ = api.publish_desktop_activity(&session, None).await;
            }
            let _ = status.send(Ok(None));
        }
        if let Some((api, session, program)) = wanted {
            if previous.as_ref().is_none_or(|(_, _, last, time, recorded)| {
                *last != program || *recorded != record_history || time.elapsed() >= Duration::from_secs(40)
            }) {
                match api
                    .publish_desktop_activity_with_history(&session, Some((&program.name, program.game)), record_history)
                    .await
                {
                    Ok(()) => {
                        let _ = status.send(Ok(Some(program.name.clone())));
                        previous = Some((api, session, program, Instant::now(), record_history));
                    }
                    Err(error) => {
                        let _ = status.send(Err(error.to_string()));
                    }
                }
            }
        }
        tokio::select! {
            biased;
            Some(clear) = history.recv() => {
                let _ = clear.done.send(clear.api.clear_desktop_activity_history(&clear.session).await);
            }
            result = state.changed() => if result.is_err() { break; },
            _ = tokio::time::sleep(Duration::from_secs(4)) => {}
        }
    }
}

impl Workspace {
    pub(super) fn start_desktop_activity(&mut self, cx: &mut Context<Self>) {
        let (sender, receiver) = watch::channel(State::default());
        let (status, mut updates) = mpsc::unbounded_channel();
        let (clear_history, history) = mpsc::unbounded_channel();
        self.desktop_activity.clear_history = Some(clear_history);
        self.desktop_activity.sender = Some(sender);
        self.sync_desktop_activity();
        self.runtime.spawn(monitor(receiver, status, history));
        cx.spawn(async move |entity, cx| {
            while let Some(status) = updates.recv().await {
                if entity
                    .update(cx, |view, cx| {
                        let state = &mut view.desktop_activity;
                        match status {
                            Ok(name) => {
                                state.published = name;
                                state.error = None;
                            }
                            Err(error) => {
                                state.error = Some(error);
                                state.published = None;
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn sync_desktop_activity(&self) {
        if let Some(sender) = &self.desktop_activity.sender {
            sender.send_replace(State {
                preferences: self.desktop_activity.preferences.clone(),
                session: self
                    .session
                    .clone()
                    .map(|session| (self.api.clone(), session)),
            });
        }
    }

    fn commit_desktop_activity(&mut self, cx: &mut Context<Self>) {
        self.desktop_activity.error = self
            .desktop_activity
            .save()
            .err()
            .map(|err| err.to_string());
        self.sync_desktop_activity();
        cx.notify();
    }

    fn clear_recent_games(&mut self, cx: &mut Context<Self>) {
        if self.desktop_activity.clearing_history { return; }
        let Some(session) = self.session.clone() else { return; };
        let Some(sender) = self.desktop_activity.clear_history.clone() else { return; };
        let (done, reply) = oneshot::channel();
        self.desktop_activity.preferences.history_accounts.remove(&crate::accounts::credential_key(&self.api, &session.user.id));
        self.desktop_activity.history_cleared = false;
        self.desktop_activity.history_error = None;
        self.commit_desktop_activity(cx);
        if sender.send(ClearHistory { api: self.api.clone(), session, done }).is_err() { return; }
        let account = self.account_revision;
        self.desktop_activity.clearing_history = true;
        cx.spawn(async move |view, cx| {
            let result = reply.await;
            let _ = view.update(cx, |view, cx| {
                view.desktop_activity.clearing_history = false;
                if view.account_revision == account {
                    match result {
                        Ok(Ok(())) => view.desktop_activity.history_cleared = true,
                        Ok(Err(error)) => view.desktop_activity.history_error = Some(error.to_string()),
                        Err(error) => view.desktop_activity.history_error = Some(error.to_string()),
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn scan_desktop_programs(&mut self, cx: &mut Context<Self>) {
        if self.desktop_activity.scanning {
            return;
        }
        self.desktop_activity.scanning = true;
        let task = self.runtime.spawn_blocking(running_programs);
        cx.spawn(async move |entity, cx| {
            let result = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = entity.update(cx, |view, cx| {
                let activity = &mut view.desktop_activity;
                activity.scanning = false;
                match result {
                    Ok(programs) => activity.detected = programs,
                    Err(error) => activity.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn desktop_activity_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let state = &self.desktop_activity;
        let record_history = self.session.as_ref().is_some_and(|session| {
            state.preferences.history_accounts.contains(&crate::accounts::credential_key(&self.api, &session.user.id))
        });
        let search = process_key(state.process.read(cx).value().trim());
        let candidates = state
            .detected
            .iter()
            .filter(|process| {
                process_key(process).contains(&search)
                    && !state
                        .preferences
                        .programs
                        .iter()
                        .any(|entry| process_key(&entry.process) == process_key(process))
            })
            .take(12);
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                settings_card(tr("activity.title"), Some(tr("activity.hint")), cx)
                    .child(
                        controls::switch_row(
                            "activity-share",
                            tr("activity.share"),
                            state.preferences.enabled,
                            cx,
                        )
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.desktop_activity.preferences.enabled =
                                !view.desktop_activity.preferences.enabled;
                            view.commit_desktop_activity(cx);
                        })),
                    )
                    .when(state.preferences.enabled, |card| {
                        card.child(div().text_sm().child(match &state.published {
                            Some(name) => crate::locale::tf!("activity.visible_now", name = name.as_str()),
                            None => tr("activity.nothing_visible").to_owned(),
                        }))
                    })
                    .children(
                        state
                            .error
                            .as_ref()
                            .map(|error| div().text_sm().child(error.clone())),
                    ),
            )
            .child(settings_card(tr("activity.recent_games"), Some(tr("activity.history_hint")), cx)
                .child(controls::switch_row(
                    "activity-record-history", tr("activity.record_history"), record_history, cx,
                ).disabled(state.clearing_history || self.session.is_none()).on_click(cx.listener(|view, _, _, cx| {
                    let Some(session) = &view.session else { return; };
                    let account = crate::accounts::credential_key(&view.api, &session.user.id);
                    let history = &mut view.desktop_activity.preferences.history_accounts;
                    if !history.remove(&account) {
                        history.insert(account);
                    }
                    view.desktop_activity.history_cleared = false;
                    view.desktop_activity.history_error = None;
                    view.commit_desktop_activity(cx);
                })))
                .child(controls::labelled_action("activity-clear-history", tr("activity.clear_history"))
                    .disabled(state.clearing_history || self.session.is_none())
                    .on_click(cx.listener(|view, _, _, cx| view.clear_recent_games(cx))))
                .when(state.history_cleared, |card| card.child(div().text_sm().child(tr("activity.history_cleared"))))
                .children(state.history_error.as_ref().map(|error| {
                    div().text_sm().text_color(gpui_component::Theme::global(cx).colors.danger).child(error.clone())
                })))
            .child(
                settings_card(tr("activity.programs"), None, cx)
                    .child(
                        controls::labelled_action("activity-scan", tr("activity.scan"))
                            .disabled(state.scanning)
                            .on_click(cx.listener(|view, _, _, cx| view.scan_desktop_programs(cx))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .children(candidates.map(|process| {
                                let process = process.clone();
                                controls::labelled_action(
                                    gpui::SharedString::from(format!("activity-found-{process}")),
                                    process.clone(),
                                )
                                .on_click(cx.listener(
                                    move |view, _, window, cx| {
                                        view.desktop_activity.process.update(cx, |input, cx| {
                                            input.set_value(process.clone(), window, cx)
                                        });
                                        if view.desktop_activity.name.read(cx).value().trim().is_empty() {
                                            let display = process.strip_suffix(".exe").unwrap_or(&process);
                                            view.desktop_activity.name.update(cx, |input, cx| {
                                                input.set_value(display.chars().take(40).collect::<String>(), window, cx)
                                            });
                                        }
                                        cx.notify();
                                    },
                                ))
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(Input::new(&state.process))
                            .child(Input::new(&state.name)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                controls::switch_row(
                                    "activity-is-game",
                                    tr("activity.game"),
                                    state.game,
                                    cx,
                                )
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.desktop_activity.game = !view.desktop_activity.game;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                controls::labelled_action(
                                    "activity-add-program",
                                    tr("activity.add"),
                                )
                                .disabled(state.preferences.programs.len() >= 32)
                                .on_click(cx.listener(
                                    |view, _, window, cx| {
                                        let state = &mut view.desktop_activity;
                                        let process =
                                            state.process.read(cx).value().trim().to_owned();
                                        let name = state.name.read(cx).value().trim().to_owned();
                                        if process.is_empty()
                                            || process.len() > 255
                                            || process.contains(['/', '\\'])
                                            || name.is_empty()
                                            || name.chars().count() > 40
                                            || name.chars().any(char::is_control)
                                        {
                                            state.error = Some(tr("activity.invalid").to_owned());
                                            cx.notify();
                                            return;
                                        }
                                        state.preferences.programs.retain(|entry| {
                                            process_key(&entry.process) != process_key(&process)
                                        });
                                        state.preferences.programs.push(Program {
                                            process,
                                            name,
                                            game: state.game,
                                        });
                                        state.process.update(cx, |input, cx| {
                                            input.set_value("", window, cx)
                                        });
                                        state.name.update(cx, |input, cx| {
                                            input.set_value("", window, cx)
                                        });
                                        view.commit_desktop_activity(cx);
                                    },
                                )),
                            ),
                    )
                    .children(state.preferences.programs.iter().map(|entry| {
                        let process = entry.process.clone();
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .truncate()
                                    .child(format!("{} · {}", entry.name, entry.process)),
                            )
                            .child(
                                controls::labelled_action(
                                    gpui::SharedString::from(format!("activity-remove-{process}")),
                                    tr("common.delete_2"),
                                )
                                .on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        view.desktop_activity
                                            .preferences
                                            .programs
                                            .retain(|entry| entry.process != process);
                                        view.commit_desktop_activity(cx);
                                    },
                                )),
                            )
                    })),
            )
    }
}
