use aes::Aes256;
use aes::cipher::{BlockCipherDecrypt, KeyInit};
use base64::{Engine, engine::general_purpose::STANDARD};
use concord_config::proxy::SsrOpts;
use sha2::{Digest, Sha256};

use crate::ctx::{BuildCtx, BuildError};

pub(super) fn decode_options(opts: &SsrOpts, ctx: &BuildCtx) -> Result<SsrOpts, BuildError> {
    let mut decoded = opts.clone();
    let salt = read_salt(ctx)?;
    let (host, port) =
        decode_endpoint(&opts.server, &opts.protocol_param, &salt).ok_or_else(|| {
            BuildError::invalid(
                "cannot decode MACC server with the configured salt and protocol parameter",
            )
        })?;
    decoded.server = host;
    if decoded.port == 0 {
        decoded.port = port;
    }
    Ok(decoded)
}

fn read_salt(ctx: &BuildCtx) -> Result<String, BuildError> {
    if let Ok(salt) = std::env::var("MIHOMO_MACC_SALT")
        && !salt.is_empty()
    {
        return Ok(salt);
    }
    if let Some(home) = &ctx.home {
        match home.read_bounded("macc.salt", 4096) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes)
                    .map_err(|_| BuildError::invalid("macc.salt must contain valid UTF-8"))?;
                let salt = text.trim_end_matches(['\r', '\n']);
                if !salt.is_empty() {
                    return Ok(salt.to_owned());
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {
                return Err(BuildError::invalid(
                    "cannot read macc.salt from the core home",
                ));
            }
        }
    }
    let salt = include_str!("macc-default.salt").trim_end_matches(['\r', '\n']);
    if salt.is_empty() {
        return Err(BuildError::invalid(
            "MACC requires MIHOMO_MACC_SALT or macc.salt in the core home",
        ));
    }
    Ok(salt.to_owned())
}

fn decode_endpoint(server: &str, parameter: &str, salt: &str) -> Option<(String, u16)> {
    let (prefix, rest) = server.split_once('-')?;
    if prefix.is_empty() {
        return None;
    }
    if let Some((payload, domain)) = rest.split_once('.')
        && let Some(endpoint) = decode_payload(domain, payload, parameter, salt)
    {
        return Some(endpoint);
    }
    let (domain, payload) = rest.rsplit_once('-')?;
    decode_payload(domain, payload, parameter, salt)
}

fn decode_payload(
    domain: &str,
    payload: &str,
    parameter: &str,
    salt: &str,
) -> Option<(String, u16)> {
    if payload.is_empty() || domain.is_empty() || domain.starts_with('.') {
        return None;
    }
    if let Ok(bytes) = hex::decode(payload) {
        if let Some((_, suffix)) = domain.split_once('.')
            && !suffix.is_empty()
            && let Some(endpoint) = decrypt_endpoint(&bytes, suffix, parameter, salt, false)
        {
            return Some(endpoint);
        }
        decrypt_endpoint(&bytes, domain, parameter, salt, false)
    } else {
        decrypt_endpoint(
            &STANDARD.decode(payload).ok()?,
            domain,
            parameter,
            salt,
            true,
        )
    }
}

fn decrypt_endpoint(
    encrypted: &[u8],
    domain: &str,
    parameter: &str,
    salt: &str,
    cbc: bool,
) -> Option<(String, u16)> {
    let mut ciphertext = encrypted.as_chunks::<16>();
    if !ciphertext.1.is_empty() {
        return None;
    }
    let mut previous = if cbc {
        let (iv, blocks) = ciphertext.0.split_first()?;
        ciphertext.0 = blocks;
        *iv
    } else {
        [0; 16]
    };
    let mut hash = Sha256::new();
    hash.update(domain.as_bytes());
    hash.update(parameter.as_bytes());
    hash.update(salt.as_bytes());
    let cipher = Aes256::new_from_slice(&hash.finalize()).ok()?;
    let mut plain = Vec::with_capacity(ciphertext.0.len() * 16);
    for bytes in ciphertext.0 {
        let mut block = aes::Block::from(*bytes);
        cipher.decrypt_block(&mut block);
        if cbc {
            for (byte, iv) in block.iter_mut().zip(previous) {
                *byte ^= iv;
            }
            previous = *bytes;
        }
        plain.extend_from_slice(&block);
    }
    let padding = *plain.last()? as usize;
    if !(1..=16).contains(&padding) {
        return None;
    }
    let (endpoint, pad) = plain.split_at(plain.len().checked_sub(padding)?);
    if !pad.iter().all(|byte| *byte as usize == padding) {
        return None;
    }
    let (host, port) = std::str::from_utf8(endpoint).ok()?.rsplit_once(':')?;
    let host = if let Some(bracketed) = host.strip_prefix('[') {
        bracketed.strip_suffix(']')?
    } else if host.contains(':') {
        return None;
    } else {
        host
    };
    if host.is_empty() || host.contains([' ', '\t', '\r', '\n', '\0', '/', '[', ']']) {
        return None;
    }
    let port = port.parse::<u16>().ok().filter(|port| *port != 0)?;
    Some((host.to_owned(), port))
}

#[cfg(test)]
mod tests {
    use super::decode_endpoint;

    #[test]
    fn macc_decodes_legacy_hex_and_iv_prefixed_cbc() {
        let parameter = "12345:test-key";
        let salt = "test-salt";
        assert_eq!(
            decode_endpoint(
                "test-9d9abd690137c79d97ca800bf0cb565b.relay.example.test",
                parameter,
                salt
            ),
            Some(("127.0.0.1".into(), 10808))
        );
        for server in [
            "test-4671ada0ed9b79e613e2fb6b98786457.my-relay.example.test",
            "test-my-relay.example.test-c825c3f43baff01a0ae2d63da701a5e2",
        ] {
            assert_eq!(
                decode_endpoint(server, parameter, salt),
                Some(("127.0.0.1".into(), 10808)),
                "{server}"
            );
        }
        for server in [
            "test-relay.example.test-MDEyMzQ1Njc4OWFiY2RlZuuU+St2XyVyrFgWvgBEWaU=",
            "test-MDEyMzQ1Njc4OWFiY2RlZuuU+St2XyVyrFgWvgBEWaU=.relay.example.test",
        ] {
            assert_eq!(
                decode_endpoint(server, parameter, salt),
                Some(("127.0.0.1".into(), 20808)),
                "{server}"
            );
        }
        assert_eq!(
            decode_endpoint("test-relay.example.test-0000", parameter, salt),
            None
        );
        assert_eq!(
            decode_endpoint(
                "test-9d9abd690137c79d97ca800bf0cb565b.relay.example.test",
                parameter,
                "wrong"
            ),
            None
        );
    }
}
