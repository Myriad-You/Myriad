//! Same-origin addresses for pictures hosted on other sites.
//!
//! A Tapp's sandbox loads images from this site and from the remote hosts its
//! installer approved, nothing else. An avatar on another federated instance,
//! or an account avatar on an OAuth provider's CDN, is on neither list, so the
//! server relays it: [`same_origin_image`] turns its URL into
//! `/api/proxy/image/signed?s=…`, and the relay serves only addresses made
//! here.
//!
//! `s` is the URL encrypted, not just signed: an account avatar's URL names
//! the person's account at the provider, and these addresses go to anyone who
//! can see the avatar. That holds for hosts on the hotlink list too, which
//! elsewhere on the site keep `/api/proxy/image?url=…`.
//!
//! What gets signed is what decides where the relay may go, so sign only an
//! address this site has on record as a person's avatar: a user's, or the one
//! a remote actor's own document names. Never one a caller supplies in the same
//! breath, such as a room's picture: a Tapp that may create rooms would then
//! have any URL signed, and show pictures from hosts nobody approved
//! (`media:remote`), with what it read about the visitor in the URL. A Tapp
//! that opens a channel to a server of its author's can still get that one
//! actor's avatar signed; showing remote avatars at all comes with that.
//!
//! The address depends on the URL alone and does not expire, so the same
//! picture always has the same address and browsers can cache it. The nonce is
//! a keyed digest of the URL: it repeats only when the whole address does.
//!
//! Addresses made before the URL was encrypted (`?url=…&sig=…`) are still
//! served, since a Tapp may have stored one; none are made any more.

use std::sync::OnceLock;

use aes_gcm::{Aes256Gcm, Nonce, aead::Aead};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use url::Url;

use myriad_image_proxy::is_allowed_proxy_url;

/// Route of the relay (see `api::proxy::proxy_signed_image`).
pub const SIGNED_IMAGE_PATH: &str = "/api/proxy/image/signed";
/// Longest source URL signed or relayed, as for the other image proxy.
pub const MAX_SOURCE_URL_BYTES: usize = 2048;
/// The URL is padded to a multiple of this before it is encrypted, so that the
/// address tells its length no closer than that.
const PAD_BYTES: usize = 128;
const NONCE_BYTES: usize = 12;
const TAG_BYTES: usize = 16;
/// Longest `s` worth decoding.
const MAX_TOKEN_BYTES: usize =
    (NONCE_BYTES + MAX_SOURCE_URL_BYTES.next_multiple_of(PAD_BYTES) + TAG_BYTES).div_ceil(3) * 4;

/// Keys of the addresses, each derived from the installation's data key.
struct Keys {
    seal: [u8; 32],
    nonce: [u8; 32],
    /// For addresses made before the URL was encrypted.
    legacy_signature: [u8; 32],
}

fn keys() -> &'static Keys {
    static KEYS: OnceLock<Keys> = OnceLock::new();
    KEYS.get_or_init(|| {
        let data_key = crate::services::data_key::data_key();
        Keys {
            seal: data_key.derive_subkey("sealed-image-url-v1"),
            nonce: data_key.derive_subkey("sealed-image-url-nonce-v1"),
            legacy_signature: data_key.derive_subkey("signed-image-url-v1"),
        }
    })
}

fn mac(key: &[u8; 32], url: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(url.as_bytes());
    mac
}

/// The nonce is computed from the URL. Reusing one for two URLs would undo the
/// encryption, so it must not depend on anything less than all of it.
fn nonce_for(keys: &Keys, url: &str) -> [u8; NONCE_BYTES] {
    let digest = mac(&keys.nonce, url).finalize().into_bytes();
    std::array::from_fn(|index| digest[index])
}

/// `url` has no space at its end, which is what the padding is told by.
fn sealed_address(keys: &Keys, url: &str) -> String {
    let nonce = nonce_for(keys, url);
    let width = url.len().next_multiple_of(PAD_BYTES);
    let mut padded = url.as_bytes().to_vec();
    padded.resize(width, b' ');
    let sealed = Aes256Gcm::new(&keys.seal.into())
        .encrypt(&Nonce::from(nonce), padded.as_slice())
        .expect("a URL is far below what AES-GCM can encrypt");
    let token = URL_SAFE_NO_PAD.encode([&nonce[..], &sealed].concat());
    format!("{SIGNED_IMAGE_PATH}?s={token}")
}

fn open_with(keys: &Keys, token: &str) -> Option<String> {
    if token.len() > MAX_TOKEN_BYTES {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(token).ok()?;
    let (nonce, sealed) = bytes.split_first_chunk::<NONCE_BYTES>()?;
    let padded = Aes256Gcm::new(&keys.seal.into())
        .decrypt(&Nonce::from(*nonce), sealed)
        .ok()?;
    let url = String::from_utf8(padded).ok()?;
    Some(url.trim_end_matches(' ').to_string())
}

/// The URL in `s`, if that was made here.
pub fn open_sealed(token: &str) -> Option<String> {
    open_with(keys(), token)
}

fn signature_matches(key: &[u8; 32], url: &str, sig: &str) -> bool {
    // `verify_slice` compares in constant time.
    hex::decode(sig).is_ok_and(|sig| mac(key, url).verify_slice(&sig).is_ok())
}

/// Whether `sig` was made here for `url`, by a version that did not encrypt it.
pub fn is_signed(url: &str, sig: &str) -> bool {
    signature_matches(&keys().legacy_signature, url, sig)
}

/// The signature an address had before the URL was encrypted.
#[cfg(test)]
pub fn old_signature(url: &str) -> String {
    hex::encode(mac(&keys().legacy_signature, url).finalize().into_bytes())
}

/// Where a picture is, as seen from this site.
enum Place {
    /// Here, or nothing to fetch (a path, a `data:` URL).
    Here,
    /// On another site, at this URL.
    Elsewhere(String),
    /// On another site, at a URL the relay does not take.
    Unreachable,
}

fn place_of(url: &str, own_base: &str) -> Place {
    let absolute = match url.strip_prefix("//") {
        Some(rest) => format!("https://{rest}"),
        None => url.to_string(),
    };
    let scheme = absolute.split(':').next().unwrap_or_default();
    if !["http", "https"]
        .iter()
        .any(|web| scheme.eq_ignore_ascii_case(web))
    {
        return Place::Here;
    }
    let Ok(parsed) = Url::parse(&absolute) else {
        return Place::Unreachable;
    };
    // A picture of our own is served directly: relaying it would have the
    // server request itself, which many deployments cannot do.
    if Url::parse(own_base).is_ok_and(|base| base.origin() == parsed.origin()) {
        return Place::Here;
    }
    // The hotlink proxy, which relays these, reaches its hosts over https.
    let absolute = match absolute.strip_prefix("http://") {
        Some(rest) if is_allowed_proxy_url(&absolute) => format!("https://{rest}"),
        _ => absolute,
    };
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || absolute.len() > MAX_SOURCE_URL_BYTES
    {
        return Place::Unreachable;
    }
    Place::Elsewhere(absolute)
}

fn same_origin_image_with(
    keys: impl FnOnce() -> &'static Keys,
    url: &str,
    own_base: &str,
) -> Option<String> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    match place_of(url, own_base) {
        Place::Here => Some(url.to_string()),
        Place::Elsewhere(source) => Some(sealed_address(keys(), &source)),
        // Better no picture than its URL, which may even carry a credential.
        Place::Unreachable => None,
    }
}

/// An address on this site for `url`, someone's avatar on record (see the
/// module's note on what may be signed). A path or a `data:` URL, and anything
/// already on `own_base`, stays as it is. Blank is `None`, and so is a URL on
/// another site that the relay does not take.
pub fn same_origin_image(url: Option<String>, own_base: &str) -> Option<String> {
    same_origin_image_with(keys, &url?, own_base)
}

#[cfg(test)]
mod tests {
    use super::*;

    static KEYS: Keys = Keys {
        seal: [7; 32],
        nonce: [8; 32],
        legacy_signature: [9; 32],
    };
    const OWN: &str = "https://me.example";

    fn shown(url: &str) -> Option<String> {
        same_origin_image_with(|| &KEYS, url, OWN)
    }

    /// `s` as the relay reads it out of an address.
    fn token(address: &str) -> String {
        let parsed = Url::parse(OWN).unwrap().join(address).unwrap();
        assert_eq!(parsed.path(), SIGNED_IMAGE_PATH);
        let query: Vec<_> = parsed.query_pairs().into_owned().collect();
        assert_eq!(query.len(), 1, "nothing but the sealed URL: {address}");
        assert_eq!(query[0].0, "s");
        query[0].1.clone()
    }

    fn source(address: &str) -> String {
        open_with(&KEYS, &token(address)).unwrap()
    }

    #[test]
    fn a_remote_picture_gets_a_stable_address_on_this_site() {
        for url in [
            "https://avatars.githubusercontent.com/u/1?v=4",
            "https://other.example/users/ada/avatar",
            "https://other.example/a.png?x=1&s=forged",
            "http://other.example:8080/头像.png",
        ] {
            let address = shown(url).unwrap();
            assert_eq!(source(&address), url);
            assert_eq!(shown(url).unwrap(), address, "the address is stable");
        }
        let address = shown("//other.example/a.png").unwrap();
        assert_eq!(source(&address), "https://other.example/a.png");
    }

    #[test]
    fn hotlink_hosts_are_sealed_too_and_reached_over_https() {
        for url in [
            "https://i0.hdslb.com/bfs/face/a.jpg",
            "http://i0.hdslb.com/bfs/face/a.jpg",
            "//i0.hdslb.com/bfs/face/a.jpg",
        ] {
            let address = shown(url).unwrap();
            assert_eq!(source(&address), "https://i0.hdslb.com/bfs/face/a.jpg");
        }
    }

    #[test]
    fn an_address_tells_neither_the_url_nor_its_length() {
        let short = shown("https://avatars.githubusercontent.com/u/1").unwrap();
        let long = shown("https://avatars.githubusercontent.com/u/123456789?v=4").unwrap();
        assert_eq!(short.len(), long.len());
        let bytes = URL_SAFE_NO_PAD.decode(token(&short)).unwrap();
        for part in [&b"github"[..], b"https", b"/u/1"] {
            assert!(!short.as_bytes().windows(part.len()).any(|w| w == part));
            assert!(!bytes.windows(part.len()).any(|w| w == part));
        }
        // The same URL on two sites does not have the same address.
        let elsewhere = Keys {
            seal: [1; 32],
            nonce: [2; 32],
            legacy_signature: [3; 32],
        };
        let url = "https://avatars.githubusercontent.com/u/1";
        assert_ne!(sealed_address(&elsewhere, url), short);
    }

    #[test]
    fn different_urls_never_share_a_nonce() {
        let nonce = |url: &str| nonce_for(&KEYS, url);
        assert_ne!(
            nonce("https://other.example/a.png"),
            nonce("https://other.example/b.png")
        );
    }

    #[test]
    fn only_a_token_made_here_opens() {
        let token = token(&shown("https://other.example/a.png").unwrap());
        let other = Keys {
            seal: [1; 32],
            nonce: KEYS.nonce,
            legacy_signature: KEYS.legacy_signature,
        };
        assert_eq!(open_with(&other, &token), None);
        let mut bytes = URL_SAFE_NO_PAD.decode(&token).unwrap();
        for index in [0, NONCE_BYTES, bytes.len() - 1] {
            bytes[index] ^= 1;
            assert_eq!(open_with(&KEYS, &URL_SAFE_NO_PAD.encode(&bytes)), None);
            bytes[index] ^= 1;
        }
        let too_long = "A".repeat(MAX_TOKEN_BYTES + 1);
        for wrong in ["", "AAAA", "not base64!", &token[..20], &too_long] {
            assert_eq!(open_with(&KEYS, wrong), None);
        }
    }

    #[test]
    fn the_longest_url_still_opens() {
        let start = "https://other.example/";
        let url = format!("{start}{}", "a".repeat(MAX_SOURCE_URL_BYTES - start.len()));
        let address = shown(&url).unwrap();
        assert_eq!(token(&address).len(), MAX_TOKEN_BYTES);
        assert_eq!(source(&address), url);
    }

    #[test]
    fn an_old_signature_is_only_good_for_its_url_and_key() {
        let url = "https://other.example/a.png";
        let key = &KEYS.legacy_signature;
        let sig = hex::encode(mac(key, url).finalize().into_bytes());
        assert!(signature_matches(key, url, &sig));
        assert!(!signature_matches(key, "https://other.example/b.png", &sig));
        assert!(!signature_matches(&[8; 32], url, &sig));
        for wrong in [&sig[..32], "", "not hex"] {
            assert!(!signature_matches(key, url, wrong));
        }
    }

    #[test]
    fn what_already_loads_from_this_site_stays() {
        for url in [
            "/ui/avatars/ada_1.jpg",
            "/users/ada/avatar",
            "https://me.example/users/ada/avatar",
            "https://me.example:443/ui/avatars/ada_1.jpg",
            "data:image/png;base64,AAAA",
            "/api/proxy/image/signed?s=a",
        ] {
            assert_eq!(shown(url).as_deref(), Some(url));
        }
        // Another port or a lookalike host is another site.
        for url in [
            "https://me.example:8443/a.png",
            "https://me.example.evil.test/a.png",
        ] {
            assert_eq!(source(&shown(url).unwrap()), url);
        }
    }

    #[test]
    fn what_cannot_be_shown_is_nothing_rather_than_its_url() {
        assert_eq!(same_origin_image(None, OWN), None);
        assert_eq!(shown("  "), None);
        let long = format!("https://other.example/{}", "a".repeat(MAX_SOURCE_URL_BYTES));
        let long_hotlink = format!("https://i0.hdslb.com/{}", "a".repeat(MAX_SOURCE_URL_BYTES));
        for url in [
            "https://user:pass@other.example/a.png",
            "HTTPS://user@other.example/a.png",
            "https://",
            &long,
            &long_hotlink,
        ] {
            assert_eq!(shown(url), None, "{url}");
        }
    }
}
