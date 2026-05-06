use anyhow::{Context, Result, anyhow};
use fastclip::db::HistoryDb;
use fastclip::model::{HistoryItem, StoredItem, kind_tag};
use fastclip::paths::AppPaths;
use fastclip::preview::human_size;
use fastclip::protocol::{Request, Response, send_request};
use gdk::ModifierType;
use gdk::keys::constants;
use gdk_pixbuf::prelude::*;
use gdk_pixbuf::{InterpType, Pixbuf, PixbufLoader};
use glib::{ControlFlow, Propagation, timeout_add_local};
use gtk::prelude::*;
use gtk::{
    Align, Box as GtkBox, CssProvider, Entry, Image, Label, ListBox, ListBoxRow, Orientation,
    PolicyType, Revealer, RevealerTransitionType, ScrolledWindow, SelectionMode, Stack,
    StackTransitionType, StyleContext, TextView, Window, WindowPosition, WindowType,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

const MENU_LIMIT: usize = 120;
const COMPACT_WIDTH: i32 = 780;
const COMPACT_HEIGHT: i32 = 360;
const EXPANDED_WIDTH: i32 = 1220;
const EXPANDED_HEIGHT: i32 = 760;
const COMPACT_LIST_HEIGHT: i32 = 220;
const EXPANDED_LIST_HEIGHT: i32 = 500;
const ROW_THUMB_WIDTH: i32 = 92;
const ROW_THUMB_HEIGHT: i32 = 64;
const DETAIL_PREVIEW_WIDTH: i32 = 500;
const DETAIL_PREVIEW_HEIGHT: i32 = 360;
const DETAIL_TEXT_LIMIT: usize = 4000;
const ANIMATION_STEPS: i32 = 12;

#[derive(Clone)]
struct PickerState {
    db: Rc<HistoryDb>,
    all_items: Rc<Vec<HistoryItem>>,
    filtered_items: Rc<RefCell<Vec<HistoryItem>>>,
    row_images: Rc<RefCell<HashMap<i64, Option<Pixbuf>>>>,
    detail_images: Rc<RefCell<HashMap<i64, Option<Pixbuf>>>>,
}

#[derive(Clone)]
struct DetailWidgets {
    title: Label,
    meta: Label,
    stack: Stack,
    placeholder: Label,
    text: TextView,
    image: Image,
    hint: Label,
}

fn main() -> Result<()> {
    match env::args().nth(1).as_deref() {
        Some("--help") | Some("-h") => {
            println!(
                "Usage: fastclip-menu\n\nOpens the cyberpunk clipboard picker and starts fastclipd if needed."
            );
            return Ok(());
        }
        Some("--version") | Some("-V") => {
            println!("fastclip-menu {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some(other) => return Err(anyhow!("unknown argument: {other}")),
        None => {}
    }

    let paths = AppPaths::discover()?;
    ensure_daemon(&paths)?;

    let Response::List { items } =
        send_request(&paths.socket_path, &Request::List { limit: MENU_LIMIT })?
    else {
        return Err(anyhow!("daemon returned an unexpected response"));
    };

    if items.is_empty() {
        return Ok(());
    }

    let db = Rc::new(HistoryDb::open(&paths.db_path)?);

    gtk::init().context("failed to initialize GTK")?;
    install_css()?;
    show_picker(paths, db, items)?;
    gtk::main();
    Ok(())
}

fn ensure_daemon(paths: &AppPaths) -> Result<()> {
    if matches!(
        send_request(&paths.socket_path, &Request::Ping),
        Ok(Response::Pong)
    ) {
        return Ok(());
    }

    let daemon_path = daemon_binary_path()?;
    Command::new(daemon_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("failed to start fastclipd")?;

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if matches!(
            send_request(&paths.socket_path, &Request::Ping),
            Ok(Response::Pong)
        ) {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }

    Err(anyhow!("fastclipd did not become ready in time"))
}

fn show_picker(paths: AppPaths, db: Rc<HistoryDb>, items: Vec<HistoryItem>) -> Result<()> {
    let window = Window::new(WindowType::Toplevel);
    window.set_title("fastclip");
    window.set_position(WindowPosition::CenterAlways);
    window.set_default_size(COMPACT_WIDTH, COMPACT_HEIGHT);
    window.set_resizable(false);
    window.set_decorated(false);
    window.set_skip_taskbar_hint(true);
    window.set_skip_pager_hint(true);
    window.set_keep_above(true);
    window.set_modal(true);
    window.set_type_hint(gdk::WindowTypeHint::Dialog);

    if let Some(screen) = gtk::prelude::WidgetExt::screen(&window) {
        if let Some(visual) = screen.rgba_visual() {
            window.set_visual(Some(&visual));
        }
    }

    window.style_context().add_class("fastclip-window");

    let state = PickerState {
        db,
        all_items: Rc::new(items),
        filtered_items: Rc::new(RefCell::new(Vec::new())),
        row_images: Rc::new(RefCell::new(HashMap::new())),
        detail_images: Rc::new(RefCell::new(HashMap::new())),
    };
    let expanded = Rc::new(Cell::new(false));

    let shell = GtkBox::new(Orientation::Vertical, 0);
    shell.style_context().add_class("fastclip-shell");

    let content = GtkBox::new(Orientation::Vertical, 14);
    content.set_margin_top(18);
    content.set_margin_bottom(18);
    content.set_margin_start(18);
    content.set_margin_end(18);

    let header = GtkBox::new(Orientation::Horizontal, 12);

    let title_box = GtkBox::new(Orientation::Vertical, 4);
    let title = Label::new(Some("FASTCLIP"));
    title.set_halign(Align::Start);
    title.style_context().add_class("fastclip-title");

    let subtitle = Label::new(Some(
        "Search text, files, or screenshots. Image entries render live previews and restore instantly.",
    ));
    subtitle.set_halign(Align::Start);
    subtitle.set_line_wrap(true);
    subtitle.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
    subtitle.set_max_width_chars(72);
    subtitle.style_context().add_class("fastclip-subtitle");

    title_box.pack_start(&title, false, false, 0);
    title_box.pack_start(&subtitle, false, false, 0);

    let mode_hint = Label::new(Some("Alt+Enter reveals the neon preview pane"));
    mode_hint.set_halign(Align::End);
    mode_hint.set_hexpand(true);
    mode_hint.style_context().add_class("fastclip-mode-hint");

    header.pack_start(&title_box, true, true, 0);
    header.pack_start(&mode_hint, false, false, 0);

    let entry = Entry::new();
    entry.set_placeholder_text(Some("Filter clipboard history"));
    entry.style_context().add_class("fastclip-entry");

    let body = GtkBox::new(Orientation::Horizontal, 18);

    let left_column = GtkBox::new(Orientation::Vertical, 10);
    left_column.set_hexpand(true);
    left_column.set_vexpand(true);

    let list = ListBox::new();
    list.set_selection_mode(SelectionMode::Single);
    list.set_activate_on_single_click(false);
    list.style_context().add_class("fastclip-list");

    let scroll = ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
    scroll.set_min_content_height(COMPACT_LIST_HEIGHT);
    scroll.add(&list);
    scroll.style_context().add_class("fastclip-scroll");

    let footer = Label::new(None);
    footer.set_halign(Align::Start);
    footer.style_context().add_class("fastclip-footer");

    left_column.pack_start(&scroll, true, true, 0);
    left_column.pack_start(&footer, false, false, 0);

    let detail_revealer = Revealer::new();
    detail_revealer.set_transition_type(RevealerTransitionType::SlideLeft);
    detail_revealer.set_transition_duration(190);
    detail_revealer.set_reveal_child(false);

    let detail_shell = GtkBox::new(Orientation::Vertical, 12);
    detail_shell.set_size_request(390, -1);
    detail_shell
        .style_context()
        .add_class("fastclip-detail-shell");

    let detail_title = Label::new(Some("Neural Preview"));
    detail_title.set_xalign(0.0);
    detail_title.set_line_wrap(true);
    detail_title.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
    detail_title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    detail_title.set_lines(2);
    detail_title.set_max_width_chars(40);
    detail_title
        .style_context()
        .add_class("fastclip-detail-title");

    let detail_meta = Label::new(Some("Select an item to inspect its payload."));
    detail_meta.set_xalign(0.0);
    detail_meta
        .style_context()
        .add_class("fastclip-detail-meta");

    let preview_stack = Stack::new();
    preview_stack.set_transition_type(StackTransitionType::Crossfade);
    preview_stack.set_transition_duration(180);
    preview_stack
        .style_context()
        .add_class("fastclip-detail-stack");
    preview_stack.set_size_request(DETAIL_PREVIEW_WIDTH, DETAIL_PREVIEW_HEIGHT);

    let placeholder = Label::new(Some(
        "Expanded mode turns the clipboard into a preview deck. Pick an image to see a live render or a text item to inspect the real payload.",
    ));
    placeholder.set_xalign(0.0);
    placeholder.set_line_wrap(true);
    placeholder.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
    placeholder.set_max_width_chars(48);
    placeholder
        .style_context()
        .add_class("fastclip-detail-placeholder");
    preview_stack.add_named(&placeholder, "placeholder");

    let text_scroll = ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    text_scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
    text_scroll.set_min_content_width(DETAIL_PREVIEW_WIDTH);
    text_scroll
        .style_context()
        .add_class("fastclip-detail-text-scroll");

    let detail_text = TextView::new();
    detail_text.set_editable(false);
    detail_text.set_cursor_visible(false);
    detail_text.set_wrap_mode(gtk::WrapMode::WordChar);
    detail_text.set_left_margin(8);
    detail_text.set_right_margin(8);
    detail_text.set_top_margin(8);
    detail_text.set_bottom_margin(8);
    detail_text
        .style_context()
        .add_class("fastclip-detail-text");
    text_scroll.add(&detail_text);
    preview_stack.add_named(&text_scroll, "text");

    let image_box = GtkBox::new(Orientation::Vertical, 0);
    image_box.set_halign(Align::Center);
    image_box.set_valign(Align::Center);
    image_box
        .style_context()
        .add_class("fastclip-detail-image-box");

    let detail_image = Image::new();
    detail_image.set_halign(Align::Center);
    detail_image.set_valign(Align::Center);
    detail_image
        .style_context()
        .add_class("fastclip-detail-image");
    image_box.pack_start(&detail_image, true, true, 0);
    preview_stack.add_named(&image_box, "image");

    let detail_hint = Label::new(Some(
        "Enter restores the selected payload. Alt+Enter collapses or expands the preview pane.",
    ));
    detail_hint.set_xalign(0.0);
    detail_hint.set_line_wrap(true);
    detail_hint.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
    detail_hint.set_max_width_chars(48);
    detail_hint
        .style_context()
        .add_class("fastclip-detail-hint");

    detail_shell.pack_start(&detail_title, false, false, 0);
    detail_shell.pack_start(&detail_meta, false, false, 0);
    detail_shell.pack_start(&preview_stack, true, true, 0);
    detail_shell.pack_start(&detail_hint, false, false, 0);
    detail_revealer.add(&detail_shell);

    body.pack_start(&left_column, true, true, 0);
    body.pack_start(&detail_revealer, false, false, 0);

    content.pack_start(&header, false, false, 0);
    content.pack_start(&entry, false, false, 0);
    content.pack_start(&body, true, true, 0);
    shell.pack_start(&content, true, true, 0);
    window.add(&shell);

    let details = DetailWidgets {
        title: detail_title,
        meta: detail_meta,
        stack: preview_stack,
        placeholder,
        text: detail_text,
        image: detail_image,
        hint: detail_hint,
    };

    render_rows(&list, &footer, &details, &state, expanded.get(), "");

    {
        let list = list.clone();
        let footer = footer.clone();
        let details = details.clone();
        let state = state.clone();
        let expanded = expanded.clone();
        entry.connect_changed(move |entry| {
            render_rows(
                &list,
                &footer,
                &details,
                &state,
                expanded.get(),
                entry.text().as_str(),
            );
        });
    }

    {
        let details = details.clone();
        let state = state.clone();
        let scroll = scroll.clone();
        list.connect_row_selected(move |list, _| {
            refresh_details(list, &state, &details);
            if let Some(row) = list.selected_row() {
                scroll_row_into_view(&scroll, &row);
            }
        });
    }

    {
        let window = window.clone();
        let list = list.clone();
        let scroll = scroll.clone();
        let footer = footer.clone();
        let mode_hint = mode_hint.clone();
        let detail_revealer = detail_revealer.clone();
        let state = state.clone();
        let paths = paths.clone();
        let expanded = expanded.clone();
        entry.connect_key_press_event(move |_, event| {
            handle_key_event(
                &window,
                &list,
                &scroll,
                &footer,
                &mode_hint,
                &detail_revealer,
                &state,
                &paths,
                &expanded,
                event,
            )
        });
    }

    {
        let window = window.clone();
        let list = list.clone();
        let scroll = scroll.clone();
        let footer = footer.clone();
        let mode_hint = mode_hint.clone();
        let detail_revealer = detail_revealer.clone();
        let state = state.clone();
        let paths = paths.clone();
        let expanded = expanded.clone();
        list.clone().connect_key_press_event(move |_, event| {
            handle_key_event(
                &window,
                &list,
                &scroll,
                &footer,
                &mode_hint,
                &detail_revealer,
                &state,
                &paths,
                &expanded,
                event,
            )
        });
    }

    {
        let window = window.clone();
        let list = list.clone();
        let footer = footer.clone();
        let state = state.clone();
        let paths = paths.clone();
        list.clone().connect_row_activated(move |_, _| {
            if activate_selected(&paths, &list, &state, &footer).is_ok() {
                window.close();
                gtk::main_quit();
            }
        });
    }

    window.connect_delete_event(|_, _| {
        gtk::main_quit();
        Propagation::Proceed
    });

    window.connect_focus_out_event(|window, _| {
        window.close();
        gtk::main_quit();
        Propagation::Proceed
    });

    window.show_all();
    details.stack.set_visible_child_name("placeholder");
    entry.grab_focus();
    animate_window_in(&window);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn handle_key_event(
    window: &Window,
    list: &ListBox,
    scroll: &ScrolledWindow,
    footer: &Label,
    mode_hint: &Label,
    detail_revealer: &Revealer,
    state: &PickerState,
    paths: &AppPaths,
    expanded: &Rc<Cell<bool>>,
    event: &gdk::EventKey,
) -> Propagation {
    if event.state().contains(ModifierType::MOD1_MASK)
        && matches!(event.keyval(), constants::Return | constants::KP_Enter)
    {
        let next = !expanded.get();
        expanded.set(next);
        detail_revealer.set_reveal_child(next);
        scroll.set_min_content_height(if next {
            EXPANDED_LIST_HEIGHT
        } else {
            COMPACT_LIST_HEIGHT
        });
        mode_hint.set_text(if next {
            "Alt+Enter collapses the neon preview pane"
        } else {
            "Alt+Enter reveals the neon preview pane"
        });
        update_footer(footer, state.filtered_items.borrow().len(), next);
        animate_resize(
            window,
            if next {
                (COMPACT_WIDTH, COMPACT_HEIGHT)
            } else {
                (EXPANDED_WIDTH, EXPANDED_HEIGHT)
            },
            if next {
                (EXPANDED_WIDTH, EXPANDED_HEIGHT)
            } else {
                (COMPACT_WIDTH, COMPACT_HEIGHT)
            },
        );
        return Propagation::Stop;
    }

    match event.keyval() {
        constants::Escape => {
            window.close();
            gtk::main_quit();
            Propagation::Stop
        }
        constants::Down => {
            move_selection(list, 1);
            Propagation::Stop
        }
        constants::Up => {
            move_selection(list, -1);
            Propagation::Stop
        }
        constants::Page_Down => {
            move_selection(list, 6);
            Propagation::Stop
        }
        constants::Page_Up => {
            move_selection(list, -6);
            Propagation::Stop
        }
        constants::Return | constants::KP_Enter => {
            if activate_selected(paths, list, state, footer).is_ok() {
                window.close();
                gtk::main_quit();
            }
            Propagation::Stop
        }
        _ => Propagation::Proceed,
    }
}

fn render_rows(
    list: &ListBox,
    footer: &Label,
    details: &DetailWidgets,
    state: &PickerState,
    expanded: bool,
    query: &str,
) {
    let query = query.trim().to_lowercase();
    let visible = state
        .all_items
        .iter()
        .filter(|item| matches_query(item, &query))
        .cloned()
        .collect::<Vec<_>>();

    for child in list.children() {
        list.remove(&child);
    }

    *state.filtered_items.borrow_mut() = visible;

    for item in state.filtered_items.borrow().iter() {
        list.add(&build_row(item, state));
    }

    update_footer(footer, state.filtered_items.borrow().len(), expanded);

    if let Some(row) = list.row_at_index(0) {
        list.select_row(Some(&row));
        row.grab_focus();
    }

    refresh_details(list, state, details);
    list.show_all();
}

fn build_row(item: &HistoryItem, state: &PickerState) -> ListBoxRow {
    let row = ListBoxRow::new();
    row.style_context().add_class("fastclip-row");

    let outer = GtkBox::new(Orientation::Horizontal, 12);
    outer.set_margin_top(6);
    outer.set_margin_bottom(6);
    outer.set_margin_start(12);
    outer.set_margin_end(12);

    let accent = GtkBox::new(Orientation::Vertical, 0);
    accent.set_size_request(4, -1);
    accent.style_context().add_class("fastclip-row-accent");

    let visual = GtkBox::new(Orientation::Vertical, 0);
    visual.set_size_request(ROW_THUMB_WIDTH, ROW_THUMB_HEIGHT);
    visual.set_halign(Align::Start);
    visual.set_valign(Align::Center);
    visual.style_context().add_class("fastclip-thumb-frame");

    if let Some(pixbuf) = row_thumbnail_for_item(state, item) {
        let image = Image::from_pixbuf(Some(&pixbuf));
        image.set_halign(Align::Center);
        image.set_valign(Align::Center);
        visual.pack_start(&image, true, true, 0);
    } else {
        let fallback = Label::new(Some(&kind_tag(item.kind.as_str()).to_uppercase()));
        fallback.set_halign(Align::Center);
        fallback.set_valign(Align::Center);
        fallback
            .style_context()
            .add_class("fastclip-thumb-fallback");
        visual.pack_start(&fallback, true, true, 0);
    }

    let text_box = GtkBox::new(Orientation::Vertical, 4);

    let preview = Label::new(Some(&item.preview));
    preview.set_xalign(0.0);
    preview.set_line_wrap(false);
    preview.set_ellipsize(gtk::pango::EllipsizeMode::End);
    preview.set_max_width_chars(72);
    preview.style_context().add_class("fastclip-preview");

    let meta = Label::new(Some(&format!(
        "#{}  •  {}  •  {}",
        item.id,
        item.kind,
        human_size(item.size_bytes)
    )));
    meta.set_xalign(0.0);
    meta.style_context().add_class("fastclip-meta");

    text_box.pack_start(&preview, false, false, 0);
    text_box.pack_start(&meta, false, false, 0);

    outer.pack_start(&accent, false, false, 0);
    outer.pack_start(&visual, false, false, 0);
    outer.pack_start(&text_box, true, true, 0);
    row.add(&outer);
    row
}

fn row_thumbnail_for_item(state: &PickerState, item: &HistoryItem) -> Option<Pixbuf> {
    if item.kind != "image" {
        return None;
    }

    if let Some(cached) = state.row_images.borrow().get(&item.id).cloned() {
        return cached;
    }

    let pixbuf = state
        .db
        .get_item(item.id)
        .ok()
        .flatten()
        .and_then(|stored| {
            load_scaled_pixbuf(&stored.data, ROW_THUMB_WIDTH, ROW_THUMB_HEIGHT).ok()
        });

    state
        .row_images
        .borrow_mut()
        .insert(item.id, pixbuf.clone());
    pixbuf
}

fn refresh_details(list: &ListBox, state: &PickerState, details: &DetailWidgets) {
    let Some(index) = list.selected_row().map(|row| row.index() as usize) else {
        details.title.set_text("Neural Preview");
        details.meta.set_text("Nothing is selected yet.");
        details.placeholder.set_text(
            "Expanded mode turns the clipboard into a preview deck. Pick an image to see a live render or a text item to inspect the real payload.",
        );
        set_detail_text(
            &details.text,
            "Move through the history rail to inspect the full payload here.",
        );
        details.hint.set_text(
            "Enter restores the selected payload. Alt+Enter collapses or expands the preview pane.",
        );
        details.stack.set_visible_child_name("placeholder");
        return;
    };

    let Some(item) = state.filtered_items.borrow().get(index).cloned() else {
        return;
    };

    details.title.set_text(&item.preview);
    details.meta.set_text(&format!(
        "{}  •  {}  •  history entry #{}",
        item.kind,
        human_size(item.size_bytes),
        item.id
    ));

    match state.db.get_item(item.id) {
        Ok(Some(stored)) => {
            if item.kind == "image" {
                if let Some(pixbuf) = detail_pixbuf_for_item(state, &item, &stored) {
                    details.image.set_from_pixbuf(Some(&pixbuf));
                    details
                        .hint
                        .set_text("Image payload preview is scaled to fit. Enter restores the original bitmap to the clipboard.");
                    details.stack.set_visible_child_name("image");
                } else {
                    set_detail_text(
                        &details.text,
                        "The image payload was captured successfully, but GTK could not decode a preview for it. Restoring the clipboard item will still preserve the original bytes.",
                    );
                    details
                        .hint
                        .set_text("Preview failed gracefully. Enter still restores the original image payload.");
                    details.stack.set_visible_child_name("text");
                }
            } else {
                set_detail_text(&details.text, &detail_text_from_item(&item, &stored));
                details
                    .hint
                    .set_text("Text, HTML, file lists, and URIs show the captured payload directly. Enter restores the exact original target.");
                details.stack.set_visible_child_name("text");
            }
        }
        Ok(None) => {
            details
                .placeholder
                .set_text("This history entry is no longer available in the backing store.");
            details
                .hint
                .set_text("The daemon could not find the selected entry on disk.");
            details.stack.set_visible_child_name("placeholder");
        }
        Err(err) => {
            details.placeholder.set_text(&format!(
                "Preview loading failed: {}",
                err.to_string().replace('\n', " ")
            ));
            details.hint.set_text(
                "The clipboard history database could not be read for the selected entry.",
            );
            details.stack.set_visible_child_name("placeholder");
        }
    }
}

fn detail_pixbuf_for_item(
    state: &PickerState,
    item: &HistoryItem,
    stored: &StoredItem,
) -> Option<Pixbuf> {
    if let Some(cached) = state.detail_images.borrow().get(&item.id).cloned() {
        return cached;
    }

    let pixbuf = load_scaled_pixbuf(&stored.data, DETAIL_PREVIEW_WIDTH, DETAIL_PREVIEW_HEIGHT).ok();
    state
        .detail_images
        .borrow_mut()
        .insert(item.id, pixbuf.clone());
    pixbuf
}

fn detail_text_from_item(item: &HistoryItem, stored: &StoredItem) -> String {
    match item.kind.as_str() {
        "files" | "uris" => {
            let text = String::from_utf8_lossy(&stored.data);
            if text.trim().is_empty() {
                "This file-list clipboard entry is empty.".to_string()
            } else {
                truncate_chars(text.as_ref(), DETAIL_TEXT_LIMIT)
            }
        }
        "html" | "text" => {
            let text = String::from_utf8_lossy(&stored.data);
            if text.trim().is_empty() {
                "This text clipboard entry is empty.".to_string()
            } else {
                truncate_chars(text.as_ref(), DETAIL_TEXT_LIMIT)
            }
        }
        _ => format!(
            "Target: {}\n\nBinary payload captured successfully. Enter restores the original clipboard bytes.",
            stored.target
        ),
    }
}

fn load_scaled_pixbuf(data: &[u8], max_width: i32, max_height: i32) -> Result<Pixbuf> {
    let loader = PixbufLoader::new();
    loader
        .write(data)
        .context("failed while decoding image bytes")?;
    loader
        .close()
        .context("failed while finalizing image load")?;

    let pixbuf = loader
        .pixbuf()
        .ok_or_else(|| anyhow!("decoded image did not produce a pixbuf"))?;

    scale_pixbuf_to_fit(&pixbuf, max_width, max_height)
}

fn scale_pixbuf_to_fit(pixbuf: &Pixbuf, max_width: i32, max_height: i32) -> Result<Pixbuf> {
    let width = pixbuf.width();
    let height = pixbuf.height();

    if width <= 0 || height <= 0 {
        return Err(anyhow!("image preview had invalid dimensions"));
    }

    if width <= max_width && height <= max_height {
        return Ok(pixbuf.clone());
    }

    let scale = (max_width as f64 / width as f64).min(max_height as f64 / height as f64);
    let scaled_width = ((width as f64 * scale).round() as i32).max(1);
    let scaled_height = ((height as f64 * scale).round() as i32).max(1);

    pixbuf
        .scale_simple(scaled_width, scaled_height, InterpType::Bilinear)
        .ok_or_else(|| anyhow!("failed to scale image preview"))
}

fn truncate_chars(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;

    for ch in text.chars() {
        if count == limit {
            out.push_str("\n\n[truncated]");
            return out;
        }
        out.push(ch);
        count += 1;
    }

    out
}

fn set_detail_text(view: &TextView, text: &str) {
    if let Some(buffer) = view.buffer() {
        buffer.set_text(text);
    }
}

fn matches_query(item: &HistoryItem, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }

    item.preview.to_lowercase().contains(query)
        || item.kind.to_lowercase().contains(query)
        || item.id.to_string().contains(query)
}

fn move_selection(list: &ListBox, delta: i32) {
    let current_index = list.selected_row().map(|row| row.index()).unwrap_or(-1);
    let row_count = list.children().len() as i32;
    if row_count == 0 {
        return;
    }

    let next = if current_index < 0 {
        0
    } else {
        (current_index + delta).clamp(0, row_count - 1)
    };

    if let Some(row) = list.row_at_index(next) {
        list.select_row(Some(&row));
        row.grab_focus();
    }
}

fn scroll_row_into_view(scroll: &ScrolledWindow, row: &ListBoxRow) {
    let adjustment = scroll.vadjustment();
    let allocation = row.allocation();
    let row_top = allocation.y() as f64;
    let row_bottom = row_top + allocation.height() as f64;
    let current = adjustment.value();
    let page_size = adjustment.page_size();
    let lower = adjustment.lower();
    let upper = adjustment.upper();
    let visible_top = current;
    let visible_bottom = current + page_size;

    let next = if row_top < visible_top {
        row_top
    } else if row_bottom > visible_bottom {
        row_bottom - page_size
    } else {
        return;
    };

    let clamped = next.clamp(lower, (upper - page_size).max(lower));
    adjustment.set_value(clamped);
}

fn activate_selected(
    paths: &AppPaths,
    list: &ListBox,
    state: &PickerState,
    footer: &Label,
) -> Result<()> {
    let index = list
        .selected_row()
        .map(|row| row.index() as usize)
        .ok_or_else(|| anyhow!("no clipboard item selected"))?;

    let id = state
        .filtered_items
        .borrow()
        .get(index)
        .map(|item| item.id)
        .ok_or_else(|| anyhow!("selected clipboard row is out of range"))?;

    match send_request(&paths.socket_path, &Request::Select { id })? {
        Response::Ok => Ok(()),
        Response::Error { message } => {
            footer.set_text(&format!("Clipboard restore failed: {}", message));
            Err(anyhow!(message))
        }
        _ => Err(anyhow!("daemon returned an unexpected response")),
    }
}

fn update_footer(footer: &Label, count: usize, expanded: bool) {
    let items = match count {
        0 => "No matching items".to_string(),
        1 => "1 item ready".to_string(),
        _ => format!("{} items armed", count),
    };

    let mode = if expanded {
        "preview deck live"
    } else {
        "compact rail"
    };

    footer.set_text(&format!(
        "{}  •  {}  •  Alt+Enter toggles the preview pane",
        items, mode
    ));
}

fn animate_window_in(window: &Window) {
    window.set_opacity(0.0);

    let window = window.clone();
    let mut opacity = 0.0f64;
    timeout_add_local(Duration::from_millis(12), move || {
        opacity += 0.14;
        if opacity >= 1.0 {
            window.set_opacity(1.0);
            ControlFlow::Break
        } else {
            window.set_opacity(opacity);
            ControlFlow::Continue
        }
    });
}

fn animate_resize(window: &Window, from: (i32, i32), to: (i32, i32)) {
    let window = window.clone();
    let mut step = 0;

    timeout_add_local(Duration::from_millis(12), move || {
        step += 1;
        let t = step as f64 / ANIMATION_STEPS as f64;
        let eased = 1.0 - (1.0 - t) * (1.0 - t);
        let width = from.0 + ((to.0 - from.0) as f64 * eased).round() as i32;
        let height = from.1 + ((to.1 - from.1) as f64 * eased).round() as i32;
        window.resize(width, height);

        if step >= ANIMATION_STEPS {
            window.resize(to.0, to.1);
            ControlFlow::Break
        } else {
            ControlFlow::Continue
        }
    });
}

fn install_css() -> Result<()> {
    let provider = CssProvider::new();
    provider
        .load_from_data(
            br#"
                .fastclip-window {
                    background: transparent;
                }

                .fastclip-shell {
                    background-color: rgba(8, 12, 24, 0.95);
                    background-image:
                        radial-gradient(circle at top left, rgba(255, 79, 216, 0.14), transparent 34%),
                        radial-gradient(circle at bottom right, rgba(123, 249, 255, 0.12), transparent 38%),
                        linear-gradient(145deg, rgba(18, 24, 46, 0.98), rgba(6, 9, 18, 0.98));
                    border: 1px solid rgba(123, 249, 255, 0.26);
                    border-radius: 28px;
                    box-shadow: 0 26px 88px rgba(0, 0, 0, 0.62), 0 0 32px rgba(126, 94, 255, 0.12);
                }

                .fastclip-title {
                    color: #f8f6ff;
                    font-size: 24px;
                    font-weight: 900;
                    letter-spacing: 0.12em;
                }

                .fastclip-subtitle {
                    color: rgba(206, 219, 255, 0.76);
                    font-size: 12px;
                }

                .fastclip-mode-hint {
                    color: #7bf9ff;
                    background-image: linear-gradient(135deg, rgba(134, 58, 255, 0.32), rgba(38, 211, 255, 0.20));
                    border: 1px solid rgba(123, 249, 255, 0.32);
                    border-radius: 999px;
                    padding: 7px 14px;
                    font-size: 11px;
                    font-weight: 800;
                    box-shadow: 0 0 18px rgba(123, 249, 255, 0.10);
                }

                .fastclip-entry {
                    color: #eff5ff;
                    background-color: rgba(7, 12, 24, 0.90);
                    background-image: linear-gradient(135deg, rgba(255, 79, 216, 0.07), rgba(123, 249, 255, 0.05));
                    border: 1px solid rgba(137, 126, 255, 0.28);
                    border-radius: 18px;
                    padding: 14px 16px;
                    caret-color: #7bf9ff;
                    box-shadow: inset 0 0 0 1px rgba(255, 79, 216, 0.05);
                }

                .fastclip-entry:focus {
                    border-color: rgba(123, 249, 255, 0.78);
                    box-shadow: 0 0 0 2px rgba(123, 249, 255, 0.14), 0 0 22px rgba(123, 249, 255, 0.10);
                }

                .fastclip-scroll,
                .fastclip-list,
                .fastclip-detail-text-scroll {
                    background: transparent;
                    border: none;
                }

                .fastclip-row {
                    background-color: rgba(8, 13, 25, 0.48);
                    border: 1px solid transparent;
                    border-radius: 20px;
                    margin: 0 0 8px 0;
                }

                .fastclip-row:selected,
                .fastclip-row:selected:focus {
                    background-image: linear-gradient(135deg, rgba(255, 79, 216, 0.16), rgba(110, 86, 255, 0.16));
                    border-color: rgba(123, 249, 255, 0.28);
                    box-shadow: 0 0 20px rgba(110, 86, 255, 0.16);
                }

                .fastclip-row-accent {
                    background-image: linear-gradient(to bottom, #ff4fd8, #7bf9ff);
                    border-radius: 999px;
                    min-width: 4px;
                }

                .fastclip-thumb-frame {
                    background-color: rgba(6, 10, 19, 0.92);
                    background-image: linear-gradient(160deg, rgba(27, 38, 71, 0.92), rgba(6, 10, 19, 0.92));
                    border: 1px solid rgba(123, 249, 255, 0.18);
                    border-radius: 16px;
                    padding: 6px;
                    box-shadow: inset 0 0 0 1px rgba(255, 79, 216, 0.04);
                }

                .fastclip-thumb-fallback {
                    color: #9cf8ff;
                    font-size: 11px;
                    font-weight: 900;
                    letter-spacing: 0.12em;
                }

                .fastclip-preview {
                    color: #f5f7ff;
                    font-size: 14px;
                    font-weight: 800;
                }

                .fastclip-meta,
                .fastclip-footer,
                .fastclip-detail-meta,
                .fastclip-detail-hint,
                .fastclip-detail-placeholder {
                    color: rgba(197, 210, 245, 0.70);
                    font-size: 11px;
                }

                .fastclip-detail-shell {
                    background-color: rgba(9, 15, 29, 0.64);
                    background-image: linear-gradient(155deg, rgba(255, 79, 216, 0.06), rgba(123, 249, 255, 0.04));
                    border: 1px solid rgba(255, 79, 216, 0.18);
                    border-radius: 24px;
                    padding: 16px;
                }

                .fastclip-detail-title {
                    color: #fbfcff;
                    font-size: 20px;
                    font-weight: 900;
                }

                .fastclip-detail-stack {
                    background-color: rgba(5, 8, 16, 0.76);
                    background-image: linear-gradient(145deg, rgba(12, 17, 30, 0.92), rgba(6, 9, 17, 0.94));
                    border: 1px solid rgba(123, 249, 255, 0.14);
                    border-radius: 20px;
                    padding: 16px;
                    box-shadow: inset 0 0 0 1px rgba(255, 79, 216, 0.03);
                }

                .fastclip-detail-text {
                    color: #e7efff;
                    font-size: 13px;
                }

                .fastclip-detail-image-box {
                    background: transparent;
                }

                .fastclip-detail-image {
                    background: transparent;
                }
            "#,
        )
        .context("failed to load GTK CSS")?;

    let screen = gdk::Screen::default().ok_or_else(|| anyhow!("no GTK screen available"))?;
    StyleContext::add_provider_for_screen(
        &screen,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    Ok(())
}

fn daemon_binary_path() -> Result<PathBuf> {
    let current = env::current_exe()?;
    let sibling = current.with_file_name("fastclipd");
    if sibling.exists() {
        return Ok(sibling);
    }
    Ok(PathBuf::from("fastclipd"))
}
