//! Signing in to and out of remote servers, from the manager's side.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use super::McpManager;
use crate::mcp::server::{ServerStatus, SignInTask};
use crate::mcp::{McpEvent, signin};

impl McpManager {
    /// Signs in to a remote server when it next asks (right after adding it).
    pub fn sign_in_when_asked(&mut self, name: &str) {
        self.auto_sign_in.insert(name.to_owned());
    }

    /// Starts signing in to a remote server: opens its sign-in page in the
    /// browser and waits for the user to finish there.
    pub fn sign_in(&mut self, name: &str) {
        self.auto_sign_in.remove(name);
        let attempt = self.generation();
        let (http, store, notify, open_url) = (
            self.http.clone(),
            self.auth.clone(),
            self.notify.clone(),
            self.open_url.clone(),
        );
        let Some(server) = self.servers.iter_mut().find(|s| s.name == name) else {
            return;
        };
        let Some(config) = server.http().filter(|_| server.uses_oauth()).cloned() else {
            return;
        };
        if let Some(task) = server.sign_in.take() {
            task.stop();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let request = signin::SignIn {
            server: name.to_owned(),
            url: config.url.clone(),
            oauth: config.oauth.clone(),
            challenge: server.challenge.clone(),
        };
        let flag = cancel.clone();
        let server_name = name.to_owned();
        let handle = self.rt.spawn(async move {
            let url_notify = notify.clone();
            let url_server = server_name.clone();
            let result = signin::sign_in(&http, &store, request, flag, move |url| {
                open_url(url);
                url_notify(McpEvent::SignInUrl {
                    attempt,
                    server: url_server,
                    url: url.to_owned(),
                });
            })
            .await;
            notify(McpEvent::SignInFinished {
                attempt,
                server: server_name,
                result,
            });
        });
        server.sign_in = Some(SignInTask {
            attempt,
            cancel,
            handle,
        });
        server.status = ServerStatus::SigningIn;
        server.sign_in_error = None;
        server.sign_in_url = None;
    }

    /// Stops waiting for a sign-in.
    pub fn cancel_sign_in(&mut self, name: &str) {
        self.auto_sign_in.remove(name);
        if let Some(server) = self.server_mut(name)
            && let Some(task) = server.sign_in.take()
        {
            task.stop();
            server.sign_in_url = None;
            if server.status == ServerStatus::SigningIn {
                server.status = ServerStatus::NeedsSignIn;
            }
        }
    }

    /// Deletes a remote server's tokens and reconnects without them.
    pub fn sign_out(&mut self, name: &str) -> Result<(), String> {
        self.auto_sign_in.remove(name);
        let result = self.auth.sign_out(name);
        self.restart(name);
        result
    }
}
