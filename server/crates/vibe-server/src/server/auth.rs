use std::hint::black_box;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::Response;

use crate::cli::AppConfig;
use crate::server::error;

pub(super) async fn authorize(State(config): State<Arc<AppConfig>>, request: Request, next: Next) -> Response {
    if let Some(key) = config.api_key.as_deref() {
        if !valid_bearer(request.headers(), key.as_bytes()) {
            return error(StatusCode::UNAUTHORIZED, "unauthorized", "missing or invalid bearer token");
        }
    }
    next.run(request).await
}

fn valid_bearer(headers: &HeaderMap, key: &[u8]) -> bool {
    let Some((scheme, token)) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
    else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("Bearer") {
        return false;
    }
    // Do the same work for every candidate for this key, even if its length is wrong.
    let candidate = token.as_bytes();
    let mut diff = key.len() ^ candidate.len();
    for (i, &expected) in key.iter().enumerate() {
        diff |= usize::from(black_box(expected ^ candidate.get(i).copied().unwrap_or(0)));
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_accepts_the_configured_bearer_token() {
        let mut headers = HeaderMap::new();
        assert!(!valid_bearer(&headers, b"abcd"));
        for value in [
            "Basic abcd",
            "Bearer",
            "Bearer ",
            "Bearer abc",
            "Bearer abcdX",
            "Bearer Abcd",
            "Bearer abce",
        ] {
            headers.insert(header::AUTHORIZATION, value.parse().unwrap());
            assert!(!valid_bearer(&headers, b"abcd"));
        }
        for value in ["Bearer abcd", "bearer abcd"] {
            headers.insert(header::AUTHORIZATION, value.parse().unwrap());
            assert!(valid_bearer(&headers, b"abcd"));
        }
    }
}
