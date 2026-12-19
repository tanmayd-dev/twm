//! Native Polkit authentication prompt state (`twm-shell/src/ui/polkit.rs`).

use serde::{Deserialize, Serialize};
use std::sync::mpsc::Sender;

pub const POLKIT_WIDTH: i32 = 460;
pub const POLKIT_HEIGHT: i32 = 220;

#[derive(Debug, Clone)]
pub enum PolkitResponse {
    Submit(String),
    Cancel,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct PolkitPromptState {
    pub visible: bool,
    pub geometry: [i32; 4],
    pub cookie: String,
    pub action_id: String,
    pub message: String,
    pub identity: String,
    pub prompt: String,
    #[serde(skip)]
    pub password: String,
    pub error: Option<String>,
    pub submitting: bool,
    #[serde(skip)]
    responder: Option<Sender<PolkitResponse>>,
}

impl PolkitPromptState {
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        output_w: i32,
        output_h: i32,
        cookie: String,
        action_id: String,
        message: String,
        identity: String,
        responder: Sender<PolkitResponse>,
    ) {
        self.cookie = cookie;
        self.action_id = action_id;
        self.message = message;
        self.identity = identity;
        self.prompt = "Password:".to_string();
        self.password.clear();
        self.error = None;
        self.submitting = false;
        self.responder = Some(responder);
        self.reposition(output_w, output_h);
        self.visible = true;
    }

    pub fn reposition(&mut self, output_w: i32, output_h: i32) {
        let x = ((output_w - POLKIT_WIDTH) / 2).max(8);
        let y = ((output_h - POLKIT_HEIGHT) / 2).max(8);
        self.geometry = [x, y, POLKIT_WIDTH, POLKIT_HEIGHT];
    }

    pub fn hide(&mut self) {
        self.visible = false;
        self.password.clear();
        self.error = None;
        self.submitting = false;
        self.responder = None;
    }

    pub fn push_char(&mut self, ch: char) {
        if self.submitting || ch.is_control() {
            return;
        }
        if self.password.len() < 256 {
            self.password.push(ch);
        }
    }

    pub fn pop_char(&mut self) {
        if !self.submitting {
            self.password.pop();
        }
    }

    pub fn submit(&mut self) {
        if self.submitting {
            return;
        }
        self.submitting = true;
        self.error = None;
        let pw = std::mem::take(&mut self.password);
        if let Some(tx) = self.responder.take() {
            let _ = tx.send(PolkitResponse::Submit(pw));
        }
    }

    pub fn cancel(&mut self) {
        if let Some(tx) = self.responder.take() {
            let _ = tx.send(PolkitResponse::Cancel);
        }
        self.hide();
    }

    pub fn retry_with_error(&mut self, msg: String, responder: Sender<PolkitResponse>) {
        self.submitting = false;
        self.password.clear();
        self.error = Some(msg);
        self.responder = Some(responder);
    }
}
