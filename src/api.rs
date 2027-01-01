use crate::{auth::AuthConfig, controller::Autoscaler};
use anyhow::{Context, Result};
use axum::{
    Form, Json, Router,
    extract::{Query, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::sync::Arc;
use tower_http::trace::TraceLayer;
use tracing::{error, info};

#[derive(Clone)]
pub struct HttpState {
    pub autoscaler: Arc<Autoscaler>,
    pub auth: AuthConfig,
}

#[derive(Debug, Deserialize)]
pub struct LoginForm {
    username: String,
    password: String,
}

#[derive(Debug, Deserialize)]
pub struct LoginQuery {
    error: Option<String>,
}

pub fn ready_response(ready: bool) -> (StatusCode, &'static str) {
    if ready {
        (StatusCode::OK, "ok")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "not ready")
    }
}

pub async fn healthz() -> impl IntoResponse {
    (StatusCode::OK, "ok")
}

pub async fn readyz(State(state): State<HttpState>) -> impl IntoResponse {
    ready_response(state.autoscaler.is_ready())
}

pub async fn status(State(state): State<HttpState>) -> impl IntoResponse {
    match state.autoscaler.dashboard_snapshot().await {
        Ok(snapshot) => Json(snapshot).into_response(),
        Err(error) => {
            error!(%error, "failed to build status snapshot");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to build status snapshot: {error}"),
            )
                .into_response()
        }
    }
}

pub async fn index() -> Html<&'static str> {
    Html(DASHBOARD_HTML)
}

async fn favicon() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        include_str!("favicon.svg"),
    )
}

fn login_html(error: bool) -> Html<String> {
    Html(LOGIN_HTML.replace(
        "<!--ERROR-->",
        if error {
            "<p class=\"error\">Invalid username or password.</p>"
        } else {
            ""
        },
    ))
}

fn request_https(headers: &HeaderMap) -> bool {
    crate::auth::request_is_https(
        headers
            .get("x-forwarded-proto")
            .and_then(|value| value.to_str().ok()),
    )
}

fn cookie_header(headers: &HeaderMap) -> Option<String> {
    let mut parts = Vec::new();
    for value in headers.get_all(header::COOKIE) {
        if let Ok(value) = value.to_str()
            && !value.is_empty()
        {
            parts.push(value);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("; "))
    }
}

pub async fn login_page(
    State(state): State<HttpState>,
    Query(query): Query<LoginQuery>,
) -> Response {
    if !state.auth.enabled {
        return Redirect::to("/").into_response();
    }
    login_html(query.error.as_deref() == Some("1")).into_response()
}

pub async fn login_get() -> Redirect {
    Redirect::to("/login")
}

pub async fn login(
    State(state): State<HttpState>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    if !state.auth.enabled {
        return Redirect::to("/").into_response();
    }
    if state
        .auth
        .credentials_match(form.username.trim(), &form.password)
    {
        let mut response = Redirect::to("/").into_response();
        if let Ok(value) = state.auth.issue_cookie(request_https(&headers)).parse() {
            response.headers_mut().insert(header::SET_COOKIE, value);
        }
        return response;
    }
    Redirect::to("/login?error=1").into_response()
}

pub async fn logout(headers: HeaderMap) -> Response {
    let mut response = Redirect::to("/login").into_response();
    if let Ok(value) = AuthConfig::clear_cookie(request_https(&headers)).parse() {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

async fn require_login(State(state): State<HttpState>, request: Request, next: Next) -> Response {
    if !state.auth.enabled {
        return next.run(request).await;
    }
    let path = request.uri().path();
    if matches!(
        path,
        "/healthz"
            | "/readyz"
            | "/login"
            | "/api/login"
            | "/logout"
            | "/favicon.svg"
            | "/favicon.ico"
    ) {
        return next.run(request).await;
    }
    let cookie = cookie_header(request.headers());
    if state.auth.cookie_valid(cookie.as_deref()) {
        return next.run(request).await;
    }
    if path.starts_with("/api/") {
        return (StatusCode::UNAUTHORIZED, "login required").into_response();
    }
    Redirect::to("/login").into_response()
}

pub fn router(autoscaler: Arc<Autoscaler>, auth: AuthConfig) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/login", get(login_page).post(login))
        .route("/api/login", get(login_get).post(login))
        .route("/logout", post(logout).get(logout))
        .route("/favicon.svg", get(favicon))
        .route("/favicon.ico", get(favicon))
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/api/status", get(status))
        .layer(middleware::from_fn_with_state(
            HttpState {
                autoscaler: autoscaler.clone(),
                auth: auth.clone(),
            },
            require_login,
        ))
        .layer(TraceLayer::new_for_http())
        .with_state(HttpState { autoscaler, auth })
}

pub async fn serve(addr: SocketAddr, autoscaler: Arc<Autoscaler>, auth: AuthConfig) -> Result<()> {
    if auth.enabled {
        info!(username = %auth.username, "dashboard login enabled");
    } else {
        info!(
            "dashboard login disabled; set PERTISK_KOS_SCALER_AUTH_USERNAME and PERTISK_KOS_SCALER_AUTH_PASSWORD"
        );
    }
    let app = router(autoscaler, auth);
    info!(%addr, "starting dashboard and health server");
    let listener = bind_listen(addr)?;
    axum::serve(listener, app).await?;
    Ok(())
}

/// Bind the dashboard listener. `[::]` is dual-stack so IPv4 probes and IPv6
/// Service traffic both reach the process on dual-stack clusters.
fn bind_listen(addr: SocketAddr) -> Result<tokio::net::TcpListener> {
    let domain = if addr.is_ipv6() {
        Domain::IPV6
    } else {
        Domain::IPV4
    };
    let socket = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))
        .with_context(|| format!("create listener socket for {addr}"))?;
    socket.set_reuse_address(true).context("set SO_REUSEADDR")?;
    if addr.is_ipv6() {
        socket
            .set_only_v6(false)
            .context("set IPV6_V6ONLY=0 for dual-stack listen")?;
    }
    socket
        .set_nonblocking(true)
        .context("set listener nonblocking")?;
    socket
        .bind(&addr.into())
        .with_context(|| format!("bind {addr}"))?;
    socket.listen(1024).context("listen")?;
    let listener = StdTcpListener::from(socket);
    tokio::net::TcpListener::from_std(listener).context("adopt dashboard listener")
}

const DASHBOARD_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Pertisk KOS Scaler</title>
  <link rel="icon" type="image/svg+xml" href="/favicon.svg">
  <style>
    :root {
      --bg: #0c0d18; --card: #131421; --border: #2c2f4c; --text: #e6e7f0;
      --muted: #7778a0; --primary: #9a7bf7; --ok: #4ade9b; --warn: #fbbf24; --danger: #ff5c56;
    }
    * { box-sizing: border-box; }
    body { margin: 0; font-family: Inter, -apple-system, sans-serif; color: var(--text); background: var(--bg); }
    .shell { max-width: 1280px; margin: 0 auto; padding: 28px; }
    h1 { margin: 0 0 8px; font-size: 2.2rem; letter-spacing: -0.04em; }
    .lede, .sub, .empty { color: #a8aac6; }
    .top { display: flex; justify-content: space-between; gap: 16px; align-items: flex-start; }
    .logout { color: var(--text); border: 1px solid var(--border); background: transparent; border-radius: 10px; padding: 8px 12px; cursor: pointer; }
    .meta { display: flex; gap: 10px; flex-wrap: wrap; margin: 16px 0 22px; }
    .pill { padding: 8px 12px; border-radius: 999px; border: 1px solid color-mix(in srgb, var(--primary) 40%, transparent); font-size: 13px; color: #a8aac6; }
    .stats { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 16px; margin-bottom: 22px; }
    .stat, .panel { background: var(--card); border: 1px solid var(--border); border-radius: 14px; padding: 16px; }
    .label { color: var(--muted); font-size: 12px; text-transform: uppercase; letter-spacing: .08em; }
    .value { margin-top: 8px; font-size: 28px; font-weight: 700; }
    .section-head { display: flex; justify-content: space-between; margin: 18px 0 10px; }
    table { width: 100%; border-collapse: collapse; font-size: 14px; }
    th, td { padding: 12px 14px; text-align: left; border-bottom: 1px solid color-mix(in srgb, var(--border) 65%, transparent); }
    th { color: var(--primary); font-size: 12px; text-transform: uppercase; }
    .ok { color: var(--ok); font-weight: 700; }
    .warn { color: var(--warn); font-weight: 700; }
    .danger { color: var(--danger); font-weight: 700; }
    .error-box { display: none; margin: 12px 0; padding: 12px; border-radius: 10px; background: color-mix(in srgb, var(--danger) 15%, transparent); color: #ffc7c4; }
    .table-wrap { overflow-x: auto; }
    @media (max-width: 900px) { .stats { grid-template-columns: 1fr 1fr; } .shell { padding: 16px; } }
  </style>
</head>
<body>
  <div class="shell">
    <div class="top">
      <div>
        <h1 id="title">Pertisk KOS Scaler</h1>
        <p class="lede" id="endpoint"></p>
      </div>
      <form method="post" action="/logout"><button class="logout" type="submit">Log out</button></form>
    </div>
    <div class="meta">
      <div class="pill" id="sync">Sync</div>
      <div class="pill" id="uptime">Uptime</div>
      <div class="pill" id="updated">Updated</div>
      <div class="pill" id="jobs">Jobs lock</div>
    </div>
    <div class="error-box" id="errors"></div>
    <section class="stats" id="stats"></section>
    <section class="panel">
      <div class="section-head"><h2>Worker pool</h2></div>
      <div class="table-wrap"><table><thead><tr><th>Name</th><th>Current</th><th>Bounds</th><th>Target</th><th>Scale up</th><th>Scale down</th><th>Last up</th><th>Last down</th></tr></thead><tbody id="pool"></tbody></table></div>
    </section>
    <section class="panel">
      <div class="section-head"><h2>Nodes</h2></div>
      <div class="table-wrap"><table><thead><tr><th>Name</th><th>Role</th><th>Status</th><th>Pods</th><th>CPU</th><th>Memory</th><th>Peak</th></tr></thead><tbody id="nodes"></tbody></table></div>
    </section>
    <section class="panel">
      <div class="section-head"><h2>Draining</h2></div>
      <div class="table-wrap"><table><thead><tr><th>Node</th><th>Age</th><th>Started</th></tr></thead><tbody id="draining"></tbody></table><div class="empty" id="drainingEmpty">No nodes are draining.</div></div>
    </section>
    <section class="panel">
      <div class="section-head"><h2>Pending pods</h2></div>
      <div class="table-wrap"><table><thead><tr><th>Pod</th><th>Reason</th></tr></thead><tbody id="pending"></tbody></table><div class="empty" id="pendingEmpty">No unschedulable pending pods.</div></div>
    </section>
    <section class="panel">
      <div class="section-head"><h2>Recent events <span class="sub" id="eventsCount">(0)</span></h2></div>
      <div class="table-wrap"><table><thead><tr><th>Time</th><th>Action</th><th>Result</th><th>Message</th></tr></thead><tbody id="events"></tbody></table><div class="empty" id="eventsEmpty">No scale events recorded yet.</div></div>
    </section>
  </div>
  <script>
    const fmt = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 });
    const dtf = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'medium' });
    function esc(value) {
      return String(value ?? '').replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
    }
    function pct(value) { return fmt.format(value || 0) + '%'; }
    function num(value) { return fmt.format(value || 0); }
    function age(seconds) {
      const s = Math.round(seconds || 0);
      if (s < 60) return s + 's';
      const m = Math.floor(s / 60);
      if (m < 60) return m + 'm';
      return Math.floor(m / 60) + 'h ' + (m % 60) + 'm';
    }
    function ts(value) {
      if (!value) return 'never';
      const d = new Date(value);
      return Number.isNaN(d.getTime()) ? 'never' : dtf.format(d);
    }
    function setRows(bodyId, emptyId, rows) {
      const body = document.getElementById(bodyId);
      const empty = emptyId ? document.getElementById(emptyId) : null;
      body.innerHTML = rows.join('');
      if (empty) empty.style.display = rows.length ? 'none' : 'block';
    }
    function render(data) {
      document.getElementById('title').textContent = 'Pertisk KOS ' + (data.config.clusterId || 'scaler');
      document.getElementById('endpoint').textContent = data.config.mgmtEndpoint || '';
      document.getElementById('sync').textContent = 'Sync ' + (data.config.syncInterval || 'n/a');
      document.getElementById('uptime').textContent = 'Uptime ' + age(data.uptimeSec);
      document.getElementById('updated').textContent = 'Updated ' + ts(data.timestamp);
      document.getElementById('jobs').textContent = 'Jobs lock ' + (data.config.disableDuringJobs ? 'on' : 'off');
      const errors = data.errors || [];
      const box = document.getElementById('errors');
      box.style.display = errors.length ? 'block' : 'none';
      box.textContent = errors.join(' | ');
      document.getElementById('stats').innerHTML = [
        ['Workers', num(data.cluster.workerCount) + ' / ' + num(data.workerPool.maxSize)],
        ['Ready', num(data.cluster.workerReady)],
        ['Pending pods', num(data.cluster.pendingPodCount)],
        ['Peak util', pct(data.cluster.maxUtilizationPct)]
      ].map(([label, value]) => '<div class="stat"><div class="label">' + esc(label) + '</div><div class="value">' + esc(value) + '</div></div>').join('');
      const pool = data.workerPool || {};
      setRows('pool', null, ['<tr><td><strong>' + esc(pool.name) + '</strong></td><td>' + esc(pool.currentCount) + '</td><td>' + esc(pool.minSize) + ' - ' + esc(pool.maxSize) + '</td><td>' + pct(pool.targetUtilizationPct) + '</td><td>' + pct(pool.scaleUpThresholdPct) + '</td><td>' + pct(pool.scaleDownThresholdPct) + '</td><td>' + esc(ts(pool.lastScaleUp)) + '</td><td>' + esc(ts(pool.lastScaleDown)) + '</td></tr>']);
      setRows('nodes', null, (data.nodes || []).map(node =>
        '<tr><td><strong>' + esc(node.name) + '</strong></td><td>' + esc(node.role) + '</td><td class="' + (node.unschedulable ? 'warn' : 'ok') + '">' + (node.unschedulable ? 'cordoned' : 'running') + '</td><td>' + esc(node.podCount) + '</td><td>' + esc(num(node.cpuRequestedCores) + ' / ' + num(node.cpuCapacityCores) + ' (' + pct(node.cpuUtilizationPct) + ')') + '</td><td>' + esc(num(node.memoryRequestedGiB) + ' / ' + num(node.memoryCapacityGiB) + ' GiB (' + pct(node.memoryUtilizationPct) + ')') + '</td><td>' + pct(node.maxUtilizationPct) + '</td></tr>'
      ));
      setRows('draining', 'drainingEmpty', (data.drainingNodes || []).map(item =>
        '<tr><td><strong>' + esc(item.nodeName) + '</strong></td><td>' + esc(age(item.sinceSec)) + '</td><td>' + esc(ts(item.startedAt)) + '</td></tr>'
      ));
      setRows('pending', 'pendingEmpty', (data.pendingPods || []).map(pod =>
        '<tr><td><strong>' + esc(pod.namespace + '/' + pod.name) + '</strong></td><td>' + esc(pod.reason) + '</td></tr>'
      ));
      setRows('events', 'eventsEmpty', (data.events || []).map(event =>
        '<tr><td>' + esc(ts(event.time)) + '</td><td>' + esc(event.direction + ' ' + event.from + ' → ' + event.to) + '</td><td class="' + (event.result === 'success' ? 'ok' : event.result === 'deferred' ? 'warn' : 'danger') + '">' + esc(event.result) + '</td><td>' + esc(event.message) + '</td></tr>'
      ));
      document.getElementById('eventsCount').textContent = '(' + ((data.events || []).length) + ')';
    }
    async function refresh() {
      try {
        const res = await fetch('/api/status', { cache: 'no-store' });
        if (res.status === 401) { location.href = '/login'; return; }
        if (!res.ok) return;
        render(await res.json());
      } catch (_) {}
    }
    refresh();
    setInterval(refresh, 3000);
  </script>
</body>
</html>"#;

const LOGIN_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Login · Pertisk KOS Scaler</title>
  <link rel="icon" type="image/svg+xml" href="/favicon.svg">
  <style>
    :root { --bg: #0c0d18; --card: #131421; --border: #2c2f4c; --text: #e6e7f0; --muted: #7778a0; --primary: #9a7bf7; --danger: #ff5c56; }
    * { box-sizing: border-box; }
    body { margin: 0; min-height: 100vh; display: grid; place-items: center; font-family: Inter, -apple-system, sans-serif; color: var(--text); background: var(--bg); }
    form { width: min(380px, calc(100vw - 32px)); background: var(--card); border: 1px solid var(--border); border-radius: 16px; padding: 28px; }
    h1 { margin: 0 0 8px; font-size: 1.6rem; }
    p { color: var(--muted); margin: 0 0 18px; }
    label { display: block; font-size: 13px; margin: 12px 0 6px; color: #a8aac6; }
    input { width: 100%; padding: 10px 12px; border-radius: 10px; border: 1px solid var(--border); background: #0c0d18; color: var(--text); }
    button { width: 100%; margin-top: 18px; padding: 11px 12px; border: 0; border-radius: 10px; background: var(--primary); color: #120c24; font-weight: 700; cursor: pointer; }
    .error { color: #ffc7c4; background: color-mix(in srgb, var(--danger) 15%, transparent); padding: 10px 12px; border-radius: 10px; }
  </style>
</head>
<body>
  <form method="post" action="/api/login">
    <h1>Pertisk KOS Scaler</h1>
    <p>Sign in with the dashboard username and password from the scaler auth Secret.</p>
    <!--ERROR-->
    <label for="username">Username</label>
    <input id="username" name="username" autocomplete="username" required>
    <label for="password">Password</label>
    <input id="password" name="password" type="password" autocomplete="current-password" required>
    <button type="submit">Log in</button>
  </form>
</body>
</html>"#;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[test]
    fn ready_response_semantics() {
        assert_eq!(ready_response(true), (StatusCode::OK, "ok"));
        assert_eq!(
            ready_response(false),
            (StatusCode::SERVICE_UNAVAILABLE, "not ready")
        );
    }

    #[test]
    fn login_page_posts_username_and_password() {
        assert!(LOGIN_HTML.contains("action=\"/api/login\""));
        assert!(LOGIN_HTML.contains("name=\"username\""));
        assert!(LOGIN_HTML.contains("name=\"password\""));
        assert!(DASHBOARD_HTML.contains("action=\"/logout\""));
        assert!(login_html(true).0.contains("Invalid username or password."));
        assert!(
            !login_html(false)
                .0
                .contains("Invalid username or password.")
        );
    }

    #[test]
    fn joins_split_cookie_headers() {
        let mut headers = HeaderMap::new();
        headers.append(header::COOKIE, "other=1".parse().unwrap());
        headers.append(
            header::COOKIE,
            "pertisk_kos_scaler_session=abc".parse().unwrap(),
        );
        assert_eq!(
            cookie_header(&headers).as_deref(),
            Some("other=1; pertisk_kos_scaler_session=abc")
        );
    }

    #[tokio::test]
    async fn api_login_get_redirects_to_login_page() {
        let app = Router::new().route("/api/login", get(login_get));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/login")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()[header::LOCATION], "/login");
    }

    #[tokio::test]
    async fn dual_stack_listen_accepts_ipv4_and_ipv6() {
        let listener = bind_listen("[::]:0".parse().unwrap()).expect("bind dual-stack");
        let port = listener.local_addr().unwrap().port();
        let accept = tokio::spawn(async move {
            for _ in 0..2 {
                let _ = listener.accept().await;
            }
        });
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("IPv4 connect");
        tokio::net::TcpStream::connect(("::1", port))
            .await
            .expect("IPv6 connect");
        accept.await.unwrap();
    }

    #[tokio::test]
    async fn favicon_is_served_on_dashboard_and_login() {
        let app = Router::new()
            .route("/favicon.svg", get(favicon))
            .route("/favicon.ico", get(favicon));
        for path in ["/favicon.svg", "/favicon.ico"] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CONTENT_TYPE], "image/svg+xml");
            let body = response.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(&body[..], include_bytes!("favicon.svg"));
        }
        for page in [DASHBOARD_HTML, LOGIN_HTML] {
            assert!(page.contains(r#"<link rel="icon" type="image/svg+xml" href="/favicon.svg">"#));
        }
    }

    #[tokio::test]
    async fn healthz_ok() {
        let app = Router::new().route("/healthz", get(healthz));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/healthz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"ok");
    }
}
