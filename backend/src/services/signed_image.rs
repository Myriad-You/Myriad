//! Same-origin addresses for pictures hosted on other sites.
//!
//! A Tapp's sandbox loads images from this site and from the remote hosts its
//! installer approved, nothing else. An avatar on another federated instance,
//! or an account avatar on an OAuth provider's CDN, is on neither list, so the
//! server relays it: [`same_origin_image`] turns its URL into
//! `/api/proxy/image/signed?url=…&sig=…`, and the relay serves only URLs that
//! carry a signature made here.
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
//! The signature covers the URL alone and does not expire, so the same picture
//! always has the same address and browsers can cache it.

use std::sync::OnceLock;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use url::Url;

use myriad_image_proxy::proxy_image_url;

/// Route of the relay (see `api::proxy::proxy_signed_image`).
pub const SIGNED_IMAGE_PATH: &str = "/api/proxy/image/signed";
/// Longest source URL signed or relayed, as for the other image proxy.
pub const MAX_SOURCE_URL_BYTES: usize = 2048;
/// What the signing key is derived for, from the installation's data key.
const KEY_PURPOSE: &str = "signed-image-url-v1";

fn signing_key() -> &'static [u8; 32] {
    static KEY: OnceLock<[u8; 32]> = OnceLock::new();
    KEY.get_or_init(|| crate::services::data_key::data_key().derive_subkey(KEY_PURPOSE))
}

fn mac(key: &[u8; 32], url: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(url.as_bytes());
    mac
}

fn signed_address(key: &[u8; 32], url: &str) -> String {
    format!(
        "{SIGNED_IMAGE_PATH}?url={}&sig={}",
        urlencoding::encode(url),
        hex::encode(mac(key, url).finalize().into_bytes())
    )
}

fn signature_matches(key: &[u8; 32], url: &str, sig: &str) -> bool {
    // `verify_slice` compares in constant time.
    hex::decode(sig).is_ok_and(|sig| mac(key, url).verify_slice(&sig).is_ok())
}

/// Whether `sig` was made here for `url`.
pub fn is_signed(url: &str, sig: &str) -> bool {
    signature_matches(signing_key(), url, sig)
}

/// The remote URL that has to be relayed for `url` to load from this site;
/// `None` when it already does (or is not something to fetch at all).
fn relayed_source(url: &str, own_base: &str) -> Option<String> {
    let absolute = match url.strip_prefix("//") {
        Some(rest) => format!("https://{rest}"),
        None => url.to_string(),
    };
    let parsed = Url::parse(&absolute).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || absolute.len() > MAX_SOURCE_URL_BYTES
    {
        return None;
    }
    // A picture of our own is served directly: relaying it would have the
    // server request itself, which many deployments cannot do.
    let own = Url::parse(own_base).is_ok_and(|base| base.origin() == parsed.origin());
    (!own).then_some(absolute)
}

fn same_origin_image_with(
    key: impl FnOnce() -> &'static [u8; 32],
    url: &str,
    own_base: &str,
) -> Option<String> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    // Hosts on the hotlink list keep the address the rest of the site uses.
    let proxied = proxy_image_url(url);
    if proxied != url {
        return Some(proxied);
    }
    Some(match relayed_source(url, own_base) {
        Some(source) => signed_address(key(), &source),
        None => proxied,
    })
}

/// An address on this site for `url`, someone's avatar on record (see the
/// module's note on what may be signed). Blank is `None`; a path or a `data:`
/// URL, and anything already on `own_base`, stays as it is.
pub fn same_origin_image(url: Option<String>, own_base: &str) -> Option<String> {
    same_origin_image_with(signing_key, &url?, own_base)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7; 32];
    const OWN: &str = "https://me.example";

    fn shown(url: &str) -> Option<String> {
        same_origin_image_with(|| &KEY, url, OWN)
    }

    /// `(url, sig)` as the relay reads them out of an address.
    fn parts(address: &str) -> (String, String) {
        let parsed = Url::parse(OWN).unwrap().join(address).unwrap();
        assert_eq!(parsed.path(), SIGNED_IMAGE_PATH);
        let get = |name: &str| {
            parsed
                .query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
                .unwrap()
        };
        (get("url"), get("sig"))
    }

    #[test]
    fn a_remote_picture_gets_a_signed_address_on_this_site() {
        for url in [
            "https://avatars.githubusercontent.com/u/1?v=4",
            "https://other.example/users/ada/avatar",
            "https://other.example/a.png?x=1&sig=forged",
            "http://other.example:8080/头像.png",
        ] {
            let address = shown(url).unwrap();
            let (source, sig) = parts(&address);
            assert_eq!(source, url);
            assert!(signature_matches(&KEY, &source, &sig));
            assert_eq!(shown(url).unwrap(), address, "the address is stable");
        }
        let (source, _) = parts(&shown("//other.example/a.png").unwrap());
        assert_eq!(source, "https://other.example/a.png");
    }

    #[test]
    fn a_signature_is_only_good_for_its_url_and_key() {
        let (source, sig) = parts(&shown("https://other.example/a.png").unwrap());
        assert!(!signature_matches(
            &KEY,
            "https://other.example/b.png",
            &sig
        ));
        assert!(!signature_matches(&[8; 32], &source, &sig));
        assert!(!signature_matches(&KEY, &source, &sig[..32]));
        assert!(!signature_matches(&KEY, &source, ""));
        assert!(!signature_matches(&KEY, &source, "not hex"));
    }

    #[test]
    fn what_already_loads_from_this_site_stays() {
        for url in [
            "/ui/avatars/ada_1.jpg",
            "/users/ada/avatar",
            "https://me.example/users/ada/avatar",
            "https://me.example:443/ui/avatars/ada_1.jpg",
            "data:image/png;base64,AAAA",
            "/api/proxy/image/signed?url=a&sig=b",
        ] {
            assert_eq!(shown(url).as_deref(), Some(url));
        }
        // Another port or a lookalike host is another site.
        for url in [
            "https://me.example:8443/a.png",
            "https://me.example.evil.test/a.png",
        ] {
            assert_eq!(parts(&shown(url).unwrap()).0, url);
        }
    }

    #[test]
    fn hotlink_hosts_keep_the_address_the_site_already_uses() {
        let address = shown("https://i0.hdslb.com/bfs/face/a.jpg").unwrap();
        assert!(address.starts_with("/api/proxy/image?url="), "{address}");
        assert_eq!(shown(&address).as_deref(), Some(address.as_str()));
    }

    #[test]
    fn blank_is_nothing_and_unfetchable_urls_are_not_signed() {
        assert_eq!(same_origin_image(None, OWN), None);
        assert_eq!(shown("  "), None);
        let long = format!("https://other.example/{}", "a".repeat(MAX_SOURCE_URL_BYTES));
        for url in ["https://user:pass@other.example/a.png", long.as_str()] {
            assert_eq!(shown(url).as_deref(), Some(url));
        }
    }
}
