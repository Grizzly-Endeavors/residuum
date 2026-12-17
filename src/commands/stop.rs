use residuum_core::util::FatalError;

#[derive(clap::Args)]
pub(super) struct StopArgs;

#[tracing::instrument(skip_all)]
pub(super) async fn run_stop_command(_args: &StopArgs) -> Result<(), FatalError> {
    use residuum::daemon::{is_pid_locked, read_pid_file, remove_pid_file, send_sigterm};

    let pid_path = residuum::daemon::pid_file_path()?;
    let label = "gateway";

    if !pid_path.exists() {
        println!("residuum: no {label} running (no pid file)");
        return Ok(());
    }

    if !is_pid_locked(&pid_path)? {
        let pid_msg = read_pid_file(&pid_path)
            .map_or_else(|_| String::new(), |pid| format!(" for pid {pid}"));
        println!("residuum: no {label} running (stale pid file{pid_msg})");
        remove_pid_file(&pid_path)?;
        return Ok(());
    }

    let pid = read_pid_file(&pid_path)?;

    let gateway_addr = super::resolve_gateway_addr(&residuum_config::residuum_root()?);

    let http_ok = try_http_shutdown(&gateway_addr).await;

    if http_ok && poll_for_exit(&pid_path, pid, label).await? {
        return Ok(());
    }

    if http_ok {
        tracing::warn!(
            pid,
            label,
            "HTTP shutdown accepted but process did not exit, falling back to SIGTERM"
        );
    }

    send_sigterm(pid)?;

    if poll_for_exit(&pid_path, pid, label).await? {
        return Ok(());
    }

    println!("residuum: {label} (pid {pid}) did not stop within 5 seconds");
    Err(FatalError::Gateway(format!(
        "{label} pid {pid} did not exit after SIGTERM"
    )))
}

async fn try_http_shutdown(gateway_addr: &str) -> bool {
    let url = format!("http://{gateway_addr}/api/hub/shutdown");
    let client = super::hub_client::local_hub_client()
        .timeout(std::time::Duration::from_secs(3))
        .build();

    let Ok(client) = client else {
        tracing::debug!("failed to build HTTP client for shutdown request");
        return false;
    };

    match client.post(&url).send().await {
        Ok(resp) if resp.status().is_success() => {
            tracing::debug!("HTTP shutdown request accepted");
            true
        }
        Ok(resp) => {
            tracing::debug!(status = %resp.status(), "HTTP shutdown request rejected");
            false
        }
        Err(e) => {
            tracing::debug!(error = %e, "HTTP shutdown request failed");
            false
        }
    }
}

async fn poll_for_exit(
    pid_path: &std::path::Path,
    pid: u32,
    label: &str,
) -> Result<bool, FatalError> {
    use residuum::daemon::{is_pid_locked, is_process_running, remove_pid_file};

    let timeout = std::time::Duration::from_secs(5);
    let poll_interval = std::time::Duration::from_millis(200);
    let start = std::time::Instant::now();

    loop {
        let lock_held = is_pid_locked(pid_path)?;
        let process_alive = is_process_running(pid);

        if !lock_held || !process_alive {
            remove_pid_file(pid_path)?;
            println!("residuum: {label} stopped (pid {pid})");
            return Ok(true);
        }

        if start.elapsed() > timeout {
            return Ok(false);
        }

        tokio::time::sleep(poll_interval).await;
    }
}

#[cfg(test)]
mod tests {
    use super::try_http_shutdown;

    #[tokio::test]
    async fn http_shutdown_posts_to_the_hub_route() {
        let app = axum::Router::new().route(
            "/api/hub/shutdown",
            axum::routing::post(|| async { axum::http::StatusCode::OK }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        assert!(try_http_shutdown(&addr).await);
    }
}
