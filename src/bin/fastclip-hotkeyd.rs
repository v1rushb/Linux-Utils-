use anyhow::{Context, Result, anyhow};
use std::collections::BTreeSet;
use std::env;
use std::process::{Command, Stdio};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{ConnectionExt, GrabMode, Keycode, ModMask};
use x11rb::rust_connection::RustConnection;

const KEYSYM_PRINT: u32 = 0xff61;
const KEYSYM_V_LOWER: u32 = 0x0076;
const KEYSYM_V_UPPER: u32 = 0x0056;
const KEYSYM_NUM_LOCK: u32 = 0xff7f;
const KEYSYM_AUDIO_PLAY: u32 = 0x1008ff14;
const KEYSYM_AUDIO_PREV: u32 = 0x1008ff16;
const KEYSYM_AUDIO_NEXT: u32 = 0x1008ff17;
const KEYSYM_AUDIO_PAUSE: u32 = 0x1008ff31;

struct Binding {
    keycode: Keycode,
    command: &'static [&'static str],
    mask_group: MaskGroup,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MaskGroup {
    Plain,
    Super,
    SuperShift,
}

fn main() -> Result<()> {
    match env::args().nth(1).as_deref() {
        Some("--help") | Some("-h") => {
            println!(
                "Usage: fastclip-hotkeyd\n\nGrabs Mod+v, Mod+Print, Mod+Shift+Print, and media transport keys on X11 and launches the configured helpers."
            );
            return Ok(());
        }
        Some("--version") | Some("-V") => {
            println!("fastclip-hotkeyd {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some(other) => return Err(anyhow!("unknown argument: {other}")),
        None => {}
    }

    run()
}

fn run() -> Result<()> {
    let (conn, screen_num) = RustConnection::connect(None).context("failed to connect to X11")?;
    let root = conn.setup().roots[screen_num].root;

    let clip_keycode = find_keycode(&conn, KEYSYM_V_LOWER)
        .or_else(|| find_keycode(&conn, KEYSYM_V_UPPER))
        .ok_or_else(|| anyhow!("failed to resolve the V keycode"))?;
    let print_keycodes = find_all_keycodes(&conn, &[KEYSYM_PRINT]);
    if print_keycodes.is_empty() {
        return Err(anyhow!("failed to resolve any Print keycode"));
    }
    let numlock = numlock_mask(&conn)?;

    let super_masks = unique_masks([
        ModMask::M4,
        ModMask::M4 | ModMask::LOCK,
        ModMask::M4 | numlock,
        ModMask::M4 | ModMask::LOCK | numlock,
    ]);
    let super_shift_masks = unique_masks([
        ModMask::M4 | ModMask::SHIFT,
        ModMask::M4 | ModMask::SHIFT | ModMask::LOCK,
        ModMask::M4 | ModMask::SHIFT | numlock,
        ModMask::M4 | ModMask::SHIFT | ModMask::LOCK | numlock,
    ]);
    let plain_masks = unique_masks([
        ModMask::from(0u16),
        ModMask::LOCK,
        numlock,
        ModMask::LOCK | numlock,
    ]);

    let mut bindings = vec![Binding {
        keycode: clip_keycode,
        command: &["fastclip-menu"],
        mask_group: MaskGroup::Super,
    }];

    for keycode in print_keycodes {
        bindings.push(Binding {
            keycode,
            command: &["screenshot-crop"],
            mask_group: MaskGroup::Super,
        });
        bindings.push(Binding {
            keycode,
            command: &["screenshot-crop", "--annotate"],
            mask_group: MaskGroup::SuperShift,
        });
    }

    for keycode in find_all_keycodes(&conn, &[KEYSYM_AUDIO_PLAY, KEYSYM_AUDIO_PAUSE]) {
        bindings.push(Binding {
            keycode,
            command: &["playerctl", "play-pause"],
            mask_group: MaskGroup::Plain,
        });
    }

    for keycode in find_all_keycodes(&conn, &[KEYSYM_AUDIO_NEXT]) {
        bindings.push(Binding {
            keycode,
            command: &["playerctl", "next"],
            mask_group: MaskGroup::Plain,
        });
    }

    for keycode in find_all_keycodes(&conn, &[KEYSYM_AUDIO_PREV]) {
        bindings.push(Binding {
            keycode,
            command: &["playerctl", "previous"],
            mask_group: MaskGroup::Plain,
        });
    }

    let mut grabbed = 0usize;
    for binding in &bindings {
        let masks = match binding.mask_group {
            MaskGroup::Plain => &plain_masks,
            MaskGroup::Super => &super_masks,
            MaskGroup::SuperShift => &super_shift_masks,
        };

        for mask in masks {
            if let Ok(cookie) = conn.grab_key(
                false,
                root,
                *mask,
                binding.keycode,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            ) {
                if cookie.check().is_ok() {
                    grabbed += 1;
                }
            }
        }
    }

    conn.flush()?;

    if grabbed == 0 {
        return Ok(());
    }

    loop {
        if let Event::KeyPress(event) = conn.wait_for_event()? {
            if let Some(binding) = bindings
                .iter()
                .find(|binding| binding.keycode == event.detail)
            {
                launch_command(binding.command)?;
            }
        }
    }
}

fn find_keycode(conn: &RustConnection, keysym: u32) -> Option<Keycode> {
    let min = conn.setup().min_keycode;
    let max = conn.setup().max_keycode;
    let count = max.saturating_sub(min).saturating_add(1);
    let reply = conn.get_keyboard_mapping(min, count).ok()?.reply().ok()?;
    let stride = reply.keysyms_per_keycode as usize;

    reply
        .keysyms
        .chunks(stride)
        .enumerate()
        .find_map(|(index, chunk)| {
            chunk
                .iter()
                .any(|candidate| *candidate == keysym)
                .then_some(min.saturating_add(index as u8))
        })
}

fn find_all_keycodes(conn: &RustConnection, keysyms: &[u32]) -> Vec<Keycode> {
    let min = conn.setup().min_keycode;
    let max = conn.setup().max_keycode;
    let count = max.saturating_sub(min).saturating_add(1);
    let Some(reply) = conn
        .get_keyboard_mapping(min, count)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
    else {
        return Vec::new();
    };

    let stride = reply.keysyms_per_keycode as usize;
    let targets = keysyms.iter().copied().collect::<BTreeSet<_>>();
    let mut result = BTreeSet::new();

    for (index, chunk) in reply.keysyms.chunks(stride).enumerate() {
        if chunk.iter().any(|candidate| targets.contains(candidate)) {
            result.insert(min.saturating_add(index as u8));
        }
    }

    result.into_iter().collect()
}

fn numlock_mask(conn: &RustConnection) -> Result<ModMask> {
    let Some(numlock_keycode) = find_keycode(conn, KEYSYM_NUM_LOCK) else {
        return Ok(ModMask::from(0u16));
    };

    let reply = conn.get_modifier_mapping()?.reply()?;
    let per_modifier = reply.keycodes_per_modifier() as usize;

    for index in 0..8usize {
        let start = index * per_modifier;
        let end = start + per_modifier;
        if reply.keycodes[start..end].contains(&numlock_keycode) {
            return Ok(match index {
                0 => ModMask::SHIFT,
                1 => ModMask::LOCK,
                2 => ModMask::CONTROL,
                3 => ModMask::M1,
                4 => ModMask::M2,
                5 => ModMask::M3,
                6 => ModMask::M4,
                7 => ModMask::M5,
                _ => ModMask::from(0u16),
            });
        }
    }

    Ok(ModMask::from(0u16))
}

fn unique_masks(masks: [ModMask; 4]) -> Vec<ModMask> {
    let mut unique = BTreeSet::new();
    for mask in masks {
        unique.insert(u16::from(mask));
    }
    unique.into_iter().map(ModMask::from).collect()
}

fn launch_command(command: &[&str]) -> Result<()> {
    let Some((program, args)) = command.split_first() else {
        return Err(anyhow!("refusing to launch an empty command"));
    };

    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("failed to launch {}", program))?;
    Ok(())
}
