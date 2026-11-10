//! Operating-system notifications independent of the life of a GPUI Window.
//! Called from the Workspace while visible and from the background connection
//! when Postline has no native window.
use crate::locale::tr;
use postline_core::MessageNotification;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

pub(crate) fn message_text(event: &MessageNotification, preview: bool) -> (String, String) {
    let title = if event.is_dm {
        event.author_name.clone()
    } else {
        format!(
            "{} · #{}",
            event.server_name.as_deref().unwrap_or("Postline"),
            event.channel_name
        )
    };
    let body = if preview {
        let text = if event.message.content.trim().is_empty() {
            event.message.embeds.first()
                .and_then(|embed| embed.title.as_deref())
                .unwrap_or(tr("notifications.new_attachment"))
                .to_owned()
        } else {
            event.message.content.chars().take(240).collect()
        };
        if event.is_dm { text } else { format!("{}: {text}", event.author_name) }
    } else {
        tr("notifications.new_message").into()
    };
    (title, body)
}

pub(crate) fn desktop_alert(title: &str, body: &str) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::process::{Command, Stdio};
        // notify-send's body accepts markup; display messages as plain text.
        let body = body
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let mut child = Command::new("notify-send")
            .args([
                "--app-name=Postline",
                "--expire-time=5000",
                "--",
                title,
                &body,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(std::io::Error::other(tr("notifications.service_failed")))
                };
            }
            if start.elapsed() > Duration::from_secs(5) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    tr("notifications.service_timed_out"),
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (title, body);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            tr("notifications.linux_required"),
        ))
    }
}
