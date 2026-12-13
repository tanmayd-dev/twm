//! Native Unokai lockscreen overlay & `unix_chkpwd` PAM password verification.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockScreenState {
    pub locked: bool,
    #[serde(skip)]
    pub password: String,
    pub error: Option<String>,
    pub verifying: bool,
    pub failed_attempts: u32,
    pub username: String,
    #[serde(skip)]
    pub pending_verify: Option<String>,
}

impl Default for LockScreenState {
    fn default() -> Self {
        Self::new()
    }
}

impl LockScreenState {
    pub fn new() -> Self {
        let username = std::env::var("USER")
            .or_else(|_| std::env::var("LOGNAME"))
            .unwrap_or_else(|_| "user".to_string());
        Self {
            locked: false,
            password: String::new(),
            error: None,
            verifying: false,
            failed_attempts: 0,
            username,
            pending_verify: None,
        }
    }

    pub fn lock(&mut self) {
        self.locked = true;
        self.password.clear();
        self.error = None;
        self.verifying = false;
        self.pending_verify = None;
    }

    pub fn unlock(&mut self) {
        self.locked = false;
        self.password.clear();
        self.error = None;
        self.verifying = false;
        self.failed_attempts = 0;
        self.pending_verify = None;
    }

    pub fn input_char(&mut self, ch: char) {
        if !self.locked || self.verifying {
            return;
        }
        if self.password.len() < 256 {
            self.password.push(ch);
            self.error = None;
        }
    }

    pub fn backspace(&mut self) {
        if !self.locked || self.verifying {
            return;
        }
        self.password.pop();
    }

    pub fn submit(&mut self) {
        if !self.locked || self.verifying {
            return;
        }
        let pw = std::mem::take(&mut self.password);
        self.verifying = true;
        self.error = None;
        self.pending_verify = Some(pw);
    }

    pub fn finish_verify(&mut self, success: bool) {
        self.verifying = false;
        if success {
            self.unlock();
        } else {
            self.failed_attempts = self.failed_attempts.saturating_add(1);
            self.error = Some("Authentication failed".to_string());
        }
    }
}

/// Verify a user's password via PAM's `unix_chkpwd` setuid helper.
pub fn verify_password_pam(username: &str, password: &str) -> bool {
    let helper = ["/usr/bin/unix_chkpwd", "/sbin/unix_chkpwd"]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists());
    let Some(helper_path) = helper else {
        return false;
    };
    let Ok(mut child) = Command::new(helper_path)
        .arg(username)
        .arg("nullok")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(password.as_bytes());
        let _ = stdin.write_all(b"\0");
    }
    child.wait().map(|s| s.success()).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lockscreen_state_transitions() {
        let mut ls = LockScreenState::new();
        assert!(!ls.locked);
        ls.lock();
        assert!(ls.locked);
        ls.input_char('a');
        ls.input_char('b');
        ls.backspace();
        assert_eq!(ls.password, "a");
        ls.submit();
        assert!(ls.verifying);
        assert_eq!(ls.pending_verify.as_deref(), Some("a"));
        ls.finish_verify(false);
        assert!(ls.locked);
        assert_eq!(ls.failed_attempts, 1);
        assert!(ls.error.is_some());
        ls.finish_verify(true);
        assert!(!ls.locked);
        assert_eq!(ls.failed_attempts, 0);
    }
}
