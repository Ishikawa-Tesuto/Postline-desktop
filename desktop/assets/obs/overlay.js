"use strict";

const root = document.getElementById("participants");
const entries = new Map();

function animationSpace(animation, width, height, image) {
    if (!image.naturalWidth || !image.naturalHeight || height <= 0) return 0;
    const scale = Math.min(width / image.naturalWidth, height / image.naturalHeight);
    switch (animation) {
        case "bounce":
        case "bounce_once":
            return Math.ceil(image.naturalHeight * scale * 0.07);
        case "shake":
            // The portrait rotates around the bottom center by up to one degree.
            return Math.ceil(image.naturalWidth * scale / 2 * Math.sin(Math.PI / 180));
        default:
            return 0;
    }
}

function updateAnimationSpace() {
    let top = 0;
    for (const { node, idle, speaking, label } of entries.values()) {
        const height = root.clientHeight - (label.hidden ? 0 : label.offsetHeight);
        const travel = Math.max(...[idle, speaking].map(image =>
            animationSpace(node.dataset.animation, node.clientWidth, height, image)
        ));
        node.style.setProperty("--bounce-travel", travel + "px");
        top = Math.max(top, travel);
    }
    root.style.setProperty("--animation-top-space", top + "px");
}

let spaceFrame = null;
function scheduleAnimationSpace() {
    if (spaceFrame !== null) return;
    spaceFrame = requestAnimationFrame(() => {
        spaceFrame = null;
        updateAnimationSpace();
    });
}

new ResizeObserver(scheduleAnimationSpace).observe(root, { box: "border-box" });

function makePortrait() {
    const node = document.createElement("div");
    node.className = "portrait";
    const idle = document.createElement("img");
    const speaking = document.createElement("img");
    for (const image of [idle, speaking]) {
        image.alt = "";
        image.draggable = false;
        node.append(image);
        image.addEventListener("load", scheduleAnimationSpace);
        image.addEventListener("error", scheduleAnimationSpace);
    }
    const label = document.createElement("span");
    label.className = "participant-name";
    label.hidden = true;
    node.append(label);
    speaking.hidden = true;
    return { node, idle, speaking, label, revision: null, active: false };
}

function updateVisibility(entry) {
    const showSpeaking = entry.active && entry.speaking.complete && entry.speaking.naturalWidth > 0;
    entry.speaking.hidden = !showSpeaking;
    entry.idle.hidden = showSpeaking;
}

function render(participants, showNames = false, spacing = 8) {
    const gap = Math.max(0, Math.min(24, spacing)) + "px";
    let geometryChanged = root.style.gap !== gap;
    if (geometryChanged) root.style.gap = gap;
    const present = new Set(participants.map(person => person.id));
    for (const [id, entry] of entries) {
        if (!present.has(id)) {
            entry.node.remove();
            entries.delete(id);
            geometryChanged = true;
        }
    }
    for (const person of participants) {
        let entry = entries.get(person.id);
        if (!entry) {
            entry = makePortrait();
            entries.set(person.id, entry);
            root.append(entry.node);
            geometryChanged = true;
            entry.speaking.addEventListener("load", () => updateVisibility(entry));
        }
        if (entry.revision !== person.imageRevision) {
            entry.revision = person.imageRevision;
            const source = "image/" + encodeURIComponent(person.id) + "/";
            const version = "?v=" + encodeURIComponent(person.imageRevision);
            entry.idle.src = source + "idle" + version;
            entry.speaking.src = source + "speaking" + version;
        }
        if (entry.label.textContent !== person.name) entry.label.textContent = person.name;
        if (entry.label.hidden === showNames || entry.node.dataset.animation !== person.style.animation) {
            geometryChanged = true;
        }
        entry.label.hidden = !showNames;
        entry.active = person.speaking;
        entry.node.toggleAttribute("data-speaking", person.speaking);
        entry.node.dataset.animation = person.style.animation;
        entry.node.style.setProperty("--idle-brightness", 1 - Math.min(80, person.style.shade) / 100);
        updateVisibility(entry);
    }
    if (geometryChanged) scheduleAnimationSpace();
}

async function poll() {
    try {
        const response = await fetch("rpc", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "voice.getState" }),
            cache: "no-store",
            signal: AbortSignal.timeout(1500),
        });
        if (!response.ok) throw new Error("Local RPC unavailable");
        const { result } = await response.json();
        if (!result) throw new Error("Missing voice state");
        render(result.connected ? result.participants : [], result.showNames, result.spacing);
    } catch {
        render([]);
    }
    setTimeout(poll, 120);
}

poll();
