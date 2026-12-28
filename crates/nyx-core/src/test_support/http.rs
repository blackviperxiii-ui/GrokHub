//! One reader for the fake HTTP servers in tests.

use std::io::Read;

/// Reads one whole request, headers and `Content-Length` body, as text.
///
/// Closing a socket with request bytes still unread makes Windows reset the
/// connection, and the client loses the reply it was sent. One `read` is not
/// enough: a client may send the headers and the body in separate writes.
pub fn read_request(stream: &mut impl Read) -> String {
    let mut got = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(head) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            let body = String::from_utf8_lossy(&got[..head])
                .to_ascii_lowercase()
                .lines()
                .find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok())
                .unwrap_or(0usize);
            if got.len() >= head + 4 + body {
                break;
            }
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => got.extend_from_slice(&chunk[..n]),
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

#[cfg(test)]
mod tests {
    use super::read_request;
    use std::io::Read;

    #[test]
    fn a_body_sent_after_the_headers_is_read_too() {
        let head = "POST /prompt HTTP/1.1\r\nContent-Length: 4\r\n\r\n";
        let mut stream = head.as_bytes().chain(&b"body, next request"[..]);
        assert!(read_request(&mut stream).starts_with(&format!("{head}body")));
        assert_eq!(read_request(&mut &b"GET / HTTP/1.1\r\n\r\n"[..]).len(), 18);
    }
}
