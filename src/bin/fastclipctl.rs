use anyhow::{Result, anyhow};
use fastclip::paths::AppPaths;
use fastclip::protocol::{Request, Response, send_request};

fn main() -> Result<()> {
    let paths = AppPaths::discover()?;
    let mut args = std::env::args().skip(1);

    match args.next().as_deref() {
        Some("slot") => {
            let slot = args
                .next()
                .ok_or_else(|| anyhow!("usage: fastclipctl slot <1-9>"))?
                .parse::<u8>()?;
            expect_ok(send_request(
                &paths.socket_path,
                &Request::SelectSlot { slot },
            )?)
        }
        Some("snippet") => {
            let trigger = args
                .next()
                .ok_or_else(|| anyhow!("usage: fastclipctl snippet </trigger>"))?;
            expect_ok(send_request(
                &paths.socket_path,
                &Request::ExpandSnippet { trigger },
            )?)
        }
        Some("help") | Some("--help") | Some("-h") | None => {
            println!("Usage:\n  fastclipctl slot <1-9>\n  fastclipctl snippet </trigger>");
            Ok(())
        }
        Some(other) => Err(anyhow!("unknown subcommand: {other}")),
    }
}

fn expect_ok(response: Response) -> Result<()> {
    match response {
        Response::Ok => Ok(()),
        Response::Error { message } => Err(anyhow!(message)),
        _ => Err(anyhow!("daemon returned an unexpected response")),
    }
}
