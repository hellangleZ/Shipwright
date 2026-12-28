//! HTTP request routing for one active canary. No application credentials or database.
use axum::{
    body::{to_bytes, Body},
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    Router,
};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
struct Split {
    client: reqwest::Client,
    stable: String,
    candidate: String,
    weight: u64,
    index: AtomicU64,
}
fn strip(h: &mut HeaderMap) {
    let names = h
        .get_all("connection")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .map(|s| s.trim().to_owned())
        .collect::<Vec<_>>();
    for name in names {
        h.remove(name);
    }
    for name in [
        "connection",
        "proxy-connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        h.remove(name);
    }
}
async fn forward(State(s): State<Arc<Split>>, req: Request) -> Result<Response, StatusCode> {
    let (mut parts, body) = req.into_parts();
    if parts.headers.contains_key("upgrade") || parts.method == axum::http::Method::CONNECT {
        return Err(StatusCode::NOT_IMPLEMENTED);
    }
    strip(&mut parts.headers);
    parts.headers.remove("content-length");
    let path = parts.uri.path_and_query().map_or("/", |p| p.as_str());
    if !path.starts_with('/') {
        return Err(StatusCode::BAD_REQUEST);
    }
    let body = to_bytes(body, 8 * 1024 * 1024)
        .await
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let n = s.index.fetch_add(1, Ordering::Relaxed) % 100;
    let upstream = if ((n + 1) * s.weight) / 100 > n * s.weight / 100 {
        &s.candidate
    } else {
        &s.stable
    };
    let mut r = s
        .client
        .request(parts.method, format!("{upstream}{path}"))
        .headers(parts.headers)
        .body(body)
        .send()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let status = r.status();
    let mut headers = std::mem::take(r.headers_mut());
    strip(&mut headers);
    let stream = futures_util::stream::try_unfold(r, |mut res| async move {
        res.chunk().await.map(|c| c.map(|chunk| (chunk, res)))
    });
    let mut out = Response::new(Body::from_stream(stream));
    *out.status_mut() = status;
    *out.headers_mut() = headers;
    Ok(out)
}
fn app(stable: String, candidate: String, weight: u64) -> anyhow::Result<Router> {
    anyhow::ensure!((1..100).contains(&weight), "invalid weight");
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(std::time::Duration::from_secs(90))
        .build()?;
    Ok(Router::new().fallback(forward).with_state(Arc::new(Split {
        stable,
        candidate,
        weight,
        client,
        index: AtomicU64::new(0),
    })))
}
pub async fn serve() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(2);
    let mut next = || {
        args.next()
            .ok_or_else(|| anyhow::anyhow!("missing traffic argument"))
    };
    let r = app(next()?, next()?, next()?.parse()?)?;
    axum::serve(tokio::net::TcpListener::bind("0.0.0.0:8080").await?, r).await?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    async fn start(r: Router) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
        format!("http://{addr}")
    }
    #[tokio::test]
    async fn weighted_keep_alive() {
        let a = start(Router::new().fallback(|| async { "stable" })).await;
        let b = start(Router::new().fallback(|| async { "candidate" })).await;
        let url = start(app(a, b, 17).unwrap()).await;
        let c = reqwest::Client::new();
        let mut hits = 0;
        for _ in 0..100 {
            let v = c.get(&url).send().await.unwrap().text().await.unwrap();
            match v.as_str() {
                "stable" => {}
                "candidate" => hits += 1,
                _ => panic!("unexpected response"),
            }
        }
        assert_eq!(hits, 17)
    }
}
