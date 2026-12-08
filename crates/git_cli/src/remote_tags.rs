//! Tags que hay en un remoto (TAG-02), para marcar los locales que faltan
//! en él aunque su commit ya esté publicado.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use freekraken_git::Result;

use crate::runner::GitCli;

impl GitCli {
    /// Nombres de los tags de `remote` (`git ls-remote --tags --refs`).
    /// Nunca pregunta credenciales: si hacen falta y no hay un credential
    /// helper que las dé, falla. Se cancela pasado `timeout`.
    pub fn remote_tags(&self, remote: &str, timeout: Duration) -> Result<BTreeSet<String>> {
        let mut git = self
            .clone()
            .without_env("GIT_ASKPASS")
            .without_env("SSH_ASKPASS")
            .without_env("SSH_ASKPASS_REQUIRE")
            .with_env("GIT_ASKPASS", "")
            .with_env("GIT_TERMINAL_PROMPT", "0");
        // ssh sin preguntas, salvo que el usuario ya elija el comando.
        if std::env::var_os("GIT_SSH_COMMAND").is_none()
            && self.config_get("core.sshCommand").is_none()
        {
            git = git.with_env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        {
            let (cancel, done) = (cancel.clone(), done.clone());
            std::thread::spawn(move || {
                let step = Duration::from_millis(100);
                let mut waited = Duration::ZERO;
                while waited < timeout {
                    if done.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(step);
                    waited += step;
                }
                cancel.store(true, Ordering::Relaxed);
            });
        }
        let result = git.run_with_progress(
            &["ls-remote", "--tags", "--refs", remote],
            &cancel,
            &mut |_| {},
        );
        done.store(true, Ordering::Relaxed);
        Ok(parse_ls_remote_tags(&result?.stdout))
    }
}

/// Nombres de la salida de `git ls-remote --tags` (`<oid>\trefs/tags/<n>`).
pub fn parse_ls_remote_tags(output: &str) -> BTreeSet<String> {
    output
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter_map(|(_, name)| name.trim().strip_prefix("refs/tags/"))
        .map(|name| name.strip_suffix("^{}").unwrap_or(name).to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn parses_tag_names() {
        let output =
            "1111\trefs/tags/v1.0\n2222\trefs/tags/v1.0^{}\n3333\trefs/tags/rel/2\nbasura\n";
        assert_eq!(
            parse_ls_remote_tags(output),
            BTreeSet::from(["rel/2".to_owned(), "v1.0".to_owned()])
        );
    }
}
