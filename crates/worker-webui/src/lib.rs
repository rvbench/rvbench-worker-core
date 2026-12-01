//! Static console UI shared by the worker and the manager.
//!
//! 职责只有一件事：把内嵌的 `console.html` 与 logo 作为静态资源返回。
//! 本 crate 不查 `Store`、不算指标、不依赖 `rusqlite` / `rvbench-worker-contract`
//! （PLAN v3 §6.1 红线 16）。
//!
//! 历史：`CONSOLE_HTML` 原先由 wire 合同 crate 导出；三拆后归到此处。
//! 下游若仍写 `rvbench_worker_contract::CONSOLE_HTML`，需改为
//! `rvbench_worker_webui::CONSOLE_HTML`（或直接挂 [`router`]）。

/// 自包含的四标签页控制台（单文件，无外部依赖）。
pub const CONSOLE_HTML: &str = include_str!("../webui/console.html");

/// 品牌 logo，控制台与 README 共用。
pub const LOGO_SVG: &str = include_str!("../assets/rvbench-logo.svg");

/// `/ui` 与 `/assets/rvbench-logo.svg` 两条静态路由。
///
/// 只返回静态内容，不读请求、不查库；engine / manager 直接 `merge` 即可。
pub fn router() -> axum::Router {
    axum::Router::new()
        .route("/ui", axum::routing::get(ui))
        .route("/assets/rvbench-logo.svg", axum::routing::get(logo))
}

async fn ui() -> axum::response::Html<&'static str> {
    axum::response::Html(CONSOLE_HTML)
}

async fn logo() -> axum::response::Response {
    let mut response = axum::response::Response::new(axum::body::Body::from(LOGO_SVG));
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("image/svg+xml"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_is_embedded() {
        assert!(CONSOLE_HTML.len() > 1024);
        assert!(CONSOLE_HTML.contains("<!doctype html>"));
    }

    #[test]
    fn logo_is_embedded() {
        assert!(LOGO_SVG.contains("<svg"));
    }
}
