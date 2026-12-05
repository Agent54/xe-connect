//! Preview echo upstream. Instead of forwarding to real applications, the agent
//! can answer every request a paired computer makes with this device's name and
//! the requested service name. Requests that did not come from a peer get 404, so
//! the local-first probe always misses and service tests travel to a peer.

use std::{
    os::unix::fs::{FileTypeExt, PermissionsExt},
    path::Path,
};

use xe_connect_core::echo::EchoReply;

use super::*;

/// Bind a Unix socket readable only by this user, replacing a stale socket file.
/// Call only while holding the agent lock, so another agent's live socket is never
/// unlinked. Other file types at `path` are left untouched.
pub fn bind_unix_socket(path: &Path) -> Result<UnixListener> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => std::fs::remove_file(path)
            .with_context(|| format!("remove stale socket {}", path.display()))?,
        Ok(_) => anyhow::bail!("refusing to replace non-socket file {}", path.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let listener =
        UnixListener::bind(path).with_context(|| format!("bind unix:{}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

impl Agent {
    /// Serve the preview echo on `listener`, normally bound at the `unix:` upstream.
    pub async fn serve_echo(self: Arc<Self>, listener: UnixListener) -> Result<()> {
        let (send, receive) = oneshot::channel();
        let agent = self.clone();
        ensure!(
            self.tasks.spawn(async move {
                let _ = send.send(agent.accept_echo(listener).await);
            }),
            "agent is closing"
        );
        match receive.await {
            Ok(result) => result,
            Err(_) if self.tasks.cancel.is_cancelled() => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    async fn accept_echo(self: Arc<Self>, listener: UnixListener) -> Result<()> {
        loop {
            tokio::select! {
                _ = self.tasks.cancel.cancelled() => return Ok(()),
                incoming = listener.accept() => {
                    let (stream, _) = incoming?;
                    let agent = self.clone();
                    self.tasks.spawn(async move {
                        let service = service_fn(move |request: Request<Incoming>| {
                            let response = agent.echo(&request);
                            async move { Ok::<_, Infallible>(response) }
                        });
                        let _ = hyper::server::conn::http1::Builder::new()
                            .timer(TokioTimer::new())
                            .header_read_timeout(HEADER_TIMEOUT)
                            .serve_connection(TokioIo::new(stream), service)
                            .await;
                    });
                }
            }
        }
    }

    fn echo(&self, request: &Request<Incoming>) -> Response<Body> {
        if !request.headers().contains_key(SOURCE_HEADER) {
            return http::error(
                StatusCode::NOT_FOUND,
                "service_not_found",
                "the preview echo only answers paired computers",
            );
        }
        let service = match request
            .headers()
            .get(HOST)
            .and_then(|host| host.to_str().ok())
            .map(http::hostname)
        {
            Some(Ok(service)) => service,
            Some(Err(error)) => return http::error(StatusCode::BAD_REQUEST, "invalid_host", error),
            None => {
                return http::error(
                    StatusCode::BAD_REQUEST,
                    "invalid_host",
                    "missing Host header",
                );
            }
        };
        let mut response = http::json(EchoReply {
            device_name: self.state.get().profile.device_name.clone(),
            service,
        });
        if request.method() == Method::HEAD {
            *response.body_mut() = http::full("");
        }
        response
    }
}
