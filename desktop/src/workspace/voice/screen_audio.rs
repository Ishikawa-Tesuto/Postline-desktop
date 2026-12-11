//! Explicit application or system playback capture. No microphone or sink-monitor fallback.
use anyhow::Result;
use livekit::prelude::LocalParticipant;
use tokio::sync::watch;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Source {
    pub(super) serial: u64,
    pub(super) pid: u32,
    pub(super) node_name: String,
    pub(super) label: String,
}

impl Source {
    pub(super) fn label(&self) -> &str { &self.label }
    pub(super) fn is_system(&self) -> bool { self.pid == 0 && self.serial == 0 }
    fn system() -> Self {
        Self { serial: 0, pid: 0, node_name: String::new(),
            label: crate::locale::tr("voice.screen_audio.system").to_owned() }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use anyhow::{Context as _, ensure};
    use std::{borrow::Cow, collections::BTreeSet, process::Stdio, sync::atomic::{AtomicU64, Ordering}, time::Duration};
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

    // A real process and its ancestry must be identifiable. Never take a sink
    // monitor or an unidentified client into the automatic playback mix.
    fn external_process(mut pid: u32) -> bool {
        let own = std::process::id();
        for _ in 0..128 {
            if pid == 0 || pid == own { return false; }
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return false; };
            let Some((head, tail)) = stat.rsplit_once(") ") else { return false; };
            if head.to_ascii_lowercase().contains("postline") { return false; }
            if pid == 1 { return true; }
            let Some(parent) = tail.split_whitespace().nth(1).and_then(|v| v.parse::<u32>().ok()) else { return false; };
            if parent == pid { return false; }
            pid = parent;
        }
        false
    }

    type PortPair = (u64, u64);
    fn port_id(port: &Value) -> Option<u64> { number(&port["id"]) }
    fn port_node(port: &Value) -> Option<u64> { number(&props(port)["node.id"]) }

    fn capture_ports(snapshot: &[Value], name: &str) -> Option<(u64, u64, u64)> {
        let mut nodes = snapshot.iter().filter(|o| o["type"] == "PipeWire:Interface:Node"
            && props(o)["node.name"] == name && props(o)["media.class"] == "Stream/Input/Audio");
        let id = number(&nodes.next()?["id"])?;
        if nodes.next().is_some() { return None; }
        let channel = |ch: &str| {
            let mut ports = snapshot.iter().filter(|p| p["type"] == "PipeWire:Interface:Port"
                && port_node(p) == Some(id) && props(p)["port.direction"] == "in" && props(p)["audio.channel"] == ch);
            let id = port_id(ports.next()?)?;
            if ports.next().is_some() { return None; }
            Some(id)
        };
        Some((id, channel("FL")?, channel("FR")?))
    }

    fn wanted_pairs(snapshot: &[Value], left: u64, right: u64) -> BTreeSet<PortPair> {
        let allowed = sources(snapshot, std::process::id());
        let mut wanted = BTreeSet::new();
        for node in snapshot.iter().filter(|o| o["type"] == "PipeWire:Interface:Node") {
            let n = props(node);
            let Some(id) = number(&node["id"]) else { continue; };
            let Some(selected) = allowed.iter().find(|s| Some(s.serial) == number(&n["object.serial"])) else { continue; };
            // Client PID, if advertised, must also be an external process.
            let client = number(&n["client.id"]).and_then(|id| snapshot.iter().find(|o| {
                o["type"] == "PipeWire:Interface:Client" && number(&o["id"]) == Some(id)
            }));
            let client_pid = client.and_then(|c| number(&props(c)["application.process.id"]))
                .and_then(|v| u32::try_from(v).ok());
            if !external_process(selected.pid) || client_pid.is_some_and(|p| !external_process(p)) { continue; }
            // Only ordinary playback streams; ignore monitor ports and channels
            // whose layout cannot be mapped losslessly to stereo.
            let ports: Vec<_> = snapshot.iter().filter(|p| p["type"] == "PipeWire:Interface:Port"
                && port_node(p) == Some(id) && props(p)["port.direction"] == "out"
                && props(p)["port.monitor"] != true && props(p)["port.monitor"] != "true").collect();
            if ports.len() == 1 && matches!(props(ports[0])["audio.channel"].as_str(), Some("MONO" | "FC")) {
                if let Some(port) = port_id(ports[0]) { wanted.insert((port, left)); wanted.insert((port, right)); }
            } else if ports.len() == 2 {
                let l = ports.iter().find(|p| props(p)["audio.channel"] == "FL").and_then(|p| port_id(p));
                let r = ports.iter().find(|p| props(p)["audio.channel"] == "FR").and_then(|p| port_id(p));
                if let (Some(l), Some(r)) = (l, r) { wanted.insert((l, left)); wanted.insert((r, right)); }
            }
        }
        wanted
    }

    fn incoming_pairs(snapshot: &[Value], capture: u64, left: u64, right: u64) -> Result<BTreeSet<PortPair>> {
        let mut pairs = BTreeSet::new();
        for link in snapshot.iter().filter(|o| o["type"] == "PipeWire:Interface:Link") {
            let i = &link["info"];
            let p = props(link);
            let input_node = number(&i["input-node-id"]).or_else(|| number(&p["link.input.node"]));
            let input_port = number(&i["input-port-id"]).or_else(|| number(&p["link.input.port"]));
            if input_node != Some(capture) && input_port != Some(left) && input_port != Some(right) { continue; }
            let output_port = number(&i["output-port-id"]).or_else(|| number(&p["link.output.port"]));
            let output_node = number(&i["output-node-id"]).or_else(|| number(&p["link.output.node"]));
            let (Some(output), Some(input)) = (output_port, input_port) else { anyhow::bail!(tr("voice.screen_audio.source_changed")); };
            ensure!(input_node == Some(capture) && (input == left || input == right)
                && output_node.is_some() && snapshot.iter().any(|o| o["type"] == "PipeWire:Interface:Port"
                    && port_id(o) == Some(output) && port_node(o) == output_node), "{}", tr("voice.screen_audio.source_changed"));
            ensure!(pairs.insert((output, input)), "{}", tr("voice.screen_audio.source_changed"));
        }
        Ok(pairs)
    }

    async fn sync_system_links(name: &str, snapshot: Vec<Value>) -> Result<()> {
        let (capture, left, right) = capture_ports(&snapshot, name).context(tr("voice.screen_audio.source_changed"))?;
        let wanted = wanted_pairs(&snapshot, left, right);
        let existing = incoming_pairs(&snapshot, capture, left, right)?;
        // Stop on any unexpected link; do not silently record a different source.
        ensure!(existing.is_subset(&wanted), "{}", tr("voice.screen_audio.source_changed"));
        for (out, input) in wanted.difference(&existing) {
            let mut command = Command::new("pw-link");
            command.arg(out.to_string()).arg(input.to_string()).kill_on_drop(true)
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            let status = timeout(Duration::from_secs(2), command.status()).await
                .context(tr("voice.screen_audio.system_unavailable"))?
                .context(tr("voice.screen_audio.system_unavailable"))?;
            ensure!(status.success(), "{}", tr("voice.screen_audio.system_unavailable"));
        }
        // Re-read after creating links: port IDs are ephemeral.
        if wanted != existing {
            let after = graph().await?;
            ensure!(capture_ports(&after, name) == Some((capture, left, right)), "{}", tr("voice.screen_audio.source_changed"));
            let actual = incoming_pairs(&after, capture, left, right)?;
            let allowed = wanted_pairs(&after, left, right);
            ensure!(actual.is_subset(&allowed), "{}", tr("voice.screen_audio.source_changed"));
            // Every requested link whose endpoints are still present must exist.
            ensure!(wanted.intersection(&allowed).all(|pair| actual.contains(pair)), "{}", tr("voice.screen_audio.system_unavailable"));
        }
        Ok(())
    }

    async fn publish_system(participant: LocalParticipant, mut stop: watch::Receiver<bool>) -> Result<()> {
        if *stop.borrow() { return Ok(()); }
        let name = format!("postline.screen-audio.system.{}.{}", std::process::id(), NEXT_CAPTURE.fetch_add(1, Ordering::Relaxed));
        let properties = serde_json::json!({"node.name":name.as_str(), "node.autoconnect":false,
            "node.dont-fallback":true, "node.dont-move":true, "node.follow-default-target":false,
            "stream.capture.sink":false}).to_string();
        let mut child = Command::new("pw-record").env("PIPEWIRE_AUTOCONNECT", "false")
            .args(["--raw", "--format", "s16", "--rate", "48000", "--channels", "2", "--channel-map", "stereo", "--target", "0", "--latency", "20ms", "--properties", &properties, "-"])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true)
            .spawn().context(tr("voice.screen_audio.system_unavailable"))?;
        let mut stdout = child.stdout.take().context(tr("voice.screen_audio.system_unavailable"))?;
        let initial = tokio::select! {
            _ = stop.changed() => return Ok(()),
            result = timeout(Duration::from_secs(8), async {
                loop {
                    let snapshot = graph().await?;
                    if capture_ports(&snapshot, &name).is_some() { return sync_system_links(&name, snapshot).await; }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }) => result.context(tr("voice.screen_audio.system_unavailable"))?,
        };
        initial?;
        if *stop.borrow() { return Ok(()); }
        let source = NativeAudioSource::new(AudioSourceOptions::default(), RATE, CHANNELS, 40);
        let track = LocalAudioTrack::create_audio_track("screen-audio", RtcAudioSource::Native(source.clone()));
        let publication = participant.publish_track(LocalTrack::Audio(track), TrackPublishOptions {
            source: TrackSource::ScreenshareAudio, stream: "screen".into(),
            audio_encoding: Some(AudioEncoding { max_bitrate: 160_000 }), dtx: false, red: false,
            ..Default::default()
        }).await.context(tr("voice.screen_audio.publish_failed"))?;
        let mut bytes = [0; BYTES];
        // No playback is a valid state. Do not terminate on silence, and keep
        // discovering newly opened applications. Dropping the recorder removes
        // all of its links without changing any application's output route.
        let result: Result<()> = tokio::select! {
            _ = stop.changed() => Ok(()),
            result = async {
                loop {
                    stdout.read_exact(&mut bytes).await.context(tr("voice.screen_audio.no_frames"))?;
                    timeout(Duration::from_secs(2), source.capture_frame(&pcm_frame(&bytes))).await
                        .context(tr("voice.screen_audio.publish_failed"))?.context(tr("voice.screen_audio.publish_failed"))?;
                }
            } => result,
            result = async {
                loop {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    sync_system_links(&name, graph().await?).await?;
                }
            } => result,
        };
        source.clear_buffer();
        drop(stdout);
        let _ = child.kill().await;
        let _ = participant.unpublish_track(&publication.sid()).await;
        result
    }

    pub(super) async fn publish(selected: Source, participant: LocalParticipant, mut stop: watch::Receiver<bool>) -> Result<()> {
        if selected.is_system() { return publish_system(participant, stop).await; }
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
        fn system_mode_has_distinct_identity() {
            let system = Source::system();
            assert!(system.is_system());
            assert!(!(Source { serial: 10, pid: 7, node_name: "app".into(), label: "app".into() }).is_system());
            assert!(!external_process(std::process::id()));
        }
        #[test]
        fn capture_ports_and_unexpected_link_are_checked() {
            let mut graph = vec![node(2, 11, 9, "Stream/Input/Audio", "Capture"),
                json!({"id":20,"type":"PipeWire:Interface:Port","info":{"props":{"node.id":2,"port.direction":"in","audio.channel":"FL"}}}),
                json!({"id":21,"type":"PipeWire:Interface:Port","info":{"props":{"node.id":2,"port.direction":"in","audio.channel":"FR"}}})];
            assert_eq!(capture_ports(&graph, "Capture"), Some((2,20,21)));
            assert!(incoming_pairs(&graph,2,20,21).unwrap().is_empty());
            graph.push(json!({"type":"PipeWire:Interface:Link","info":{"input-node-id":2,"input-port-id":20,"output-node-id":99,"output-port-id":98}}));
            assert!(incoming_pairs(&graph,2,20,21).is_err());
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
    #[cfg(target_os = "linux")] { let mut sources = linux::list().await?; sources.insert(0, Source::system()); Ok(sources) }
    #[cfg(target_os = "windows")] { let mut sources = super::screen_audio_windows::list().await?; sources.insert(0, Source::system()); Ok(sources) }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))] { anyhow::bail!(crate::locale::tr("voice.screen_audio.unavailable")); }
}

pub(super) async fn publish(source: Source, participant: LocalParticipant, stop: watch::Receiver<bool>) -> Result<()> {
    #[cfg(target_os = "linux")] { linux::publish(source, participant, stop).await }
    #[cfg(target_os = "windows")] { super::screen_audio_windows::publish(source, participant, stop).await }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))] { let _ = (source, participant, stop); anyhow::bail!(crate::locale::tr("voice.screen_audio.unavailable")); }
}
