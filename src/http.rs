//! Same-origin loopback HTTP, authenticated controls, and snapshot-first SSE.
use crate::errors::ErrorCode;

use crate::{application::Application, files};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
mod commands;
mod connection;
mod events;
mod export;
mod navigation;
mod runs;
mod session_view;
mod sessions;

pub(crate) use session_view::session_view;
pub async fn serve(app: Arc<Application>) -> anyhow::Result<()> {
    let router = Router::new()
        .merge(crate::experience::routes())
        .merge(crate::attachments::routes())
        .merge(crate::terminal::routes())
        .merge(crate::trajectory::routes())
        .merge(crate::git_changes::routes())
        .merge(commands::routes())
        .merge(connection::routes())
        .merge(events::routes())
        .merge(export::routes())
        .merge(navigation::routes())
        .merge(runs::routes())
        .merge(sessions::routes())
        .fallback(get(serve_asset))
        .layer(DefaultBodyLimit::max(24 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(app.clone(), boundary))
        .with_state(app.clone());
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, app.port)).await?;
    println!(
        "HowHow: http://127.0.0.1:{}\nUI: {}\nData: {}",
        app.port,
        app.ui_dir.display(),
        app.data_dir.display()
    );
    let shutdown_app = app.clone();
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            shutdown_app.shutdown.cancel();
            shutdown_app.terminals.close_all();
            let handles: Vec<_> = shutdown_app
                .sessions
                .read()
                .await
                .values()
                .cloned()
                .collect();
            for handle in handles {
                if let Some((_, cancellation)) = &*handle.cancellation.lock().await {
                    cancellation.cancel();
                }
            }
            while !shutdown_app.projects.lock().await.is_empty() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await?;
    Ok(())
}

async fn boundary(State(app): State<Arc<Application>>, request: Request, next: Next) -> Response {
    let authority = format!("127.0.0.1:{}", app.port);
    let localhost = format!("localhost:{}", app.port);
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    let origin = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok());
    let fetch_site = request
        .headers()
        .get("sec-fetch-site")
        .and_then(|value| value.to_str().ok());
    if !matches!(host, Some(value) if value == authority || value == localhost)
        || origin.is_some_and(|origin| {
            origin != format!("http://{authority}") && origin != format!("http://{localhost}")
        })
        || fetch_site == Some("cross-site")
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error":{"code":"OriginRejected",
            "message":"仅允许本机同源请求"}})),
        )
            .into_response();
    }
    if request.uri().path().starts_with("/api/")
        && request
            .headers()
            .get("x-howhow-token")
            .and_then(|value| value.to_str().ok())
            != Some(&app.token)
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error":{"code":"Unauthorized",
            "message":"操作者认证失效，请刷新页面"}})),
        )
            .into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static(
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data: blob:; connect-src 'self'; worker-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"));
    response
}

pub(crate) struct HttpError(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for HttpError {
    fn from(value: E) -> Self {
        Self(value.into())
    }
}

impl IntoResponse for HttpError {
    fn into_response(self) -> Response {
        let (kind, result) = files::present_error(&self.0);
        let status = match kind {
            crate::errors::ErrorKind::NotFound => StatusCode::NOT_FOUND,
            crate::errors::ErrorKind::Conflict => StatusCode::CONFLICT,
            crate::errors::ErrorKind::Invalid => StatusCode::UNPROCESSABLE_ENTITY,
        };
        (status, Json(result)).into_response()
    }
}

pub(crate) type ApiResult = Result<Json<Value>, HttpError>;
async fn serve_asset(
    State(app): State<Arc<Application>>,
    request: Request,
) -> Result<Response, HttpError> {
    let raw = request.uri().path().trim_start_matches('/');
    let relative = if raw.is_empty() { "index.html" } else { raw };
    if relative.contains(['%', '\\', ':', '\0']) || relative.split('/').any(|part| part == "..") {
        return Err(crate::errors::error(ErrorCode::InvalidAsset, "静态路径无效").into());
    }
    let path = files::resolve_path(&app.ui_dir, relative)?;
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("");
    if !matches!(
        extension,
        "html" | "css" | "js" | "mjs" | "json" | "svg" | "png" | "ico" | "woff2"
    ) {
        return Err(crate::errors::error(ErrorCode::InvalidAsset, "不支持的静态文件类型").into());
    }
    let mut bytes = tokio::fs::read(&path).await.map_err(|error| {
        crate::errors::error(
            ErrorCode::AssetNotFound,
            format!("{}: {error}", path.display()),
        )
    })?;
    if relative == "index.html" {
        bytes = String::from_utf8(bytes)?
            .replace("__HOWHOW_OPERATOR_TOKEN__", &app.token)
            .into_bytes();
    }
    let mime = if matches!(extension, "js" | "mjs") {
        "text/javascript; charset=utf-8".into()
    } else {
        mime_guess::from_path(&path)
            .first_or_octet_stream()
            .to_string()
    };
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .body(Body::from(bytes))?)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn operator_status_uses_exact_code_not_words_in_body() {
        let response = HttpError(crate::errors::error(
            ErrorCode::InvalidTitle,
            "NotFound Conflict RunActive 只是正文",
        ))
        .into_response();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            HttpError(crate::errors::error(
                ErrorCode::ProjectNotFound,
                "目录不存在"
            ))
            .into_response()
            .status(),
            StatusCode::NOT_FOUND
        );
    }
}
