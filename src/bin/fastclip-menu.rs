use anyhow::{anyhow, Context, Result};
use fastclip::model::{kind_tag, HistoryItem};
use fastclip::paths::AppPaths;
use fastclip::preview::human_size;
use fastclip::protocol::{send_request, Request, Response};
use gdk::keys::constants;
use gdk::ModifierType;
use glib::{timeout_add_local, ControlFlow, Propagation};
use gtk::prelude::*;
use gtk::{
    Align, Box as GtkBox, CssProvider, Entry, Label, ListBox, ListBoxRow, Orientation, PolicyType,
    Revealer, RevealerTransitionType, ScrolledWindow, SelectionMode, StyleContext, Window,
    WindowPosition, WindowType,
};
use std::cell::{Cell, RefCell};
use std::env;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

const MENU_LIMIT: usize = 120;
const COMPACT_WIDTH: i32 = 720;
const COMPACT_HEIGHT: i32 = 320;
const EXPANDED_WIDTH: i32 = 1020;
const EXPANDED_HEIGHT: i32 = 560;
const COMPACT_LIST_HEIGHT: i32 = 170;
const EXPANDED_LIST_HEIGHT: i32 = 380;
const ANIMATION_STEPS: i32 = 12;

#[derive(Clone)]
struct DetailWidgets {
    title: Label,
    meta: Label,
    body: Label,
}

fn main() -> Result<()> {
    match env::args().nth(1).as_deref() {
        Some("--help") | Some("-h") => {
            println!(
                "Usage: fastclip-menu\n\nOpens the compact clipboard picker and starts fastclipd if needed."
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

    gtk::init().context("failed to initialize GTK")?;
    install_css()?;
    show_picker(paths, items)?;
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

fn show_picker(paths: AppPaths, items: Vec<HistoryItem>) -> Result<()> {
    let window = Window::new(WindowType::Toplevel);
    window.set_title("Clipboard");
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

    let shell = GtkBox::new(Orientation::Vertical, 0);
    shell.style_context().add_class("fastclip-shell");

    let content = GtkBox::new(Orientation::Vertical, 14);
    content.set_margin_top(16);
    content.set_margin_bottom(16);
    content.set_margin_start(16);
    content.set_margin_end(16);

    let title_row = GtkBox::new(Orientation::Horizontal, 12);
    let title = Label::new(Some("Clipboard"));
    title.set_halign(Align::Start);
    title.style_context().add_class("fastclip-title");

    let mode_hint = Label::new(Some("Ctrl+Space expands details"));
    mode_hint.set_halign(Align::End);
    mode_hint.set_hexpand(true);
    mode_hint.style_context().add_class("fastclip-mode-hint");

    title_row.pack_start(&title, false, false, 0);
    title_row.pack_start(&mode_hint, true, true, 0);

    let subtitle = Label::new(Some("Type to filter. Enter copies the selected item."));
    subtitle.set_halign(Align::Start);
    subtitle.style_context().add_class("fastclip-subtitle");

    let entry = Entry::new();
    entry.set_placeholder_text(Some("Search clipboard history"));
    entry.style_context().add_class("fastclip-entry");

    let body = GtkBox::new(Orientation::Horizontal, 16);

    let left_column = GtkBox::new(Orientation::Vertical, 12);
    left_column.set_hexpand(true);
    left_column.set_vexpand(true);

    let list = ListBox::new();
    list.set_selection_mode(SelectionMode::Single);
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
    detail_revealer.set_transition_duration(180);
    detail_revealer.set_reveal_child(false);

    let detail_shell = GtkBox::new(Orientation::Vertical, 10);
    detail_shell.set_size_request(280, -1);
    detail_shell
        .style_context()
        .add_class("fastclip-detail-shell");

    let detail_title = Label::new(Some("Selection Details"));
    detail_title.set_xalign(0.0);
    detail_title.set_line_wrap(true);
    detail_title
        .style_context()
        .add_class("fastclip-detail-title");

    let detail_meta = Label::new(Some("Kind  text"));
    detail_meta.set_xalign(0.0);
    detail_meta
        .style_context()
        .add_class("fastclip-detail-meta");

    let detail_body = Label::new(Some(
        "Select an item to inspect it. Press Enter to place it back on the clipboard.",
    ));
    detail_body.set_xalign(0.0);
    detail_body.set_line_wrap(true);
    detail_body
        .style_context()
        .add_class("fastclip-detail-body");

    detail_shell.pack_start(&detail_title, false, false, 0);
    detail_shell.pack_start(&detail_meta, false, false, 0);
    detail_shell.pack_start(&detail_body, true, true, 0);
    detail_revealer.add(&detail_shell);

    body.pack_start(&left_column, true, true, 0);
    body.pack_start(&detail_revealer, false, false, 0);

    content.pack_start(&title_row, false, false, 0);
    content.pack_start(&subtitle, false, false, 0);
    content.pack_start(&entry, false, false, 0);
    content.pack_start(&body, true, true, 0);
    shell.pack_start(&content, true, true, 0);
    window.add(&shell);

    let details = DetailWidgets {
        title: detail_title,
        meta: detail_meta,
        body: detail_body,
    };

    let all_items = Rc::new(items);
    let filtered_items = Rc::new(RefCell::new(Vec::<HistoryItem>::new()));
    let expanded = Rc::new(Cell::new(false));

    render_rows(
        &list,
        &footer,
        &details,
        &filtered_items,
        &all_items,
        expanded.get(),
        "",
    );

    {
        let list = list.clone();
        let footer = footer.clone();
        let details = details.clone();
        let filtered_items = filtered_items.clone();
        let all_items = all_items.clone();
        let expanded = expanded.clone();
        entry.connect_changed(move |entry| {
            render_rows(
                &list,
                &footer,
                &details,
                &filtered_items,
                &all_items,
                expanded.get(),
                entry.text().as_str(),
            );
        });
    }

    {
        let details = details.clone();
        let filtered_items = filtered_items.clone();
        list.connect_row_selected(move |list, _| {
            refresh_details(list, &filtered_items, &details);
        });
    }

    {
        let window = window.clone();
        let list = list.clone();
        let scroll = scroll.clone();
        let footer = footer.clone();
        let mode_hint = mode_hint.clone();
        let detail_revealer = detail_revealer.clone();
        let filtered_items = filtered_items.clone();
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
                &filtered_items,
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
        let filtered_items = filtered_items.clone();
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
                &filtered_items,
                &paths,
                &expanded,
                event,
            )
        });
    }

    {
        let window = window.clone();
        let list = list.clone();
        let filtered_items = filtered_items.clone();
        let paths = paths.clone();
        list.clone().connect_row_activated(move |_, _| {
            if activate_selected(&paths, &list, &filtered_items).is_ok() {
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
    filtered_items: &Rc<RefCell<Vec<HistoryItem>>>,
    paths: &AppPaths,
    expanded: &Rc<Cell<bool>>,
    event: &gdk::EventKey,
) -> Propagation {
    if event.state().contains(ModifierType::CONTROL_MASK) && event.keyval() == constants::space {
        let next = !expanded.get();
        expanded.set(next);
        detail_revealer.set_reveal_child(next);
        scroll.set_min_content_height(if next {
            EXPANDED_LIST_HEIGHT
        } else {
            COMPACT_LIST_HEIGHT
        });
        mode_hint.set_text(if next {
            "Ctrl+Space collapses details"
        } else {
            "Ctrl+Space expands details"
        });
        update_footer(footer, filtered_items.borrow().len(), next);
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
            if activate_selected(paths, list, filtered_items).is_ok() {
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
    filtered_items: &Rc<RefCell<Vec<HistoryItem>>>,
    all_items: &[HistoryItem],
    expanded: bool,
    query: &str,
) {
    let query = query.trim().to_lowercase();
    let visible = all_items
        .iter()
        .filter(|item| matches_query(item, &query))
        .cloned()
        .collect::<Vec<_>>();

    for child in list.children() {
        list.remove(&child);
    }

    for item in &visible {
        list.add(&build_row(item));
    }

    *filtered_items.borrow_mut() = visible;
    update_footer(footer, filtered_items.borrow().len(), expanded);

    if let Some(row) = list.row_at_index(0) {
        list.select_row(Some(&row));
    }

    refresh_details(list, filtered_items, details);
    list.show_all();
}

fn build_row(item: &HistoryItem) -> ListBoxRow {
    let row = ListBoxRow::new();
    row.style_context().add_class("fastclip-row");

    let outer = GtkBox::new(Orientation::Horizontal, 12);
    outer.set_margin_top(8);
    outer.set_margin_bottom(8);
    outer.set_margin_start(10);
    outer.set_margin_end(10);

    let badge = Label::new(Some(&kind_tag(item.kind.as_str()).to_uppercase()));
    badge.set_halign(Align::Start);
    badge.set_valign(Align::Center);
    badge.style_context().add_class("fastclip-badge");

    let text_box = GtkBox::new(Orientation::Vertical, 3);

    let preview = Label::new(Some(&item.preview));
    preview.set_xalign(0.0);
    preview.set_line_wrap(false);
    preview.set_ellipsize(gtk::pango::EllipsizeMode::End);
    preview.style_context().add_class("fastclip-preview");

    let meta = Label::new(Some(&format!(
        "{}   {}",
        item.kind,
        human_size(item.size_bytes)
    )));
    meta.set_xalign(0.0);
    meta.style_context().add_class("fastclip-meta");

    text_box.pack_start(&preview, false, false, 0);
    text_box.pack_start(&meta, false, false, 0);

    outer.pack_start(&badge, false, false, 0);
    outer.pack_start(&text_box, true, true, 0);
    row.add(&outer);
    row
}

fn refresh_details(
    list: &ListBox,
    filtered_items: &Rc<RefCell<Vec<HistoryItem>>>,
    details: &DetailWidgets,
) {
    let Some(index) = list.selected_row().map(|row| row.index() as usize) else {
        details.title.set_text("Selection Details");
        details.meta.set_text("No clipboard item selected");
        details
            .body
            .set_text("Move through the list and press Enter to restore the highlighted item.");
        return;
    };

    let Some(item) = filtered_items.borrow().get(index).cloned() else {
        return;
    };

    details.title.set_text(&item.preview);
    details.meta.set_text(&format!(
        "Type  {}    Size  {}    History ID  #{}",
        item.kind,
        human_size(item.size_bytes),
        item.id
    ));
    details.body.set_text(&detail_message(&item));
}

fn detail_message(item: &HistoryItem) -> String {
    match item.kind.as_str() {
        "image" => format!(
            "This is an image clipboard entry. Restoring it will put the original image payload back on the clipboard.\n\nPreview: {}",
            item.preview
        ),
        "uris" | "files" => format!(
            "This entry contains copied file targets or URI paths. Restoring it is useful for file managers and editors that understand URI clipboard payloads.\n\nPreview: {}",
            item.preview
        ),
        _ => format!(
            "This entry is ready to paste back immediately.\n\nPreview: {}",
            item.preview
        ),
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
    }
}

fn activate_selected(
    paths: &AppPaths,
    list: &ListBox,
    filtered_items: &Rc<RefCell<Vec<HistoryItem>>>,
) -> Result<()> {
    let index = list
        .selected_row()
        .map(|row| row.index() as usize)
        .ok_or_else(|| anyhow!("no clipboard item selected"))?;

    let id = filtered_items
        .borrow()
        .get(index)
        .map(|item| item.id)
        .ok_or_else(|| anyhow!("selected clipboard row is out of range"))?;

    match send_request(&paths.socket_path, &Request::Select { id })? {
        Response::Ok => Ok(()),
        Response::Error { message } => Err(anyhow!(message)),
        _ => Err(anyhow!("daemon returned an unexpected response")),
    }
}

fn update_footer(footer: &Label, count: usize, expanded: bool) {
    let items = match count {
        0 => "No matching items".to_string(),
        1 => "1 item".to_string(),
        _ => format!("{} items", count),
    };

    let mode = if expanded { "expanded" } else { "compact" };

    footer.set_text(&format!(
        "{}  •  {} mode  •  Alt+Enter toggles details",
        items, mode
    ));
}

fn animate_window_in(window: &Window) {
    window.set_opacity(0.0);

    let window = window.clone();
    let mut opacity = 0.0f64;
    timeout_add_local(Duration::from_millis(12), move || {
        opacity += 0.16;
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
                    background: rgba(32, 30, 29, 0.94);
                    border: 1px solid rgba(214, 93, 14, 0.38);
                    border-radius: 18px;
                    box-shadow: 0 18px 48px rgba(0, 0, 0, 0.50);
                }

                .fastclip-title {
                    color: #fbf1c7;
                    font-size: 20px;
                    font-weight: 800;
                }

                .fastclip-mode-hint,
                .fastclip-subtitle,
                .fastclip-footer,
                .fastclip-detail-meta,
                .fastclip-meta {
                    color: rgba(235, 219, 178, 0.66);
                }

                .fastclip-mode-hint,
                .fastclip-subtitle,
                .fastclip-footer,
                .fastclip-meta,
                .fastclip-detail-meta {
                    font-size: 12px;
                }

                .fastclip-entry {
                    color: #fbf1c7;
                    background: rgba(54, 50, 48, 0.95);
                    border: 1px solid rgba(146, 131, 116, 0.30);
                    border-radius: 12px;
                    padding: 11px 14px;
                    caret-color: #d65d0e;
                }

                .fastclip-entry:focus {
                    border-color: rgba(214, 93, 14, 0.82);
                    box-shadow: none;
                }

                .fastclip-scroll,
                .fastclip-list {
                    background: transparent;
                    border: none;
                }

                .fastclip-row {
                    background: transparent;
                    border-radius: 14px;
                }

                .fastclip-row:selected,
                .fastclip-row:selected:focus {
                    background: rgba(214, 93, 14, 0.16);
                }

                .fastclip-badge {
                    color: #fbf1c7;
                    background: rgba(214, 93, 14, 0.90);
                    border-radius: 999px;
                    font-size: 10px;
                    font-weight: 800;
                    min-width: 38px;
                    padding: 5px 8px;
                }

                .fastclip-preview,
                .fastclip-detail-title,
                .fastclip-detail-body {
                    color: #ebdbb2;
                }

                .fastclip-preview {
                    font-size: 14px;
                    font-weight: 700;
                }

                .fastclip-detail-shell {
                    background: rgba(50, 46, 44, 0.70);
                    border: 1px solid rgba(146, 131, 116, 0.18);
                    border-radius: 14px;
                    padding: 14px;
                }

                .fastclip-detail-title {
                    font-size: 18px;
                    font-weight: 800;
                }

                .fastclip-detail-body {
                    font-size: 13px;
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
