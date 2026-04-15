/// SPA (Single Page Application) static file serving.
///
/// Serves a built React frontend from a directory, falling back to
/// `index.html` for client-side routing. Replaces the identical pattern
/// found in all three Python backends.
use std::path::PathBuf;

use axum::http::header::{self, HeaderValue};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use tower_http::services::ServeDir;

/// Content Security Policy applied to all SPA responses.
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-hashes'; img-src 'self' data:; connect-src 'self' ws: wss:; font-src 'self'";

/// Security headers applied to all SPA responses.
async fn security_headers(
    request: axum::extract::Request,
    next: middleware::Next,
) -> Response {
    let uri = request.uri().path().to_string();
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("DENY"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    // CSP directives:
    //   default-src 'self'           — Only allow resources from the same origin
    //   script-src 'self'            — No inline scripts, no eval
    //   style-src 'self' 'unsafe-hashes' — Allow specific inline style attributes (React)
    //                                  without enabling full 'unsafe-inline' (blocks eval-based injection)
    //                                  Browsers lacking 'unsafe-hashes' support block inline styles (safe degradation)
    //   img-src 'self' data:         — `data:` required by React for inline SVG/base64 icons
    //   connect-src 'self' ws: wss:  — Allow WebSocket connections for real-time updates
    //   font-src 'self'              — Fonts from same origin only
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );

    // Cache-Control: immutable for hashed assets, no-cache for HTML
    if uri.ends_with(".js") || uri.ends_with(".css") || uri.ends_with(".woff2") {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    } else if uri.ends_with(".html") || uri == "/" {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache, no-store, must-revalidate"),
        );
    }

    response
}

/// Create an SPA-serving router for a given static directory.
///
/// Files in the directory are served directly. Any path that doesn't
/// match a file returns `index.html` (for React Router client-side routing).
///
/// Security headers (X-Content-Type-Options, X-Frame-Options, Referrer-Policy)
/// are added to all responses.
///
/// # Arguments
/// * `static_dir` - Path to the built frontend directory (e.g., "static/deploy-manager")
pub fn serve_spa(static_dir: &str) -> Router {
    let dir = PathBuf::from(static_dir);
    if !dir.exists() {
        tracing::warn!(path = %dir.display(), "Static directory not found, SPA serving disabled");
        return Router::new();
    }

    let index = dir.join("index.html");
    let serve_dir = ServeDir::new(&dir);

    // The fallback serves index.html for any path not matched by ServeDir
    let index_path = index.clone();
    Router::new()
        .fallback_service(serve_dir.fallback(get(move || {
            let path = index_path.clone();
            async move { serve_index(path).await }
        })))
        .layer(middleware::from_fn(security_headers))
}

async fn serve_index(path: PathBuf) -> Response {
    match tokio::fs::read(&path).await {
        Ok(contents) => (
            [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
            contents,
        )
            .into_response(),
        Err(_) => axum::http::StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http::Request;
    use tower::ServiceExt;

    #[test]
    fn test_serve_spa_missing_dir_returns_empty_router() {
        // Non-existent directory returns an empty router (no panic)
        let _router = serve_spa("/nonexistent/path/that/does/not/exist");
    }

    #[test]
    fn test_serve_spa_with_tmp_dir() {
        let dir = std::env::temp_dir().join("alfred_spa_test");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("index.html"), "<html></html>").unwrap();
        let _router = serve_spa(dir.to_str().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_security_headers_present_on_index() {
        let dir = std::env::temp_dir().join("alfred_spa_security_test");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("index.html"), "<html><body>test</body></html>").unwrap();

        let app = serve_spa(dir.to_str().unwrap());
        let request = Request::builder()
            .uri("/")
            .body(Body::empty())
            .unwrap();

        let response = app.oneshot(request).await.unwrap();

        assert_eq!(
            response.headers().get("x-content-type-options").map(|v| v.to_str().unwrap()),
            Some("nosniff"),
            "X-Content-Type-Options header should be 'nosniff'"
        );
        assert_eq!(
            response.headers().get("x-frame-options").map(|v| v.to_str().unwrap()),
            Some("DENY"),
            "X-Frame-Options header should be 'DENY'"
        );
        assert_eq!(
            response.headers().get("referrer-policy").map(|v| v.to_str().unwrap()),
            Some("strict-origin-when-cross-origin"),
            "Referrer-Policy header should be 'strict-origin-when-cross-origin'"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_security_headers_present_on_static_file() {
        let dir = std::env::temp_dir().join("alfred_spa_security_static_test");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("index.html"), "<html></html>").unwrap();
        std::fs::write(dir.join("app.js"), "console.log('hello');").unwrap();

        let app = serve_spa(dir.to_str().unwrap());
        let request = Request::builder()
            .uri("/app.js")
            .body(Body::empty())
            .unwrap();

        let response = app.oneshot(request).await.unwrap();

        assert_eq!(
            response.headers().get("x-content-type-options").map(|v| v.to_str().unwrap()),
            Some("nosniff"),
            "X-Content-Type-Options should be present on static files too"
        );
        assert_eq!(
            response.headers().get("x-frame-options").map(|v| v.to_str().unwrap()),
            Some("DENY"),
            "X-Frame-Options should be present on static files too"
        );
        assert_eq!(
            response.headers().get("referrer-policy").map(|v| v.to_str().unwrap()),
            Some("strict-origin-when-cross-origin"),
            "Referrer-Policy should be present on static files too"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_serve_index_returns_html_content_type() {
        let dir = std::env::temp_dir().join("alfred_spa_index_ct_test");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("index.html"), "<html><body>SPA</body></html>").unwrap();

        let response = serve_index(dir.join("index.html")).await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert_eq!(
            response.headers().get("content-type").map(|v| v.to_str().unwrap()),
            Some("text/html; charset=utf-8"),
            "serve_index should return text/html content type"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_serve_index_missing_file_returns_404() {
        let path = PathBuf::from("/tmp/alfred_spa_nonexistent_index/index.html");
        let response = serve_index(path).await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::NOT_FOUND,
            "Missing index.html should return 404"
        );
    }

    #[tokio::test]
    async fn test_cache_control_headers_on_html() {
        let dir = std::env::temp_dir().join("alfred_spa_cache_html_test");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("index.html"), "<html><body>cached</body></html>").unwrap();

        let app = serve_spa(dir.to_str().unwrap());
        let request = Request::builder()
            .uri("/")
            .body(Body::empty())
            .unwrap();

        let response = app.oneshot(request).await.unwrap();
        assert_eq!(
            response.headers().get("cache-control").map(|v| v.to_str().unwrap()),
            Some("no-cache, no-store, must-revalidate"),
            "HTML responses should have no-cache Cache-Control"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_cache_control_headers_on_static_assets() {
        let dir = std::env::temp_dir().join("alfred_spa_cache_static_test");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("index.html"), "<html></html>").unwrap();
        std::fs::write(dir.join("app.js"), "console.log('app');").unwrap();
        std::fs::write(dir.join("style.css"), "body { margin: 0; }").unwrap();

        let app = serve_spa(dir.to_str().unwrap());

        // Test .js file
        let request = Request::builder()
            .uri("/app.js")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(
            response.headers().get("cache-control").map(|v| v.to_str().unwrap()),
            Some("public, max-age=31536000, immutable"),
            ".js files should have immutable Cache-Control"
        );

        // Test .css file
        let request = Request::builder()
            .uri("/style.css")
            .body(Body::empty())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(
            response.headers().get("cache-control").map(|v| v.to_str().unwrap()),
            Some("public, max-age=31536000, immutable"),
            ".css files should have immutable Cache-Control"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
