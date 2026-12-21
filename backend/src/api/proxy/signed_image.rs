//! Relay for avatars on other sites, at addresses this server signed.
//!
//! See [`crate::services::signed_image`] for what gets such an address and why.

use std::time::Duration;

use axum::{
    extract::Query,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use myriad_outbound::PublicGetError;
use serde::Deserialize;

use super::image_music_geo::{relay_image, wait_for_permit};
use crate::services::signed_image::{MAX_SOURCE_URL_BYTES, is_signed};

/// An avatar can change behind the same URL, so it is kept for a day, not
/// marked immutable as CDN covers are.
const CACHE_CONTROL: &str = "public, max-age=86400";
/// For all redirects together.
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// An avatar needs far less than the covers the hotlink proxy carries.
const MAX_AVATAR_BYTES: usize = 5 * 1024 * 1024;
/// What the relay calls itself, by which it knows a request of its own.
const USER_AGENT: &str = "Mozilla/5.0 (compatible; Myriad image relay)";

#[derive(Debug, Deserialize)]
pub struct SignedImageQuery {
    url: String,
    sig: String,
}

/// `GET /api/proxy/image/signed?url=…&sig=…`
///
/// Public, because a sandboxed page's `<img>` sends no session: the signature
/// is what admits a request. Unlike the hotlink proxy it follows redirects,
/// each hop checked anew against private addresses, since another Myriad
/// instance answers its avatar address with one. And where that proxy answers
/// a failure with a blank picture, this one fails: whoever shows an avatar has
/// something to put in its place (an initial), and does so on an error.
pub async fn proxy_signed_image(
    Query(query): Query<SignedImageQuery>,
    headers: HeaderMap,
) -> Response {
    let SignedImageQuery { url, sig } = query;
    if url.len() > MAX_SOURCE_URL_BYTES || !is_signed(&url, &sig) {
        return (StatusCode::FORBIDDEN, "Invalid image signature").into_response();
    }
    // An avatar that redirects back here would have the relay fetch from
    // itself, over and over until the outermost request times out.
    if headers
        .get(header::USER_AGENT)
        .is_some_and(|agent| agent == USER_AGENT)
    {
        return (StatusCode::FORBIDDEN, "Image relay loop rejected").into_response();
    }
    // A signature says where the address came from, not that it is safe to
    // reach: a remote actor names its own avatar.
    if crate::federation::types::is_internal_url(&url) {
        tracing::warn!(%url, "Rejected signed image on an internal address");
        return (StatusCode::FORBIDDEN, "Cannot proxy internal URLs").into_response();
    }
    // By source host, so one instance's avatars never hold up another's.
    let host = myriad_image_proxy::parse_proxy_url_host(&url).unwrap_or_default();
    if wait_for_permit(format!("signed:{host}")).await.is_err() {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            "Rate limit exceeded, please try again later",
        )
            .into_response();
    }
    let fetched = crate::services::outbound_security::get_public_following_redirects(
        &url,
        FETCH_TIMEOUT,
        Some(USER_AGENT),
    )
    .await;
    match fetched {
        Ok(got) if !got.response.status().is_success() => {
            unavailable(&url, "upstream non-success status")
        }
        Ok(got) if !names_an_image(&got.response) => unavailable(&url, "not an image"),
        Ok(got) => relay_image(&url, got.response, CACHE_CONTROL, MAX_AVATAR_BYTES).await,
        // Also an instance whose name no longer resolves, which is common
        // enough in a follow list not to be an error each time it is shown.
        Err(PublicGetError::InvalidTarget(reason) | PublicGetError::Fetch(reason)) => {
            unavailable(&url, &reason)
        }
    }
}

/// Kept for a few minutes, so an instance that is gone is not asked again on
/// every page.
fn unavailable(url: &str, reason: &str) -> Response {
    tracing::debug!(%url, %reason, "Signed image unavailable");
    (
        StatusCode::BAD_GATEWAY,
        [(header::CACHE_CONTROL, "public, max-age=300")],
        "Image unavailable",
    )
        .into_response()
}

/// Whether it says it is an image, or does not say what it is.
fn names_an_image(response: &reqwest::Response) -> bool {
    response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_none_or(|value| value.as_bytes().starts_with(b"image/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::signed_image::same_origin_image;

    const LAB: &str = "MYRIAD_FEDERATION_LAB_PRIVATE_OUTBOUND";

    /// The process's outbound policy while one test runs: strict, or letting
    /// the local fixture be reached.
    struct Outbound {
        lab: Option<String>,
        environment: Option<String>,
        _turn: tokio::sync::MutexGuard<'static, ()>,
    }

    impl Outbound {
        async fn set(lab: bool) -> Self {
            let turn = crate::services::outbound_security::tests_lab_env_lock().await;
            let before = Self {
                lab: std::env::var(LAB).ok(),
                environment: std::env::var("ENVIRONMENT").ok(),
                _turn: turn,
            };
            unsafe { std::env::remove_var("ENVIRONMENT") };
            if lab {
                unsafe { std::env::set_var(LAB, "1") };
            } else {
                unsafe { std::env::remove_var(LAB) };
            }
            before
        }
    }

    impl Drop for Outbound {
        fn drop(&mut self) {
            for (name, before) in [(LAB, &self.lab), ("ENVIRONMENT", &self.environment)] {
                match before {
                    Some(value) => unsafe { std::env::set_var(name, value) },
                    None => unsafe { std::env::remove_var(name) },
                }
            }
        }
    }

    fn signed_query(url: &str) -> SignedImageQuery {
        let address = same_origin_image(Some(url.into()), "https://me.example").unwrap();
        let uri: axum::http::Uri = address.parse().unwrap();
        let Query(query) = Query::<SignedImageQuery>::try_from_uri(&uri).unwrap();
        assert_eq!(query.url, url);
        query
    }

    async fn relay(query: SignedImageQuery, agent: Option<&'static str>) -> Response {
        let mut headers = HeaderMap::new();
        if let Some(agent) = agent {
            headers.insert(header::USER_AGENT, agent.parse().unwrap());
        }
        proxy_signed_image(Query(query), headers).await
    }

    async fn refusal(response: Response) -> String {
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(response.into_body(), 1024).await;
        String::from_utf8(body.unwrap().to_vec()).unwrap()
    }

    #[tokio::test]
    async fn only_an_address_signed_here_is_fetched() {
        let _outbound = Outbound::set(false).await;
        let mut swapped = signed_query("https://other.example/a.png");
        swapped.url = "https://other.example/b.png".into();
        let mut unsigned = signed_query("https://other.example/a.png");
        unsigned.sig.clear();
        for query in [swapped, unsigned] {
            assert_eq!(
                refusal(relay(query, None).await).await,
                "Invalid image signature"
            );
        }
    }

    #[tokio::test]
    async fn a_signed_private_address_is_still_refused() {
        let _outbound = Outbound::set(false).await;
        for url in [
            "http://169.254.169.254/latest/meta-data/",
            "http://127.0.0.1/a.png",
        ] {
            let response = relay(signed_query(url), None).await;
            assert_eq!(refusal(response).await, "Cannot proxy internal URLs");
        }
    }

    #[tokio::test]
    async fn the_relay_does_not_answer_itself() {
        let query = signed_query("https://other.example/a.png");
        let response = relay(query, Some(USER_AGENT)).await;
        assert_eq!(refusal(response).await, "Image relay loop rejected");
    }

    /// `path` on a site that answers as another instance might.
    async fn from_other_site(path: &str) -> Response {
        use axum::{Router, response::Redirect, routing::get};
        let _outbound = Outbound::set(true).await;
        let png = || async { ([(header::CONTENT_TYPE, "image/png")], "picture") };
        let site = Router::new()
            .route(
                "/users/ada/avatar",
                get(|| async { Redirect::to("/cache/ada.png") }),
            )
            .route("/cache/ada.png", get(png))
            .route(
                "/a.svg",
                get(|| async { ([(header::CONTENT_TYPE, "image/svg+xml")], "<svg/>") }),
            )
            .route(
                "/page",
                get(|| async { ([(header::CONTENT_TYPE, "text/html")], "<script></script>") }),
            )
            .route(
                "/huge.png",
                get(|| async {
                    let bytes = vec![0u8; MAX_AVATAR_BYTES + 1];
                    ([(header::CONTENT_TYPE, "image/png")], bytes)
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, site).await });
        let response = relay(signed_query(&format!("http://{address}{path}")), None).await;
        server.abort();
        response
    }

    #[tokio::test]
    async fn another_instances_avatar_is_relayed_through_its_redirect() {
        let response = from_other_site("/users/ada/avatar").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(response.headers()[header::CACHE_CONTROL], CACHE_CONTROL);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(&body[..], b"picture");
    }

    #[tokio::test]
    async fn what_is_no_plain_picture_is_not_relayed() {
        let svg = from_other_site("/a.svg").await;
        assert_eq!(svg.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        let huge = from_other_site("/huge.png").await;
        assert_eq!(huge.status(), StatusCode::PAYLOAD_TOO_LARGE);
        for path in ["/page", "/gone"] {
            let response = from_other_site(path).await;
            assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "public, max-age=300"
            );
        }
    }
}
