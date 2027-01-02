//! Adding or changing the passphrase of a place that is already set up, for
//! backup and sync alike.
//! Works on one target id and keeps its own state and messages, so it can
//! sit wherever a target is shown (see `view/passphrase.rs`).

use std::sync::Arc;

use iced::Task;
use printdex_core::CoreError;

use crate::app::{App, Message};
use crate::i18n::t;

/// The open form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PassphraseForm {
    /// The backup target it is for.
    pub target: i64,
    pub passphrase: String,
    pub repeat: String,
    /// "I understand that a lost passphrase can't be recovered".
    pub ack: bool,
    pub remember: bool,
    pub saving: bool,
    /// "Remove the passphrase" was pressed and waits for the confirm.
    pub removing: bool,
    pub error: Option<String>,
}

impl PassphraseForm {
    fn new(target: i64) -> PassphraseForm {
        PassphraseForm {
            target,
            passphrase: String::new(),
            repeat: String::new(),
            ack: false,
            remember: true,
            saving: false,
            removing: false,
            error: None,
        }
    }

    /// What is missing before it can be saved.
    pub fn blocker(&self) -> Option<String> {
        if self.passphrase.is_empty() {
            Some(t("backup-need-passphrase"))
        } else if self.passphrase != self.repeat {
            Some(t("backup-passphrase-mismatch"))
        } else if !self.ack {
            Some(t("backup-need-ack"))
        } else {
            None
        }
    }
}

#[derive(Clone, Debug)]
pub enum Px {
    /// Opens the form for a target.
    Open(i64),
    Close,
    Input(String),
    Repeat(String),
    Ack(bool),
    Remember(bool),
    Save,
    /// "Remove the passphrase": asks first.
    AskRemove(bool),
    Remove,
    /// Whether the passphrase was remembered on this computer.
    Saved(Result<bool, Arc<CoreError>>),
}

impl App {
    pub(crate) fn on_passphrase(&mut self, msg: Px) -> Task<Message> {
        if let Px::Open(target) = msg {
            self.backup.passphrase = Some(PassphraseForm::new(target));
            return Task::none();
        }
        let Some(f) = self.backup.passphrase.as_mut() else {
            return Task::none();
        };
        match msg {
            Px::Open(_) => {}
            Px::Close => {
                if !f.saving {
                    self.backup.passphrase = None;
                }
            }
            Px::Input(v) => f.passphrase = v,
            Px::Repeat(v) => f.repeat = v,
            Px::Ack(on) => f.ack = on,
            Px::Remember(on) => f.remember = on,
            Px::AskRemove(on) => f.removing = on,
            Px::Save | Px::Remove => {
                let Some(engine) = self.engine.clone() else {
                    return Task::none();
                };
                let remove = matches!(msg, Px::Remove);
                if f.saving || (!remove && f.blocker().is_some()) {
                    return Task::none();
                }
                f.saving = true;
                f.error = None;
                let new = if remove {
                    String::new()
                } else {
                    f.passphrase.clone()
                };
                let (id, remember) = (f.target, f.remember);
                return Task::perform(
                    async move {
                        engine
                            .change_passphrase(id, &new, remember)
                            .await
                            .map_err(Arc::new)
                    },
                    |r| Message::Passphrase(Px::Saved(r)),
                );
            }
            Px::Saved(Ok(remembered)) => {
                let lost = f.remember && !remembered && !f.removing;
                self.places.not_remembered |= lost;
                self.backup.passphrase = None;
                return self.load_backup();
            }
            Px::Saved(Err(e)) => {
                f.saving = false;
                f.error = Some(crate::backup_ui::err_text(&e));
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_the_same_passphrase_twice_and_the_warning_read() {
        let mut f = PassphraseForm::new(1);
        assert_eq!(f.blocker(), Some(t("backup-need-passphrase")));
        f.passphrase = "orbit violin".into();
        f.repeat = "orbit violim".into();
        assert_eq!(f.blocker(), Some(t("backup-passphrase-mismatch")));
        f.repeat = "orbit violin".into();
        assert_eq!(f.blocker(), Some(t("backup-need-ack")));
        f.ack = true;
        assert_eq!(f.blocker(), None);
    }
}
