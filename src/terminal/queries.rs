//! Terminal queries Rocky answers itself because the VT engine does not:
//! XTVERSION and XTGETTCAP.

/// XTVERSION reply: `DCS > | name(version) ST`, the form xterm uses.
pub fn xtversion_reply() -> Vec<u8> {
    format!("\x1bP>|Rocky({})\x1b\\", env!("CARGO_PKG_VERSION")).into_bytes()
}

/// XTGETTCAP (`DCS + q Pt ST`) reply. `request` is `Pt`: hex-encoded
/// capability names separated by `;`. Each name gets its own reply, as in
/// xterm and kitty: `DCS 1 + r name=value ST` for a known capability and
/// `DCS 0 + r name ST` otherwise.
///
/// Only capabilities whose values are unambiguous are reported: the terminal
/// name (`TN`, the session's `TERM`) and the colour count (`Co`/`colors`).
/// Everything else, kitty's private `kitty-query-*` names included, is
/// reported as unknown rather than guessed; programs then fall back to the
/// terminfo entry named by `TERM`.
pub fn xtgettcap_reply(request: &[u8], term: &str) -> Vec<u8> {
    let mut reply = Vec::new();
    for encoded in request.split(|byte| *byte == b';') {
        if encoded.is_empty() {
            continue;
        }
        let value = decode_hex(encoded).and_then(|name| match name.as_str() {
            "TN" | "name" => Some(term.to_owned()),
            "Co" | "colors" => Some("256".to_owned()),
            _ => None,
        });
        match value {
            Some(value) => {
                reply.extend_from_slice(b"\x1bP1+r");
                reply.extend_from_slice(&encoded.to_ascii_uppercase());
                reply.push(b'=');
                reply.extend_from_slice(encode_hex(value.as_bytes()).as_bytes());
            }
            None => {
                reply.extend_from_slice(b"\x1bP0+r");
                reply.extend_from_slice(encoded);
            }
        }
        reply.extend_from_slice(b"\x1b\\");
    }
    reply
}

fn decode_hex(encoded: &[u8]) -> Option<String> {
    if !encoded.len().is_multiple_of(2) {
        return None;
    }
    let bytes = encoded
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xtversion_reply_names_rocky_and_its_version() {
        assert_eq!(
            xtversion_reply(),
            format!("\x1bP>|Rocky({})\x1b\\", env!("CARGO_PKG_VERSION")).into_bytes()
        );
    }

    #[test]
    fn xtgettcap_answers_known_names_and_rejects_the_rest() {
        // "TN" = 544E, "colors" = 636F6C6F7273, "kitty-query-name" unknown.
        let reply = xtgettcap_reply(
            b"544e;636F6C6F7273;6b697474792d71756572792d6e616d65",
            "xterm-256color",
        );
        let expected = [
            format!("\x1bP1+r544E={}\x1b\\", encode_hex(b"xterm-256color")),
            format!("\x1bP1+r636F6C6F7273={}\x1b\\", encode_hex(b"256")),
            "\x1bP0+r6b697474792d71756572792d6e616d65\x1b\\".to_owned(),
        ]
        .concat();
        assert_eq!(String::from_utf8(reply).unwrap(), expected);
        // Malformed hex is unknown, not an error.
        assert_eq!(xtgettcap_reply(b"5", "x"), b"\x1bP0+r5\x1b\\");
        assert!(xtgettcap_reply(b"", "x").is_empty());
    }
}
