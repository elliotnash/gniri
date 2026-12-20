// SPDX-License-Identifier: GPL-3.0-or-later

//! Asking servers on the web. Every request gniri makes itself goes through
//! here, and says what gniri is and nothing of who runs it.

use std::sync::LazyLock;
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(12);
const MOST_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) fn agent(https_only: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(https_only)
        .user_agent(concat!("gniri/", env!("CARGO_PKG_VERSION")))
        .timeout_global(Some(PATIENCE))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

/// Whether `address` is one that [`read`] can ask.
pub fn is_web(address: &str) -> bool {
    address.split_once("://").is_some_and(|(scheme, _)| {
        ["http", "https"]
            .iter()
            .any(|web| scheme.eq_ignore_ascii_case(web))
    })
}

/// What is at `address`. Blocks until it is here.
pub fn read(address: &str) -> Result<Vec<u8>, String> {
    // Players have their covers on servers of the local network, too, which
    // seldom speak HTTPS.
    static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| agent(false));
    let failed = |error: ureq::Error| error.to_string();
    let mut answer = AGENT.get(escaped(address)).call().map_err(failed)?;
    if !answer.status().is_success() {
        return Err(format!("status {}", answer.status().as_u16()));
    }
    answer
        .body_mut()
        .with_config()
        .limit(MOST_BYTES)
        .read_to_vec()
        .map_err(failed)
}

/// `address` with what may not be in one escaped, such as spaces.
fn escaped(address: &str) -> String {
    let mut escaped = String::with_capacity(address.len());
    for byte in address.bytes() {
        if byte.is_ascii_graphic() && !b"\"<>\\^`{|}".contains(&byte) {
            escaped.push(char::from(byte));
        } else {
            escaped.push_str(&format!("%{byte:02X}"));
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    use super::*;

    /// A server that gives `answers` one after another, and what it was
    /// asked.
    fn serve(answers: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let asked = std::thread::spawn(move || {
            answers
                .iter()
                .map(|answer| {
                    let (mut stream, _) = listener.accept().unwrap();
                    let request: Vec<String> = BufReader::new(&stream)
                        .lines()
                        .map_while(Result::ok)
                        .take_while(|line| !line.is_empty())
                        .collect();
                    stream.write_all(answer.as_bytes()).unwrap();
                    request.join("\n")
                })
                .collect()
        });
        (address, asked)
    }

    fn answer(status: &str, body: &str) -> String {
        let length = body.len();
        format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n{body}")
    }

    #[test]
    fn reads_what_is_at_an_address() {
        let (address, asked) = serve(vec![answer("200 OK", "a picture")]);
        let read = read(&format!("{address}/My Album/für.png?size=2&x=%20"));
        assert_eq!(read.as_deref(), Ok(&b"a picture"[..]));
        let asked = asked.join().unwrap().remove(0);
        assert!(
            asked.starts_with("GET /My%20Album/f%C3%BCr.png?size=2&x=%20 "),
            "{asked}"
        );
        assert!(asked.to_lowercase().contains("user-agent: gniri/"));
    }

    #[test]
    fn follows_where_an_address_leads() {
        let moved = "HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: /there\r\n\
                     Content-Length: 0\r\n\r\n";
        let (address, asked) = serve(vec![moved.to_owned(), answer("200 OK", "here")]);
        assert_eq!(read(&address).as_deref(), Ok(&b"here"[..]));
        assert!(asked.join().unwrap()[1].starts_with("GET /there "));
    }

    #[test]
    fn an_error_page_is_no_picture() {
        let (address, _) = serve(vec![answer("404 Not Found", "sorry")]);
        assert_eq!(read(&address), Err("status 404".to_owned()));
        assert!(read("https://").is_err());
    }

    #[test]
    fn knows_a_web_address() {
        assert!(is_web("https://example.com/a.png") && is_web("HTTP://example.com"));
        assert!(!is_web("smb://example.com/a.png") && !is_web("data:image/png;base64,AAAA"));
    }
}
