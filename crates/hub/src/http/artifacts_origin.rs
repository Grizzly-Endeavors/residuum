//! What a page on the artifacts origin can't ask the hub to do.
//!
//! The artifacts listener forwards `/api` to this router with an
//! [`ArtifactsOrigin`] marker on the request (see `workbench::forward`). An
//! artifact page can call everything the web UI can, except the routes listed
//! in [`BLOCKED_ROUTES`] and below [`BLOCKED_PREFIXES`]: they end or
//! reconfigure the whole process, or decide who may reach it remotely, and a
//! page that an agent wrote has no business doing that. The refusal is a `403` with
//! a plain-language `{ "error" }`, so the page can show why.
//!
//! The marker is a request extension, so a client can't send it, and a request
//! that reaches the router any other way never has it.
//!
//! Two things a page must be kept from aren't a matter of the route alone, so
//! they're decided where the path or address is known: the session a meeting
//! room runs in (its routes take any session address), and the session
//! transcripts under `memory/sessions`, which carry meeting room turns along
//! with everything else. For the latter the middleware marks the request's
//! task, and the workspace file handlers ask [`blocked_for_this_request`]
//! instead of the always-on `is_blocked_path`.

use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;

use super::error::json_error;
use residuum_net::workbench::ArtifactsOrigin;

/// The hub routes a page on the artifacts origin is refused, whatever the
/// method: shutdown, stop-all, update check, apply and restart, setup
/// completion, and starting or switching off a Residuum Cloud connection. A
/// page that could start a sign-in could read its `state` and complete the
/// callback with a token of its own, signing the install in to another
/// account. Routes match on their exact path, which the router does too.
const BLOCKED_ROUTES: [&str; 8] = [
    "/api/hub/shutdown",
    "/api/hub/stop-all",
    "/api/hub/update/check",
    "/api/hub/update/apply",
    "/api/hub/update/restart",
    "/api/hub/config/complete-setup",
    "/api/hub/cloud/connect",
    "/api/hub/cloud/disconnect",
];

/// Route prefixes a page on the artifacts origin is refused, at the prefix
/// itself and below it: paired devices, remote-access setup, and meeting rooms.
/// A page that could approve a pairing request, mint a pairing link, or reach
/// meeting rooms could let a stranger in or exfiltrate transcripts.
const BLOCKED_PREFIXES: [&str; 3] = [
    "/api/hub/devices",
    "/api/hub/remote-access",
    "/api/hub/rooms",
];

const REFUSAL_MESSAGE: &str = "Pages opened from the workbench can't shut down, stop, update, set up, \
or manage who can reach Residuum. Do that from the Residuum app.";

tokio::task_local! {
    /// Set while a request that came through the artifacts origin is being
    /// served, in the task serving it: the workspace file handlers read it
    /// through [`WorkspaceAccess::for_this_request`]. A task the handler
    /// spawns doesn't inherit it, so handlers capture a [`WorkspaceAccess`]
    /// before handing work off.
    static FROM_ARTIFACTS_ORIGIN: bool;
}

/// The workspace file API's rules for one request: the always-on blocks,
/// plus, when the request came through the artifacts origin, the session
/// transcripts under `memory/sessions` ([`is_session_transcripts_path`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WorkspaceAccess {
    from_artifacts_origin: bool,
}

impl WorkspaceAccess {
    /// The rules of the request being served.
    pub(crate) fn for_this_request() -> Self {
        Self {
            from_artifacts_origin: FROM_ARTIFACTS_ORIGIN
                .try_with(|marked| *marked)
                .unwrap_or(false),
        }
    }

    /// Whether `relative` names a workspace path that must not be reached.
    pub(crate) fn is_blocked(self, relative: &str) -> bool {
        residuum_workspace::access::is_blocked_path(relative)
            || (self.from_artifacts_origin && is_session_transcripts_path(relative))
    }
}

/// Whether `relative` is blocked for the request being served. For a check
/// that runs inline in a handler; work handed to `spawn_blocking` must take
/// a [`WorkspaceAccess`] captured before the hand-off instead, since the
/// request's context doesn't follow it there.
pub(crate) fn blocked_for_this_request(relative: &str) -> bool {
    WorkspaceAccess::for_this_request().is_blocked(relative)
}

/// Whether `relative` is `memory/sessions` or anything below it. Compared on
/// normalized segments, so a leading `./`, an empty segment, a `.` or a
/// resolved `..` doesn't get past it.
#[must_use]
pub(crate) fn is_session_transcripts_path(relative: &str) -> bool {
    normalized_segments(relative).starts_with(["memory", "sessions"].as_slice())
}

/// `relative` split on `/` without leading `./`, empty, and `.` segments, with
/// each `..` removing the segment before it.
fn normalized_segments(relative: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    for segment in relative.trim_start_matches("./").split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    segments
}

/// Refuse a request that arrived through the artifacts origin to a route in
/// [`BLOCKED_ROUTES`]; mark the task of every other such request. Requests
/// that arrived any other way pass untouched.
pub(super) async fn refuse_blocked_artifact_calls(req: Request, next: Next) -> Response {
    if req.extensions().get::<ArtifactsOrigin>().is_some() {
        if is_blocked(req.uri().path()) {
            tracing::warn!(
                method = %req.method(),
                path = %req.uri().path(),
                "refused a workbench page's request to a route artifacts can't use"
            );
            return json_error(StatusCode::FORBIDDEN, REFUSAL_MESSAGE);
        }
        return FROM_ARTIFACTS_ORIGIN.scope(true, next.run(req)).await;
    }
    next.run(req).await
}

fn is_blocked(path: &str) -> bool {
    BLOCKED_ROUTES.contains(&path)
        || BLOCKED_PREFIXES.iter().any(|prefix| {
            path.strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::body::Body;
    use axum::routing::any;
    use tower::ServiceExt;

    use super::*;

    #[test]
    fn only_the_listed_routes_are_blocked() {
        for path in BLOCKED_ROUTES {
            assert!(is_blocked(path), "{path}");
        }
        for path in [
            "/api/hub/update/status",
            "/api/hub/agents",
            "/api/hub/agents/scout/stop",
            "/api/hub/cloud/status",
            "/api/hub/cloud/connectx",
            "/api/hub/config/raw",
            "/api/agents/scout/status",
            "/api/hub/shutdown/now",
            "/api/hub/pairing/handoff",
            "/api/hub/devicesx",
        ] {
            assert!(!is_blocked(path), "{path}");
        }
    }

    #[test]
    fn the_device_remote_access_and_room_routes_are_blocked_at_and_below_their_prefix() {
        for path in [
            "/api/hub/devices",
            "/api/hub/devices/abc",
            "/api/hub/devices/pending/abc/approve",
            "/api/hub/devices/recovery-codes",
            "/api/hub/remote-access/pair-link",
            "/api/hub/rooms",
            "/api/hub/rooms/candidates",
            "/api/hub/rooms/room_01jcv8k9m2p4q7",
            "/api/hub/rooms/room_01jcv8k9m2p4q7/messages",
        ] {
            assert!(is_blocked(path), "{path}");
        }
        assert!(!is_blocked("/api/hub/roomsx"));
    }

    #[tokio::test]
    async fn a_marked_request_is_refused_on_each_blocked_route_and_an_unmarked_one_is_not() {
        let mut app = Router::new().route("/api/hub/agents", any(|| async { "reached" }));
        for path in BLOCKED_ROUTES {
            app = app.route(path, any(|| async { "reached" }));
        }
        let app = app.layer(axum::middleware::from_fn(refuse_blocked_artifact_calls));

        for path in BLOCKED_ROUTES {
            let unmarked = Request::post(path).body(Body::empty()).unwrap();
            let allowed = app.clone().oneshot(unmarked).await.unwrap();
            assert_eq!(allowed.status(), StatusCode::OK, "{path} unmarked");

            let mut marked = Request::post(path).body(Body::empty()).unwrap();
            marked.extensions_mut().insert(ArtifactsOrigin);
            let refused = app.clone().oneshot(marked).await.unwrap();
            assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{path} marked");
        }

        let mut other_route = Request::get("/api/hub/agents").body(Body::empty()).unwrap();
        other_route.extensions_mut().insert(ArtifactsOrigin);
        let passed = app.oneshot(other_route).await.unwrap();
        assert_eq!(passed.status(), StatusCode::OK);
    }

    #[test]
    fn session_transcripts_are_matched_on_normalized_segments() {
        for blocked in [
            "memory/sessions",
            "memory/sessions/",
            "memory/sessions/2026-11/28/run-x.json",
            "./memory/sessions/run-x.json",
            "memory//sessions/run-x.json",
            "memory/./sessions/run-x.json",
            "memory/other/../sessions/run-x.json",
        ] {
            assert!(is_session_transcripts_path(blocked), "{blocked}");
        }
        for allowed in [
            "",
            "memory",
            "memory/sessions.md",
            "memory/episodes/run-x.json",
            "memory/sessions/../episodes/run-x.json",
            "notes/memory/sessions.md",
            "team/memory/sessions",
        ] {
            assert!(!is_session_transcripts_path(allowed), "{allowed}");
        }
    }

    #[tokio::test]
    async fn session_transcripts_are_blocked_only_for_the_artifacts_origin() {
        let unmarked = WorkspaceAccess::for_this_request();
        assert!(
            !unmarked.is_blocked("memory/sessions/run-x.json"),
            "unmarked by default"
        );
        assert!(
            unmarked.is_blocked("notes/.index/segments"),
            "the always-on blocks apply to everyone"
        );
        let marked = FROM_ARTIFACTS_ORIGIN
            .scope(true, async { WorkspaceAccess::for_this_request() })
            .await;
        assert!(marked.is_blocked("memory/sessions/run-x.json"));
        assert!(marked.is_blocked("./memory/sessions/run-x.json"));
        assert!(!marked.is_blocked("memory/episodes/run-x.json"));
        assert!(!marked.is_blocked("notes/a.md"));
        // A captured value keeps the request's rules wherever it's read.
        assert!(
            FROM_ARTIFACTS_ORIGIN
                .scope(false, async {
                    marked.is_blocked("memory/sessions/run-x.json")
                })
                .await,
            "the captured rules don't depend on where they're read"
        );
        assert!(
            !WorkspaceAccess::for_this_request().is_blocked("memory/sessions/run-x.json"),
            "the mark doesn't outlive the request"
        );
    }
}
