use anyhow::{Context, Result};
use std::sync::mpsc::Sender;

use x11rb::COPY_DEPTH_FROM_PARENT;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xfixes;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt, CreateWindowAux, EventMask, Property, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use crate::model::{CapturedItem, MAX_CAPTURE_BYTES};

#[derive(Clone, Copy, Debug)]
struct Atoms {
    clipboard: Atom,
    property: Atom,
    targets: Atom,
    atom: Atom,
    incr: Atom,
    utf8_string: Atom,
    string: Atom,
    text: Atom,
    text_plain: Atom,
    text_plain_utf8: Atom,
    text_uri_list: Atom,
    gnome_copied_files: Atom,
    image_png: Atom,
    image_jpeg: Atom,
    image_webp: Atom,
    image_gif: Atom,
    image_bmp: Atom,
    image_tiff: Atom,
    text_html: Atom,
    net_active_window: Atom,
    net_wm_name: Atom,
    wm_name: Atom,
    wm_class: Atom,
}

#[derive(Debug)]
struct SelectionPayload {
    actual_type: Atom,
    format: u8,
    data: Vec<u8>,
}

pub fn run_monitor(tx: Sender<CapturedItem>) -> Result<()> {
    let mut monitor = X11Monitor::new()?;
    monitor.run(tx)
}

struct X11Monitor {
    conn: RustConnection,
    root: Window,
    window: Window,
    atoms: Atoms,
}

impl X11Monitor {
    fn new() -> Result<Self> {
        let (conn, screen_num) = RustConnection::connect(None)?;
        let screen = &conn.setup().roots[screen_num];
        let root = screen.root;
        let window = conn.generate_id()?;

        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            screen.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?
        .check()?;

        let atoms = Atoms {
            clipboard: intern_atom(&conn, "CLIPBOARD")?,
            property: intern_atom(&conn, "FASTCLIP_DATA")?,
            targets: intern_atom(&conn, "TARGETS")?,
            atom: Atom::from(AtomEnum::ATOM),
            incr: intern_atom(&conn, "INCR")?,
            utf8_string: intern_atom(&conn, "UTF8_STRING")?,
            string: Atom::from(AtomEnum::STRING),
            text: intern_atom(&conn, "TEXT")?,
            text_plain: intern_atom(&conn, "text/plain")?,
            text_plain_utf8: intern_atom(&conn, "text/plain;charset=utf-8")?,
            text_uri_list: intern_atom(&conn, "text/uri-list")?,
            gnome_copied_files: intern_atom(&conn, "x-special/gnome-copied-files")?,
            image_png: intern_atom(&conn, "image/png")?,
            image_jpeg: intern_atom(&conn, "image/jpeg")?,
            image_webp: intern_atom(&conn, "image/webp")?,
            image_gif: intern_atom(&conn, "image/gif")?,
            image_bmp: intern_atom(&conn, "image/bmp")?,
            image_tiff: intern_atom(&conn, "image/tiff")?,
            text_html: intern_atom(&conn, "text/html")?,
            net_active_window: intern_atom(&conn, "_NET_ACTIVE_WINDOW")?,
            net_wm_name: intern_atom(&conn, "_NET_WM_NAME")?,
            wm_name: intern_atom(&conn, "WM_NAME")?,
            wm_class: intern_atom(&conn, "WM_CLASS")?,
        };

        xfixes::query_version(&conn, 5, 0)?.reply()?;
        xfixes::select_selection_input(
            &conn,
            screen.root,
            atoms.clipboard,
            xfixes::SelectionEventMask::SET_SELECTION_OWNER
                | xfixes::SelectionEventMask::SELECTION_CLIENT_CLOSE
                | xfixes::SelectionEventMask::SELECTION_WINDOW_DESTROY,
        )?
        .check()?;
        conn.flush()?;

        Ok(Self {
            conn,
            root,
            window,
            atoms,
        })
    }

    fn run(&mut self, tx: Sender<CapturedItem>) -> Result<()> {
        loop {
            let event = self.conn.wait_for_event()?;
            if let Event::XfixesSelectionNotify(selection) = event {
                if selection.selection != self.atoms.clipboard || selection.owner == 0 {
                    continue;
                }

                if let Some(item) = self.capture_current(selection.timestamp)? {
                    let _ = tx.send(item);
                }
            }
        }
    }

    fn capture_current(&mut self, timestamp: u32) -> Result<Option<CapturedItem>> {
        let offered = self.read_target_atoms(timestamp).unwrap_or_default();
        let file_targets = self.file_targets();
        let image_targets = self.image_targets();
        let text_targets = self.text_targets();
        let groups = [
            file_targets.as_slice(),
            image_targets.as_slice(),
            text_targets.as_slice(),
        ];

        for group in groups {
            for (atom, name) in group.iter().copied() {
                if !offered.is_empty() && !offered.contains(&atom) {
                    continue;
                }
                if let Some(item) = self.capture_target(atom, name, timestamp)? {
                    return Ok(Some(item));
                }
            }
        }

        Ok(None)
    }

    fn capture_target(
        &mut self,
        atom: Atom,
        name: &str,
        timestamp: u32,
    ) -> Result<Option<CapturedItem>> {
        let Some(payload) = self.request_selection(atom, timestamp)? else {
            return Ok(None);
        };

        if payload.data.is_empty() {
            return Ok(None);
        }

        if payload.actual_type != atom
            && !(atom == self.atoms.targets && payload.actual_type == self.atoms.atom)
        {
            return Ok(None);
        }

        let (source_app, source_title) = self.capture_source_context();
        Ok(CapturedItem::from_target_with_source(
            name,
            payload.data,
            &source_app,
            &source_title,
        ))
    }

    fn capture_source_context(&self) -> (String, String) {
        let Some(window) = self.active_window().ok().flatten() else {
            return (String::new(), String::new());
        };

        let source_app = self.read_window_class(window).unwrap_or_default();
        let source_title = self.read_window_title(window).unwrap_or_default();
        (source_app, source_title)
    }

    fn active_window(&self) -> Result<Option<Window>> {
        let reply = self
            .conn
            .get_property(
                false,
                self.root,
                self.atoms.net_active_window,
                AtomEnum::WINDOW,
                0,
                1,
            )?
            .reply()?;

        let Some(mut values) = reply.value32() else {
            return Ok(None);
        };

        Ok(values.next().map(Window::from))
    }

    fn read_window_class(&self, window: Window) -> Result<String> {
        let reply = self
            .conn
            .get_property(false, window, self.atoms.wm_class, AtomEnum::STRING, 0, 256)?
            .reply()?;

        if reply.value.is_empty() {
            return Ok(String::new());
        }

        let mut parts = reply
            .value
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
            .filter_map(|part| String::from_utf8(part.to_vec()).ok());

        Ok(parts.nth(1).or_else(|| parts.next()).unwrap_or_default())
    }

    fn read_window_title(&self, window: Window) -> Result<String> {
        for property in [self.atoms.net_wm_name, self.atoms.wm_name] {
            let reply = self
                .conn
                .get_property(false, window, property, AtomEnum::ANY, 0, 2048)?
                .reply()?;
            if reply.value.is_empty() {
                continue;
            }

            if let Ok(text) = String::from_utf8(reply.value) {
                let trimmed = text.trim_matches(char::from(0)).trim().to_string();
                if !trimmed.is_empty() {
                    return Ok(trimmed);
                }
            }
        }

        Ok(String::new())
    }

    fn read_target_atoms(&mut self, timestamp: u32) -> Result<Vec<Atom>> {
        let Some(payload) = self.request_selection(self.atoms.targets, timestamp)? else {
            return Ok(Vec::new());
        };

        if payload.actual_type != self.atoms.atom || payload.format != 32 {
            return Ok(Vec::new());
        }

        let atoms = payload
            .data
            .chunks_exact(4)
            .map(|chunk| Atom::from(u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])))
            .collect::<Vec<_>>();

        Ok(atoms)
    }

    fn request_selection(
        &mut self,
        target: Atom,
        timestamp: u32,
    ) -> Result<Option<SelectionPayload>> {
        self.conn
            .convert_selection(
                self.window,
                self.atoms.clipboard,
                target,
                self.atoms.property,
                timestamp,
            )?
            .check()?;
        self.conn.flush()?;

        loop {
            match self.conn.wait_for_event()? {
                Event::SelectionNotify(event)
                    if event.requestor == self.window
                        && event.selection == self.atoms.clipboard
                        && event.target == target =>
                {
                    if event.property == Atom::from(AtomEnum::NONE) {
                        return Ok(None);
                    }

                    let reply = self
                        .conn
                        .get_property(
                            false,
                            self.window,
                            self.atoms.property,
                            AtomEnum::NONE,
                            0,
                            u32::MAX,
                        )?
                        .reply()?;

                    if reply.type_ == self.atoms.incr {
                        self.conn
                            .delete_property(self.window, self.atoms.property)?
                            .check()?;
                        self.conn.flush()?;
                        return self.read_incremental_selection();
                    }

                    let payload = SelectionPayload {
                        actual_type: reply.type_,
                        format: reply.format,
                        data: if reply.value.len() > MAX_CAPTURE_BYTES {
                            Vec::new()
                        } else {
                            reply.value
                        },
                    };

                    self.conn
                        .delete_property(self.window, self.atoms.property)?
                        .check()?;
                    self.conn.flush()?;
                    return Ok(Some(payload));
                }
                _ => {}
            }
        }
    }

    fn read_incremental_selection(&mut self) -> Result<Option<SelectionPayload>> {
        let mut data = Vec::new();
        let mut actual_type = Atom::from(AtomEnum::NONE);
        let mut format = 8u8;
        let mut overflowed = false;

        loop {
            match self.conn.wait_for_event()? {
                Event::PropertyNotify(event)
                    if event.window == self.window
                        && event.atom == self.atoms.property
                        && event.state == Property::NEW_VALUE =>
                {
                    let reply = self
                        .conn
                        .get_property(
                            true,
                            self.window,
                            self.atoms.property,
                            AtomEnum::NONE,
                            0,
                            u32::MAX,
                        )?
                        .reply()?;

                    if reply.value.is_empty() {
                        break;
                    }

                    if actual_type == Atom::from(AtomEnum::NONE) {
                        actual_type = reply.type_;
                        format = reply.format;
                    }

                    if !overflowed {
                        if data.len() + reply.value.len() > MAX_CAPTURE_BYTES {
                            overflowed = true;
                            data.clear();
                        } else {
                            data.extend_from_slice(&reply.value);
                        }
                    }
                }
                _ => {}
            }
        }

        self.conn
            .delete_property(self.window, self.atoms.property)?
            .check()?;
        self.conn.flush()?;

        if overflowed || data.is_empty() {
            return Ok(None);
        }

        Ok(Some(SelectionPayload {
            actual_type,
            format,
            data,
        }))
    }

    fn file_targets(&self) -> [(Atom, &'static str); 2] {
        [
            (
                self.atoms.gnome_copied_files,
                "x-special/gnome-copied-files",
            ),
            (self.atoms.text_uri_list, "text/uri-list"),
        ]
    }

    fn image_targets(&self) -> [(Atom, &'static str); 6] {
        [
            (self.atoms.image_png, "image/png"),
            (self.atoms.image_jpeg, "image/jpeg"),
            (self.atoms.image_webp, "image/webp"),
            (self.atoms.image_gif, "image/gif"),
            (self.atoms.image_bmp, "image/bmp"),
            (self.atoms.image_tiff, "image/tiff"),
        ]
    }

    fn text_targets(&self) -> [(Atom, &'static str); 6] {
        [
            (self.atoms.utf8_string, "UTF8_STRING"),
            (self.atoms.text_plain_utf8, "text/plain;charset=utf-8"),
            (self.atoms.text_plain, "text/plain"),
            (self.atoms.string, "STRING"),
            (self.atoms.text, "TEXT"),
            (self.atoms.text_html, "text/html"),
        ]
    }
}

fn intern_atom(conn: &RustConnection, name: &str) -> Result<Atom> {
    conn.intern_atom(false, name.as_bytes())?
        .reply()
        .map(|reply| reply.atom)
        .with_context(|| format!("failed to intern atom {name}"))
}
