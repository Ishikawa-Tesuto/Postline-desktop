//! Explicit application-audio capture. No microphone or system-output fallback.
use anyhow::Result;
use livekit::prelude::LocalParticipant;
use tokio::sync::watch;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Source {
    serial: u64,
    pid: u32,
    node_name: String,
    label: String,
}

impl Source {
    pub(super) fn label(&self) -> &str { &self.label }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use anyhow::{Context as _, ensure};
    use std::{borrow::Cow, process::Stdio, sync::atomic::{AtomicU64, Ordering}, time::Duration};
    use serde_json::Value;
    use tokio::{io::AsyncReadExt, process::{ChildStdout, Command}, time::timeout};
    use livekit::{options::{AudioEncoding, TrackPublishOptions}, prelude::*, webrtc::{
        audio_frame::AudioFrame,
        audio_source::{AudioSourceOptions, RtcAudioSource, native::NativeAudioSource},
    }};
    use crate::locale::tr;

    const RATE: u32 = 48_000;
    const CHANNELS: u32 = 2;
    const SAMPLES: u32 = RATE / 100;
    const BYTES: usize = (SAMPLES * CHANNELS * 2) as usize;
    static NEXT_CAPTURE: AtomicU64 = AtomicU64::new(1);

    fn number(value: &Value) -> Option<u64> {
        value.as_u64().or_else(|| value.as_str()?.parse().ok())
    }

    fn props(object: &Value) -> &Value { &object["info"]["props"] }

    fn text<'a>(node: &'a Value, client: &'a Value, key: &str) -> Option<&'a str> {
        node[key].as_str().filter(|s| !s.trim().is_empty())
            .or_else(|| client[key].as_str().filter(|s| !s.trim().is_empty()))
    }

    fn sources(graph: &[Value], own_pid: u32) -> Vec<Source> {
        let mut result = Vec::new();
        let null = Value::Null;
        for object in graph.iter().filter(|o| o["type"] == "PipeWire:Interface:Node") {
            let node = props(object);
            if node["media.class"] != "Stream/Output/Audio" { continue; }
            let client = number(&node["client.id"]).and_then(|id| graph.iter().find(|o| {
                o["type"] == "PipeWire:Interface:Client" && number(&o["id"]) == Some(id)
            })).map(props).unwrap_or(&null);
            let Some(pid) = number(&node["application.process.id"])
                .or_else(|| number(&client["application.process.id"]))
                .and_then(|p| u32::try_from(p).ok()).filter(|p| *p != 0 && *p != own_pid) else { continue; };
            // Fail closed on unattributed streams and exclude our own playback.
            let Some(binary) = text(node, client, "application.process.binary") else { continue; };
            let app = text(node, client, "application.name").unwrap_or(binary);
            if binary.to_ascii_lowercase().contains("postline") || app.to_ascii_lowercase().contains("postline") { continue; }
            let Some(serial) = number(&node["object.serial"]).filter(|id| *id != 0) else { continue; };
            let Some(node_name) = node["node.name"].as_str().filter(|s| !s.is_empty()) else { continue; };
            let media = text(node, client, "media.name").filter(|s| *s != app);
            let label = match media { Some(media) => format!("{app} — {media} ({pid})"), None => format!("{app} ({pid})") };
            result.push(Source { serial, pid, node_name: node_name.into(), label });
        }
        result.sort_by(|a,b| a.label.cmp(&b.label).then(a.serial.cmp(&b.serial)));
        result
    }

    async fn graph() -> Result<Vec<Value>> {
        let mut command = Command::new("pw-dump");
        command.kill_on_drop(true).stdin(Stdio::null()).stderr(Stdio::null());
        let output = timeout(Duration::from_secs(5), command.output()).await
            .context(tr("voice.screen_audio.unavailable"))?
            .context(tr("voice.screen_audio.unavailable"))?;
        ensure!(output.status.success(), "{}", tr("voice.screen_audio.unavailable"));
        serde_json::from_slice(&output.stdout).context(tr("voice.screen_audio.unavailable"))
    }

    pub(super) async fn list() -> Result<Vec<Source>> {
        Ok(sources(&graph().await?, std::process::id()))
    }

    fn same_source(a: &Source, b: &Source) -> bool {
        a.serial == b.serial && a.pid == b.pid && a.node_name == b.node_name
    }

    // Confirm the actual incoming links, not just the requested target. A
    // session manager that ignores our no-fallback properties must not leak
    // microphone or system playback. Require direct links from the chosen node.
    fn verified_links(graph: &[Value], selected: &Source, capture_name: &str) -> bool {
        if !sources(graph, std::process::id()).iter().any(|s| same_source(s, selected)) { return false; }
        let nodes = graph.iter().filter(|o| o["type"] == "PipeWire:Interface:Node");
        let Some(target_id) = nodes.clone().find(|o| number(&props(o)["object.serial"]) == Some(selected.serial))
            .and_then(|o| number(&o["id"])) else { return false; };
        let mut capture = nodes.filter(|o| props(o)["node.name"] == capture_name && props(o)["media.class"] == "Stream/Input/Audio");
        let Some(capture_id) = capture.next().and_then(|o| number(&o["id"])) else { return false; };
        if capture.next().is_some() { return false; }
        let mut incoming = 0;
        for link in graph.iter().filter(|o| o["type"] == "PipeWire:Interface:Link") {
            let info = &link["info"];
            let p = props(link);
            let input = number(&info["input-node-id"]).or_else(|| number(&p["link.input.node"]));
            if input != Some(capture_id) { continue; }
            let output = number(&info["output-node-id"]).or_else(|| number(&p["link.output.node"]));
            if output != Some(target_id) { return false; }
            incoming += 1;
        }
        incoming != 0
    }

    async fn read_pcm(stdout: &mut ChildStdout, bytes: &mut [u8; BYTES]) -> Result<()> {
        timeout(Duration::from_secs(5), stdout.read_exact(bytes)).await
            .context(tr("voice.screen_audio.no_frames"))?
            .context(tr("voice.screen_audio.no_frames"))?;
        Ok(())
    }

    fn pcm_frame(bytes: &[u8; BYTES]) -> AudioFrame<'static> {
        AudioFrame {
            data: Cow::Owned(bytes.chunks_exact(2).map(|p| i16::from_ne_bytes([p[0],p[1]])).collect()),
            sample_rate: RATE, num_channels: CHANNELS, samples_per_channel: SAMPLES,
        }
    }

    pub(super) async fn publish(selected: Source, participant: LocalParticipant, mut stop: watch::Receiver<bool>) -> Result<()> {
        if *stop.borrow() { return Ok(()); }
        let current = tokio::select! {
            _ = stop.changed() => return Ok(()),
            current = list() => current?,
        };
        ensure!(current.iter().any(|s| same_source(s, &selected)), "{}", tr("voice.screen_audio.source_changed"));
        let capture_name = format!("postline.screen-audio.{}.{}", std::process::id(), NEXT_CAPTURE.fetch_add(1, Ordering::Relaxed));
        let properties = serde_json::json!({
            "node.name": capture_name.as_str(),
            "node.dont-fallback": true, "node.dont-reconnect": true,
            "node.dont-move": true, "node.follow-default-target": false,
            "stream.capture.sink": false,
        }).to_string();
        let mut child = Command::new("pw-record")
            .args(["--raw", "--format", "s16", "--rate", "48000", "--channels", "2", "--latency", "20ms", "--target"])
            .arg(selected.serial.to_string()).args(["--properties", &properties, "-"])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true)
            .spawn().context(tr("voice.screen_audio.unavailable"))?;
        let mut stdout = child.stdout.take().context(tr("voice.screen_audio.unavailable"))?;
        let mut bytes = [0; BYTES];
        // Read a frame to establish the connection, then discard it. Never
        // publish samples before verifying the actual PipeWire graph.
        tokio::select! { _ = stop.changed() => return Ok(()), r = read_pcm(&mut stdout, &mut bytes) => r?, }
        let initial_graph = tokio::select! { _ = stop.changed() => return Ok(()), g = graph() => g?, };
        ensure!(verified_links(&initial_graph, &selected, &capture_name), "{}", tr("voice.screen_audio.source_changed"));
        if *stop.borrow() { return Ok(()); }
        let source = NativeAudioSource::new(AudioSourceOptions::default(), RATE, CHANNELS, 40);
        let track = LocalAudioTrack::create_audio_track("screen-audio", RtcAudioSource::Native(source.clone()));
        let publication = participant.publish_track(LocalTrack::Audio(track), TrackPublishOptions {
            source: TrackSource::ScreenshareAudio, stream: "screen".into(),
            audio_encoding: Some(AudioEncoding { max_bitrate: 160_000 }), dtx: false, red: false,
            ..Default::default()
        }).await.context(tr("voice.screen_audio.publish_failed"))?;
        // Keep the worker bound to the screen publication. No audio queue on
        // the UI thread, no detached process, no local monitor playback.
        let result: Result<()> = tokio::select! {
            result = async {
                loop {
                    if *stop.borrow() { return Ok(()); }
                    tokio::select! { _ = stop.changed() => return Ok(()), r = read_pcm(&mut stdout, &mut bytes) => r?, }
                    let frame = pcm_frame(&bytes);
                    tokio::select! {
                        _ = stop.changed() => return Ok(()),
                        r = timeout(Duration::from_secs(2), source.capture_frame(&frame)) => {
                            r.context(tr("voice.screen_audio.publish_failed"))?.context(tr("voice.screen_audio.publish_failed"))?;
                        }
                    }
                }
            } => result,
            // Revalidate in parallel with PCM delivery so checking the graph
            // never blocks the audio reader or builds up pipe latency.
            result = async {
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let snapshot = graph().await?;
                    ensure!(verified_links(&snapshot, &selected, &capture_name), "{}", tr("voice.screen_audio.source_changed"));
                }
            } => result,
        };
        source.clear_buffer();
        drop(stdout);
        let _ = child.kill().await;
        let _ = participant.unpublish_track(&publication.sid()).await;
        result
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use serde_json::json;
        fn node(id: u64, serial: u64, pid: u32, class: &str, name: &str) -> Value {
            json!({"id":id,"type":"PipeWire:Interface:Node","info":{"props":{
                "object.serial":serial,"application.process.id":pid,"application.process.binary":name,
                "application.name":name,"node.name":name,"media.class":class
            }}})
        }
        #[test]
        fn only_attributed_external_playback_is_selectable() {
            let graph = vec![node(1,10,7,"Stream/Output/Audio","Game"), node(2,11,8,"Stream/Output/Audio","Postline"),
                node(3,12,9,"Audio/Source","Microphone"), node(4,13,7,"Audio/Sink","Speakers"),
                node(5,14,42,"Stream/Output/Audio","WebRTC"), node(6,15,0,"Stream/Output/Audio","Unknown")];
            let result = sources(&graph,42);
            assert_eq!(result.len(),1);
            assert_eq!(result[0].serial,10);
        }
        #[test]
        fn pcm_uses_interleaved_stereo_ten_ms() {
            let mut bytes = [0; BYTES];
            bytes[..2].copy_from_slice(&123i16.to_ne_bytes());
            let frame = pcm_frame(&bytes);
            assert_eq!(frame.samples_per_channel,480);
            assert_eq!(frame.data.len(),960);
            assert_eq!(frame.data[0],123);
        }
        #[test]
        fn unexpected_capture_link_is_rejected() {
            let pid = if std::process::id() == 7 { 8 } else { 7 };
            let mut graph = vec![node(1,10,pid,"Stream/Output/Audio","Game"), node(2,11,9,"Stream/Input/Audio","Capture")];
            let chosen = sources(&graph,std::process::id()).remove(0);
            assert!(!verified_links(&graph,&chosen,"Capture"));
            graph.push(json!({"type":"PipeWire:Interface:Link","info":{"input-node-id":2,"output-node-id":1}}));
            assert!(verified_links(&graph,&chosen,"Capture"));
            graph.push(json!({"type":"PipeWire:Interface:Link","info":{"input-node-id":2,"output-node-id":99}}));
            assert!(!verified_links(&graph,&chosen,"Capture"));
        }
    }
}

pub(super) async fn list() -> Result<Vec<Source>> {
    #[cfg(target_os = "linux")] { linux::list().await }
    #[cfg(not(target_os = "linux"))] { anyhow::bail!(crate::locale::tr("voice.screen_audio.unavailable")); }
}

pub(super) async fn publish(source: Source, participant: LocalParticipant, stop: watch::Receiver<bool>) -> Result<()> {
    #[cfg(target_os = "linux")] { linux::publish(source, participant, stop).await }
    #[cfg(not(target_os = "linux"))] { let _ = (source, participant, stop); anyhow::bail!(crate::locale::tr("voice.screen_audio.unavailable")); }
}
