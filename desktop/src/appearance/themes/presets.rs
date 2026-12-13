//! Built-in theme data. No assets, network access, or layout mutations.
use super::*;

fn geometry(radius: u8, large_radius: u8, media_radius: u8, presence_radius: u8, round_avatars: bool, shadows: bool, gloss: bool) -> Geometry {
    Geometry {
        design: ConversationDesign::Classic,
        message_style: MessageStyle::Inline,
        radius,
        large_radius,
        media_radius: Some(media_radius),
        frame_radius: None,
        font_size: 16,
        round_avatars,
        presence_radius,
        shadows,
        gloss,
    }
}

fn preset(id: &str, name: &str, light: [&str; 16], dark: [&str; 16], geometry: Geometry) -> Document {
    Document {
        version: FORMAT_VERSION,
        id: id.into(),
        name: name.into(),
        author: String::new(),
        description: String::new(),
        light: palette(light),
        dark: palette(dark),
        geometry,
        layout: Layout::default(),
        components: Components::default(),
    }
}

fn surfaces(colors: [&str; 4]) -> SurfacePalette {
    let [panel_start, panel_end, toolbar_start, toolbar_end] = colors;
    SurfacePalette {
        panel_start: Some(panel_start.into()),
        panel_end: Some(panel_end.into()),
        toolbar_start: Some(toolbar_start.into()),
        toolbar_end: Some(toolbar_end.into()),
    }
}

fn popup(background: &str, text: &str, highlight: &str, border: &str) -> PopupPalette {
    PopupPalette {
        background: Some(background.into()),
        text: Some(text.into()),
        highlight: Some(highlight.into()),
        border: Some(border.into()),
    }
}

fn control(background: &str, pressed: &str) -> ControlPalette {
    ControlPalette {
        background: Some(background.into()),
        pressed: Some(pressed.into()),
        ..ControlPalette::default()
    }
}

fn discord() -> Document {
    // Familiar Blurple and modern charcoal surfaces. This is a Postline preset,
    // not Discord's proprietary assets, layout, or a remote stylesheet.
    let mut doc = preset("discord", "Discord", [
        "#ffffff", "#f2f3f5", "#2e3035", "#565b65", "#d8dae0", "#e4e6eb", "#d5d9ff", "#4752c4",
        "#5865f2", "#ffffff", "#248046", "#e0a12b", "#da373c", "#80848e", "#ffffff", "#c72f35",
    ], [
        "#1a1a1e", "#121214", "#dbdee1", "#a5a8b2", "#303138", "#292a30", "#414778", "#5865f2",
        "#505cdb", "#ffffff", "#23a55a", "#f0b232", "#f23f42", "#80848e", "#1a1a1e", "#f23f42",
    ], geometry(8, 12, 8, 32, true, true, false));
    doc.components.controls.radius = Some(8);
    doc.components.controls.height = 32;
    doc.components.controls.row_height = 32;
    doc.components.controls.padding = 10;
    doc.components.controls.light = control("#e8e9ed", "#d8dae0");
    doc.components.controls.dark = control("#222328", "#35363e");
    doc.components.menu.radius = Some(8);
    doc.components.menu.padding = 6;
    doc.components.menu.light = popup("#ffffff", "#2e3035", "#e8eaff", "#d8dae0");
    doc.components.menu.dark = popup("#222328", "#dbdee1", "#343544", "#383940");
    doc.components.popover.radius = Some(12);
    doc.components.popover.light = doc.components.menu.light.clone();
    doc.components.popover.dark = doc.components.menu.dark.clone();
    doc.components.surfaces.light = surfaces(["#f2f3f5", "#f2f3f5", "#e9eaed", "#e9eaed"]);
    doc.components.surfaces.dark = surfaces(["#121214", "#121214", "#121214", "#121214"]);
    doc.components.frames.dock = Some(8);
    doc.components.frames.voice_tile = Some(12);
    doc.components.frames.voice_chat = Some(12);
    doc.components.motion.controls_percent = 80;
    doc.components.motion.popups_percent = 80;
    doc
}

fn observatory() -> Document {
    let mut doc = preset("midnight-observatory", "Midnight Observatory", [
        "#eaf0fa", "#f5f8ff", "#202c47", "#4e5e7b", "#bac8e3", "#dbe5f6", "#c5d5f3", "#3b51a0",
        "#3e51a6", "#ffffff", "#26764f", "#b67b19", "#b93959", "#697890", "#dde6f8", "#ae3050",
    ], [
        "#101526", "#191f35", "#edf1ff", "#a7b3d1", "#354261", "#28334f", "#394d78", "#aebdff",
        "#90a9f6", "#101526", "#6cd4ac", "#f0bf74", "#ff839c", "#7b89a6", "#23213e", "#ff839c",
    ], geometry(12, 24, 14, 32, true, true, false));
    doc.geometry.design = ConversationDesign::Timeline;
    doc.components.surfaces.canvas_angle = 155;
    doc.components.surfaces.light = surfaces(["#f5f8ff", "#e5ecfb", "#eff4ff", "#e1e9fa"]);
    doc.components.surfaces.dark = surfaces(["#222b45", "#191e34", "#202944", "#161b2d"]);
    doc.components.menu.light = popup("#f5f8ff", "#202c47", "#dbe5f6", "#bac8e3");
    doc.components.menu.dark = popup("#222942", "#edf1ff", "#354261", "#485a80");
    doc.components.popover.radius = Some(24);
    doc.components.frames.dock = Some(20);
    doc.components.frames.voice_tile = Some(18);
    doc.components.motion.modals_percent = 120;
    doc
}

fn sakura() -> Document {
    let mut doc = preset("sakura-ink", "Sakura Ink", [
        "#fff3f1", "#fffbf8", "#39272e", "#795260", "#e5bdc6", "#f8e1e5", "#efc5d0", "#9d365b",
        "#993d61", "#ffffff", "#327a62", "#ad721b", "#b83350", "#8e7780", "#f9e5e8", "#b83350",
    ], [
        "#241b23", "#322630", "#fce9e9", "#c5a5b0", "#624653", "#483440", "#674655", "#ffc0d4",
        "#e8a2bb", "#341d2b", "#87c6a9", "#f1bc78", "#ff879e", "#9c7f8a", "#35212d", "#ff879e",
    ], geometry(14, 24, 16, 32, true, true, false));
    doc.geometry.design = ConversationDesign::Letter;
    doc.geometry.message_style = MessageStyle::Bubbles;
    doc.components.surfaces.canvas_angle = 130;
    doc.components.surfaces.light = surfaces(["#fffbf8", "#fbe8eb", "#fff6f5", "#f9dfe6"]);
    doc.components.surfaces.dark = surfaces(["#3b2b36", "#30232d", "#49303d", "#342530"]);
    doc.components.controls.height = 36;
    doc.components.controls.row_height = 40;
    doc.components.menu.radius = Some(14);
    doc.components.popover.radius = Some(24);
    doc.components.frames.dock = Some(18);
    doc.components.frames.voice_tile = Some(20);
    doc.components.motion.popups_percent = 115;
    doc
}

fn terminal() -> Document {
    let mut doc = preset("amber-terminal", "Amber Terminal", [
        "#fff3d7", "#f6e8c8", "#39290f", "#6d5127", "#c2a26b", "#efdbb1", "#e9c78e", "#86500c",
        "#80500d", "#fff8e6", "#397045", "#a35c14", "#af352d", "#88734e", "#fff3d7", "#af352d",
    ], [
        "#14120e", "#201b12", "#ffe2a1", "#c3a36a", "#514027", "#302516", "#4c391e", "#ffca73",
        "#f3b953", "#211609", "#9ac37b", "#ffd36f", "#ff927a", "#8e7951", "#14120e", "#ff927a",
    ], geometry(0, 0, 0, 0, false, false, false));
    doc.geometry.design = ConversationDesign::Console;
    doc.geometry.font_size = 14;
    doc.components.controls.height = 28;
    doc.components.controls.row_height = 32;
    doc.components.controls.padding = 8;
    doc.components.menu.row_height = 28;
    doc.components.menu.padding = 4;
    doc.components.menu.enter_ms = 80;
    doc.components.menu.exit_ms = 70;
    doc.components.motion.duration_percent = 70;
    doc
}

fn crystal() -> Document {
    let mut doc = preset("crystal-y2k", "Crystal Y2K", [
        "#e9edff", "#f4f6ff", "#293354", "#465273", "#a7b5e5", "#dce4ff", "#c5d0ff", "#3f50b0",
        "#495ac2", "#ffffff", "#267d67", "#a66d19", "#b43866", "#7883a2", "#d5dcfa", "#b43866",
    ], [
        "#20243c", "#2d3451", "#f0f3ff", "#c9d2ec", "#526496", "#3c496e", "#536795", "#b4c9ff",
        "#a7bbff", "#202746", "#80d9bf", "#ffd08d", "#ff9bbd", "#8794b8", "#34304e", "#ff9bbd",
    ], geometry(18, 30, 20, 32, true, true, true));
    doc.geometry.design = ConversationDesign::Prism;
    doc.geometry.message_style = MessageStyle::Bubbles;
    doc.components.surfaces.canvas_angle = 140;
    doc.components.surfaces.light = surfaces(["#ffffff", "#d9e3ff", "#ffffff", "#bacafa"]);
    doc.components.surfaces.dark = surfaces(["#46557a", "#282e48", "#435377", "#2b324d"]);
    doc.components.controls.radius = Some(20);
    doc.components.controls.height = 36;
    doc.components.controls.light = control("#e5ebff", "#c5d0ff");
    doc.components.controls.dark = control("#374363", "#536795");
    doc.components.menu.radius = Some(18);
    doc.components.menu.light = popup("#f4f6ff", "#293354", "#dce4ff", "#a7b5e5");
    doc.components.menu.dark = popup("#343d59", "#f0f3ff", "#46557a", "#6478a8");
    doc.components.popover.radius = Some(28);
    doc.components.frames.navigation = Some(16);
    doc.components.frames.members = Some(16);
    doc.components.frames.dock = Some(24);
    doc.components.frames.voice_tile = Some(20);
    doc.components.frames.voice_chat = Some(28);
    doc.components.motion.modals_percent = 125;
    doc
}

fn graphite() -> Document {
    let mut doc = preset("graphite-studio", "Graphite Studio", [
        "#f5f5f5", "#e9e9eb", "#25262a", "#55565d", "#c6c7cb", "#dedee1", "#d2d3d8", "#42434a",
        "#36373d", "#ffffff", "#2b754e", "#ad761d", "#bb353e", "#808188", "#f5f5f5", "#bb353e",
    ], [
        "#191a1c", "#222326", "#f1f1f2", "#aeafb5", "#414247", "#303136", "#4b4d55", "#e1e2e5",
        "#d5d6da", "#202126", "#79cd9e", "#f0c46d", "#ff8b93", "#82848b", "#191a1c", "#ff8b93",
    ], geometry(4, 8, 4, 4, false, false, false));
    doc.geometry.design = ConversationDesign::Ledger;
    doc.geometry.font_size = 14;
    doc.components.controls.height = 30;
    doc.components.controls.row_height = 34;
    doc.components.controls.padding = 10;
    doc.components.menu.row_height = 30;
    doc.components.menu.radius = Some(4);
    doc.components.popover.radius = Some(8);
    doc.components.surfaces.light = surfaces(["#e9e9eb", "#e9e9eb", "#dedee1", "#dedee1"]);
    doc.components.surfaces.dark = surfaces(["#222326", "#222326", "#292a2d", "#292a2d"]);
    doc.components.motion.duration_percent = 85;
    doc
}

fn copper() -> Document {
    let mut doc = preset("copper-atelier", "Copper Atelier", [
        "#f7eee3", "#fcf6ef", "#392e2b", "#6e574c", "#d4b8a4", "#f0dfd1", "#ebc6ac", "#964b28",
        "#914a2a", "#ffffff", "#397458", "#a76d18", "#b83b3a", "#8f786a", "#efdfd3", "#b83b3a",
    ], [
        "#211b19", "#302622", "#f9eadc", "#c6ac99", "#60483b", "#44332b", "#644634", "#ffc19a",
        "#e8aa7d", "#2b1d17", "#8fc7a0", "#f3c171", "#ff8d83", "#9b8173", "#35251f", "#ff8d83",
    ], geometry(8, 16, 10, 8, false, true, false));
    doc.geometry.design = ConversationDesign::Atelier;
    doc.components.surfaces.canvas_angle = 155;
    doc.components.surfaces.light = surfaces(["#fcf6ef", "#f2e3d6", "#fff4e7", "#ecd7c6"]);
    doc.components.surfaces.dark = surfaces(["#3b2e27", "#2d231f", "#49362b", "#352823"]);
    doc.components.menu.radius = Some(8);
    doc.components.popover.radius = Some(16);
    doc.components.frames.dock = Some(12);
    doc.components.frames.voice_tile = Some(12);
    doc
}

fn bash() -> Document {
    let mut doc = preset("bash", "Bash", [
        "#ffffff", "#f5f5f5", "#111111", "#52575b", "#bac0c4", "#e7e9eb", "#dce0e3", "#293138",
        "#293138", "#ffffff", "#357b19", "#865500", "#a61d35", "#666c70", "#ffffff", "#a61d35",
    ], [
        "#000000", "#060606", "#eeeeee", "#a5a9ac", "#293138", "#111111", "#222629", "#d5d9dc",
        "#d9dcde", "#000000", "#4eaa25", "#d3b878", "#ff8188", "#83888c", "#000000", "#ff8188",
    ], geometry(0, 0, 0, 0, false, false, false));
    doc.geometry.design = ConversationDesign::Bash;
    doc.geometry.font_size = 14;
    doc.components.controls.height = 28;
    doc.components.controls.row_height = 32;
    doc.components.controls.padding = 6;
    doc.components.menu.row_height = 28;
    doc.components.menu.padding = 4;
    doc.components.motion.duration_percent = 50;
    doc
}

pub(super) fn all() -> Vec<Document> {
    vec![discord(), observatory(), sakura(), terminal(), crystal(), graphite(), copper(), bash()]
}
