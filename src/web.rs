use crate::{
    ItemId,
    ledger::{inventory, stats},
};
use eyre::{Result, eyre};
use rusqlite::Connection;
use std::io::{Cursor, Read};
use tiny_http::{Header, Method, Request, Response, Server};
use url::form_urlencoded;

type Reply = Response<Cursor<Vec<u8>>>;

pub fn run(db: &mut Connection, port: u16) -> Result<()> {
    let server = Server::http((std::net::Ipv4Addr::LOCALHOST, port))
        .map_err(|e| eyre!("Cannot start web app: {e}"))?;
    let host = server.server_addr().to_string();
    let origin = format!("http://{host}");
    println!("Open {origin}/ in your browser. Press Ctrl-C to stop.");
    for mut request in server.incoming_requests() {
        let mut response = route(db, &mut request, &host, &origin).unwrap_or_else(|e| {
            eprintln!("Web request failed: {e:#}");
            error(
                500,
                "Cannot access the ledger. Check the terminal for details.",
            )
        });
        for (name, value) in [
            ("Cache-Control", "no-store"),
            ("X-Content-Type-Options", "nosniff"),
            ("Referrer-Policy", "no-referrer"),
            ("Cross-Origin-Resource-Policy", "same-origin"),
            (
                "Content-Security-Policy",
                "default-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
            ),
        ] {
            response.add_header(header(name, value));
        }
        // A search superseded by the next keystroke may already have disconnected.
        let _ = request.respond(response);
    }
    Ok(())
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).unwrap()
}

fn reply(mime: &str, body: impl Into<Vec<u8>>) -> Reply {
    Response::from_data(body).with_header(header("Content-Type", mime))
}

fn error(status: u16, message: &str) -> Reply {
    reply(
        "application/json",
        serde_json::json!({"error": message}).to_string(),
    )
    .with_status_code(status)
}

fn route(db: &mut Connection, request: &mut Request, host: &str, origin: &str) -> Result<Reply> {
    let get = |name: &'static str| {
        request
            .headers()
            .iter()
            .find(|h| h.field.equiv(name))
            .map(|h| h.value.as_str())
    };
    // Reject DNS rebinding and cross-site writes, including simple form submissions.
    if get("Host") != Some(host) || get("Origin").is_some_and(|o| o != origin) {
        return Ok(error(403, "Use the address printed by purchases web."));
    }
    let (path, query) = request.url().split_once('?').unwrap_or((request.url(), ""));
    match (request.method(), path) {
        (&Method::Get, "/") => Ok(reply(
            "text/html; charset=utf-8",
            include_str!("web/index.html"),
        )),
        (&Method::Get, "/app.js") => Ok(reply(
            "text/javascript; charset=utf-8",
            include_str!("web/app.js"),
        )),
        (&Method::Get, "/app.css") => Ok(reply(
            "text/css; charset=utf-8",
            include_str!("web/app.css"),
        )),
        (&Method::Get, "/api/items") => {
            let args = form_urlencoded::parse(query.as_bytes())
                .collect::<std::collections::HashMap<_, _>>();
            let arg = |key: &str| args.get(key).map_or("", |s| s.as_ref());
            let Ok(offset) = args.get("offset").map_or(Ok(0), |s| s.parse()) else {
                return Ok(error(400, "Invalid page offset."));
            };
            let page = inventory::page(
                db,
                inventory::Filters {
                    term: arg("q"),
                    source: arg("source"),
                    category: arg("category"),
                    oldest: arg("sort") == "oldest",
                    offset,
                },
            )?;
            Ok(reply("application/json", page))
        }
        (&Method::Get, "/api/stats") => Ok(reply(
            "application/json",
            serde_json::to_vec(&stats::load(db)?)?,
        )),
        (&Method::Get, path) if path.starts_with("/api/photos/") => {
            if let Ok(id) = path["/api/photos/".len()..].parse::<ItemId>()
                && let Some(bytes) = inventory::photo(db, id)?
            {
                return Ok(reply("image/avif", bytes));
            }
            Ok(error(404, "No photo available."))
        }
        (&Method::Post, "/api/merge") => {
            if get("Origin") != Some(origin)
                || get("Content-Type").and_then(|s| s.split(';').next()) != Some("application/json")
            {
                return Ok(error(403, "Merge purchases from the local app."));
            }
            let Some(size) = request.body_length().filter(|&n| n <= 16384) else {
                return Ok(error(413, "Invalid merge request size."));
            };
            let mut body = Vec::with_capacity(size);
            request
                .as_reader()
                .take(size as u64)
                .read_to_end(&mut body)?;
            let Ok(merge) = serde_json::from_slice(&body) else {
                return Ok(error(400, "Select two purchases to merge."));
            };
            if !inventory::merge(db, merge)? {
                return Ok(error(
                    409,
                    "Select two different purchases in the same currency. Refresh if the ledger changed.",
                ));
            }
            Ok(reply("application/json", "{}"))
        }
        _ => Ok(error(404, "Not found.")),
    }
}
