use anyhow::{Context, Result, anyhow};
use fastclip::db::HistoryDb;
use fastclip::paths::AppPaths;
use fastclip::protocol::{Request, Response, read_request, write_response};
use fastclip::x11::run_monitor;
use std::fs;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc;
use std::thread;
use x11_clipboard::Clipboard;

fn main() -> Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("--help") | Some("-h") => {
            println!("Usage: fastclipd\n\nRuns the background X11 clipboard history daemon.");
            return Ok(());
        }
        Some("--version") | Some("-V") => {
            println!("fastclipd {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some(other) => return Err(anyhow!("unknown argument: {other}")),
        None => {}
    }

    let paths = AppPaths::discover()?;
    paths.ensure_dirs()?;

    let db = HistoryDb::open(&paths.db_path)?;
    let listener = bind_listener(&paths)?;

    let (tx, rx) = mpsc::channel();
    let server_db_path = paths.db_path.clone();

    thread::spawn(move || {
        if let Err(err) = run_server(listener, &server_db_path) {
            eprintln!("fastclipd server error: {err:#}");
        }
    });

    thread::spawn(move || {
        if let Err(err) = run_monitor(tx) {
            eprintln!("fastclipd monitor error: {err:#}");
        }
    });

    for item in rx {
        if let Err(err) = db.insert_capture(&item) {
            eprintln!("fastclipd database error: {err:#}");
        }
    }

    Err(anyhow!("clipboard monitor stopped unexpectedly"))
}

fn bind_listener(paths: &AppPaths) -> Result<UnixListener> {
    if paths.socket_path.exists() {
        match UnixStream::connect(&paths.socket_path) {
            Ok(_) => return Err(anyhow!("fastclipd is already running")),
            Err(_) => {
                fs::remove_file(&paths.socket_path).with_context(|| {
                    format!(
                        "failed to remove stale socket {}",
                        paths.socket_path.display()
                    )
                })?;
            }
        }
    }

    UnixListener::bind(&paths.socket_path)
        .with_context(|| format!("failed to bind {}", paths.socket_path.display()))
}

fn run_server(listener: UnixListener, db_path: &std::path::Path) -> Result<()> {
    let db = HistoryDb::open(db_path)?;
    let clipboard = Clipboard::new().context("failed to connect to the X11 clipboard")?;

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                if let Err(err) = handle_client(stream, &db, &clipboard) {
                    eprintln!("fastclipd client error: {err:#}");
                }
            }
            Err(err) => eprintln!("fastclipd socket error: {err:#}"),
        }
    }

    Ok(())
}

fn handle_client(stream: UnixStream, db: &HistoryDb, clipboard: &Clipboard) -> Result<()> {
    let (mut stream, request) = read_request(stream)?;

    let response = match request {
        Request::Ping => Response::Pong,
        Request::List { limit } => Response::List {
            items: db.list_items(limit)?,
        },
        Request::SetClipboard { target, data } => {
            let target = clipboard.setter.get_atom(&target)?;
            clipboard.store(clipboard.setter.atoms.clipboard, target, data)?;
            Response::Ok
        }
        Request::Select { id } => match db.get_item(id)? {
            Some(item) => {
                let target = clipboard.setter.get_atom(&item.target)?;
                clipboard.store(clipboard.setter.atoms.clipboard, target, item.data)?;
                Response::Ok
            }
            None => Response::Error {
                message: format!("history item {id} not found"),
            },
        },
        Request::SelectSlot { slot } => match db.get_slot_item_id(slot)? {
            Some(item_id) => match db.get_item(item_id)? {
                Some(item) => {
                    let target = clipboard.setter.get_atom(&item.target)?;
                    clipboard.store(clipboard.setter.atoms.clipboard, target, item.data)?;
                    Response::Ok
                }
                None => Response::Error {
                    message: format!("slot {slot} points to a missing history item"),
                },
            },
            None => Response::Error {
                message: format!("slot {slot} is empty"),
            },
        },
        Request::ExpandSnippet { trigger } => match db.find_snippet_item_id(&trigger)? {
            Some(item_id) => match db.get_item(item_id)? {
                Some(item) => {
                    let target = clipboard.setter.get_atom(&item.target)?;
                    clipboard.store(clipboard.setter.atoms.clipboard, target, item.data)?;
                    Response::Ok
                }
                None => Response::Error {
                    message: format!("snippet {trigger} points to a missing history item"),
                },
            },
            None => Response::Error {
                message: format!("snippet {trigger} not found"),
            },
        },
    };

    write_response(&mut stream, &response)
}
