use anyhow::{Context, Result, anyhow};
use fastclip::db::HistoryDb;
use fastclip::model::{HistoryItem, StoredItem};
use fastclip::paths::AppPaths;
use fastclip::preview::human_size;
use fastclip::protocol::{Request, Response, send_request};
use gdk::ModifierType;
use gdk::keys::constants;
use gdk_pixbuf::prelude::*;
use gdk_pixbuf::{
    InterpType, Pixbuf, PixbufAnimation, PixbufAnimationIter, PixbufLoader, PixbufRotation,
};
use glib::{ControlFlow, Propagation, timeout_add_local};
use gtk::prelude::*;
use gtk::{
    Align, Box as GtkBox, Button, CssProvider, Entry, EventBox, GestureDrag, Image, Label, ListBox,
    ListBoxRow, Orientation, PolicyType, Revealer, RevealerTransitionType, ScrolledWindow,
    SelectionMode, Stack, StackTransitionType, StyleContext, TextView, Window, WindowPosition,
    WindowType,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MENU_LIMIT: usize = 120;
const COMPACT_WIDTH: i32 = 720;
const COMPACT_HEIGHT: i32 = 420;
const EXPANDED_WIDTH: i32 = 1080;
const EXPANDED_HEIGHT: i32 = 420;
const COMPACT_LIST_HEIGHT: i32 = 320;
const EXPANDED_LIST_HEIGHT: i32 = 320;
const ROW_THUMB_WIDTH: i32 = 92;
const ROW_THUMB_HEIGHT: i32 = 64;
const DETAIL_PREVIEW_WIDTH: i32 = 360;
const DETAIL_PREVIEW_HEIGHT: i32 = 260;
const DETAIL_TEXT_LIMIT: usize = 4000;
const ANIMATION_STEPS: i32 = 12;
const THOROUGH_PREVIEW_MIN_ZOOM: f64 = 0.2;
const THOROUGH_PREVIEW_MAX_ZOOM: f64 = 6.0;

#[derive(Clone)]
struct PickerState {
    db: Rc<HistoryDb>,
    all_items: Rc<Vec<HistoryItem>>,
    filtered_items: Rc<RefCell<Vec<HistoryItem>>>,
    row_images: Rc<RefCell<HashMap<i64, Option<Pixbuf>>>>,
    detail_images: Rc<RefCell<HashMap<i64, Option<Pixbuf>>>>,
    detail_animations: Rc<RefCell<HashMap<i64, Option<PixbufAnimation>>>>,
}

#[derive(Clone)]
struct DetailWidgets {
    shell: GtkBox,
    title: Label,
    meta: Label,
    stack: Stack,
    placeholder: Label,
    text: TextView,
    image: Image,
    image_box: GtkBox,
    action_primary: Label,
    action_secondary: Label,
}

#[derive(Clone, Copy)]
struct EntryStyle {
    badge: &'static str,
    label: &'static str,
    row_class: &'static str,
    thumb_class: &'static str,
    badge_class: &'static str,
}

#[derive(Clone)]
struct ThoroughPreviewWidgets {
    window: Window,
    title: Label,
    meta: Label,
    image: Image,
    scroller: ScrolledWindow,
    zoom: Label,
    status: Label,
    play_button: Button,
    prev_button: Button,
    next_button: Button,
}

struct LoadedMedia {
    item: HistoryItem,
    still: Pixbuf,
    animation: Option<PixbufAnimation>,
    animated: bool,
}

struct ThoroughPreviewState {
    picker: PickerState,
    list: ListBox,
    details: DetailWidgets,
    expanded: Rc<Cell<bool>>,
    paths: AppPaths,
    picker_window: Window,
    media_items: Vec<HistoryItem>,
    current_index: Cell<usize>,
    current_media: RefCell<Option<LoadedMedia>>,
    zoom: Cell<f64>,
    fit_zoom: Cell<f64>,
    fit_mode: Cell<bool>,
    rotation_steps: Cell<u8>,
    playing: Cell<bool>,
    playback_token: Cell<u64>,
    drag_origin: RefCell<Option<(f64, f64)>>,
    animation_iter: RefCell<Option<PixbufAnimationIter>>,
}

const ENTRY_THEME_CLASSES: [&str; 7] = [
    "fastclip-row-image",
    "fastclip-row-gif",
    "fastclip-row-text",
    "fastclip-row-html",
    "fastclip-row-files",
    "fastclip-row-links",
    "fastclip-row-binary",
];

fn main() -> Result<()> {
    match env::args().nth(1).as_deref() {
        Some("--help") | Some("-h") => {
            println!(
                "Usage: fastclip-menu\n\nOpens the clipboard picker and starts fastclipd if needed."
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
        detail_animations: Rc::new(RefCell::new(HashMap::new())),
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

    let title = Label::new(Some("Clipboard"));
    title.set_halign(Align::Start);
    title.style_context().add_class("fastclip-title");

    header.pack_start(&title, true, true, 0);

    let entry = Entry::new();
    entry.set_placeholder_text(Some("Search clipboard"));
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
    detail_shell.set_size_request(360, -1);
    detail_shell
        .style_context()
        .add_class("fastclip-detail-shell");

    let detail_title = Label::new(None);
    detail_title.set_xalign(0.0);
    detail_title.set_line_wrap(true);
    detail_title.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
    detail_title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    detail_title.set_lines(2);
    detail_title.set_max_width_chars(40);
    detail_title
        .style_context()
        .add_class("fastclip-detail-title");

    let detail_meta = Label::new(None);
    detail_meta.set_xalign(0.0);
    detail_meta
        .style_context()
        .add_class("fastclip-detail-meta");

    let detail_actions = GtkBox::new(Orientation::Horizontal, 8);
    detail_actions
        .style_context()
        .add_class("fastclip-detail-actions");

    let action_primary = Label::new(Some("Enter copy"));
    action_primary
        .style_context()
        .add_class("fastclip-detail-pill");
    action_primary
        .style_context()
        .add_class("fastclip-detail-pill-primary");

    let action_secondary = Label::new(Some("Super+Shift+Right deep"));
    action_secondary
        .style_context()
        .add_class("fastclip-detail-pill");
    action_secondary
        .style_context()
        .add_class("fastclip-detail-pill-secondary");

    detail_actions.pack_start(&action_primary, false, false, 0);
    detail_actions.pack_start(&action_secondary, false, false, 0);

    let preview_stack = Stack::new();
    preview_stack.set_transition_type(StackTransitionType::Crossfade);
    preview_stack.set_transition_duration(180);
    preview_stack
        .style_context()
        .add_class("fastclip-detail-stack");
    preview_stack.set_size_request(DETAIL_PREVIEW_WIDTH, DETAIL_PREVIEW_HEIGHT);

    let placeholder = Label::new(Some("No selection"));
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
    detail_text.set_can_focus(false);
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

    detail_shell.pack_start(&detail_title, false, false, 0);
    detail_shell.pack_start(&detail_meta, false, false, 0);
    detail_shell.pack_start(&detail_actions, false, false, 0);
    detail_shell.pack_start(&preview_stack, true, true, 0);
    detail_revealer.add(&detail_shell);

    body.pack_start(&left_column, true, true, 0);
    body.pack_start(&detail_revealer, false, false, 0);

    content.pack_start(&header, false, false, 0);
    content.pack_start(&entry, false, false, 0);
    content.pack_start(&body, true, true, 0);
    shell.pack_start(&content, true, true, 0);
    window.add(&shell);

    let details = DetailWidgets {
        shell: detail_shell.clone(),
        title: detail_title,
        meta: detail_meta,
        stack: preview_stack,
        placeholder,
        text: detail_text,
        image: detail_image,
        image_box,
        action_primary,
        action_secondary,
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
        let expanded = expanded.clone();
        list.connect_row_selected(move |list, _| {
            refresh_details(list, &state, &details, expanded.get());
            if let Some(row) = list.selected_row() {
                scroll_row_into_view(&scroll, &row);
            }
        });
    }

    {
        let window = window.clone();
        let key_window = window.clone();
        let list = list.clone();
        let scroll = scroll.clone();
        let footer = footer.clone();
        let detail_revealer = detail_revealer.clone();
        let details = details.clone();
        let state = state.clone();
        let paths = paths.clone();
        let expanded = expanded.clone();
        window.connect_key_press_event(move |_, event| {
            handle_key_event(
                &key_window,
                &list,
                &scroll,
                &footer,
                &detail_revealer,
                &details,
                &state,
                &paths,
                &expanded,
                false,
                event,
            )
        });
    }

    {
        let window = window.clone();
        let list = list.clone();
        let scroll = scroll.clone();
        let footer = footer.clone();
        let detail_revealer = detail_revealer.clone();
        let details = details.clone();
        let state = state.clone();
        let paths = paths.clone();
        let expanded = expanded.clone();
        entry.connect_key_press_event(move |_, event| {
            handle_key_event(
                &window,
                &list,
                &scroll,
                &footer,
                &detail_revealer,
                &details,
                &state,
                &paths,
                &expanded,
                false,
                event,
            )
        });
    }

    {
        let window = window.clone();
        let list = list.clone();
        let scroll = scroll.clone();
        let footer = footer.clone();
        let detail_revealer = detail_revealer.clone();
        let details = details.clone();
        let state = state.clone();
        let paths = paths.clone();
        let expanded = expanded.clone();
        list.clone().connect_key_press_event(move |_, event| {
            handle_key_event(
                &window,
                &list,
                &scroll,
                &footer,
                &detail_revealer,
                &details,
                &state,
                &paths,
                &expanded,
                true,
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

    {
        let expanded = expanded.clone();
        window.connect_focus_out_event(move |window, _| {
            if expanded.get() {
                return Propagation::Stop;
            }
            window.close();
            gtk::main_quit();
            Propagation::Proceed
        });
    }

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
    detail_revealer: &Revealer,
    details: &DetailWidgets,
    state: &PickerState,
    paths: &AppPaths,
    expanded: &Rc<Cell<bool>>,
    focus_list_on_move: bool,
    event: &gdk::EventKey,
) -> Propagation {
    if is_thorough_preview_event(event) {
        if !expanded.get() {
            set_preview_mode(
                window,
                list,
                scroll,
                footer,
                detail_revealer,
                details,
                state,
                expanded,
                true,
            );
        }

        if let Err(err) =
            open_thorough_preview(window, list, footer, details, state, expanded, paths)
        {
            footer.set_text(&format!(
                "Thorough Preview failed: {}",
                err.to_string().replace('\n', " ")
            ));
        }
        return Propagation::Stop;
    }

    if is_preview_toggle_event(event) {
        set_preview_mode(
            window,
            list,
            scroll,
            footer,
            detail_revealer,
            details,
            state,
            expanded,
            !expanded.get(),
        );
        return Propagation::Stop;
    }

    match event.keyval() {
        constants::Escape => {
            if expanded.get() {
                set_preview_mode(
                    window,
                    list,
                    scroll,
                    footer,
                    detail_revealer,
                    details,
                    state,
                    expanded,
                    false,
                );
                return Propagation::Stop;
            }
            window.close();
            gtk::main_quit();
            Propagation::Stop
        }
        constants::Down => {
            move_selection(list, 1, focus_list_on_move);
            Propagation::Stop
        }
        constants::Up => {
            move_selection(list, -1, focus_list_on_move);
            Propagation::Stop
        }
        constants::Page_Down => {
            move_selection(list, 6, focus_list_on_move);
            Propagation::Stop
        }
        constants::Page_Up => {
            move_selection(list, -6, focus_list_on_move);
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

fn is_preview_toggle_event(event: &gdk::EventKey) -> bool {
    matches!(event.keyval(), constants::Return | constants::KP_Enter)
        && event.state().contains(ModifierType::SHIFT_MASK)
        && !has_main_modifier(event.state())
}

fn is_thorough_preview_event(event: &gdk::EventKey) -> bool {
    matches!(event.keyval(), constants::Right | constants::KP_Right)
        && event.state().contains(ModifierType::SHIFT_MASK)
        && has_main_modifier(event.state())
}

fn has_main_modifier(state: ModifierType) -> bool {
    state.intersects(
        ModifierType::MOD4_MASK
            | ModifierType::SUPER_MASK
            | ModifierType::META_MASK
            | ModifierType::HYPER_MASK,
    )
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
    let selected_id = selected_item_id(list, state);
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

    let next_index = selected_id
        .and_then(|id| {
            state
                .filtered_items
                .borrow()
                .iter()
                .position(|item| item.id == id)
        })
        .unwrap_or(0) as i32;

    if let Some(row) = list.row_at_index(next_index) {
        list.select_row(Some(&row));
    }

    refresh_details(list, state, details, expanded);
    list.show_all();
}

fn build_row(item: &HistoryItem, state: &PickerState) -> ListBoxRow {
    let style = entry_style(item);
    let row = ListBoxRow::new();
    row.style_context().add_class("fastclip-row");
    row.style_context().add_class(style.row_class);

    let outer = GtkBox::new(Orientation::Horizontal, 12);
    outer.set_margin_top(6);
    outer.set_margin_bottom(6);
    outer.set_margin_start(12);
    outer.set_margin_end(12);

    let accent = GtkBox::new(Orientation::Vertical, 0);
    accent.set_size_request(4, -1);
    accent.style_context().add_class("fastclip-row-accent");
    accent.style_context().add_class(style.row_class);

    let visual = GtkBox::new(Orientation::Vertical, 0);
    visual.set_size_request(ROW_THUMB_WIDTH, ROW_THUMB_HEIGHT);
    visual.set_halign(Align::Start);
    visual.set_valign(Align::Center);
    visual.style_context().add_class("fastclip-thumb-frame");
    visual.style_context().add_class(style.thumb_class);

    if let Some(pixbuf) = row_thumbnail_for_item(state, item) {
        let image = Image::from_pixbuf(Some(&pixbuf));
        image.set_halign(Align::Center);
        image.set_valign(Align::Center);
        visual.pack_start(&image, true, true, 0);
    } else {
        let fallback = Label::new(Some(style.badge));
        fallback.set_halign(Align::Center);
        fallback.set_valign(Align::Center);
        fallback
            .style_context()
            .add_class("fastclip-thumb-fallback");
        visual.pack_start(&fallback, true, true, 0);
    }

    let text_box = GtkBox::new(Orientation::Vertical, 4);
    let top_line = GtkBox::new(Orientation::Horizontal, 8);

    let preview = Label::new(Some(&item.preview));
    preview.set_xalign(0.0);
    preview.set_line_wrap(false);
    preview.set_ellipsize(gtk::pango::EllipsizeMode::End);
    preview.set_max_width_chars(72);
    preview.set_hexpand(true);
    preview.style_context().add_class("fastclip-preview");

    let badge = Label::new(Some(style.badge));
    badge.set_halign(Align::End);
    badge.style_context().add_class("fastclip-row-badge");
    badge.style_context().add_class(style.badge_class);

    top_line.pack_start(&preview, true, true, 0);
    top_line.pack_start(&badge, false, false, 0);

    let meta = Label::new(Some(&format!(
        "{}  •  {}  •  {}",
        style.label,
        human_size(item.size_bytes),
        relative_time(item.created_at)
    )));
    meta.set_xalign(0.0);
    meta.style_context().add_class("fastclip-meta");

    text_box.pack_start(&top_line, false, false, 0);
    text_box.pack_start(&meta, false, false, 0);

    outer.pack_start(&accent, false, false, 0);
    outer.pack_start(&visual, false, false, 0);
    outer.pack_start(&text_box, true, true, 0);
    row.add(&outer);
    row
}

fn entry_style(item: &HistoryItem) -> EntryStyle {
    match item.kind.as_str() {
        "image" if is_gif_target(&item.target) => EntryStyle {
            badge: "GIF",
            label: "animated",
            row_class: "fastclip-row-gif",
            thumb_class: "fastclip-thumb-gif",
            badge_class: "fastclip-badge-gif",
        },
        "image" => EntryStyle {
            badge: "IMG",
            label: "image",
            row_class: "fastclip-row-image",
            thumb_class: "fastclip-thumb-image",
            badge_class: "fastclip-badge-image",
        },
        "html" => EntryStyle {
            badge: "HTML",
            label: "markup",
            row_class: "fastclip-row-html",
            thumb_class: "fastclip-thumb-html",
            badge_class: "fastclip-badge-html",
        },
        "files" => EntryStyle {
            badge: "FILES",
            label: "files",
            row_class: "fastclip-row-files",
            thumb_class: "fastclip-thumb-files",
            badge_class: "fastclip-badge-files",
        },
        "uris" => EntryStyle {
            badge: "LINK",
            label: "links",
            row_class: "fastclip-row-links",
            thumb_class: "fastclip-thumb-links",
            badge_class: "fastclip-badge-links",
        },
        "text" => EntryStyle {
            badge: "TXT",
            label: "text",
            row_class: "fastclip-row-text",
            thumb_class: "fastclip-thumb-text",
            badge_class: "fastclip-badge-text",
        },
        _ => EntryStyle {
            badge: "BIN",
            label: "binary",
            row_class: "fastclip-row-binary",
            thumb_class: "fastclip-thumb-binary",
            badge_class: "fastclip-badge-binary",
        },
    }
}

fn is_gif_target(target: &str) -> bool {
    target == "image/gif"
}

fn supports_thorough_preview(item: &HistoryItem) -> bool {
    item.kind == "image"
}

fn apply_detail_theme(details: &DetailWidgets, style: Option<EntryStyle>) {
    for class_name in ENTRY_THEME_CLASSES {
        details.shell.style_context().remove_class(class_name);
        details.stack.style_context().remove_class(class_name);
        details.image_box.style_context().remove_class(class_name);
    }

    if let Some(style) = style {
        details.shell.style_context().add_class(style.row_class);
        details.stack.style_context().add_class(style.row_class);
        details.image_box.style_context().add_class(style.row_class);
    }
}

fn update_detail_actions(details: &DetailWidgets, item: Option<&HistoryItem>) {
    details.action_primary.set_visible(item.is_some());
    details.action_primary.set_text("Enter copy");

    let show_secondary = item.is_some_and(supports_thorough_preview);
    details.action_secondary.set_visible(show_secondary);
    details.action_secondary.set_text("Super+Shift+Right deep");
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

fn refresh_details(
    list: &ListBox,
    state: &PickerState,
    details: &DetailWidgets,
    preview_open: bool,
) {
    if !preview_open {
        apply_detail_theme(details, None);
        details.title.set_text("");
        details.meta.set_text("");
        details.placeholder.set_text("Preview off");
        details.stack.set_visible_child_name("placeholder");
        update_detail_actions(details, None);
        return;
    }

    if list.selected_row().is_none() {
        if let Some(row) = list.row_at_index(0) {
            list.select_row(Some(&row));
        }
    }

    let Some(index) = list.selected_row().map(|row| row.index() as usize) else {
        apply_detail_theme(details, None);
        details.title.set_text("No selection");
        details.meta.set_text("");
        details.placeholder.set_text("No selection");
        set_detail_text(&details.text, "");
        details.stack.set_visible_child_name("placeholder");
        update_detail_actions(details, None);
        return;
    };

    let Some(item) = state.filtered_items.borrow().get(index).cloned() else {
        return;
    };
    let style = entry_style(&item);
    apply_detail_theme(details, Some(style));
    update_detail_actions(details, Some(&item));

    details.title.set_text(&item.preview);
    let meta = format!(
        "{}  •  {}  •  {}",
        style.label,
        human_size(item.size_bytes),
        relative_time(item.created_at)
    );
    details.meta.set_text(&meta);

    match state.db.get_item(item.id) {
        Ok(Some(stored)) => {
            if item.kind == "image" {
                if let Some(animation) = detail_animation_for_item(state, &item, &stored) {
                    details.image.set_from_animation(&animation);
                    details.stack.set_visible_child_name("image");
                } else if let Some(pixbuf) = detail_pixbuf_for_item(state, &item, &stored) {
                    details.image.set_from_pixbuf(Some(&pixbuf));
                    details.stack.set_visible_child_name("image");
                } else {
                    set_detail_text(&details.text, "Preview unavailable");
                    details.stack.set_visible_child_name("text");
                }
            } else {
                set_detail_text(&details.text, &detail_text_from_item(&item, &stored));
                details.stack.set_visible_child_name("text");
            }
        }
        Ok(None) => {
            apply_detail_theme(details, None);
            update_detail_actions(details, None);
            details.title.set_text("Unavailable");
            details.meta.set_text("");
            details.placeholder.set_text("Unavailable");
            details.stack.set_visible_child_name("placeholder");
        }
        Err(err) => {
            apply_detail_theme(details, None);
            update_detail_actions(details, None);
            details.title.set_text("Preview failed");
            details.meta.set_text("");
            details.placeholder.set_text(&format!(
                "Preview failed: {}",
                err.to_string().replace('\n', " ")
            ));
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

fn detail_animation_for_item(
    state: &PickerState,
    item: &HistoryItem,
    stored: &StoredItem,
) -> Option<PixbufAnimation> {
    if !is_gif_target(&item.target) {
        return None;
    }

    if let Some(cached) = state.detail_animations.borrow().get(&item.id).cloned() {
        return cached;
    }

    let animation = load_pixbuf_animation(&stored.data).ok();
    state
        .detail_animations
        .borrow_mut()
        .insert(item.id, animation.clone());
    animation
}

fn detail_text_from_item(item: &HistoryItem, stored: &StoredItem) -> String {
    match item.kind.as_str() {
        "files" | "uris" => {
            let text = String::from_utf8_lossy(&stored.data);
            if text.trim().is_empty() {
                "Empty".to_string()
            } else {
                truncate_chars(text.as_ref(), DETAIL_TEXT_LIMIT)
            }
        }
        "html" | "text" => {
            let text = String::from_utf8_lossy(&stored.data);
            if text.trim().is_empty() {
                "Empty".to_string()
            } else {
                truncate_chars(text.as_ref(), DETAIL_TEXT_LIMIT)
            }
        }
        _ => format!("Target: {}", stored.target),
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

fn load_pixbuf_animation(data: &[u8]) -> Result<PixbufAnimation> {
    let loader = PixbufLoader::new();
    loader
        .write(data)
        .context("failed while decoding animation bytes")?;
    loader
        .close()
        .context("failed while finalizing animation load")?;
    loader
        .animation()
        .ok_or_else(|| anyhow!("decoded media did not produce an animation"))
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

fn move_selection(list: &ListBox, delta: i32, focus_row: bool) {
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
        if focus_row {
            row.grab_focus();
        }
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

    activate_item(paths, id, footer)
}

fn activate_item(paths: &AppPaths, id: i64, footer: &Label) -> Result<()> {
    restore_item(paths, id).inspect_err(|err| {
        footer.set_text(&format!("Clipboard restore failed: {}", err));
    })
}

fn restore_item(paths: &AppPaths, id: i64) -> Result<()> {
    match send_request(&paths.socket_path, &Request::Select { id })? {
        Response::Ok => Ok(()),
        Response::Error { message } => Err(anyhow!(message)),
        _ => Err(anyhow!("daemon returned an unexpected response")),
    }
}

fn update_footer(footer: &Label, count: usize, expanded: bool) {
    let items = match count {
        0 => "No matches".to_string(),
        1 => "1 item".to_string(),
        _ => format!("{} items", count),
    };

    let _ = expanded;
    footer.set_text(&items);
}

fn selected_item_id(list: &ListBox, state: &PickerState) -> Option<i64> {
    let index = list.selected_row().map(|row| row.index() as usize)?;
    state.filtered_items.borrow().get(index).map(|item| item.id)
}

fn relative_time(created_at: i64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let seconds = (now - created_at).max(0);

    match seconds {
        0..=44 => "just now".to_string(),
        45..=89 => "1 min ago".to_string(),
        90..=3_599 => format!("{} min ago", (seconds + 30) / 60),
        3_600..=5_399 => "1 hr ago".to_string(),
        5_400..=86_399 => format!("{} hr ago", (seconds + 1_800) / 3_600),
        86_400..=172_799 => "yesterday".to_string(),
        _ => format!("{} d ago", (seconds + 43_200) / 86_400),
    }
}

#[allow(clippy::too_many_arguments)]
fn set_preview_mode(
    window: &Window,
    list: &ListBox,
    scroll: &ScrolledWindow,
    footer: &Label,
    detail_revealer: &Revealer,
    details: &DetailWidgets,
    state: &PickerState,
    expanded: &Rc<Cell<bool>>,
    next: bool,
) {
    let current = expanded.get();
    if current == next {
        refresh_details(list, state, details, next);
        return;
    }

    expanded.set(next);
    detail_revealer.set_reveal_child(next);
    scroll.set_min_content_height(if next {
        EXPANDED_LIST_HEIGHT
    } else {
        COMPACT_LIST_HEIGHT
    });
    if next {
        detail_revealer.show_all();
        details.stack.show_all();
        if list.selected_row().is_none() {
            if let Some(row) = list.row_at_index(0) {
                list.select_row(Some(&row));
            }
        }
    }
    update_footer(footer, state.filtered_items.borrow().len(), next);
    refresh_details(list, state, details, next);
    animate_resize(
        window,
        if current {
            (EXPANDED_WIDTH, EXPANDED_HEIGHT)
        } else {
            (COMPACT_WIDTH, COMPACT_HEIGHT)
        },
        if next {
            (EXPANDED_WIDTH, EXPANDED_HEIGHT)
        } else {
            (COMPACT_WIDTH, COMPACT_HEIGHT)
        },
    );
}

fn selected_history_item(list: &ListBox, state: &PickerState) -> Option<HistoryItem> {
    let index = list.selected_row().map(|row| row.index() as usize)?;
    state.filtered_items.borrow().get(index).cloned()
}

fn open_thorough_preview(
    parent: &Window,
    list: &ListBox,
    footer: &Label,
    details: &DetailWidgets,
    state: &PickerState,
    expanded: &Rc<Cell<bool>>,
    paths: &AppPaths,
) -> Result<()> {
    let Some(selected) = selected_history_item(list, state) else {
        footer.set_text("Select an image or GIF first.");
        return Ok(());
    };

    if !supports_thorough_preview(&selected) {
        footer.set_text("Thorough Preview is for images and GIFs.");
        return Ok(());
    }

    let media_items = state
        .filtered_items
        .borrow()
        .iter()
        .filter(|item| supports_thorough_preview(item))
        .cloned()
        .collect::<Vec<_>>();

    let current_index = media_items
        .iter()
        .position(|item| item.id == selected.id)
        .unwrap_or(0);

    let preview_window = Window::new(WindowType::Toplevel);
    preview_window.set_title("Thorough Preview");
    preview_window.set_position(WindowPosition::CenterAlways);
    preview_window.set_decorated(false);
    preview_window.set_modal(true);
    preview_window.set_keep_above(true);
    preview_window.set_transient_for(Some(parent));
    preview_window.set_type_hint(gdk::WindowTypeHint::Dialog);
    preview_window.style_context().add_class("fastclip-window");
    preview_window
        .style_context()
        .add_class("fastclip-thorough-window");

    if let Some(screen) = gtk::prelude::WidgetExt::screen(&preview_window) {
        if let Some(visual) = screen.rgba_visual() {
            preview_window.set_visual(Some(&visual));
        }
        let (width, height) = screen
            .root_window()
            .map(|root| (root.width(), root.height()))
            .unwrap_or((1180, 820));
        let width = ((width as f64) * 0.84).round() as i32;
        let height = ((height as f64) * 0.82).round() as i32;
        preview_window.set_default_size(width.max(1020), height.max(720));
    } else {
        preview_window.set_default_size(1180, 820);
    }

    let shell = GtkBox::new(Orientation::Vertical, 14);
    shell.style_context().add_class("fastclip-thorough-shell");
    shell.set_margin_top(18);
    shell.set_margin_bottom(18);
    shell.set_margin_start(18);
    shell.set_margin_end(18);

    let toolbar = GtkBox::new(Orientation::Horizontal, 12);
    toolbar
        .style_context()
        .add_class("fastclip-thorough-toolbar");

    let title_box = GtkBox::new(Orientation::Vertical, 4);
    title_box.set_hexpand(true);

    let title = Label::new(None);
    title.set_xalign(0.0);
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title.set_max_width_chars(72);
    title.style_context().add_class("fastclip-thorough-title");

    let meta = Label::new(None);
    meta.set_xalign(0.0);
    meta.style_context().add_class("fastclip-thorough-meta");

    title_box.pack_start(&title, false, false, 0);
    title_box.pack_start(&meta, false, false, 0);

    let controls = GtkBox::new(Orientation::Horizontal, 8);
    controls
        .style_context()
        .add_class("fastclip-thorough-controls");

    let prev_button = thorough_control_button("Prev", "Previous media [Left]");
    let next_button = thorough_control_button("Next", "Next media [Right]");
    let zoom_out_button = thorough_control_button("-", "Zoom out [-]");
    let zoom_in_button = thorough_control_button("+", "Zoom in [+]");
    let fit_button = thorough_control_button("Fit", "Fit to frame [0]");
    let actual_button = thorough_control_button("1:1", "Actual size [1]");
    let rotate_button = thorough_control_button("Rotate", "Rotate [R]");
    let play_button = thorough_control_button("Pause", "Toggle playback [Space]");
    let close_button = thorough_control_button("Close", "Close [Esc]");

    let zoom = Label::new(Some("100%"));
    zoom.style_context().add_class("fastclip-thorough-zoom");

    controls.pack_start(&prev_button, false, false, 0);
    controls.pack_start(&next_button, false, false, 0);
    controls.pack_start(&zoom_out_button, false, false, 0);
    controls.pack_start(&zoom_in_button, false, false, 0);
    controls.pack_start(&fit_button, false, false, 0);
    controls.pack_start(&actual_button, false, false, 0);
    controls.pack_start(&rotate_button, false, false, 0);
    controls.pack_start(&play_button, false, false, 0);
    controls.pack_start(&zoom, false, false, 0);
    controls.pack_start(&close_button, false, false, 0);

    toolbar.pack_start(&title_box, true, true, 0);
    toolbar.pack_start(&controls, false, false, 0);

    let scroller = ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    scroller.set_policy(PolicyType::Automatic, PolicyType::Automatic);
    scroller
        .style_context()
        .add_class("fastclip-thorough-scroller");

    let canvas = EventBox::new();
    canvas.style_context().add_class("fastclip-thorough-canvas");
    canvas.add_events(gdk::EventMask::SCROLL_MASK);

    let canvas_inner = GtkBox::new(Orientation::Vertical, 0);
    canvas_inner.set_hexpand(true);
    canvas_inner.set_vexpand(true);
    canvas_inner.set_halign(Align::Center);
    canvas_inner.set_valign(Align::Center);
    canvas_inner
        .style_context()
        .add_class("fastclip-thorough-stage");

    let image = Image::new();
    image.set_halign(Align::Center);
    image.set_valign(Align::Center);
    image.style_context().add_class("fastclip-thorough-image");
    canvas_inner.pack_start(&image, true, true, 0);
    canvas.add(&canvas_inner);
    scroller.add(&canvas);

    let status = Label::new(Some(
        "Enter copy  •  Esc close  •  +/- zoom  •  0 fit  •  1 actual  •  R rotate  •  drag pan  •  <-/-> media",
    ));
    status.set_xalign(0.0);
    status.style_context().add_class("fastclip-thorough-status");

    shell.pack_start(&toolbar, false, false, 0);
    shell.pack_start(&scroller, true, true, 0);
    shell.pack_start(&status, false, false, 0);
    preview_window.add(&shell);

    let widgets = ThoroughPreviewWidgets {
        window: preview_window.clone(),
        title,
        meta,
        image,
        scroller: scroller.clone(),
        zoom,
        status,
        play_button: play_button.clone(),
        prev_button: prev_button.clone(),
        next_button: next_button.clone(),
    };

    let preview_state = Rc::new(ThoroughPreviewState {
        picker: state.clone(),
        list: list.clone(),
        details: details.clone(),
        expanded: expanded.clone(),
        paths: paths.clone(),
        picker_window: parent.clone(),
        media_items,
        current_index: Cell::new(current_index),
        current_media: RefCell::new(None),
        zoom: Cell::new(1.0),
        fit_zoom: Cell::new(1.0),
        fit_mode: Cell::new(true),
        rotation_steps: Cell::new(0),
        playing: Cell::new(true),
        playback_token: Cell::new(0),
        drag_origin: RefCell::new(None),
        animation_iter: RefCell::new(None),
    });

    {
        let preview_state = preview_state.clone();
        let widgets = widgets.clone();
        prev_button.connect_clicked(move |_| {
            let _ = navigate_thorough_media(&preview_state, &widgets, -1);
        });
    }
    {
        let preview_state = preview_state.clone();
        let widgets = widgets.clone();
        next_button.connect_clicked(move |_| {
            let _ = navigate_thorough_media(&preview_state, &widgets, 1);
        });
    }
    {
        let preview_state = preview_state.clone();
        let widgets = widgets.clone();
        zoom_in_button.connect_clicked(move |_| {
            let _ = adjust_thorough_zoom(&preview_state, &widgets, 1.18);
        });
    }
    {
        let preview_state = preview_state.clone();
        let widgets = widgets.clone();
        zoom_out_button.connect_clicked(move |_| {
            let _ = adjust_thorough_zoom(&preview_state, &widgets, 1.0 / 1.18);
        });
    }
    {
        let preview_state = preview_state.clone();
        let widgets = widgets.clone();
        fit_button.connect_clicked(move |_| {
            let _ = set_thorough_fit_mode(&preview_state, &widgets, true);
        });
    }
    {
        let preview_state = preview_state.clone();
        let widgets = widgets.clone();
        actual_button.connect_clicked(move |_| {
            let _ = set_thorough_actual_size(&preview_state, &widgets);
        });
    }
    {
        let preview_state = preview_state.clone();
        let widgets = widgets.clone();
        rotate_button.connect_clicked(move |_| {
            let _ = rotate_thorough_media(&preview_state, &widgets);
        });
    }
    {
        let preview_state = preview_state.clone();
        let widgets = widgets.clone();
        play_button.connect_clicked(move |_| {
            let _ = toggle_thorough_playback(&preview_state, &widgets);
        });
    }
    close_button.connect_clicked(move |_| {
        preview_window.close();
    });

    {
        let preview_state = preview_state.clone();
        let widgets = widgets.clone();
        let key_window = widgets.window.clone();
        key_window.connect_key_press_event(move |window, event| match event.keyval() {
            constants::Return | constants::KP_Enter => {
                match restore_current_thorough_selection(&preview_state) {
                    Ok(()) => {
                        window.close();
                        preview_state.picker_window.close();
                        gtk::main_quit();
                    }
                    Err(err) => {
                        widgets.status.set_text(&format!(
                            "Copy failed: {}",
                            err.to_string().replace('\n', " ")
                        ));
                    }
                }
                Propagation::Stop
            }
            constants::Escape => {
                window.close();
                Propagation::Stop
            }
            constants::Left | constants::KP_Left => {
                let _ = navigate_thorough_media(&preview_state, &widgets, -1);
                Propagation::Stop
            }
            constants::Right | constants::KP_Right => {
                let _ = navigate_thorough_media(&preview_state, &widgets, 1);
                Propagation::Stop
            }
            constants::plus | constants::equal | constants::KP_Add => {
                let _ = adjust_thorough_zoom(&preview_state, &widgets, 1.18);
                Propagation::Stop
            }
            constants::minus | constants::KP_Subtract => {
                let _ = adjust_thorough_zoom(&preview_state, &widgets, 1.0 / 1.18);
                Propagation::Stop
            }
            constants::r | constants::R => {
                let _ = rotate_thorough_media(&preview_state, &widgets);
                Propagation::Stop
            }
            constants::_0 | constants::KP_0 => {
                let _ = set_thorough_fit_mode(&preview_state, &widgets, true);
                Propagation::Stop
            }
            constants::_1 | constants::KP_1 => {
                let _ = set_thorough_actual_size(&preview_state, &widgets);
                Propagation::Stop
            }
            constants::space => {
                let _ = toggle_thorough_playback(&preview_state, &widgets);
                Propagation::Stop
            }
            _ => Propagation::Proceed,
        });
    }

    {
        let preview_state = preview_state.clone();
        let widgets = widgets.clone();
        scroller.connect_size_allocate(move |_, _| {
            if preview_state.fit_mode.get() {
                let _ = render_thorough_media(&preview_state, &widgets);
            }
        });
    }

    {
        let preview_state = preview_state.clone();
        let widgets = widgets.clone();
        canvas.connect_scroll_event(move |_, event| {
            if !event.state().contains(ModifierType::CONTROL_MASK) {
                return Propagation::Proceed;
            }

            let factor = match event.direction() {
                gdk::ScrollDirection::Up => 1.18,
                gdk::ScrollDirection::Down => 1.0 / 1.18,
                _ => return Propagation::Proceed,
            };

            let _ = adjust_thorough_zoom(&preview_state, &widgets, factor);
            Propagation::Stop
        });
    }

    let drag = GestureDrag::new(&canvas);
    {
        let preview_state = preview_state.clone();
        let scroller = scroller.clone();
        drag.connect_drag_begin(move |_, _, _| {
            *preview_state.drag_origin.borrow_mut() = Some((
                scroller.hadjustment().value(),
                scroller.vadjustment().value(),
            ));
        });
    }
    {
        let preview_state = preview_state.clone();
        let scroller = scroller.clone();
        drag.connect_drag_update(move |_, offset_x, offset_y| {
            let Some((start_x, start_y)) = *preview_state.drag_origin.borrow() else {
                return;
            };

            let hadj = scroller.hadjustment();
            let vadj = scroller.vadjustment();
            let h_upper = (hadj.upper() - hadj.page_size()).max(hadj.lower());
            let v_upper = (vadj.upper() - vadj.page_size()).max(vadj.lower());
            hadj.set_value((start_x - offset_x).clamp(hadj.lower(), h_upper));
            vadj.set_value((start_y - offset_y).clamp(vadj.lower(), v_upper));
        });
    }
    {
        let preview_state = preview_state.clone();
        drag.connect_drag_end(move |_, _, _| {
            preview_state.drag_origin.borrow_mut().take();
        });
    }

    {
        let preview_state = preview_state.clone();
        widgets.window.connect_delete_event(move |_, _| {
            preview_state
                .playback_token
                .set(preview_state.playback_token.get().wrapping_add(1));
            Propagation::Proceed
        });
    }

    widgets.window.show_all();
    load_thorough_media(&preview_state, &widgets)?;
    animate_window_in(&widgets.window);
    Ok(())
}

fn thorough_control_button(label: &str, tooltip: &str) -> Button {
    let button = Button::with_label(label);
    button.set_can_focus(false);
    button.set_focus_on_click(false);
    button.set_tooltip_text(Some(tooltip));
    button.style_context().add_class("fastclip-thorough-button");
    button
}

fn navigate_thorough_media(
    state: &Rc<ThoroughPreviewState>,
    widgets: &ThoroughPreviewWidgets,
    delta: i32,
) -> Result<()> {
    let len = state.media_items.len() as i32;
    if len == 0 {
        return Ok(());
    }

    let current = state.current_index.get() as i32;
    let next = (current + delta).clamp(0, len - 1) as usize;
    if next == state.current_index.get() {
        return Ok(());
    }

    state.current_index.set(next);
    load_thorough_media(state, widgets)
}

fn load_thorough_media(
    state: &Rc<ThoroughPreviewState>,
    widgets: &ThoroughPreviewWidgets,
) -> Result<()> {
    let item = state
        .media_items
        .get(state.current_index.get())
        .cloned()
        .ok_or_else(|| anyhow!("media selection was out of range"))?;

    let loaded = load_media_asset(&state.picker, &item)?;
    state.current_media.replace(Some(loaded));
    state.rotation_steps.set(0);
    state.zoom.set(1.0);
    state.fit_mode.set(true);
    state.drag_origin.borrow_mut().take();
    state
        .playback_token
        .set(state.playback_token.get().wrapping_add(1));

    let animated = state
        .current_media
        .borrow()
        .as_ref()
        .map(|media| media.animated)
        .unwrap_or(false);
    state.playing.set(animated);
    state
        .animation_iter
        .replace(state.current_media.borrow().as_ref().and_then(|media| {
            media
                .animation
                .as_ref()
                .map(|animation| animation.iter(None))
        }));

    sync_picker_selection(state, item.id);
    render_thorough_media(state, widgets)?;
    if animated && state.playing.get() {
        schedule_thorough_animation(state.clone(), widgets.clone(), state.playback_token.get());
    }
    Ok(())
}

fn load_media_asset(picker: &PickerState, item: &HistoryItem) -> Result<LoadedMedia> {
    let stored = picker
        .db
        .get_item(item.id)?
        .ok_or_else(|| anyhow!("history item {} is no longer available", item.id))?;

    let loader = PixbufLoader::new();
    loader
        .write(&stored.data)
        .context("failed while decoding media bytes")?;
    loader
        .close()
        .context("failed while finalizing media load")?;

    let animation = loader.animation();
    let animated = animation
        .as_ref()
        .map(|value| !value.is_static_image())
        .unwrap_or(false);
    let still = if let Some(animation) = animation.as_ref() {
        animation
            .static_image()
            .or_else(|| loader.pixbuf())
            .ok_or_else(|| anyhow!("decoded media did not produce a preview image"))?
    } else {
        loader
            .pixbuf()
            .ok_or_else(|| anyhow!("decoded media did not produce a pixbuf"))?
    };

    Ok(LoadedMedia {
        item: item.clone(),
        still,
        animation: if animated { animation } else { None },
        animated,
    })
}

fn sync_picker_selection(state: &ThoroughPreviewState, item_id: i64) {
    let Some(index) = state
        .picker
        .filtered_items
        .borrow()
        .iter()
        .position(|item| item.id == item_id)
    else {
        return;
    };

    if let Some(row) = state.list.row_at_index(index as i32) {
        state.list.select_row(Some(&row));
    }
    refresh_details(
        &state.list,
        &state.picker,
        &state.details,
        state.expanded.get(),
    );
}

fn restore_current_thorough_selection(state: &ThoroughPreviewState) -> Result<()> {
    let item = state
        .media_items
        .get(state.current_index.get())
        .ok_or_else(|| anyhow!("no media item selected for restore"))?;
    restore_item(&state.paths, item.id)
}

fn adjust_thorough_zoom(
    state: &Rc<ThoroughPreviewState>,
    widgets: &ThoroughPreviewWidgets,
    factor: f64,
) -> Result<()> {
    let next =
        (state.current_zoom() * factor).clamp(THOROUGH_PREVIEW_MIN_ZOOM, THOROUGH_PREVIEW_MAX_ZOOM);
    state.fit_mode.set(false);
    state.zoom.set(next);
    render_thorough_media(state, widgets)
}

fn set_thorough_fit_mode(
    state: &Rc<ThoroughPreviewState>,
    widgets: &ThoroughPreviewWidgets,
    fit: bool,
) -> Result<()> {
    state.fit_mode.set(fit);
    if fit {
        render_thorough_media(state, widgets)
    } else {
        state.zoom.set(
            state
                .fit_zoom
                .get()
                .clamp(THOROUGH_PREVIEW_MIN_ZOOM, THOROUGH_PREVIEW_MAX_ZOOM),
        );
        render_thorough_media(state, widgets)
    }
}

fn set_thorough_actual_size(
    state: &Rc<ThoroughPreviewState>,
    widgets: &ThoroughPreviewWidgets,
) -> Result<()> {
    state.fit_mode.set(false);
    state.zoom.set(1.0);
    render_thorough_media(state, widgets)
}

fn rotate_thorough_media(
    state: &Rc<ThoroughPreviewState>,
    widgets: &ThoroughPreviewWidgets,
) -> Result<()> {
    state
        .rotation_steps
        .set((state.rotation_steps.get() + 1) % 4);
    render_thorough_media(state, widgets)
}

fn toggle_thorough_playback(
    state: &Rc<ThoroughPreviewState>,
    widgets: &ThoroughPreviewWidgets,
) -> Result<()> {
    let animated = state
        .current_media
        .borrow()
        .as_ref()
        .map(|media| media.animated)
        .unwrap_or(false);
    if !animated {
        return Ok(());
    }

    let next = !state.playing.get();
    state.playing.set(next);
    state
        .playback_token
        .set(state.playback_token.get().wrapping_add(1));
    render_thorough_media(state, widgets)?;
    if next {
        schedule_thorough_animation(state.clone(), widgets.clone(), state.playback_token.get());
    }
    Ok(())
}

fn schedule_thorough_animation(
    state: Rc<ThoroughPreviewState>,
    widgets: ThoroughPreviewWidgets,
    token: u64,
) {
    let delay = state
        .animation_iter
        .borrow()
        .as_ref()
        .and_then(|iter| iter.delay_time())
        .unwrap_or(Duration::from_millis(90));

    timeout_add_local(delay, move || {
        if state.playback_token.get() != token || !state.playing.get() {
            return ControlFlow::Break;
        }

        {
            if let Some(iter) = state.animation_iter.borrow().as_ref() {
                iter.advance(SystemTime::now());
            }
        }

        let _ = render_thorough_media(&state, &widgets);
        schedule_thorough_animation(state.clone(), widgets.clone(), token);
        ControlFlow::Break
    });
}

fn render_thorough_media(
    state: &Rc<ThoroughPreviewState>,
    widgets: &ThoroughPreviewWidgets,
) -> Result<()> {
    let media_ref = state.current_media.borrow();
    let Some(media) = media_ref.as_ref() else {
        return Ok(());
    };

    let zoom = if state.fit_mode.get() {
        let fit = compute_thorough_fit_zoom(&media.still, widgets, state.rotation_steps.get());
        state.fit_zoom.set(fit);
        fit
    } else {
        state
            .zoom
            .get()
            .clamp(THOROUGH_PREVIEW_MIN_ZOOM, THOROUGH_PREVIEW_MAX_ZOOM)
    };

    let source = if let Some(iter) = state.animation_iter.borrow().as_ref() {
        iter.pixbuf()
    } else {
        media.still.clone()
    };

    let transformed = transform_thorough_pixbuf(&source, zoom, state.rotation_steps.get())?;
    widgets.image.set_from_pixbuf(Some(&transformed));
    widgets
        .image
        .set_size_request(transformed.width(), transformed.height());
    widgets.title.set_text(&media.item.preview);

    let style = entry_style(&media.item);
    let state_label = if media.animated {
        if state.playing.get() {
            "playing"
        } else {
            "paused"
        }
    } else if state.fit_mode.get() {
        "fit"
    } else {
        "actual"
    };

    widgets.meta.set_text(&format!(
        "{}  •  {}  •  {}  •  {}",
        style.label,
        human_size(media.item.size_bytes),
        relative_time(media.item.created_at),
        state_label
    ));
    widgets.zoom.set_text(&format!("{:.0}%", zoom * 100.0));
    widgets.play_button.set_visible(media.animated);
    widgets
        .play_button
        .set_label(if state.playing.get() { "Pause" } else { "Play" });
    widgets.status.set_text(if media.animated {
        "Enter copy  •  Esc close  •  +/- zoom  •  0 fit  •  1 actual  •  R rotate  •  Space play/pause  •  drag pan  •  <-/-> media"
    } else {
        "Enter copy  •  Esc close  •  +/- zoom  •  0 fit  •  1 actual  •  R rotate  •  drag pan  •  <-/-> media"
    });
    widgets
        .prev_button
        .set_sensitive(state.current_index.get() > 0);
    widgets
        .next_button
        .set_sensitive(state.current_index.get() + 1 < state.media_items.len());
    Ok(())
}

fn compute_thorough_fit_zoom(
    source: &Pixbuf,
    widgets: &ThoroughPreviewWidgets,
    rotation_steps: u8,
) -> f64 {
    let allocation = widgets.scroller.allocation();
    let available_width = (allocation.width() - 48).max(160);
    let available_height = (allocation.height() - 48).max(120);
    let (source_width, source_height) =
        rotated_dimensions(source.width(), source.height(), rotation_steps);
    if source_width <= 0 || source_height <= 0 {
        return 1.0;
    }

    (available_width as f64 / source_width as f64)
        .min(available_height as f64 / source_height as f64)
        .clamp(THOROUGH_PREVIEW_MIN_ZOOM, THOROUGH_PREVIEW_MAX_ZOOM)
}

fn rotated_dimensions(width: i32, height: i32, rotation_steps: u8) -> (i32, i32) {
    if rotation_steps % 2 == 0 {
        (width, height)
    } else {
        (height, width)
    }
}

fn transform_thorough_pixbuf(source: &Pixbuf, zoom: f64, rotation_steps: u8) -> Result<Pixbuf> {
    let rotated = match rotation_steps % 4 {
        0 => source.clone(),
        1 => source
            .rotate_simple(PixbufRotation::Clockwise)
            .ok_or_else(|| anyhow!("failed to rotate media clockwise"))?,
        2 => source
            .rotate_simple(PixbufRotation::Upsidedown)
            .ok_or_else(|| anyhow!("failed to rotate media upside down"))?,
        _ => source
            .rotate_simple(PixbufRotation::Counterclockwise)
            .ok_or_else(|| anyhow!("failed to rotate media counterclockwise"))?,
    };

    let width = ((rotated.width() as f64) * zoom).round() as i32;
    let height = ((rotated.height() as f64) * zoom).round() as i32;
    if width <= 0 || height <= 0 {
        return Err(anyhow!("transformed media size was invalid"));
    }

    if width == rotated.width() && height == rotated.height() {
        return Ok(rotated);
    }

    rotated
        .scale_simple(width, height, InterpType::Bilinear)
        .ok_or_else(|| anyhow!("failed to scale transformed media"))
}

impl ThoroughPreviewState {
    fn current_zoom(&self) -> f64 {
        if self.fit_mode.get() {
            self.fit_zoom.get()
        } else {
            self.zoom.get()
        }
    }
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
                    background-color: rgba(18, 20, 24, 0.97);
                    background-image:
                        radial-gradient(circle at top left, rgba(95, 125, 255, 0.14), transparent 34%),
                        radial-gradient(circle at bottom right, rgba(72, 214, 196, 0.10), transparent 38%),
                        linear-gradient(180deg, rgba(31, 34, 42, 0.96), rgba(15, 17, 21, 0.98));
                    border: 1px solid rgba(159, 183, 255, 0.12);
                    border-radius: 18px;
                    box-shadow: 0 20px 60px rgba(0, 0, 0, 0.40), 0 0 28px rgba(95, 125, 255, 0.08);
                }

                .fastclip-title {
                    color: #f4f7fb;
                    font-size: 15px;
                    font-weight: 700;
                    letter-spacing: 0.02em;
                }

                .fastclip-entry {
                    color: #eff2f6;
                    background-color: rgba(9, 10, 13, 0.96);
                    border: 1px solid rgba(159, 183, 255, 0.14);
                    border-radius: 12px;
                    padding: 12px 14px;
                    caret-color: #9fb7ff;
                }

                .fastclip-entry:focus {
                    border-color: rgba(159, 183, 255, 0.52);
                    box-shadow: 0 0 0 2px rgba(159, 183, 255, 0.10), 0 0 18px rgba(95, 125, 255, 0.10);
                }

                .fastclip-scroll,
                .fastclip-list,
                .fastclip-detail-text-scroll {
                    background: transparent;
                    border: none;
                }

                .fastclip-row {
                    background-color: rgba(255, 255, 255, 0.024);
                    border: 1px solid rgba(255, 255, 255, 0.04);
                    border-radius: 14px;
                    margin: 0 0 8px 0;
                }

                .fastclip-row:hover {
                    background-color: rgba(255, 255, 255, 0.035);
                    border-color: rgba(255, 255, 255, 0.08);
                }

                .fastclip-row:selected,
                .fastclip-row:selected:focus {
                    border-color: rgba(159, 183, 255, 0.24);
                    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.02);
                }

                .fastclip-row-image:selected,
                .fastclip-row-image:selected:focus {
                    background-image: linear-gradient(135deg, rgba(88, 148, 255, 0.15), rgba(61, 225, 255, 0.08));
                }

                .fastclip-row-gif:selected,
                .fastclip-row-gif:selected:focus {
                    background-image: linear-gradient(135deg, rgba(255, 84, 191, 0.16), rgba(64, 224, 208, 0.08));
                }

                .fastclip-row-text:selected,
                .fastclip-row-text:selected:focus {
                    background-image: linear-gradient(135deg, rgba(255, 191, 92, 0.15), rgba(255, 119, 66, 0.08));
                }

                .fastclip-row-html:selected,
                .fastclip-row-html:selected:focus {
                    background-image: linear-gradient(135deg, rgba(173, 113, 255, 0.15), rgba(100, 129, 255, 0.08));
                }

                .fastclip-row-files:selected,
                .fastclip-row-files:selected:focus {
                    background-image: linear-gradient(135deg, rgba(97, 236, 160, 0.14), rgba(71, 193, 214, 0.08));
                }

                .fastclip-row-links:selected,
                .fastclip-row-links:selected:focus {
                    background-image: linear-gradient(135deg, rgba(80, 224, 196, 0.14), rgba(92, 143, 255, 0.08));
                }

                .fastclip-row-accent {
                    background-image: linear-gradient(to bottom, rgba(95, 125, 255, 0.92), rgba(72, 214, 196, 0.92));
                    border-radius: 999px;
                    min-width: 3px;
                }

                .fastclip-row-accent.fastclip-row-image {
                    background-image: linear-gradient(to bottom, #63a8ff, #55e2ff);
                }

                .fastclip-row-accent.fastclip-row-gif {
                    background-image: linear-gradient(to bottom, #ff63cb, #58e6d7);
                }

                .fastclip-row-accent.fastclip-row-text {
                    background-image: linear-gradient(to bottom, #ffc66d, #ff8b59);
                }

                .fastclip-row-accent.fastclip-row-html {
                    background-image: linear-gradient(to bottom, #ae78ff, #7b95ff);
                }

                .fastclip-row-accent.fastclip-row-files {
                    background-image: linear-gradient(to bottom, #73e79e, #59cfe8);
                }

                .fastclip-row-accent.fastclip-row-links {
                    background-image: linear-gradient(to bottom, #56e1c6, #74a1ff);
                }

                .fastclip-row-accent.fastclip-row-binary {
                    background-image: linear-gradient(to bottom, #9ea8ba, #6b7588);
                }

                .fastclip-thumb-frame {
                    background-color: rgba(10, 11, 14, 0.95);
                    border: 1px solid rgba(255, 255, 255, 0.06);
                    border-radius: 12px;
                    padding: 6px;
                }

                .fastclip-thumb-image {
                    border-color: rgba(99, 168, 255, 0.20);
                    box-shadow: inset 0 0 0 1px rgba(99, 168, 255, 0.05);
                }

                .fastclip-thumb-gif {
                    border-color: rgba(255, 99, 203, 0.24);
                    box-shadow: inset 0 0 0 1px rgba(88, 230, 215, 0.08);
                }

                .fastclip-thumb-text {
                    border-color: rgba(255, 186, 102, 0.18);
                }

                .fastclip-thumb-html {
                    border-color: rgba(173, 120, 255, 0.20);
                }

                .fastclip-thumb-files {
                    border-color: rgba(115, 231, 158, 0.20);
                }

                .fastclip-thumb-links {
                    border-color: rgba(86, 225, 198, 0.20);
                }

                .fastclip-thumb-fallback {
                    color: #c5d0e3;
                    font-size: 11px;
                    font-weight: 700;
                    letter-spacing: 0.08em;
                }

                .fastclip-row-badge {
                    padding: 3px 8px;
                    border-radius: 999px;
                    font-size: 10px;
                    font-weight: 800;
                    letter-spacing: 0.10em;
                }

                .fastclip-badge-image {
                    color: #7fd6ff;
                    background-image: linear-gradient(135deg, rgba(75, 124, 255, 0.24), rgba(61, 225, 255, 0.16));
                    border: 1px solid rgba(102, 180, 255, 0.28);
                }

                .fastclip-badge-gif {
                    color: #ffd4f4;
                    background-image: linear-gradient(135deg, rgba(255, 99, 203, 0.26), rgba(88, 230, 215, 0.14));
                    border: 1px solid rgba(255, 124, 209, 0.30);
                }

                .fastclip-badge-text {
                    color: #ffd8aa;
                    background-image: linear-gradient(135deg, rgba(255, 186, 102, 0.22), rgba(255, 127, 73, 0.14));
                    border: 1px solid rgba(255, 186, 102, 0.26);
                }

                .fastclip-badge-html {
                    color: #e1d6ff;
                    background-image: linear-gradient(135deg, rgba(173, 120, 255, 0.24), rgba(123, 149, 255, 0.14));
                    border: 1px solid rgba(173, 120, 255, 0.28);
                }

                .fastclip-badge-files {
                    color: #d2ffe1;
                    background-image: linear-gradient(135deg, rgba(115, 231, 158, 0.22), rgba(89, 207, 232, 0.12));
                    border: 1px solid rgba(115, 231, 158, 0.26);
                }

                .fastclip-badge-links {
                    color: #d7fff7;
                    background-image: linear-gradient(135deg, rgba(86, 225, 198, 0.22), rgba(116, 161, 255, 0.14));
                    border: 1px solid rgba(86, 225, 198, 0.26);
                }

                .fastclip-badge-binary {
                    color: #d4dae7;
                    background-color: rgba(109, 118, 138, 0.20);
                    border: 1px solid rgba(130, 139, 159, 0.22);
                }

                .fastclip-preview {
                    color: #f3f5f9;
                    font-size: 14px;
                    font-weight: 600;
                }

                .fastclip-meta,
                .fastclip-footer,
                .fastclip-detail-meta,
                .fastclip-detail-placeholder {
                    color: rgba(202, 208, 219, 0.66);
                    font-size: 11px;
                }

                .fastclip-detail-shell {
                    background-color: rgba(11, 13, 16, 0.94);
                    background-image: linear-gradient(180deg, rgba(23, 27, 35, 0.80), rgba(8, 10, 14, 0.90));
                    border: 1px solid rgba(159, 183, 255, 0.12);
                    border-radius: 16px;
                    padding: 16px;
                    box-shadow: 0 0 24px rgba(82, 126, 255, 0.06);
                }

                .fastclip-detail-title {
                    color: #f6f8fb;
                    font-size: 15px;
                    font-weight: 700;
                }

                .fastclip-detail-actions {
                    margin-bottom: 2px;
                }

                .fastclip-detail-pill {
                    padding: 4px 10px;
                    border-radius: 999px;
                    font-size: 10px;
                    font-weight: 800;
                    letter-spacing: 0.08em;
                }

                .fastclip-detail-pill-primary {
                    color: #d7fff7;
                    background-image: linear-gradient(135deg, rgba(67, 214, 196, 0.20), rgba(81, 131, 255, 0.16));
                    border: 1px solid rgba(86, 225, 198, 0.24);
                }

                .fastclip-detail-pill-secondary {
                    color: #e4ddff;
                    background-image: linear-gradient(135deg, rgba(172, 124, 255, 0.22), rgba(87, 144, 255, 0.12));
                    border: 1px solid rgba(148, 138, 255, 0.22);
                }

                .fastclip-detail-stack {
                    background-color: rgba(7, 8, 10, 0.98);
                    border: 1px solid rgba(159, 183, 255, 0.10);
                    border-radius: 12px;
                    padding: 14px;
                    box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.02), 0 0 18px rgba(77, 120, 255, 0.05);
                }

                .fastclip-detail-shell.fastclip-row-image,
                .fastclip-detail-shell.fastclip-row-gif {
                    border-color: rgba(109, 178, 255, 0.20);
                    box-shadow: 0 0 28px rgba(74, 124, 255, 0.10);
                }

                .fastclip-detail-shell.fastclip-row-gif {
                    border-color: rgba(255, 120, 211, 0.22);
                    box-shadow: 0 0 28px rgba(255, 86, 180, 0.08);
                }

                .fastclip-detail-shell.fastclip-row-text {
                    border-color: rgba(255, 188, 111, 0.16);
                }

                .fastclip-detail-shell.fastclip-row-html {
                    border-color: rgba(175, 126, 255, 0.16);
                }

                .fastclip-detail-shell.fastclip-row-files {
                    border-color: rgba(116, 230, 168, 0.16);
                }

                .fastclip-detail-shell.fastclip-row-links {
                    border-color: rgba(87, 225, 200, 0.16);
                }

                .fastclip-detail-stack.fastclip-row-image,
                .fastclip-detail-stack.fastclip-row-gif {
                    background-image: radial-gradient(circle at top, rgba(90, 138, 255, 0.10), transparent 48%);
                }

                .fastclip-detail-stack.fastclip-row-gif {
                    background-image: radial-gradient(circle at top, rgba(255, 99, 203, 0.10), transparent 46%);
                }

                .fastclip-detail-text {
                    color: #e7ebf1;
                    font-size: 13px;
                }

                .fastclip-detail-image-box {
                    background: transparent;
                    border-radius: 12px;
                    padding: 10px;
                }

                .fastclip-detail-image-box.fastclip-row-image,
                .fastclip-detail-image-box.fastclip-row-gif {
                    background-image: linear-gradient(180deg, rgba(16, 20, 28, 0.72), rgba(8, 10, 14, 0.30));
                    box-shadow: inset 0 0 0 1px rgba(109, 178, 255, 0.10), 0 0 24px rgba(74, 124, 255, 0.06);
                }

                .fastclip-detail-image-box.fastclip-row-gif {
                    box-shadow: inset 0 0 0 1px rgba(255, 123, 208, 0.14), 0 0 24px rgba(255, 86, 180, 0.06);
                }

                .fastclip-detail-image {
                    background: transparent;
                }

                .fastclip-thorough-window {
                    background: transparent;
                }

                .fastclip-thorough-shell {
                    background-color: rgba(8, 10, 14, 0.97);
                    background-image:
                        radial-gradient(circle at top left, rgba(102, 158, 255, 0.16), transparent 30%),
                        radial-gradient(circle at bottom right, rgba(71, 231, 205, 0.12), transparent 28%),
                        linear-gradient(180deg, rgba(18, 22, 30, 0.96), rgba(7, 9, 12, 0.98));
                    border: 1px solid rgba(110, 178, 255, 0.16);
                    border-radius: 22px;
                    box-shadow: 0 32px 100px rgba(0, 0, 0, 0.56), 0 0 44px rgba(74, 124, 255, 0.12);
                }

                .fastclip-thorough-toolbar {
                    padding: 2px 2px 6px 2px;
                }

                .fastclip-thorough-title {
                    color: #f5f8ff;
                    font-size: 17px;
                    font-weight: 800;
                }

                .fastclip-thorough-meta,
                .fastclip-thorough-status {
                    color: rgba(212, 221, 235, 0.72);
                    font-size: 11px;
                }

                .fastclip-thorough-controls {
                    background-image: linear-gradient(135deg, rgba(20, 25, 34, 0.82), rgba(10, 12, 18, 0.82));
                    border: 1px solid rgba(108, 168, 255, 0.12);
                    border-radius: 999px;
                    padding: 6px 8px;
                }

                .fastclip-thorough-button {
                    color: #eef4ff;
                    background-image: linear-gradient(135deg, rgba(32, 40, 56, 0.96), rgba(16, 20, 28, 0.96));
                    border: 1px solid rgba(125, 176, 255, 0.14);
                    border-radius: 999px;
                    padding: 6px 12px;
                    box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.02), 0 0 12px rgba(74, 124, 255, 0.04);
                }

                .fastclip-thorough-button:hover {
                    border-color: rgba(125, 176, 255, 0.28);
                    background-image: linear-gradient(135deg, rgba(47, 59, 82, 0.96), rgba(19, 24, 34, 0.96));
                }

                .fastclip-thorough-zoom {
                    color: #8ceae3;
                    background-image: linear-gradient(135deg, rgba(52, 93, 156, 0.34), rgba(41, 159, 146, 0.22));
                    border: 1px solid rgba(96, 227, 208, 0.16);
                    border-radius: 999px;
                    padding: 6px 10px;
                    font-size: 11px;
                    font-weight: 800;
                    letter-spacing: 0.08em;
                }

                .fastclip-thorough-scroller,
                .fastclip-thorough-canvas {
                    background: transparent;
                    border: none;
                }

                .fastclip-thorough-canvas {
                    background-image: radial-gradient(circle at center, rgba(111, 155, 255, 0.06), transparent 48%);
                }

                .fastclip-thorough-stage {
                    background-image:
                        radial-gradient(circle at center, rgba(108, 164, 255, 0.08), transparent 42%),
                        linear-gradient(180deg, rgba(13, 16, 24, 0.74), rgba(7, 9, 12, 0.18));
                    border: 1px solid rgba(111, 170, 255, 0.10);
                    border-radius: 18px;
                    padding: 24px;
                    box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.02);
                }

                .fastclip-thorough-image {
                    background: transparent;
                    box-shadow: 0 0 36px rgba(74, 124, 255, 0.10);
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
